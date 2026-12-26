//! Deterministic scan-line Fill proposals for immutable vector paths.

pub mod pattern;

use kurbo::{BezPath, PathEl, Point};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_SEGMENTS: usize = 1_000_000;
const MAX_TOPOLOGY_COMPARISONS: usize = 5_000_000;
const MAX_ROWS: usize = 1_000_000;
const OUTPUT_GRID_MM: f64 = 0.001;
const CLOSE_ROUNDOFF_ULPS: f64 = 64.0;
const CLOSE_ROUNDOFF_TOLERANCE_FRACTION: f64 = 1.0e-6;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FillRule {
    #[default]
    EvenOdd,
    NonZero,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FillMethod {
    #[default]
    Scan,
    Offset,
    Pattern,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FillOrder {
    #[default]
    Automatic,
    Together,
    Individual,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct FillSettings {
    pub spacing_mm: f64,
    pub angle_degrees: f64,
    pub bidirectional: bool,
    pub cross_hatch: bool,
    pub overscan_mm: f64,
    pub rule: FillRule,
    #[serde(default, skip_serializing_if = "is_scan_method")]
    pub method: FillMethod,
    #[serde(skip_serializing_if = "pattern::Tile::is_default")]
    pub pattern: pattern::Tile,
    #[serde(skip_serializing_if = "is_automatic_order")]
    pub order: FillOrder,
}

fn is_scan_method(method: &FillMethod) -> bool {
    *method == FillMethod::Scan
}

fn is_automatic_order(order: &FillOrder) -> bool {
    *order == FillOrder::Automatic
}

impl Default for FillSettings {
    fn default() -> Self {
        Self {
            spacing_mm: 0.1,
            angle_degrees: 0.0,
            bidirectional: true,
            cross_hatch: false,
            overscan_mm: 0.0,
            rule: FillRule::EvenOdd,
            method: FillMethod::Scan,
            pattern: Default::default(),
            order: FillOrder::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FillField {
    Spacing,
    TileSize,
    TileGap,
    TileSource,
    Angle,
    Overscan,
    CrossHatch,
}

impl FillSettings {
    pub fn validate(&self) -> Result<(), FillError> {
        self.validate_fields()
            .map_err(|(_, detail)| FillError::InvalidSettings(detail.into()))
    }

    pub(crate) fn validate_fields(&self) -> Result<(), (FillField, &'static str)> {
        if !self.spacing_mm.is_finite()
            || self.spacing_mm < OUTPUT_GRID_MM
            || self.spacing_mm > 10_000.0
        {
            return Err((
                FillField::Spacing,
                "Fill spacing must be finite and between 0.001 and 10,000 mm",
            ));
        }
        if !self.angle_degrees.is_finite() {
            return Err((FillField::Angle, "Fill angle must be finite"));
        }
        if !self.overscan_mm.is_finite() || self.overscan_mm < 0.0 || self.overscan_mm > 10_000.0 {
            return Err((
                FillField::Overscan,
                "Fill overscan must be finite and between 0 and 10,000 mm",
            ));
        }
        self.pattern.validate()?;
        if self.method != FillMethod::Scan && self.cross_hatch {
            return Err((
                FillField::CrossHatch,
                "Cross hatch is available only for Scan Fill",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FillSpan {
    pub start: Point,
    pub end: Point,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FillRow {
    pub lead_in: Point,
    pub spans: Vec<FillSpan>,
    pub lead_out: Point,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FillSweep {
    pub angle_degrees: f64,
    pub rows: Vec<FillRow>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FillProposal {
    pub regions: Vec<FillRegion>,
    pub maximum_error_mm: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FillRegion {
    /// Source path owning the top-level material region. `None` means shared rows.
    pub source_path: Option<usize>,
    pub sweeps: Vec<FillSweep>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FillError {
    Cancelled,
    InvalidSettings(String),
    OpenPath {
        path: usize,
        subpath: usize,
    },
    InvalidGeometry(String),
    /// Two contours cross, touch or overlap where that is not admitted. `left`
    /// and `right` are contour numbers across the whole request; the path fields
    /// are indices into the caller's source paths, so the caller can name them.
    TopologyContact {
        left: usize,
        right: usize,
        left_path: usize,
        right_path: usize,
    },
    UnmatchedCrossings {
        row: i64,
    },
    WorkLimit(String),
    Empty,
}

impl fmt::Display for FillError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Fill cancelled"),
            Self::InvalidSettings(message) | Self::InvalidGeometry(message) => f.write_str(message),
            Self::OpenPath { path, subpath } => write!(
                f,
                "Fill requires closed contours (path {}, subpath {})",
                path + 1,
                subpath + 1
            ),
            Self::TopologyContact { left, right, .. } => write!(
                f,
                "Fill contours {} and {} cross, touch, or overlap",
                left + 1,
                right + 1
            ),
            Self::UnmatchedCrossings { row } => {
                write!(f, "Fill row {row} has unmatched boundary crossings")
            }
            Self::WorkLimit(message) => f.write_str(message),
            Self::Empty => f.write_str("Fill produced no powered rows"),
        }
    }
}

impl std::error::Error for FillError {}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct ConcentricRegion {
    pub owner: usize,
    pub sources: Vec<BezPath>,
    pub material: BezPath,
}

/// Validate closed Fill artwork with the strict topology policy: no two contours
/// may cross, touch or overlap, including contours of the same source path and a
/// contour with itself. Orient a private copy for the NonZero offset service.
/// Nesting is defined by the whole layer, independent of object boundaries.
///
/// Contour Fill uses this narrow adapter before offsetting so crossings, touches
/// and overlaps cannot be silently converted into a Boolean union. Scan Fill
/// admits contacts inside one source path; see [`generate`].
pub(crate) fn concentric_material(
    paths: &[BezPath],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<Vec<ConcentricRegion>, FillError> {
    if !tolerance_mm.is_finite() || !(0.000_001..=0.1).contains(&tolerance_mm) {
        return Err(FillError::InvalidSettings(
            "Fill curve tolerance must be finite and between 0.000001 and 0.1 mm".into(),
        ));
    }
    checkpoint(cancel)?;
    let contours = flatten_closed_contours(paths, tolerance_mm, cancel)?;
    let segments = build_segments(&contours, tolerance_mm)?;
    validate_topology(&segments, tolerance_mm, SamePathContacts::Refused, cancel)?;
    use kurbo::Shape;
    let layout = contour_regions(&contours, &mut ContourSets::new(contours.len()), cancel)?;
    let mut regions: Vec<_> = layout
        .owners
        .into_iter()
        .map(|owner| ConcentricRegion {
            owner,
            ..Default::default()
        })
        .collect();
    let mut previous_source = vec![None; regions.len()];
    let mut originals = paths.iter().flat_map(|p| {
        p.elements()
            .split_inclusive(|el| matches!(el, PathEl::ClosePath))
    });
    for (index, contour) in contours.iter().enumerate() {
        checkpoint(cancel)?;
        let group = layout.group[index];
        let region = &mut regions[group];
        let source = originals.next().ok_or(FillError::Empty)?;
        let path = BezPath::from_vec(source.to_vec());
        if (path.area() < 0.) == layout.holes[index] {
            region.material.extend(source.iter().copied());
        } else {
            region
                .material
                .extend(path.reverse_subpaths().elements().iter().copied());
        }
        // Keep the exact, unoriented source level, including compound paths.
        if previous_source[group] == Some(contour.path) {
            region
                .sources
                .last_mut()
                .ok_or(FillError::Empty)?
                .extend(source.iter().copied());
        } else {
            region.sources.push(path);
            previous_source[group] = Some(contour.path);
        }
    }
    if originals.next().is_some() {
        return Err(FillError::InvalidGeometry(
            "Inconsistent closed path count".into(),
        ));
    }
    Ok(regions)
}

/// Validate a display region with the same contact rules as preparation, without
/// generating rows, insets, or a second machine plan.
pub(crate) fn display_rule(
    paths: &[BezPath],
    settings: &FillSettings,
    cancel: &AtomicBool,
) -> Result<FillRule, FillError> {
    settings.validate()?;
    let (contacts, rule) = match settings.method {
        FillMethod::Offset | FillMethod::Pattern => (SamePathContacts::Refused, FillRule::EvenOdd),
        FillMethod::Scan => (SamePathContacts::Admitted(None), settings.rule),
    };
    let contours = flatten_closed_contours(paths, 0.01, cancel)?;
    let segments = build_segments(&contours, 0.01)?;
    validate_topology(&segments, 0.01, contacts, cancel)?;
    Ok(rule)
}

#[derive(Clone, Copy)]
struct Segment {
    path: usize,
    contour: usize,
    edge: usize,
    edge_count: usize,
    a: Point,
    b: Point,
}

struct Contour {
    path: usize,
    points: Vec<Point>,
}

#[derive(Clone, Copy)]
struct Event {
    u: f64,
    winding: i32,
}

/// Generates scan Fill rows for closed source paths under `settings.rule`.
/// Geometry-only callers get joint rows for Automatic. The preparation worker
/// compares the two explicit orders with the stage feed and machine placement.
///
/// Contours of one source path may touch, cross and overlap, and a contour may
/// intersect itself: the fill rule defines the region and the source is not
/// rewritten. Contours of different source paths may only be nested or apart;
/// any contact between them fails with the two path indices, because scanning
/// independent artwork together would silently hollow their common part.
pub fn generate(
    paths: &[BezPath],
    settings: &FillSettings,
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<FillProposal, FillError> {
    settings.validate()?;
    if !tolerance_mm.is_finite() || !(0.000_001..=0.1).contains(&tolerance_mm) {
        return Err(FillError::InvalidSettings(
            "Fill curve tolerance must be finite and between 0.000001 and 0.1 mm".into(),
        ));
    }
    checkpoint(cancel)?;
    if settings.method == FillMethod::Pattern {
        return pattern::generate(paths, settings, tolerance_mm, cancel);
    }
    let contours = flatten_closed_contours(paths, tolerance_mm, cancel)?;
    let segments = build_segments(&contours, tolerance_mm)?;
    let mut sets = ContourSets::new(contours.len());
    let same_path = match settings.order {
        // Rows of the whole layer never need to know which contours touch.
        FillOrder::Automatic | FillOrder::Together => SamePathContacts::Admitted(None),
        FillOrder::Individual => SamePathContacts::Admitted(Some(&mut sets)),
    };
    validate_topology(&segments, tolerance_mm, same_path, cancel)?;
    if settings.method != FillMethod::Scan {
        return Err(FillError::InvalidSettings(
            "Scan Fill generation requires the Scan method".into(),
        ));
    }
    let first_angle = settings.angle_degrees.rem_euclid(180.0);
    let angles: Vec<f64> = if settings.cross_hatch {
        vec![first_angle, (first_angle + 90.0).rem_euclid(180.0)]
    } else {
        vec![first_angle]
    };
    let groups = segment_groups(&contours, &segments, settings.order, sets, cancel)?;
    let mut regions = Vec::with_capacity(groups.len());
    for (source_path, group) in groups {
        let mut sweeps = Vec::with_capacity(angles.len());
        for &angle in &angles {
            sweeps.push(generate_sweep(
                &group,
                settings,
                angle,
                tolerance_mm,
                cancel,
            )?);
        }
        if sweeps.iter().any(|sweep| !sweep.rows.is_empty()) {
            regions.push(FillRegion {
                source_path,
                sweeps,
            });
        }
    }
    if regions.is_empty() {
        return Err(FillError::Empty);
    }
    Ok(FillProposal {
        regions,
        maximum_error_mm: tolerance_mm,
    })
}

type SegmentGroup = (Option<usize>, Vec<Segment>);

/// Disjoint sets of contours that must be scanned together.
struct ContourSets {
    parent: Vec<usize>,
}

impl ContourSets {
    fn new(count: usize) -> Self {
        Self {
            parent: (0..count).collect(),
        }
    }

    fn find(&mut self, mut contour: usize) -> usize {
        while self.parent[contour] != contour {
            self.parent[contour] = self.parent[self.parent[contour]];
            contour = self.parent[contour];
        }
        contour
    }

    fn union(&mut self, left: usize, right: usize) {
        let (left, right) = (self.find(left), self.find(right));
        if left != right {
            self.parent[left.max(right)] = left.min(right);
        }
    }
}

/// Splits the segments into independently scanned material regions.
///
/// Two contours belong to one region when they touch (`sets`, same source path
/// only) or when one lies inside the other. Any two regions are then apart, so
/// scanning each alone gives the same rows as scanning everything together.
fn segment_groups(
    contours: &[Contour],
    segments: &[Segment],
    order: FillOrder,
    mut sets: ContourSets,
    cancel: &AtomicBool,
) -> Result<Vec<SegmentGroup>, FillError> {
    if order != FillOrder::Individual {
        return Ok(vec![(None, segments.to_vec())]);
    }
    let regions = contour_regions(contours, &mut sets, cancel)?;
    let mut groups: Vec<SegmentGroup> = regions
        .owners
        .iter()
        .map(|&owner| (Some(owner), Vec::new()))
        .collect();
    for (index, segment) in segments.iter().enumerate() {
        if index.is_multiple_of(4096) {
            checkpoint(cancel)?;
        }
        groups[regions.group[segment.contour]].1.push(*segment);
    }
    Ok(groups)
}

struct ContourRegions {
    owners: Vec<usize>,
    group: Vec<usize>,
    holes: Vec<bool>,
}

fn contour_regions(
    contours: &[Contour],
    sets: &mut ContourSets,
    cancel: &AtomicBool,
) -> Result<ContourRegions, FillError> {
    let bounds: Vec<kurbo::Rect> = contours.iter().map(contour_bounds).collect();
    let mut enclosed = vec![false; contours.len()];
    let mut holes = vec![false; contours.len()];
    for (index, contour) in contours.iter().enumerate() {
        checkpoint(cancel)?;
        let sample = contour.points[0];
        for (candidate, other) in contours.iter().enumerate() {
            // The winding number also recognizes a self-intersecting container,
            // where an even crossing count can still mean enclosed material.
            if candidate != index
                && bounds[candidate].contains(sample)
                && winding_number(sample, &other.points) != 0
            {
                sets.union(index, candidate);
                enclosed[index] = true;
                holes[index] = !holes[index];
            }
        }
    }
    // The owner of a region is its outermost contour, as before contacts were
    // admitted; among contours that enclose each other the first one wins.
    let mut owner: Vec<Option<usize>> = vec![None; contours.len()];
    for index in 0..contours.len() {
        let root = sets.find(index);
        let better = owner[root].is_none_or(|current| {
            (enclosed[index], contours[index].path, index)
                < (enclosed[current], contours[current].path, current)
        });
        if better {
            owner[root] = Some(index);
        }
    }
    let mut owners: Vec<usize> = owner.iter().flatten().copied().collect();
    owners.sort_by_key(|owner| (contours[*owner].path, *owner));
    let mut group_of_root = vec![usize::MAX; contours.len()];
    for (group, &owner) in owners.iter().enumerate() {
        group_of_root[sets.find(owner)] = group;
    }
    Ok(ContourRegions {
        owners: owners
            .into_iter()
            .map(|index| contours[index].path)
            .collect(),
        group: (0..contours.len())
            .map(|index| group_of_root[sets.find(index)])
            .collect(),
        holes,
    })
}

fn contour_bounds(contour: &Contour) -> kurbo::Rect {
    contour.points.iter().fold(
        kurbo::Rect::from_points(contour.points[0], contour.points[0]),
        |bounds, point| bounds.union_pt(*point),
    )
}

fn winding_number(point: Point, contour: &[Point]) -> i32 {
    let mut winding = 0;
    for pair in contour.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        if (a.y > point.y) != (b.y > point.y)
            && point.x < (b.x - a.x) * (point.y - a.y) / (b.y - a.y) + a.x
        {
            winding += if b.y > a.y { 1 } else { -1 };
        }
    }
    winding
}

fn flatten_closed_contours(
    paths: &[BezPath],
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<Vec<Contour>, FillError> {
    let mut contours = Vec::new();
    for (path_index, path) in paths.iter().enumerate() {
        checkpoint(cancel)?;
        let mut elements = Vec::new();
        // The iterator is advanced before each synchronous flatten callback. Keep
        // provenance so only generated endpoint roundoff can be canonicalized.
        let source_element = std::cell::Cell::new(None);
        let mut previous_source = None;
        let input = path
            .elements()
            .iter()
            .copied()
            .enumerate()
            .map(|(index, element)| {
                source_element.set(Some((index, element)));
                element
            });
        crate::curve_flatten::flatten(
            input,
            tolerance,
            cancel,
            crate::processing::resources::LIMIT,
            |element| {
                let source = source_element.get();
                if let (Some((index, source)), PathEl::LineTo(endpoint)) = (source, element) {
                    let is_endpoint = match source {
                        PathEl::QuadTo(_, end) | PathEl::CurveTo(_, _, end) => endpoint == end,
                        _ => false,
                    };
                    if is_endpoint && previous_source == Some(index) {
                        if let Some(PathEl::LineTo(previous)) = elements.last_mut() {
                            if close_path_roundoff_equivalent(*previous, endpoint, tolerance) {
                                *previous = endpoint;
                                return Ok(());
                            }
                        }
                    }
                }
                previous_source = source.map(|(index, _)| index);
                crate::curve_flatten::push(
                    &mut elements,
                    element,
                    crate::processing::resources::LIMIT,
                )
            },
        )
        .map_err(|error| {
            use crate::curve_flatten::FlattenError;
            match error {
                FlattenError::Cancelled => FillError::Cancelled,
                FlattenError::Output(inner) => {
                    FillError::WorkLimit(crate::curve_flatten::message(inner))
                }
                other => FillError::WorkLimit(crate::curve_flatten::message(other)),
            }
        })?;
        let mut current = Vec::new();
        let mut subpath = 0;
        for (index, element) in elements.into_iter().enumerate() {
            if index.is_multiple_of(4096) {
                checkpoint(cancel)?;
            }
            match element {
                PathEl::MoveTo(point) => {
                    if !current.is_empty() {
                        return Err(FillError::OpenPath {
                            path: path_index,
                            subpath,
                        });
                    }
                    current.push(point);
                }
                PathEl::LineTo(point) => {
                    if current.is_empty() {
                        return Err(FillError::InvalidGeometry(
                            "Fill path starts without a move".into(),
                        ));
                    }
                    current.push(point);
                }
                PathEl::ClosePath => {
                    if current.len() < 3 {
                        return Err(FillError::InvalidGeometry(
                            "Fill contour needs at least three distinct vertices".into(),
                        ));
                    }
                    if current
                        .iter()
                        .any(|point| !point.x.is_finite() || !point.y.is_finite())
                    {
                        return Err(FillError::InvalidGeometry(
                            "Fill coordinates must be finite".into(),
                        ));
                    }
                    let first = current[0];
                    let last = *current.last().expect("closed contour has vertices");
                    if last != first {
                        if close_path_roundoff_equivalent(last, first, tolerance) {
                            *current.last_mut().expect("closed contour has vertices") = first;
                        } else {
                            current.push(first);
                        }
                    }
                    contours.push(Contour {
                        path: path_index,
                        points: std::mem::take(&mut current),
                    });
                    subpath += 1;
                }
                _ => {
                    return Err(FillError::InvalidGeometry(
                        "Fill curve flattening did not complete".into(),
                    ));
                }
            }
        }
        if !current.is_empty() {
            return Err(FillError::OpenPath {
                path: path_index,
                subpath,
            });
        }
    }
    if contours.is_empty() {
        return Err(FillError::Empty);
    }
    Ok(contours)
}

/// Accept only the arithmetic noise produced while evaluating a mathematically
/// closed endpoint. The geometric operation tolerance is deliberately not an
/// endpoint-snapping tolerance: genuine short seams still reach `build_segments`
/// and retain its strict degenerate-edge refusal.
fn close_path_roundoff_equivalent(last: Point, first: Point, tolerance: f64) -> bool {
    let coordinate_scale = last
        .x
        .abs()
        .max(last.y.abs())
        .max(first.x.abs())
        .max(first.y.abs())
        .max(1.0);
    let arithmetic_limit = CLOSE_ROUNDOFF_ULPS * f64::EPSILON * coordinate_scale;
    let geometric_cap = tolerance.abs() * CLOSE_ROUNDOFF_TOLERANCE_FRACTION;
    last.distance(first) <= arithmetic_limit.min(geometric_cap)
}

fn build_segments(contours: &[Contour], tolerance: f64) -> Result<Vec<Segment>, FillError> {
    let segment_count: usize = contours
        .iter()
        .map(|contour| contour.points.len() - 1)
        .sum();
    if segment_count > MAX_SEGMENTS {
        return Err(FillError::WorkLimit(format!(
            "Fill has {segment_count} edges; the supported maximum is {MAX_SEGMENTS}"
        )));
    }
    let mut segments = Vec::with_capacity(segment_count);
    for (contour, source) in contours.iter().enumerate() {
        let points = &source.points;
        let edge_count = points.len() - 1;
        for (edge, pair) in points.windows(2).enumerate() {
            if pair[0].distance(pair[1]) <= tolerance {
                return Err(FillError::InvalidGeometry(format!(
                    "Fill contour {} has a degenerate edge",
                    contour + 1
                )));
            }
            segments.push(Segment {
                path: source.path,
                contour,
                edge,
                edge_count,
                a: pair[0],
                b: pair[1],
            });
        }
    }
    Ok(segments)
}

/// What a contact between two contours of the same source path means.
enum SamePathContacts<'a> {
    /// Contour Fill: every contact fails, including a contour with itself.
    Refused,
    /// Scan Fill: the fill rule resolves them. With sets, contours that touch are
    /// recorded as one region; without, such pairs are not even compared.
    Admitted(Option<&'a mut ContourSets>),
}

// Keep source order so the first reported contact stays deterministic. Only
// reject complete blocks whose bounding boxes cannot touch within tolerance.
const EDGE_BLOCK: usize = 16;

fn segment_blocks(
    segments: &[Segment],
    cancel: &AtomicBool,
) -> Result<Vec<kurbo::Rect>, FillError> {
    let mut bounds = Vec::with_capacity(segments.len().div_ceil(EDGE_BLOCK));
    for chunk in segments.chunks(EDGE_BLOCK) {
        checkpoint(cancel)?;
        let first = chunk[0];
        let mut rect = kurbo::Rect::from_points(first.a, first.b);
        for edge in &chunk[1..] {
            rect = rect.union_pt(edge.a).union_pt(edge.b);
        }
        bounds.push(rect);
    }
    Ok(bounds)
}

fn validate_topology(
    segments: &[Segment],
    tolerance: f64,
    mut same_path: SamePathContacts<'_>,
    cancel: &AtomicBool,
) -> Result<(), FillError> {
    let scan = matches!(same_path, SamePathContacts::Admitted(_));
    let blocks = segment_blocks(segments, cancel)?;
    let mut visits = 0usize;
    let mut comparisons = 0usize;
    for (left_index, left) in segments.iter().enumerate() {
        checkpoint(cancel)?;
        // Segments are stored path by path, so the other paths start where this
        // path ends.
        let first = match same_path {
            SamePathContacts::Admitted(None) => {
                left_index + segments[left_index..].partition_point(|s| s.path == left.path)
            }
            _ => left_index + 1,
        };
        let range =
            kurbo::Rect::from_points(left.a, left.b).inflate(2. * tolerance, 2. * tolerance);
        for (index, bounds) in blocks.iter().enumerate().skip(first / EDGE_BLOCK) {
            visits += 1;
            if visits.is_multiple_of(1024) {
                checkpoint(cancel)?;
            }
            if visits > MAX_TOPOLOGY_COMPARISONS {
                return Err(FillError::WorkLimit(
                    "Fill topology exceeds the edge block budget".into(),
                ));
            }
            let start = index * EDGE_BLOCK;
            let candidate = start.max(first);
            // Preserve the work budget for merging contours of a compound
            // object. Segments from subsequent paths are contiguous.
            if scan
                && candidate < segments.len()
                && segments[candidate].path != left.path
                && (range.x1 < bounds.x0
                    || range.y1 < bounds.y0
                    || range.x0 > bounds.x1
                    || range.y0 > bounds.y1)
            {
                continue;
            }
            for right in &segments[candidate..(start + EDGE_BLOCK).min(segments.len())] {
                if left.contour == right.contour {
                    match same_path {
                        SamePathContacts::Refused if !adjacent(left, right) => {}
                        _ => continue,
                    }
                } else if left.path == right.path {
                    if let SamePathContacts::Admitted(Some(sets)) = &mut same_path {
                        if sets.find(left.contour) == sets.find(right.contour) {
                            continue;
                        }
                    }
                }
                comparisons += 1;
                if comparisons > MAX_TOPOLOGY_COMPARISONS {
                    return Err(FillError::WorkLimit(format!(
                        "Fill topology exceeds {MAX_TOPOLOGY_COMPARISONS} edge comparisons"
                    )));
                }
                if segment_contact(*left, *right, tolerance) == SegmentContact::None {
                    continue;
                }
                match &mut same_path {
                    SamePathContacts::Admitted(Some(sets)) if left.path == right.path => {
                        sets.union(left.contour, right.contour);
                    }
                    _ => {
                        return Err(FillError::TopologyContact {
                            left: left.contour,
                            right: right.contour,
                            left_path: left.path,
                            right_path: right.path,
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

fn adjacent(left: &Segment, right: &Segment) -> bool {
    left.edge.abs_diff(right.edge) == 1
        || (left.edge == 0 && right.edge + 1 == left.edge_count)
        || (right.edge == 0 && left.edge + 1 == right.edge_count)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SegmentContact {
    None,
    Contact,
}

fn segment_contact(left: Segment, right: Segment, tolerance: f64) -> SegmentContact {
    let shared = [left.a, left.b]
        .into_iter()
        .flat_map(|left_point| {
            [right.a, right.b]
                .into_iter()
                .map(move |right_point| left_point == right_point)
        })
        .filter(|shared| *shared)
        .count();
    if shared > 0 {
        return SegmentContact::Contact;
    }
    let ab1 = cross(left.a, left.b, right.a);
    let ab2 = cross(left.a, left.b, right.b);
    let cd1 = cross(right.a, right.b, left.a);
    let cd2 = cross(right.a, right.b, left.b);
    if ab1 * ab2 < 0.0 && cd1 * cd2 < 0.0 {
        return SegmentContact::Contact;
    }
    if point_segment_distance(left.a, right.a, right.b) <= tolerance
        || point_segment_distance(left.b, right.a, right.b) <= tolerance
        || point_segment_distance(right.a, left.a, left.b) <= tolerance
        || point_segment_distance(right.b, left.a, left.b) <= tolerance
    {
        return SegmentContact::Contact;
    }
    SegmentContact::None
}

fn cross(a: Point, b: Point, point: Point) -> f64 {
    (b.x - a.x) * (point.y - a.y) - (b.y - a.y) * (point.x - a.x)
}

fn point_segment_distance(point: Point, a: Point, b: Point) -> f64 {
    let delta = b - a;
    let denominator = delta.hypot2();
    if denominator == 0.0 {
        return point.distance(a);
    }
    let t = (((point - a).dot(delta)) / denominator).clamp(0.0, 1.0);
    point.distance(a + delta * t)
}

fn generate_sweep(
    segments: &[Segment],
    settings: &FillSettings,
    angle: f64,
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<FillSweep, FillError> {
    let radians = angle.to_radians();
    let (sine, cosine) = radians.sin_cos();
    let rotated: Vec<(Point, Point)> = segments
        .iter()
        .map(|segment| {
            (
                rotate(segment.a, cosine, sine),
                rotate(segment.b, cosine, sine),
            )
        })
        .collect();
    let minimum = rotated
        .iter()
        .flat_map(|(a, b)| [a.y, b.y])
        .fold(f64::INFINITY, f64::min);
    let maximum = rotated
        .iter()
        .flat_map(|(a, b)| [a.y, b.y])
        .fold(f64::NEG_INFINITY, f64::max);
    let first = (minimum / settings.spacing_mm - 0.5).ceil() as i64;
    let last = (maximum / settings.spacing_mm - 0.5).ceil() as i64;
    let count = last.saturating_sub(first) as usize;
    if count > MAX_ROWS {
        return Err(FillError::WorkLimit(format!(
            "Fill spacing produces {count} scan rows; the supported maximum is {MAX_ROWS}"
        )));
    }
    let mut rows = Vec::new();
    for row_index in first..last {
        checkpoint(cancel)?;
        let v = (row_index as f64 + 0.5) * settings.spacing_mm;
        let mut events = Vec::new();
        for (a, b) in &rotated {
            if (a.y <= v && v < b.y) || (b.y <= v && v < a.y) {
                let factor = (v - a.y) / (b.y - a.y);
                events.push(Event {
                    u: a.x + factor * (b.x - a.x),
                    winding: if b.y > a.y { 1 } else { -1 },
                });
            }
        }
        events.sort_by(|left, right| left.u.total_cmp(&right.u));
        let ranges = crossing_ranges(&events, settings.rule, row_index, tolerance)?;
        let reverse = settings.bidirectional && rows.len() % 2 == 1;
        let mut ordered: Vec<(f64, f64)> = if reverse {
            ranges
                .into_iter()
                .rev()
                .map(|(start, end)| (end, start))
                .collect()
        } else {
            ranges
        };
        // A span no longer than the flattening tolerance, or with both ends on
        // the same 0.001 mm output point, is below the proposal's declared error
        // and cannot be a powered move: it is left out, not a failure. Sharp tips
        // and contour contacts produce such spans at arbitrary positions.
        ordered.retain(|&(start, end)| {
            let (start, end) = (world(start, v, cosine, sine), world(end, v, cosine, sine));
            quantized(start) != quantized(end) && start.distance(end) > tolerance
        });
        if ordered.is_empty() {
            continue;
        }
        let spans: Vec<_> = ordered
            .iter()
            .map(|&(start, end)| FillSpan {
                start: world(start, v, cosine, sine),
                end: world(end, v, cosine, sine),
            })
            .collect();
        let direction = if reverse { -1.0 } else { 1.0 };
        let lead_in = world(
            ordered[0].0 - direction * settings.overscan_mm,
            v,
            cosine,
            sine,
        );
        let lead_out = world(
            ordered.last().unwrap().1 + direction * settings.overscan_mm,
            v,
            cosine,
            sine,
        );
        rows.push(FillRow {
            lead_in,
            spans,
            lead_out,
        });
    }
    Ok(FillSweep {
        angle_degrees: angle,
        rows,
    })
}

fn crossing_ranges(
    events: &[Event],
    rule: FillRule,
    row: i64,
    tolerance: f64,
) -> Result<Vec<(f64, f64)>, FillError> {
    let mut ranges = Vec::new();
    let mut state = 0i32;
    let mut start = None;
    let grouping_epsilon = (tolerance * 1.0e-6).max(f64::EPSILON * 16.0);
    let mut index = 0;
    while index < events.len() {
        let u = events[index].u;
        let mut count = 0i32;
        let mut winding = 0i32;
        while index < events.len() && (events[index].u - u).abs() <= grouping_epsilon {
            count += 1;
            winding += events[index].winding;
            index += 1;
        }
        let before = state;
        match rule {
            FillRule::EvenOdd => state ^= count & 1,
            FillRule::NonZero => state += winding,
        }
        if before == 0 && state != 0 {
            start = Some(u);
        } else if before != 0 && state == 0 {
            let Some(begin) = start.take() else {
                return Err(FillError::UnmatchedCrossings { row });
            };
            // Shorter ranges are dropped by the caller's output-precision check.
            if u - begin > tolerance {
                ranges.push((begin, u));
            }
        }
    }
    if state != 0 || start.is_some() {
        return Err(FillError::UnmatchedCrossings { row });
    }
    Ok(ranges)
}

fn rotate(point: Point, cosine: f64, sine: f64) -> Point {
    Point::new(
        point.x * cosine + point.y * sine,
        -point.x * sine + point.y * cosine,
    )
}

fn world(u: f64, v: f64, cosine: f64, sine: f64) -> Point {
    Point::new(u * cosine - v * sine, u * sine + v * cosine)
}

fn quantized(point: Point) -> [i64; 2] {
    [quantized_scalar(point.x), quantized_scalar(point.y)]
}

fn quantized_scalar(value: f64) -> i64 {
    (value * 1000.0).round() as i64
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), FillError> {
    if cancel.load(Ordering::Relaxed) {
        Err(FillError::Cancelled)
    } else {
        Ok(())
    }
}

/// Closed compound paths whose subpaths are in contact, from the preview
/// reproduction project of revision 749. Shared with the processing tests.
#[cfg(test)]
pub(crate) mod contact_fixtures {
    use crate::geometry::{
        Geometry,
        Op::{L, M, Q, Z},
    };

    pub(crate) const PETALS_ORIGIN: [f64; 2] = [147.545517, 73.0];
    pub(crate) const PETALS_SIZE: [f64; 2] = [32.908965, 38.0];
    pub(crate) const STARS_ORIGIN: [f64; 2] = [206.5, 72.5];
    pub(crate) const STARS_SIZE: [f64; 2] = [39.0, 39.0];

    /// Six closed petals that all start and end in the same centre point.
    pub(crate) fn petals() -> Geometry {
        Geometry::Path {
            ops: vec![
                M([0.5, 0.5]),
                Q([0.630800746, 0.753798882], [1.0, 0.75]),
                Q([0.819199254, 0.471201118], [0.5, 0.5]),
                Z,
                M([0.5, 0.5]),
                Q([0.311601491, 0.725], [0.5, 1.0]),
                Q([0.688398509, 0.725], [0.5, 0.5]),
                Z,
                M([0.5, 0.5]),
                Q([0.180800746, 0.471201118], [0.0, 0.75]),
                Q([0.369199254, 0.753798882], [0.5, 0.5]),
                Z,
                M([0.5, 0.5]),
                Q([0.369199254, 0.246201118], [0.0, 0.25]),
                Q([0.180800746, 0.528798882], [0.5, 0.5]),
                Z,
                M([0.5, 0.5]),
                Q([0.688398509, 0.275], [0.5, 0.0]),
                Q([0.311601491, 0.275], [0.5, 0.5]),
                Z,
                M([0.5, 0.5]),
                Q([0.819199254, 0.528798882], [1.0, 0.25]),
                Q([0.630800746, 0.246201118], [0.5, 0.5]),
                Z,
            ],
        }
    }

    /// Two closed star polygons that overlap, wound the same way.
    pub(crate) fn stars() -> Geometry {
        Geometry::Path {
            ops: vec![
                M([0.5, 0.0]),
                L([0.576149961, 0.423850039]),
                L([1.0, 0.5]),
                L([0.576149961, 0.576149961]),
                L([0.5, 1.0]),
                L([0.423850039, 0.576149961]),
                L([0.0, 0.5]),
                L([0.423850039, 0.423850039]),
                Z,
                M([0.717571317, 0.282428683]),
                L([0.607692308, 0.5]),
                L([0.717571317, 0.717571317]),
                L([0.5, 0.607692308]),
                L([0.282428683, 0.717571317]),
                L([0.392307692, 0.5]),
                L([0.282428683, 0.282428683]),
                L([0.5, 0.392307692]),
                Z,
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Geometry;
    use crate::placement::AffinePlacement;

    #[test]
    fn fluid842_sparse_paths_and_late_contact() {
        let mut paths: Vec<_> = (0..1000)
            .map(|i| {
                let x = (i % 40) as f64 * 3.;
                let y = (i / 40) as f64 * 3.;
                rectangle(x, y, x + 2., y + 2., true)
            })
            .collect();
        let make = |paths: &[BezPath]| {
            generate(
                paths,
                &FillSettings::default(),
                0.01,
                &AtomicBool::new(false),
            )
        };
        let proposal = make(&paths).unwrap();
        assert_eq!(proposal.regions.len(), 1);
        paths.push(rectangle(119.005, 72., 121., 74., true));
        assert!(matches!(
            make(&paths),
            Err(FillError::TopologyContact { .. })
        ));
    }

    #[test]
    fn fluid842_overlapping_blocks_still_enforce_the_exact_work_budget() {
        // Alternate opposite corners so no full block can be culled.
        let paths: Vec<_> = (0..1000)
            .map(|i| {
                let x = if i % 2 == 0 {
                    1000. - i as f64
                } else {
                    1000. + i as f64
                };
                rectangle(x, 0., x + 0.5, 1., true)
            })
            .collect();
        assert!(matches!(generate(&paths, &FillSettings::default(), 0.01,
            &AtomicBool::new(false)), Err(FillError::WorkLimit(message)) if message.contains("edge comparisons")));
    }

    fn rectangle(x0: f64, y0: f64, x1: f64, y1: f64, clockwise: bool) -> BezPath {
        let mut path = BezPath::new();
        let points = if clockwise {
            [(x0, y0), (x0, y1), (x1, y1), (x1, y0)]
        } else {
            [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
        };
        path.move_to(points[0]);
        for point in &points[1..] {
            path.line_to(*point);
        }
        path.close_path();
        path
    }

    fn polygon(points: &[(f64, f64)]) -> BezPath {
        let mut path = BezPath::new();
        path.move_to(points[0]);
        for point in &points[1..] {
            path.line_to(*point);
        }
        path.close_path();
        path
    }

    fn nearly_closed_rectangle(gap: f64) -> BezPath {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((10.0, 0.0));
        path.line_to((10.0, 10.0));
        path.line_to((0.0, 10.0));
        path.line_to((0.0, gap));
        path.close_path();
        path
    }

    #[test]
    fn native_ellipse_fill_does_not_create_degenerate_flattened_edges_294() {
        for origin in [
            [20.0, 20.0],
            [50.0, 50.0],
            [-100.0, -30.0],
            [1000.0, 2000.0],
        ] {
            for size in [[100.0, 100.0], [30.0, 30.0], [80.0, 40.0], [10.0, 120.0]] {
                let path = Geometry::Ellipse.path(origin, size);
                let original = path.clone();
                for spacing_mm in [0.1, 0.5, 2.0] {
                    let proposal = generate(
                        std::slice::from_ref(&path),
                        &FillSettings {
                            spacing_mm,
                            ..FillSettings::default()
                        },
                        0.01,
                        &AtomicBool::new(false),
                    )
                    .unwrap();
                    assert!(!proposal.regions.is_empty());
                    assert_eq!(path, original);
                }
            }
        }
    }

    #[test]
    fn generated_endpoint_cleanup_never_hides_source_zero_or_short_edges_294() {
        for gap in [0.0, 1.0e-5] {
            let mut path = Geometry::Ellipse.path([20.0, 20.0], [100.0, 100.0]);
            // An explicit degenerate source LineTo remains a real refusal,
            // including when it follows a successfully canonicalized curve.
            let end = Point::new(120.0, 70.0);
            path = BezPath::from_vec(path.elements()[..path.elements().len() - 1].to_vec());
            path.line_to(end);
            path.line_to((end.x + gap, end.y));
            path.close_path();
            let result = generate(
                &[path],
                &FillSettings::default(),
                0.01,
                &AtomicBool::new(false),
            );
            assert!(
                matches!(result, Err(FillError::InvalidGeometry(message)) if message.contains("degenerate edge"))
            );
        }
    }

    #[test]
    fn native_circle_closure_accepts_only_its_f64_roundoff_seam() {
        let source = Geometry::Ellipse.path([160.0, 32.0], [60.0, 60.0]);
        let proposal = generate(
            &[source],
            &FillSettings {
                spacing_mm: 1.0,
                ..FillSettings::default()
            },
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();

        assert_eq!(proposal.regions.len(), 1);
        assert!(!proposal.regions[0].sweeps[0].rows.is_empty());
    }

    #[test]
    fn close_path_roundoff_is_canonicalized_but_a_real_tiny_seam_is_rejected() {
        let settings = FillSettings {
            spacing_mm: 1.0,
            ..FillSettings::default()
        };
        let arithmetic_noise = 16.0 * f64::EPSILON;
        assert!(generate(
            &[nearly_closed_rectangle(arithmetic_noise)],
            &settings,
            0.01,
            &AtomicBool::new(false),
        )
        .is_ok());

        let real_seam = 1.0e-5;
        let error = generate(
            &[nearly_closed_rectangle(real_seam)],
            &settings,
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(
            matches!(error, FillError::InvalidGeometry(message) if message.contains("degenerate edge"))
        );
    }

    #[test]
    fn affine_ellipse_keeps_fillable_closure_without_rewriting_source() {
        let source = Geometry::Ellipse.path([20.0, 30.0], [80.0, 40.0]);
        let retained = source.clone();
        let placement = AffinePlacement::new([1.2, 0.25, 0.35, 0.9, 8.0, 4.0]).unwrap();
        let transformed = placement.map_path(source);
        let proposal = generate(
            &[transformed],
            &FillSettings {
                spacing_mm: 2.0,
                ..FillSettings::default()
            },
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();

        assert!(!proposal.regions[0].sweeps[0].rows.is_empty());
        assert_eq!(retained, Geometry::Ellipse.path([20.0, 30.0], [80.0, 40.0]));
    }

    #[test]
    fn rectangle_has_known_job_lattice_and_bidirectional_rows() {
        let settings = FillSettings {
            spacing_mm: 2.0,
            ..FillSettings::default()
        };
        let proposal = generate(
            &[rectangle(0.0, 0.0, 10.0, 10.0, false)],
            &settings,
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();
        let rows = &proposal.regions[0].sweeps[0].rows;
        assert_eq!(rows.len(), 5);
        assert_eq!(
            rows[0].spans[0],
            FillSpan {
                start: Point::new(0.0, 1.0),
                end: Point::new(10.0, 1.0)
            }
        );
        assert_eq!(
            rows[1].spans[0],
            FillSpan {
                start: Point::new(10.0, 3.0),
                end: Point::new(0.0, 3.0)
            }
        );
    }

    #[test]
    fn even_odd_hole_and_nonzero_winding_are_explicit() {
        let outer = rectangle(0.0, 0.0, 10.0, 10.0, false);
        let same_winding_inner = rectangle(3.0, 3.0, 7.0, 7.0, false);
        let opposite_inner = rectangle(3.0, 3.0, 7.0, 7.0, true);
        let mut settings = FillSettings {
            spacing_mm: 2.0,
            bidirectional: false,
            ..FillSettings::default()
        };
        let even_odd = generate(
            &[outer.clone(), same_winding_inner.clone()],
            &settings,
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(even_odd.regions[0].sweeps[0].rows[2].spans.len(), 2);

        settings.rule = FillRule::NonZero;
        let solid = generate(
            &[outer.clone(), same_winding_inner],
            &settings,
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(solid.regions[0].sweeps[0].rows[2].spans.len(), 1);
        let hole = generate(
            &[outer, opposite_inner],
            &settings,
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(hole.regions[0].sweeps[0].rows[2].spans.len(), 2);
    }

    #[test]
    fn concave_outer_hole_and_island_clip_each_row_without_source_union() {
        let outer = polygon(&[
            (0.0, 0.0),
            (20.0, 0.0),
            (20.0, 10.0),
            (10.0, 10.0),
            (10.0, 20.0),
            (0.0, 20.0),
        ]);
        let settings = FillSettings {
            spacing_mm: 2.0,
            bidirectional: false,
            ..FillSettings::default()
        };
        let proposal = generate(
            &[
                outer,
                rectangle(4.0, 4.0, 8.0, 8.0, false),
                rectangle(5.0, 5.0, 7.0, 7.0, false),
            ],
            &settings,
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();
        let rows = &proposal.regions[0].sweeps[0].rows;
        let row_y5 = rows.iter().find(|row| row.spans[0].start.y == 5.0).unwrap();
        assert_eq!(
            row_y5
                .spans
                .iter()
                .map(|span| (span.start.x, span.end.x))
                .collect::<Vec<_>>(),
            vec![(0.0, 4.0), (5.0, 7.0), (8.0, 20.0)]
        );
        let row_y15 = rows
            .iter()
            .find(|row| row.spans[0].start.y == 15.0)
            .unwrap();
        assert_eq!(row_y15.spans.len(), 1);
        assert_eq!(
            (row_y15.spans[0].start.x, row_y15.spans[0].end.x),
            (0.0, 10.0)
        );
    }

    #[test]
    fn rotated_cross_hatch_stays_inside_source_bounds() {
        let source = rectangle(2.0, 3.0, 18.0, 13.0, false);
        let settings = FillSettings {
            spacing_mm: 1.5,
            angle_degrees: 31.0,
            cross_hatch: true,
            ..FillSettings::default()
        };
        let proposal = generate(&[source], &settings, 0.01, &AtomicBool::new(false)).unwrap();
        assert_eq!(proposal.regions[0].sweeps.len(), 2);
        assert!(proposal.regions[0]
            .sweeps
            .iter()
            .all(|sweep| !sweep.rows.is_empty()));
        for span in proposal
            .regions
            .iter()
            .flat_map(|region| &region.sweeps)
            .flat_map(|sweep| &sweep.rows)
            .flat_map(|row| &row.spans)
        {
            for point in [span.start, span.end] {
                assert!((2.0 - 1e-9..=18.0 + 1e-9).contains(&point.x));
                assert!((3.0 - 1e-9..=13.0 + 1e-9).contains(&point.y));
            }
        }
    }

    #[test]
    fn individual_order_keeps_holes_with_their_top_level_region() {
        let outer = rectangle(0.0, 0.0, 12.0, 12.0, false);
        let hole = rectangle(3.0, 3.0, 9.0, 9.0, true);
        let separate = rectangle(20.0, 0.0, 26.0, 6.0, false);
        let mut compound = outer;
        compound.extend(hole.elements().iter().copied());
        let mut settings = FillSettings {
            spacing_mm: 1.0,
            order: FillOrder::Individual,
            ..FillSettings::default()
        };
        let individual = generate(
            &[compound.clone(), separate.clone()],
            &settings,
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(individual.regions.len(), 2);
        assert_eq!(individual.regions[0].source_path, Some(0));
        assert_eq!(individual.regions[1].source_path, Some(1));
        assert!(individual.regions[0]
            .sweeps
            .iter()
            .flat_map(|sweep| &sweep.rows)
            .any(|row| row.spans.len() == 2));

        settings.order = FillOrder::Together;
        let together = generate(
            &[compound, separate],
            &settings,
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(together.regions.len(), 1);
        assert_eq!(together.regions[0].source_path, None);
    }

    #[test]
    fn cancellation_open_paths_and_crossing_contours_return_no_proposal() {
        let settings = FillSettings::default();
        assert_eq!(
            generate(
                &[rectangle(0.0, 0.0, 10.0, 10.0, false)],
                &settings,
                0.01,
                &AtomicBool::new(true),
            ),
            Err(FillError::Cancelled)
        );
        let mut open = BezPath::new();
        open.move_to((0.0, 0.0));
        open.line_to((10.0, 0.0));
        assert!(matches!(
            generate(&[open], &settings, 0.01, &AtomicBool::new(false)),
            Err(FillError::OpenPath { .. })
        ));
        assert!(matches!(
            generate(
                &[
                    rectangle(0.0, 0.0, 10.0, 10.0, false),
                    rectangle(5.0, 5.0, 15.0, 15.0, false)
                ],
                &settings,
                0.01,
                &AtomicBool::new(false)
            ),
            Err(FillError::TopologyContact { .. })
        ));
    }

    fn compound(parts: &[BezPath]) -> BezPath {
        let mut path = BezPath::new();
        for part in parts {
            path.extend(part.elements().iter().copied());
        }
        path
    }

    fn petals() -> BezPath {
        use super::contact_fixtures::{petals, PETALS_ORIGIN, PETALS_SIZE};
        petals().path(PETALS_ORIGIN, PETALS_SIZE)
    }

    fn stars() -> BezPath {
        use super::contact_fixtures::{stars, STARS_ORIGIN, STARS_SIZE};
        stars().path(STARS_ORIGIN, STARS_SIZE)
    }

    fn inside(sources: &[BezPath], rule: FillRule, point: Point) -> bool {
        use kurbo::Shape;
        let winding: i32 = sources.iter().map(|path| path.winding(point)).sum();
        match rule {
            // Every crossing changes the winding number by one, so its parity is
            // the parity of the crossing count.
            FillRule::EvenOdd => winding % 2 != 0,
            FillRule::NonZero => winding != 0,
        }
    }

    /// Compares every lattice row of a horizontal sweep with the fill rule
    /// evaluated on the exact source curves. Returns the powered length.
    fn assert_rows_follow_rule(sources: &[BezPath], settings: &FillSettings) -> f64 {
        use kurbo::Shape;
        assert_eq!(settings.angle_degrees, 0.0);
        let proposal = generate(sources, settings, 0.01, &AtomicBool::new(false)).unwrap();
        let mut rows = std::collections::BTreeMap::new();
        let mut powered = 0.0;
        for row in proposal
            .regions
            .iter()
            .flat_map(|region| &region.sweeps)
            .flat_map(|sweep| &sweep.rows)
        {
            let index = (row.spans[0].start.y / settings.spacing_mm - 0.5).round() as i64;
            for span in &row.spans {
                assert_eq!(span.start.y, span.end.y);
                assert!(span.start.distance(span.end) > 0.01);
                powered += span.start.distance(span.end);
                rows.entry(index)
                    .or_insert_with(Vec::new)
                    .push((span.start.x.min(span.end.x), span.start.x.max(span.end.x)));
            }
        }
        let bounds = sources
            .iter()
            .map(|path| path.bounding_box())
            .reduce(|left, right| left.union(right))
            .unwrap();
        let first = (bounds.y0 / settings.spacing_mm).floor() as i64 - 1;
        let last = (bounds.y1 / settings.spacing_mm).ceil() as i64 + 1;
        // Samples closer than this to a change of the rule, in any direction, are
        // not judged: the flattening tolerance and omitted sub-tolerance spans live
        // there, and a boundary crossing a row at a shallow angle moves far along it.
        let margin = 0.03;
        let mut judged = 0usize;
        for index in first..=last {
            let y = (index as f64 + 0.5) * settings.spacing_mm;
            let spans = rows.get(&index).map(Vec::as_slice).unwrap_or(&[]);
            let mut x = bounds.x0 - 1.0;
            while x < bounds.x1 + 1.0 {
                let expected = inside(sources, settings.rule, Point::new(x, y));
                let settled = [-margin, 0.0, margin].iter().all(|dx| {
                    [-margin, 0.0, margin].iter().all(|dy| {
                        inside(sources, settings.rule, Point::new(x + dx, y + dy)) == expected
                    })
                });
                if settled {
                    judged += 1;
                    let covered = spans
                        .iter()
                        .any(|(start, end)| (*start..=*end).contains(&x));
                    // Two boundaries flattened apart can leave a gap, or a
                    // bridge, narrower than twice the tolerance between spans.
                    let at_span_end = spans.iter().any(|(start, end)| {
                        (x - start).abs() <= margin || (x - end).abs() <= margin
                    });
                    assert!(
                        covered == expected || at_span_end,
                        "row {index} at x={x} y={y} under {:?}: covered {covered}",
                        settings.rule
                    );
                }
                x += 0.0471;
            }
        }
        assert!(judged > 1000);
        powered
    }

    fn rule_settings(rule: FillRule, spacing_mm: f64) -> FillSettings {
        FillSettings {
            spacing_mm,
            rule,
            ..FillSettings::default()
        }
    }

    #[test]
    fn subpaths_meeting_in_one_point_fill_under_both_rules_749() {
        let source = petals();
        let retained = source.clone();
        let even_odd = assert_rows_follow_rule(
            std::slice::from_ref(&source),
            &rule_settings(FillRule::EvenOdd, 0.25),
        );
        let non_zero = assert_rows_follow_rule(
            std::slice::from_ref(&source),
            &rule_settings(FillRule::NonZero, 0.25),
        );
        // The petals share their centre and little else, so both rules burn
        // almost the same region; non-zero also burns their thin common slivers.
        assert!(non_zero >= even_odd - 0.2, "{even_odd} {non_zero}");
        assert!(
            non_zero - even_odd < even_odd * 0.01,
            "{even_odd} {non_zero}"
        );
        assert!(even_odd > 400.0);
        assert_eq!(source, retained);
    }

    #[test]
    fn overlapping_subpaths_fill_as_the_rule_says_749() {
        let source = stars();
        let even_odd = assert_rows_follow_rule(
            std::slice::from_ref(&source),
            &rule_settings(FillRule::EvenOdd, 0.25),
        );
        let non_zero = assert_rows_follow_rule(
            std::slice::from_ref(&source),
            &rule_settings(FillRule::NonZero, 0.25),
        );
        // Even-odd leaves the common part empty; non-zero burns it once.
        assert!(non_zero > even_odd + 200.0, "{even_odd} {non_zero}");

        // Reversing one star makes the common part a hole under non-zero too.
        let parts: Vec<BezPath> = {
            let elements = source.elements();
            let second = elements
                .iter()
                .rposition(|element| matches!(element, PathEl::MoveTo(_)))
                .unwrap();
            vec![
                BezPath::from_vec(elements[..second].to_vec()),
                BezPath::from_vec(elements[second..].to_vec()).reverse_subpaths(),
            ]
        };
        let opposed = compound(&parts);
        let opposed_non_zero = assert_rows_follow_rule(
            std::slice::from_ref(&opposed),
            &rule_settings(FillRule::NonZero, 0.25),
        );
        assert!((opposed_non_zero - even_odd).abs() < 0.2);
    }

    #[test]
    fn a_contour_crossing_itself_fills_as_the_rule_says_749() {
        // A pentagram drawn in one stroke: its centre winds twice.
        let centre = Point::new(50.0, 50.0);
        let vertices: Vec<(f64, f64)> = (0..5)
            .map(|index| {
                let angle = (index as f64 * 144.0 - 90.0).to_radians();
                (centre.x + 20.0 * angle.cos(), centre.y + 20.0 * angle.sin())
            })
            .collect();
        let pentagram = polygon(&vertices);
        let even_odd = assert_rows_follow_rule(
            std::slice::from_ref(&pentagram),
            &rule_settings(FillRule::EvenOdd, 0.25),
        );
        let non_zero = assert_rows_follow_rule(
            std::slice::from_ref(&pentagram),
            &rule_settings(FillRule::NonZero, 0.25),
        );
        assert!(non_zero > even_odd + 200.0, "{even_odd} {non_zero}");
        assert!(!inside(
            std::slice::from_ref(&pentagram),
            FillRule::EvenOdd,
            centre
        ));
        assert!(inside(
            std::slice::from_ref(&pentagram),
            FillRule::NonZero,
            centre
        ));
    }

    #[test]
    fn a_sharp_tip_near_a_scan_row_no_longer_refuses_the_fill_749() {
        for shift in [0.0, 0.01, 0.049, 0.0499, 0.04999, 0.05, 0.0501, 0.099] {
            let tip = polygon(&[
                (10.0, 10.0 + shift),
                (11.0, 20.0 + shift),
                (9.0, 20.0 + shift),
            ]);
            for rule in [FillRule::EvenOdd, FillRule::NonZero] {
                assert_rows_follow_rule(std::slice::from_ref(&tip), &rule_settings(rule, 0.1));
            }
        }
        // A shape thinner than the tolerance everywhere still has nothing to burn.
        let sliver = polygon(&[(0.0, 0.0), (0.004, 2.5), (0.0, 5.0), (-0.004, 2.5)]);
        assert_eq!(
            generate(
                &[sliver],
                &FillSettings::default(),
                0.01,
                &AtomicBool::new(false)
            ),
            Err(FillError::Empty)
        );
    }

    #[test]
    fn rotated_and_cross_hatched_rows_stay_inside_touching_subpaths_749() {
        let source = petals();
        for rule in [FillRule::EvenOdd, FillRule::NonZero] {
            let settings = FillSettings {
                spacing_mm: 0.3,
                angle_degrees: 37.0,
                cross_hatch: true,
                rule,
                ..FillSettings::default()
            };
            let proposal = generate(
                std::slice::from_ref(&source),
                &settings,
                0.01,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(proposal.regions[0].sweeps.len(), 2);
            let mut checked = 0usize;
            for span in proposal
                .regions
                .iter()
                .flat_map(|region| &region.sweeps)
                .flat_map(|sweep| &sweep.rows)
                .flat_map(|row| &row.spans)
            {
                assert!(span.start.distance(span.end) > 0.01);
                assert_ne!(quantized(span.start), quantized(span.end));
                if span.start.distance(span.end) > 0.2 {
                    checked += 1;
                    assert!(inside(
                        std::slice::from_ref(&source),
                        rule,
                        span.start.midpoint(span.end)
                    ));
                }
            }
            assert!(checked > 100);
        }
    }

    #[test]
    fn individual_order_scans_touching_contours_as_one_region_749() {
        let separate = rectangle(300.0, 10.0, 306.0, 16.0, false);
        for source in [stars(), petals()] {
            for rule in [FillRule::EvenOdd, FillRule::NonZero] {
                let mut settings = rule_settings(rule, 0.5);
                let together = generate(
                    std::slice::from_ref(&source),
                    &settings,
                    0.01,
                    &AtomicBool::new(false),
                )
                .unwrap();
                settings.order = FillOrder::Individual;
                let individual = generate(
                    &[source.clone(), separate.clone()],
                    &settings,
                    0.01,
                    &AtomicBool::new(false),
                )
                .unwrap();
                assert_eq!(individual.regions.len(), 2);
                assert_eq!(individual.regions[0].source_path, Some(0));
                assert_eq!(individual.regions[1].source_path, Some(1));
                assert_eq!(individual.regions[0].sweeps, together.regions[0].sweeps);
            }
        }
    }

    #[test]
    fn individual_order_keeps_a_hole_inside_a_self_crossing_contour_749() {
        // A bow tie whose signed area is zero, with a hole in its right lobe.
        let bow_tie = polygon(&[(0.0, 0.0), (20.0, 10.0), (20.0, 0.0), (0.0, 10.0)]);
        let hole = rectangle(16.0, 4.0, 18.0, 6.0, false);
        let settings = FillSettings {
            spacing_mm: 0.5,
            order: FillOrder::Individual,
            ..FillSettings::default()
        };
        let proposal = generate(
            &[compound(&[bow_tie.clone(), hole.clone()])],
            &settings,
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(proposal.regions.len(), 1);
        let row = proposal.regions[0].sweeps[0]
            .rows
            .iter()
            .find(|row| row.spans[0].start.y == 5.25)
            .unwrap();
        assert_eq!(row.spans.len(), 3);

        // As a separate object the hole is still nested, so it stays one region
        // owned by the outer object.
        let nested = generate(&[bow_tie, hole], &settings, 0.01, &AtomicBool::new(false)).unwrap();
        assert_eq!(nested.regions.len(), 1);
        assert_eq!(nested.regions[0].source_path, Some(0));
        assert_eq!(nested.regions[0].sweeps, proposal.regions[0].sweeps);
    }

    #[test]
    fn contacts_between_different_source_paths_are_refused_with_their_paths_749() {
        let settings = FillSettings {
            spacing_mm: 0.5,
            bidirectional: false,
            ..FillSettings::default()
        };
        let far = rectangle(50.0, 50.0, 51.0, 51.0, false);
        let corner = [
            far.clone(),
            rectangle(0.0, 0.0, 1.0, 1.0, false),
            rectangle(1.0, 1.0, 2.0, 2.0, false),
        ];
        let crossing = [
            far,
            rectangle(0.0, 0.0, 2.0, 2.0, false),
            rectangle(1.0, 1.0, 3.0, 3.0, false),
        ];
        for order in [FillOrder::Together, FillOrder::Individual] {
            for sources in [&corner, &crossing] {
                let error = generate(
                    sources,
                    &FillSettings {
                        order,
                        ..settings.clone()
                    },
                    0.01,
                    &AtomicBool::new(false),
                )
                .unwrap_err();
                assert!(matches!(
                    error,
                    FillError::TopologyContact {
                        left_path: 1,
                        right_path: 2,
                        ..
                    }
                ));
            }
        }

        // The same squares as subpaths of one source are legal under the rule.
        let diagonal = compound(&corner[1..]);
        let proposal = generate(
            std::slice::from_ref(&diagonal),
            &settings,
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();
        let spans: Vec<_> = proposal.regions[0].sweeps[0]
            .rows
            .iter()
            .flat_map(|row| &row.spans)
            .collect();
        assert_eq!(spans.len(), 4);
        assert_eq!(
            spans
                .iter()
                .map(|span| span.start.distance(span.end))
                .sum::<f64>(),
            4.0
        );
        generate(
            &[compound(&crossing[1..])],
            &settings,
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();

        // Contour Fill keeps the strict policy and reports the single source.
        assert!(matches!(
            concentric_material(
                &[corner[0].clone(), diagonal],
                0.01,
                &AtomicBool::new(false)
            ),
            Err(FillError::TopologyContact {
                left_path: 1,
                right_path: 1,
                ..
            })
        ));
        assert!(matches!(
            concentric_material(
                &[polygon(&[
                    (0.0, 0.0),
                    (20.0, 10.0),
                    (20.0, 0.0),
                    (0.0, 10.0)
                ])],
                0.01,
                &AtomicBool::new(false)
            ),
            Err(FillError::TopologyContact {
                left_path: 0,
                right_path: 0,
                ..
            })
        ));
    }
}
