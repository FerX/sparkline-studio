//! Divide page-local vector geometry into full-scale sheets. Only the diagram
//! uses sampled points. Publication belongs to the workspace transaction.
use crate::document::{
    ArtworkNestingRole, ArtworkProcessingPolicy, ContentSource, Document, Geometry, LayerMode,
    Object,
};
use kurbo::{BezPath, Line, ParamCurve, ParamCurveExtrema, PathEl, PathSeg, Point, Rect};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_CELLS: usize = 64;
const MAX_PIECES: usize = 20_000;
const MAX_SEGMENTS: usize = 50_000;
const MAX_EDGES: usize = 80_000;
const EPS: f64 = 1e-8;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Spec {
    pub size: [f64; 2],
    pub margin: f64,
}

pub(crate) struct Review {
    pub document: Document,
    pub spec: Spec,
    pub grid: [usize; 2],
    pub sheets: Vec<Sheet>,
    pub divided: usize,
}

pub(crate) struct Sheet {
    pub cell: usize,
    pub edges: Vec<[Point; 2]>,
}

#[derive(Debug)]
pub(crate) enum Issue {
    Format,
    Limit,
    Empty,
    Single,
    Linked,
    Whole {
        name: String,
        grid: [usize; 2],
        bounds: Rect,
    },
    Invalid(String),
    Cancelled,
}

fn check(cancel: &AtomicBool) -> Result<(), Issue> {
    if cancel.load(Ordering::Acquire) {
        Err(Issue::Cancelled)
    } else {
        Ok(())
    }
}

struct Grid {
    start: Point,
    step: [f64; 2],
    count: [usize; 2],
    seams: Vec<Line>,
}

impl Grid {
    fn new(bounds: Rect, spec: Spec) -> Result<Self, Issue> {
        let step = spec.size.map(|side| side - 2. * spec.margin);
        if !bounds.is_finite()
            || !spec.margin.is_finite()
            || spec.margin < 0.
            || spec
                .size
                .iter()
                .any(|side| !side.is_finite() || *side > crate::document::MAX_PAGE_DIMENSION_MM)
            || step.iter().any(|d| *d < 0.001)
        {
            return Err(Issue::Format);
        }
        let count = [
            (bounds.width() / step[0]).ceil() as usize,
            (bounds.height() / step[1]).ceil() as usize,
        ];
        if !(1..=MAX_CELLS).contains(&count[0].saturating_mul(count[1])) {
            return Err(Issue::Limit);
        }
        let mut seams = Vec::new();
        for col in 1..count[0] {
            let x = bounds.x0 + step[0] * col as f64;
            seams.push(Line::new((x, bounds.y0 - 1.), (x, bounds.y1 + 1.)));
        }
        for row in 1..count[1] {
            let y = bounds.y0 + step[1] * row as f64;
            seams.push(Line::new((bounds.x0 - 1., y), (bounds.x1 + 1., y)));
        }
        Ok(Self {
            start: bounds.origin(),
            step,
            count,
            seams,
        })
    }

    fn cell_at(&self, p: Point) -> usize {
        let col = (((p.x - self.start.x) / self.step[0]).floor() as usize).min(self.count[0] - 1);
        let row = (((p.y - self.start.y) / self.step[1]).floor() as usize).min(self.count[1] - 1);
        row * self.count[0] + col
    }

    fn area(&self, cell: usize) -> Rect {
        let x = self.start.x + self.step[0] * (cell % self.count[0]) as f64;
        let y = self.start.y + self.step[1] * (cell / self.count[0]) as f64;
        Rect::new(x, y, x + self.step[0], y + self.step[1])
    }

    fn whole(&self, bounds: Rect) -> Option<usize> {
        let cell = self.cell_at(bounds.center());
        self.area(cell).contains_rect(bounds).then_some(cell)
    }

    fn split(
        &self,
        path: &BezPath,
        cancel: &AtomicBool,
        remaining: &mut usize,
    ) -> Result<BTreeMap<usize, BezPath>, Issue> {
        let mut output = BTreeMap::<usize, BezPath>::new();
        let mut cuts = Vec::new();
        for sub in path.subpaths() {
            let mut pieces = Vec::new();
            for seg in kurbo::segments(sub.iter().copied()) {
                check(cancel)?;
                cuts.clear();
                cuts.extend([0., 1.]);
                for seam in &self.seams {
                    for hit in seg.intersect_line(*seam) {
                        if hit.segment_t > 0. && hit.segment_t < 1. {
                            cuts.push(hit.segment_t);
                        }
                    }
                }
                cuts.sort_by(f64::total_cmp);
                // One crossing at a corner can appear in both axis lists.
                cuts.dedup_by(|a, b| (*a - *b).abs() <= 1e-13);
                *cuts.last_mut().unwrap() = 1.;
                for pair in cuts.windows(2) {
                    *remaining = remaining.checked_sub(1).ok_or(Issue::Limit)?;
                    let part = seg.subsegment(pair[0]..pair[1]);
                    let cell = self.cell_at(part.eval(0.5));
                    let b = part.bounding_box();
                    if !b.is_finite() || !self.area(cell).inflate(EPS, EPS).contains_rect(b) {
                        return Err(Issue::Invalid("Unresolved path intersection".into()));
                    }
                    pieces.push((cell, part));
                }
            }
            let Some(&(first, _)) = pieces.first() else {
                return Err(Issue::Invalid("Empty subpath".into()));
            };
            // Preserve a whole subpath (including its original close operation).
            let Some(change) = pieces.iter().position(|(cell, _)| *cell != first) else {
                output.entry(first).or_default().extend(sub.iter().copied());
                continue;
            };
            if matches!(sub.last(), Some(PathEl::ClosePath)) {
                // Start on a seam so the original first corner remains joined.
                pieces.rotate_left(change);
            }
            let mut previous = None;
            for (cell, seg) in pieces {
                let piece = output.entry(cell).or_default();
                if previous != Some(cell) {
                    piece.move_to(seg.start());
                }
                piece.push(seg.as_path_el());
                previous = Some(cell);
            }
        }
        if output.is_empty() {
            return Err(Issue::Empty);
        }
        Ok(output)
    }
}

fn may_split(doc: &Document, o: &Object) -> bool {
    matches!(o.content_source, None | Some(ContentSource::Drawing(_)))
        && matches!(
            o.processing_policy,
            ArtworkProcessingPolicy::Any | ArtworkProcessingPolicy::LineOnly
        )
        && !matches!(o.geometry, Geometry::Image { .. })
        && o.manual_bridge_anchors.is_empty()
        && o.drafting.is_empty()
        && doc.layer(o.layer_id).is_some_and(|layer| {
            let stages = layer.program.stages();
            !stages.is_empty()
                && stages
                    .iter()
                    .all(|s| s.recipe.mode == LayerMode::Line && s.recipe.cut.is_default())
        })
}

fn check_ownership(doc: &Document, ids: &HashSet<u64>) -> Result<(), Issue> {
    let page = doc.active_page;
    if doc
        .active_page_record()
        .map_err(Issue::Invalid)?
        .polyhedron
        .is_some()
        || doc
            .groups
            .iter()
            .any(|g| g.location.is_page(page) && g.source.is_some())
        || doc.linked_artwork.iter().any(|link| {
            ids.contains(&link.output_id)
                || ids.contains(&link.source_id)
                || link.additional_source_ids.iter().any(|id| ids.contains(id))
        })
        || doc.box_families.iter().any(|family| {
            family
                .members
                .iter()
                .any(|member| ids.contains(&member.object_id))
        })
        || doc
            .box_copies
            .iter()
            .any(|copy| ids.contains(&copy.member.object_id))
        || doc.variable_templates.iter().any(|t| {
            t.template_page_id == page
                || t.generated_page_ids.contains(&page)
                || t.source_object_ids
                    .iter()
                    .chain(&t.generated_object_ids)
                    .any(|id| ids.contains(id))
        })
    {
        return Err(Issue::Linked);
    }
    Ok(())
}

fn diagram(o: &Object, sheet: &mut Sheet, budget: &mut usize) -> Result<(), Issue> {
    for seg in o.path().segments() {
        let n = if matches!(seg, PathSeg::Line(_)) {
            1
        } else {
            12
        };
        *budget = budget.checked_sub(n).ok_or(Issue::Limit)?;
        let mut last = seg.start();
        for i in 1..=n {
            let end = seg.eval(i as f64 / n as f64);
            sheet.edges.push([last, end]);
            last = end;
        }
    }
    Ok(())
}

pub(crate) fn build(mut doc: Document, spec: Spec, cancel: &AtomicBool) -> Result<Review, Issue> {
    check(cancel)?;
    let source = doc.active_page_record().map_err(Issue::Invalid)?.clone();
    let mut bounds = Rect::new(0., 0., source.size[0], source.size[1]);
    let objects = doc
        .objects
        .iter()
        .filter(|o| o.location.is_page(source.id))
        .collect::<Vec<_>>();
    if objects.is_empty() {
        return Err(Issue::Empty);
    }
    if objects.len() > MAX_PIECES {
        return Err(Issue::Limit);
    }
    check_ownership(&doc, &objects.iter().map(|o| o.id).collect())?;
    let mut input = MAX_SEGMENTS;
    for o in &objects {
        check(cancel)?;
        if o.nesting_role != ArtworkNestingRole::Material || doc.construction_guide(o).is_some() {
            return Err(Issue::Linked);
        }
        let cost = match &o.geometry {
            Geometry::Path { ops } => ops.len(),
            _ => 1,
        };
        input = input.checked_sub(cost).ok_or(Issue::Limit)?;
        bounds = bounds.union(o.bounds());
    }
    let grid = Grid::new(bounds, spec)?;
    let mut tiles = BTreeMap::<usize, Vec<Object>>::new();
    let mut divided = 0;
    let mut remaining = MAX_SEGMENTS;
    let mut copies = MAX_PIECES;
    for obj in objects {
        check(cancel)?;
        if let Some(cell) = grid.whole(obj.bounds()) {
            copies = copies.checked_sub(1).ok_or(Issue::Limit)?;
            tiles.entry(cell).or_default().push(obj.clone());
            continue;
        }
        if !may_split(&doc, obj) {
            return Err(Issue::Whole {
                name: obj.name.clone(),
                grid: grid.count,
                bounds: obj.bounds() - grid.start.to_vec2(),
            });
        }
        let parts = grid.split(&obj.path(), cancel, &mut remaining)?;
        copies = copies.checked_sub(parts.len()).ok_or(Issue::Limit)?;
        divided += 1;
        for (cell, path) in parts {
            let mut fragment = obj.clone();
            fragment.content_source = None;
            fragment.snap_centers = None;
            crate::commands::replace_path(&mut fragment, path).map_err(Issue::Invalid)?;
            tiles.entry(cell).or_default().push(fragment);
        }
    }
    if tiles.len() < 2 {
        return Err(Issue::Single);
    }
    let mut origin = crate::workspace_canvas::suggest_page_origin(&doc, source.job_id);
    let groups = doc
        .groups
        .iter()
        .filter(|g| g.location.is_page(source.id))
        .cloned()
        .collect::<Vec<_>>();
    let mut sheets = Vec::new();
    let mut edges = MAX_EDGES;
    let prefix = source.name.chars().take(105).collect::<String>();
    for (cell, art) in tiles {
        check(cancel)?;
        let name = format!(
            "{} · {}–{}",
            prefix,
            cell / grid.count[0] + 1,
            cell % grid.count[0] + 1
        );
        let id = doc
            .add_page(source.job_id, &name, spec.size, origin)
            .map_err(Issue::Invalid)?;
        origin[0] += spec.size[0] + crate::workspace_canvas::PAGE_GAP_MM;
        let area = grid.area(cell);
        let delta = [spec.margin - area.x0, spec.margin - area.y0];
        let mut mapping = HashMap::new();
        let mut sheet = Sheet {
            cell,
            edges: Vec::new(),
        };
        for mut o in art {
            check(cancel)?;
            o.placement = o.placement.translate_world(delta).map_err(Issue::Invalid)?;
            let target = Rect::new(
                spec.margin,
                spec.margin,
                spec.size[0] - spec.margin,
                spec.size[1] - spec.margin,
            );
            if !target.inflate(EPS, EPS).contains_rect(o.bounds()) {
                return Err(Issue::Invalid("Artwork exceeds sheet margin".into()));
            }
            mapping.insert(o.id, doc.next_id);
            o.id = doc.next_id;
            doc.next_id = doc.next_id.checked_add(1).ok_or(Issue::Limit)?;
            o.location = id.into();
            diagram(&o, &mut sheet, &mut edges)?;
            doc.objects.push(o);
        }
        let mut local = groups.clone();
        for g in &mut local {
            g.member_ids.retain(|i| mapping.contains_key(i));
        }
        local.retain(|g| !g.member_ids.is_empty());
        if !local.is_empty() {
            doc.copy_groups(&local, &mapping, Some(id.into()))
                .map_err(Issue::Invalid)?;
        }
        if sheets.is_empty() {
            doc.set_active_page(id).map_err(Issue::Invalid)?;
        }
        sheets.push(sheet);
    }
    check(cancel)?;
    doc.validate().map_err(Issue::Invalid)?;
    check(cancel)?;
    Ok(Review {
        document: doc,
        spec,
        grid: grid.count,
        sheets,
        divided,
    })
}
