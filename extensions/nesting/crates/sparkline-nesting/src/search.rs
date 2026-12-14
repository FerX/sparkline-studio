use crate::dto::*;
use crate::geom::{bounds, region_area, regions_collide_with_checkpoint, transform_region, EPS};
use crate::service::{CancellationToken, NestError, ProgressSink};
use std::collections::{HashMap, HashSet};

#[derive(Clone)]
struct Instance<'a> {
    instance_id: String,
    piece: &'a Piece,
    /// Index of the piece type in the request.
    kind: usize,
    area: f64,
    round: u32,
}

#[derive(Clone)]
struct SheetInstance {
    instance_id: String,
    sheet: Sheet,
    occupied: Vec<Region>,
    placed_bounds: Option<[f64; 4]>,
    /// Piece types that found no pose here. A sheet only fills up, so their
    /// later copies skip it instead of repeating the same failed search.
    refused: Vec<bool>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum SearchStrategy {
    Shelf,
    ShelfColumns,
    ShelfColumnsByType,
    ShelfPairedTriangles,
    PageSpread,
    Area,
    MaxSide,
    Perimeter,
    /// Bitmap first-fit; see `raster`.
    Raster,
}

impl SearchStrategy {
    fn shelf_axes(self) -> Option<[usize; 2]> {
        match self {
            Self::Shelf => Some([0, 1]),
            Self::ShelfColumns | Self::ShelfColumnsByType | Self::ShelfPairedTriangles => {
                Some([1, 0])
            }
            _ => None,
        }
    }
}

fn pivot(piece: &Piece) -> Point {
    piece.pivot_mm.unwrap_or(Point { x: 0.0, y: 0.0 })
}

fn expand(
    request: &NestRequest,
    strategy: SearchStrategy,
) -> (Vec<Instance<'_>>, Vec<SheetInstance>) {
    let mut pieces = Vec::new();
    for (kind, piece) in request.pieces.iter().enumerate() {
        let area = piece.regions.iter().map(region_area).sum();
        for index in 0..piece.quantity {
            pieces.push(Instance {
                instance_id: format!("{}#{}", piece.piece_id, index + 1),
                piece,
                kind,
                area,
                round: index,
            });
        }
    }
    pieces.sort_by(|a, b| {
        let metric = |item: &Instance| match strategy {
            SearchStrategy::Shelf
            | SearchStrategy::ShelfColumns
            | SearchStrategy::ShelfColumnsByType
            | SearchStrategy::ShelfPairedTriangles
            | SearchStrategy::PageSpread
            | SearchStrategy::Raster
            | SearchStrategy::Area => item.area,
            SearchStrategy::MaxSide | SearchStrategy::Perimeter => {
                let b = bounds(&item.piece.regions);
                let width = b[2] - b[0];
                let height = b[3] - b[1];
                if matches!(strategy, SearchStrategy::MaxSide) {
                    width.max(height)
                } else {
                    2.0 * (width + height)
                }
            }
        };
        metric(b)
            .total_cmp(&metric(a))
            .then(a.instance_id.cmp(&b.instance_id))
    });
    let mut sheets = Vec::new();
    for sheet in &request.sheets {
        for index in 0..sheet.quantity {
            sheets.push(SheetInstance {
                instance_id: format!("{}#{}", sheet.sheet_id, index + 1),
                occupied: sheet.obstacles.clone(),
                placed_bounds: None,
                refused: vec![false; request.pieces.len()],
                sheet: sheet.clone(),
            });
        }
    }
    sheets.truncate(request.options.max_pages as usize);
    (pieces, sheets)
}

fn vertices(
    regions: &[Region],
    holes: bool,
    limit: usize,
    check: &dyn Fn() -> Result<(), NestError>,
) -> Result<Vec<Point>, NestError> {
    let count: usize = regions
        .iter()
        .map(|r| {
            r.outer.len()
                + if holes {
                    r.holes.iter().map(Vec::len).sum::<usize>()
                } else {
                    0
                }
        })
        .sum();
    let stride = count.div_ceil(limit).max(1);
    let mut result = Vec::with_capacity(limit);
    let mut index = 0;
    for region in regions {
        check()?;
        for ring in std::iter::once(&region.outer).chain(region.holes.iter().filter(|_| holes)) {
            for point in ring {
                check()?;
                if index % stride == 0 && result.len() < limit {
                    result.push(*point);
                }
                index += 1;
            }
        }
    }
    Ok(result)
}

fn retain_axis(values: &mut Vec<f64>, minimum: f64, maximum: f64, limit: usize) {
    values.retain(|v| v.is_finite() && *v >= minimum - EPS && *v <= maximum + EPS);
    values.sort_by(f64::total_cmp);
    values.dedup_by(|a, b| (*a - *b).abs() < EPS);
    if values.len() > limit {
        let last = values.len() - 1;
        *values = (0..limit).map(|i| values[i * last / (limit - 1)]).collect();
    }
}

fn axis_candidates(
    sheet: &SheetInstance,
    candidate: &[Region],
    options: &NestOptions,
    boundary_candidates: bool,
    check: &dyn Fn() -> Result<(), NestError>,
) -> Result<(Vec<f64>, Vec<f64>), NestError> {
    let cb = bounds(candidate);
    let width = cb[2] - cb[0];
    let height = cb[3] - cb[1];
    let margin = options.edge_margin_mm;
    let spacing = options.spacing_mm;
    let mut xs = vec![margin, sheet.sheet.size_mm[0] - margin - width];
    let mut ys = vec![margin, sheet.sheet.size_mm[1] - margin - height];
    for region in &sheet.occupied {
        check()?;
        let b = bounds(std::slice::from_ref(region));
        xs.extend([b[2] + spacing, b[0] - spacing - width]);
        ys.extend([b[3] + spacing, b[1] - spacing - height]);
        if options.allow_parts_in_holes {
            for hole in &region.holes {
                check()?;
                let mut h = [
                    f64::INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::NEG_INFINITY,
                ];
                for point in hole {
                    check()?;
                    h[0] = h[0].min(point.x);
                    h[1] = h[1].min(point.y);
                    h[2] = h[2].max(point.x);
                    h[3] = h[3].max(point.y);
                }
                xs.extend([h[0] + spacing, h[2] - spacing - width]);
                ys.extend([h[1] + spacing, h[3] - spacing - height]);
            }
        }
    }
    if boundary_candidates {
        let moving = vertices(candidate, options.allow_parts_in_holes, 32, check)?;
        for p in vertices(&sheet.occupied, options.allow_parts_in_holes, 128, check)? {
            for q in &moving {
                check()?;
                let x = p.x - (q.x - cb[0]);
                let y = p.y - (q.y - cb[1]);
                xs.extend([x - spacing, x, x + spacing]);
                ys.extend([y - spacing, y, y + spacing]);
            }
        }
    }
    let limit = options.max_axis_candidates.max(2);
    retain_axis(
        &mut xs,
        margin,
        sheet.sheet.size_mm[0] - margin - width,
        limit,
    );
    retain_axis(
        &mut ys,
        margin,
        sheet.sheet.size_mm[1] - margin - height,
        limit,
    );
    Ok((xs, ys))
}

fn collides(
    candidate: &[Region],
    occupied: &[Region],
    options: &NestOptions,
    check: &dyn Fn() -> Result<(), NestError>,
) -> Result<bool, NestError> {
    for a in candidate {
        for b in occupied {
            check()?;
            let ab = bounds(std::slice::from_ref(a));
            let bb = bounds(std::slice::from_ref(b));
            let s = options.spacing_mm;
            if ab[2] + s <= bb[0] || bb[2] + s <= ab[0] || ab[3] + s <= bb[1] || bb[3] + s <= ab[1]
            {
                continue;
            }
            if regions_collide_with_checkpoint(a, b, s, options.allow_parts_in_holes, &mut || {
                check()
            })? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn combined_bounds(previous: Option<[f64; 4]>, candidate: &[Region]) -> [f64; 4] {
    let b = bounds(candidate);
    previous.map_or(b, |p| {
        [
            p[0].min(b[0]),
            p[1].min(b[1]),
            p[2].max(b[2]),
            p[3].max(b[3]),
        ]
    })
}

#[derive(Clone, Copy)]
struct GridHint {
    width: f64,
    cell_width: f64,
    cell_height: f64,
}

// A bounded shelf hint for repeated exact rectangles. It ranks candidates only;
// every admitted pose still passes the normal material collision verifier.
fn grid_hint(
    request: &NestRequest,
    sheet: &SheetInstance,
    check: &dyn Fn() -> Result<(), NestError>,
) -> Result<Option<GridHint>, NestError> {
    if request.pieces.len() != 1 || !sheet.sheet.obstacles.is_empty() {
        return Ok(None);
    }
    let piece = &request.pieces[0];
    if piece.quantity < 2 || piece.regions.len() != 1 || !piece.clearance.is_empty() {
        return Ok(None);
    }
    let region = &piece.regions[0];
    let b = bounds(&piece.regions);
    if !matches!(region.authority, GeometryAuthority::ExactPolygon)
        || !region.holes.is_empty()
        || region.outer.len() != 4
        || !region
            .outer
            .iter()
            .all(|p| (p.x == b[0] || p.x == b[2]) && (p.y == b[1] || p.y == b[3]))
    {
        return Ok(None);
    }
    let gap = request.options.spacing_mm;
    let margin = request.options.edge_margin_mm * 2.0;
    let mut best: Option<(f64, GridHint)> = None;
    for angle in &piece.allowed_rotations_deg {
        check()?;
        let oriented: Vec<_> = piece
            .regions
            .iter()
            .map(|r| {
                transform_region(
                    r,
                    pivot(piece),
                    RigidTransform {
                        rotation_deg: *angle,
                        translation_mm: Point { x: 0.0, y: 0.0 },
                    },
                )
            })
            .collect();
        let b = bounds(&oriented);
        let w = b[2] - b[0];
        let h = b[3] - b[1];
        for columns in 1..=piece.quantity.min(512) {
            check()?;
            let rows = piece.quantity.div_ceil(columns);
            let width = f64::from(columns) * w + f64::from(columns - 1) * gap;
            let height = f64::from(rows) * h + f64::from(rows - 1) * gap;
            if width + margin > sheet.sheet.size_mm[0] + EPS
                || height + margin > sheet.sheet.size_mm[1] + EPS
            {
                continue;
            }
            let area = (width + margin) * (height + margin);
            if best.as_ref().is_none_or(|b| area < b.0 - EPS) {
                best = Some((
                    area,
                    GridHint {
                        width,
                        cell_width: w,
                        cell_height: h,
                    },
                ));
            }
        }
    }
    Ok(best.map(|b| b.1))
}

fn compact_rank(
    sheet: &SheetInstance,
    candidate: &[Region],
    margin: f64,
    strategy: SearchStrategy,
    hint: Option<GridHint>,
) -> [f64; 4] {
    let b = combined_bounds(sheet.placed_bounds, candidate);
    let w = b[2] - b[0] + 2.0 * margin;
    let h = b[3] - b[1] + 2.0 * margin;
    if let Some(hint) = hint {
        let c = bounds(candidate);
        let outside = b[2] - b[0] > hint.width + EPS;
        let different = (c[2] - c[0] - hint.cell_width).abs() > EPS
            || (c[3] - c[1] - hint.cell_height).abs() > EPS;
        return [f64::from(u8::from(outside || different)), c[1], c[0], w * h];
    }
    match strategy {
        // A distinct bottom-left row heuristic avoids all refinement orders
        // converging to the same locally compact but poorly tiled arrangement.
        SearchStrategy::MaxSide => {
            let c = bounds(candidate);
            [c[1], c[0], w * h, -(c[3] - c[1])]
        }
        SearchStrategy::Perimeter => [w + h, w * h, h, w],
        _ => [w * h, h, w, b[0]],
    }
}
fn rank_less(a: &[f64; 4], b: &[f64; 4]) -> bool {
    // Ranking only: equivalent quarter-turn envelopes must not be selected
    // by trigonometric roundoff ahead of the declared geometric tie-break.
    // Never round the actual pose or change independent acceptance tolerances.
    a.iter()
        .zip(b)
        .find(|(a, b)| (*a - *b).abs() > EPS)
        .is_some_and(|(a, b)| a < b)
}

fn commit(sheet: &mut SheetInstance, candidate: Vec<Region>) {
    sheet.placed_bounds = Some(combined_bounds(sheet.placed_bounds, &candidate));
    sheet.occupied.extend(candidate);
}

pub(crate) struct SearchResult {
    pub placements: Vec<Placement>,
    pub unplaced: Vec<Unplaced>,
    pub candidates: u64,
    pub area: f64,
    pub timed_out: bool,
}

/// Fast first proposal for an obstacle-free sheet. Disjoint bounding boxes
/// give an inexpensive starting layout for the independent polygon verifier.
#[derive(Clone, Copy)]
struct ShelfPose {
    angle: f64,
    bounds: [f64; 4],
    partner: Option<RigidTransform>,
    repeat_step: Option<f64>,
}

struct Shelf<'a> {
    axes: [usize; 2],
    x: f64,
    y: f64,
    height: f64,
    previous_pair: Option<(&'a str, usize)>,
    rotations: HashMap<&'a str, Vec<ShelfPose>>,
}

type ShelfPlacement = (Placement, Option<RigidTransform>);

pub(crate) fn can_pair_triangle(piece: &Piece) -> bool {
    piece.quantity > 1
        && piece.clearance.is_empty()
        && matches!(&piece.regions[..], [r] if r.outer.len() == 3
            && r.holes.is_empty() && matches!(r.authority, GeometryAuthority::ExactPolygon))
}

impl<'a> Shelf<'a> {
    fn place(
        &mut self,
        instance: &Instance<'a>,
        pair: bool,
        sheet: &SheetInstance,
        options: &NestOptions,
        tested: &mut u64,
        check: &dyn Fn() -> Result<(), NestError>,
    ) -> Result<Option<ShelfPlacement>, NestError> {
        let key = instance.piece.piece_id.as_str();
        let [across, up] = self.axes;
        let orientations = self.rotations.entry(key).or_default();
        if orientations.is_empty() {
            for &angle in &instance.piece.allowed_rotations_deg {
                check()?;
                let regions: Vec<_> = instance
                    .piece
                    .footprint()
                    .map(|r| {
                        transform_region(
                            r,
                            pivot(instance.piece),
                            RigidTransform {
                                rotation_deg: angle,
                                translation_mm: Point { x: 0.0, y: 0.0 },
                            },
                        )
                    })
                    .collect();
                orientations.push(ShelfPose {
                    angle,
                    bounds: bounds(&regions),
                    partner: None,
                    repeat_step: None,
                });
                if pair {
                    let opposite = (angle + 180.0).rem_euclid(360.0);
                    if let Some(&rotation_deg) =
                        instance
                            .piece
                            .allowed_rotations_deg
                            .iter()
                            .find(|&&rotation| {
                                let delta = (rotation - opposite).rem_euclid(360.0);
                                delta.min(360.0 - delta) <= EPS
                            })
                    {
                        let triangle = &regions[0].outer;
                        let center = pivot(instance.piece);
                        for (&a, &b) in triangle.iter().zip(triangle.iter().cycle().skip(1)) {
                            if (a.x - b.x).abs() <= EPS || (a.y - b.y).abs() <= EPS {
                                continue;
                            }
                            let points = triangle.iter().map(|p| Point {
                                x: a.x + b.x - p.x,
                                y: a.y + b.y - p.y,
                            });
                            let mut paired = bounds(&regions);
                            for p in points {
                                paired[0] = paired[0].min(p.x);
                                paired[1] = paired[1].min(p.y);
                                paired[2] = paired[2].max(p.x);
                                paired[3] = paired[3].max(p.y);
                            }
                            let third = triangle.iter().find(|&&p| p != a && p != b).unwrap();
                            let repeat_step = [a, b]
                                .iter()
                                .filter_map(|p| {
                                    let delta = [(p.x - third.x).abs(), (p.y - third.y).abs()];
                                    (delta[up] <= EPS && delta[across] > EPS)
                                        .then_some(delta[across])
                                })
                                .min_by(f64::total_cmp);
                            orientations.push(ShelfPose {
                                angle,
                                bounds: paired,
                                repeat_step,
                                partner: Some(RigidTransform {
                                    rotation_deg,
                                    translation_mm: Point {
                                        x: a.x + b.x - 2.0 * center.x,
                                        y: a.y + b.y - 2.0 * center.y,
                                    },
                                }),
                            });
                        }
                    }
                }
            }
        }
        let left = options.edge_margin_mm;
        let right = sheet.sheet.size_mm[across] - left;
        let top = sheet.sheet.size_mm[up] - left;
        let gap = if options.prefer_common_lines {
            options.spacing_mm
        } else {
            options.spacing_mm + EPS * 4.0
        };
        let next_row = self.y + self.height + gap;
        for (row, (x, y, row_height)) in [(self.x, self.y, self.height), (left, next_row, 0.0)]
            .into_iter()
            .enumerate()
        {
            if row > 0 && self.height == 0.0 {
                break;
            }
            let mut best: Option<(usize, ShelfPose, f64, [f64; 4])> = None;
            for (index, &pose) in orientations
                .iter()
                .enumerate()
                .filter(|(_, pose)| pair == pose.partner.is_some())
            {
                let b = pose.bounds;
                check()?;
                if *tested >= options.max_candidates {
                    return Ok(None);
                }
                *tested += 1;
                let width = b[across + 2] - b[across];
                let height = b[up + 2] - b[up];
                // Only consecutive copies of the very same parallelogram may
                // advance by its side vector within this strip.
                let start = if row == 0 && self.previous_pair == Some((key, index)) {
                    x - (width - pose.repeat_step.unwrap_or(width))
                } else {
                    x
                };
                if start + width <= right + EPS && y + height <= top + EPS {
                    let rank = [
                        row_height.max(height),
                        pose.repeat_step.unwrap_or(width),
                        width,
                        pose.angle,
                    ];
                    if best.as_ref().is_none_or(|old| rank_less(&rank, &old.3)) {
                        best = Some((index, pose, start, rank));
                    }
                }
            }
            if let Some((index, pose, start, rank)) = best {
                let b = pose.bounds;
                (self.x, self.y, self.height) = (start + rank[2] + gap, y, rank[0]);
                self.previous_pair = pose.repeat_step.map(|_| (key, index));
                let mut position = [0.0; 2];
                position[across] = start;
                position[up] = y;
                let translation_mm = Point {
                    x: position[0] - b[0],
                    y: position[1] - b[1],
                };
                let partner = pose.partner.map(|mut transform| {
                    transform.translation_mm.x += translation_mm.x;
                    transform.translation_mm.y += translation_mm.y;
                    transform
                });
                return Ok(Some((
                    Placement {
                        instance_id: instance.instance_id.clone(),
                        piece_id: instance.piece.piece_id.clone(),
                        member_ids: instance.piece.member_ids.clone(),
                        sheet_instance_id: sheet.instance_id.clone(),
                        sheet_id: sheet.sheet.sheet_id.clone(),
                        transform: RigidTransform {
                            rotation_deg: pose.angle,
                            translation_mm,
                        },
                    },
                    partner,
                )));
            }
        }
        Ok(None)
    }
}

/// Search for a balanced quantity without exhausting the sheet on early types.
pub(crate) fn run_paired_fill(
    request: &NestRequest,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
    check_budget: &dyn Fn() -> Result<(), NestError>,
) -> Result<SearchResult, NestError> {
    let maximum = request.pieces[0].quantity;
    let mut low = 1;
    let mut high = maximum;
    let mut candidates = 0;
    let mut timed_out = false;
    let mut best = None;
    let mut alternatives = None;
    let mut visited = HashSet::new();
    let mut trial = request.clone();
    while candidates < request.options.max_candidates {
        match check_budget() {
            Ok(()) => {}
            Err(NestError::TimeBudget) => {
                timed_out = true;
                break;
            }
            Err(NestError::Cancelled) if !cancel.is_cancelled() => break,
            Err(error) => return Err(error),
        }
        let bisecting = low <= high;
        let quantity = if bisecting {
            low + (high - low) / 2
        } else {
            // Row boundaries can make fit nonmonotonic. Check neighboring
            // quantities once before accepting the best complete layout.
            let quantities = alternatives.get_or_insert_with(|| {
                let last_fit = low - 1;
                (low..=maximum.min(last_fit + 4)).rev()
            });
            let Some(quantity) = quantities.find(|q| !visited.contains(q)) else {
                break;
            };
            quantity
        };
        visited.insert(quantity);
        for piece in &mut trial.pieces {
            piece.quantity = quantity;
        }
        trial.options.max_candidates = request.options.max_candidates - candidates;
        let result = run_search(
            &trial,
            cancel,
            progress,
            SearchStrategy::ShelfPairedTriangles,
            check_budget,
            true,
        )?;
        candidates += result.candidates;
        timed_out |= result.timed_out;
        if result.unplaced.is_empty() {
            best = Some((quantity, result));
            if !bisecting {
                break;
            }
            low = quantity + 1;
        } else if bisecting {
            high = quantity - 1;
        }
        if timed_out {
            break;
        }
    }
    let (quantity, mut result) = best.unwrap_or((
        0,
        SearchResult {
            placements: Vec::new(),
            unplaced: Vec::new(),
            candidates: 0,
            area: 0.0,
            timed_out: false,
        },
    ));
    for piece in &request.pieces {
        for index in quantity..piece.quantity {
            cancel.check()?;
            result.unplaced.push(Unplaced {
                instance_id: format!("{}#{}", piece.piece_id, index + 1),
                piece_id: piece.piece_id.clone(),
                reason_code: "search-limit".into(),
                explanation: "The bounded search did not place this copy in a complete set.".into(),
            });
        }
    }
    result.candidates = candidates;
    result.timed_out = timed_out;
    Ok(result)
}

pub(crate) fn run_search(
    request: &NestRequest,
    cancel: &CancellationToken,
    progress: &dyn ProgressSink,
    strategy: SearchStrategy,
    check_budget: &dyn Fn() -> Result<(), NestError>,
    equal_sets: bool,
) -> Result<SearchResult, NestError> {
    let (mut pieces, mut sheets) = expand(request, strategy);
    if matches!(
        strategy,
        SearchStrategy::ShelfColumnsByType | SearchStrategy::ShelfPairedTriangles
    ) {
        pieces.sort_by(|a, b| {
            b.area
                .total_cmp(&a.area)
                .then(a.piece.piece_id.cmp(&b.piece.piece_id))
        });
    } else if equal_sets {
        pieces.sort_by_key(|instance| instance.round);
    }
    progress.event(ProgressEvent::Prepare {
        expanded_pieces: pieces.len(),
        sheet_instances: sheets.len(),
    });
    if sheets.is_empty() {
        return Err(NestError::InvalidInput("no usable sheet instances".into()));
    }
    let total = pieces.len();
    let mut placements = Vec::new();
    let mut unplaced = Vec::new();
    let mut tested = 0;
    let mut shelf = strategy.shelf_axes().map(|axes| Shelf {
        axes,
        x: request.options.edge_margin_mm,
        y: request.options.edge_margin_mm,
        height: 0.0,
        previous_pair: None,
        rotations: HashMap::new(),
    });
    let searched = (|| -> Result<(), NestError> {
        let mut instances = pieces.iter().cloned().peekable();
        while let Some(instance) = instances.next() {
            cancel.check()?;
            check_budget()?;
            if let Some(shelf) = &mut shelf {
                let pair = matches!(strategy, SearchStrategy::ShelfPairedTriangles)
                    && request.options.spacing_mm == 0.0
                    && can_pair_triangle(instance.piece)
                    && instances
                        .peek()
                        .is_some_and(|next| next.piece.piece_id == instance.piece.piece_id);
                let mut placed = shelf.place(
                    &instance,
                    pair,
                    &sheets[0],
                    &request.options,
                    &mut tested,
                    check_budget,
                )?;
                if placed.is_none() && pair {
                    placed = shelf.place(
                        &instance,
                        false,
                        &sheets[0],
                        &request.options,
                        &mut tested,
                        check_budget,
                    )?;
                }
                let Some((placement, partner)) = placed else {
                    break;
                };
                if let Some(transform) = partner {
                    let second = instances.next().expect("same-type partner was checked");
                    placements.push(Placement {
                        instance_id: second.instance_id,
                        transform,
                        ..placement.clone()
                    });
                }
                placements.push(placement);
                progress.event(ProgressEvent::Search {
                    placed: placements.len(),
                    total,
                    candidates_tested: tested,
                });
                continue;
            }
            // Produce a verified complete fallback before spending the whole time
            // budget improving page count. This matters for large, detailed pieces:
            // proving that a second piece does not fit an occupied page can be far
            // more expensive than placing it on the next finite sheet. Subsequent
            // portfolio strategies retain the compact, occupied-page-first order.
            if matches!(strategy, SearchStrategy::PageSpread) {
                sheets.sort_by_key(|sheet| !sheet.occupied.is_empty());
            }
            let mut selected = None;
            let prefer_contacts = request.options.prefer_common_lines
                && !matches!(strategy, SearchStrategy::PageSpread);
            'sheets: for sheet in &mut sheets {
                if sheet.refused[instance.kind] {
                    continue;
                }
                let hint = if matches!(strategy, SearchStrategy::Perimeter) && !prefer_contacts {
                    grid_hint(request, sheet, check_budget)?
                } else {
                    None
                };
                let mut best: Option<(f64, [f64; 4], Vec<Region>, Placement)> = None;
                for angle in &instance.piece.allowed_rotations_deg {
                    let oriented: Vec<_> = instance
                        .piece
                        .footprint()
                        .map(|r| {
                            transform_region(
                                r,
                                pivot(instance.piece),
                                RigidTransform {
                                    rotation_deg: *angle,
                                    translation_mm: Point { x: 0.0, y: 0.0 },
                                },
                            )
                        })
                        .collect();
                    let ob = bounds(&oriented);
                    let (xs, ys) = axis_candidates(
                        sheet,
                        &oriented,
                        &request.options,
                        !matches!(strategy, SearchStrategy::Area) || prefer_contacts,
                        check_budget,
                    )?;
                    let mut seen = HashSet::new();
                    let mut feasible = 0usize;
                    'positions: for y in &ys {
                        for x in &xs {
                            cancel.check()?;
                            check_budget()?;
                            tested += 1;
                            if tested > request.options.max_candidates {
                                tested -= 1;
                                return Ok(());
                            }
                            let dx = *x - ob[0];
                            let dy = *y - ob[1];
                            if !seen.insert((dx.to_bits(), dy.to_bits())) {
                                continue;
                            }
                            let transform = RigidTransform {
                                rotation_deg: *angle,
                                translation_mm: Point { x: dx, y: dy },
                            };
                            // Material first, then clearance: both keep others away.
                            let candidate: Vec<_> = instance
                                .piece
                                .footprint()
                                .map(|r| transform_region(r, pivot(instance.piece), transform))
                                .collect();
                            // The early compact proposal deliberately uses disjoint boxes.
                            // Full polygon interlocking remains in later refinements.
                            if matches!(strategy, SearchStrategy::Area) && !prefer_contacts {
                                let a = bounds(&candidate);
                                let spacing = request.options.spacing_mm;
                                let mut overlaps = false;
                                for occupied in &sheet.occupied {
                                    check_budget()?;
                                    let b = bounds(std::slice::from_ref(occupied));
                                    if a[2] + spacing > b[0]
                                        && b[2] + spacing > a[0]
                                        && a[3] + spacing > b[1]
                                        && b[3] + spacing > a[1]
                                    {
                                        overlaps = true;
                                        break;
                                    }
                                }
                                if overlaps {
                                    continue;
                                }
                            }
                            if !collides(
                                &candidate,
                                &sheet.occupied,
                                &request.options,
                                check_budget,
                            )? {
                                let placement = Placement {
                                    instance_id: instance.instance_id.clone(),
                                    piece_id: instance.piece.piece_id.clone(),
                                    member_ids: instance.piece.member_ids.clone(),
                                    sheet_instance_id: sheet.instance_id.clone(),
                                    sheet_id: sheet.sheet.sheet_id.clone(),
                                    transform,
                                };
                                if matches!(strategy, SearchStrategy::PageSpread)
                                    || (matches!(strategy, SearchStrategy::Area)
                                        && !prefer_contacts)
                                {
                                    commit(sheet, candidate);
                                    selected = Some(placement);
                                    break 'sheets;
                                }
                                let score = if prefer_contacts {
                                    // Only material can share a cut.
                                    crate::contacts::gain(
                                        &candidate[..instance.piece.regions.len()],
                                        &sheet.occupied,
                                        check_budget,
                                    )?
                                } else {
                                    0.0
                                };
                                let rank = compact_rank(
                                    sheet,
                                    &candidate,
                                    request.options.edge_margin_mm,
                                    strategy,
                                    hint,
                                );
                                if best.as_ref().is_none_or(|prior| {
                                    score > prior.0 + EPS
                                        || ((score - prior.0).abs() <= EPS
                                            && rank_less(&rank, &prior.1))
                                }) {
                                    best = Some((score, rank, candidate, placement));
                                }
                                // Bounded independently for every admitted orientation.
                                // Keep the first verified portfolio fallback on timeout.
                                feasible += 1;
                                if feasible >= 32 {
                                    break 'positions;
                                }
                            }
                        }
                    }
                }
                if let Some((_, _, candidate, placement)) = best {
                    commit(sheet, candidate);
                    selected = Some(placement);
                    break 'sheets;
                }
                sheet.refused[instance.kind] = true;
            }
            if let Some(p) = selected {
                placements.push(p);
            } else {
                unplaced.push(Unplaced{instance_id:instance.instance_id,piece_id:instance.piece.piece_id.clone(),
            reason_code:"no-feasible-placement".into(),explanation:"No verified placement was found within the finite sheets and allowed rotations.".into()});
            }
            progress.event(ProgressEvent::Search {
                placed: placements.len(),
                total,
                candidates_tested: tested,
            });
        }
        Ok(())
    })();
    let mut timed_out = false;
    match searched {
        Ok(()) => {}
        Err(NestError::TimeBudget) if equal_sets => {
            timed_out = true;
        }
        Err(NestError::Cancelled) if equal_sets && !cancel.is_cancelled() => {}
        Err(error) => return Err(error),
    }
    cancel.check()?;
    let seen: HashSet<_> = placements
        .iter()
        .map(|p| p.instance_id.as_str())
        .chain(unplaced.iter().map(|p| p.instance_id.as_str()))
        .collect();
    let remaining = pieces
        .iter()
        .filter(|p| !seen.contains(p.instance_id.as_str()))
        .map(|p| Unplaced {
            instance_id: p.instance_id.clone(),
            piece_id: p.piece.piece_id.clone(),
            reason_code: "search-limit".into(),
            explanation: "The bounded search ended before this instance was placed.".into(),
        })
        .collect::<Vec<_>>();
    unplaced.extend(remaining);
    if !unplaced.is_empty() && request.options.incomplete_policy == IncompletePolicy::RejectPartial
    {
        for p in placements.drain(..) {
            unplaced.push(Unplaced{instance_id:p.instance_id,piece_id:p.piece_id,
            reason_code:"partial-rejected".into(),explanation:"No transforms are returned because the request requires an all-or-nothing layout.".into()});
        }
    }
    let area = placements
        .iter()
        .filter_map(|p| request.pieces.iter().find(|x| x.piece_id == p.piece_id))
        .map(|p| p.regions.iter().map(region_area).sum::<f64>())
        .sum();
    Ok(SearchResult {
        placements,
        unplaced,
        candidates: tested,
        area,
        timed_out,
    })
}

#[cfg(test)]
mod candidate_tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn axis_limit_keeps_far_edge_opportunities() {
        let mut values = (0..1000).map(f64::from).collect();
        retain_axis(&mut values, 0.0, 999.0, 8);
        assert_eq!(values.len(), 8);
        assert_eq!(values[0], 0.0);
        assert_eq!(values[7], 999.0);
        assert!(values.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn candidate_enumeration_is_interruptible_before_cartesian_search() {
        let request: NestRequest = serde_json::from_str(include_str!(
            "../../../fixtures/quality-232/holes-true.json"
        ))
        .unwrap();
        let (_, mut sheets) = expand(&request, SearchStrategy::Area);
        sheets[0].occupied = request.pieces[0].regions.clone();
        let calls = Cell::new(0);
        let check = || {
            calls.set(calls.get() + 1);
            if calls.get() > 4 {
                Err(NestError::Cancelled)
            } else {
                Ok(())
            }
        };
        assert!(matches!(
            axis_candidates(
                &sheets[0],
                &request.pieces[1].regions,
                &request.options,
                true,
                &check
            ),
            Err(NestError::Cancelled)
        ));
    }

    #[test]
    fn collision_predicates_are_interruptible_inside_boundary_scan() {
        let request: NestRequest =
            serde_json::from_str(include_str!("../../../fixtures/quality-232/tiles10.json"))
                .unwrap();
        let region = &request.pieces[0].regions;
        let calls = Cell::new(0);
        let check = || {
            calls.set(calls.get() + 1);
            if calls.get() > 1 {
                Err(NestError::Cancelled)
            } else {
                Ok(())
            }
        };
        assert!(matches!(
            collides(region, region, &request.options, &check),
            Err(NestError::Cancelled)
        ));
    }
}
