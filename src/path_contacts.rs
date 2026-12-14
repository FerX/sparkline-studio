//! Bounded exact-curve contact and compound-topology validation.
//!
//! The validator uses adaptive Bézier subdivision only to isolate candidate
//! parameter pairs. Classification and join proofs use the original
//! line/quadratic/cubic segments; flattened display geometry is never accepted
//! as proof of validity.

use kurbo::{
    BezPath, CubicBez, Line, ParamCurve, ParamCurveExtrema, ParamCurveNearest, PathEl, PathSeg,
    Point, QuadBez, Shape, Vec2,
};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

mod collinear;
mod join;
mod projection;
mod subdivision;

const MAX_PATHS: usize = 256;
const MAX_ELEMENTS: usize = 100_000;
const MAX_SEGMENTS: usize = 100_000;
const MAX_CONTACTS: usize = 100_000;
const MAX_WORK: usize = 1_000_000;
const MAX_DEPTH: u8 = 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ContactKind {
    Cross,
    Touch,
    Overlap,
    Ambiguous,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentContact {
    pub kind: ContactKind,
    pub first_parameter: f64,
    pub second_parameter: f64,
    pub point: Option<Point>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentLocation {
    pub path_index: usize,
    pub subpath_index: usize,
    pub segment_index: usize,
    pub parameter: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PathContact {
    pub kind: ContactKind,
    pub first: SegmentLocation,
    pub second: SegmentLocation,
    pub point: Option<Point>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ComponentTopology {
    pub path_index: usize,
    pub subpath_index: usize,
    pub closed: bool,
    pub winding_sign: i8,
    pub nesting_depth: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompoundTopology {
    pub components: Vec<ComponentTopology>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PathValidationError {
    Cancelled,
    InvalidTolerance,
    InvalidPath {
        path: usize,
        element: usize,
        reason: &'static str,
    },
    ResourceLimit(&'static str),
    Contact(PathContact),
    Topology(&'static str),
}

impl fmt::Display for PathValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("path validation cancelled"),
            Self::InvalidTolerance => {
                f.write_str("path validation tolerance must be positive and finite")
            }
            Self::InvalidPath {
                path,
                element,
                reason,
            } => write!(f, "path {path}, element {element}: {reason}"),
            Self::ResourceLimit(reason) | Self::Topology(reason) => f.write_str(reason),
            Self::Contact(contact) => write!(
                f,
                "compound path has a {:?} contact between {:?} and {:?}",
                contact.kind, contact.first, contact.second
            ),
        }
    }
}

impl std::error::Error for PathValidationError {}

#[derive(Clone)]
struct SegmentRecord {
    location: SegmentLocation,
    segment: PathSeg,
}

#[derive(Clone)]
struct Component {
    path_index: usize,
    subpath_index: usize,
    path: BezPath,
    segments: Vec<SegmentRecord>,
    closed: bool,
}

#[derive(Clone, Copy)]
struct BroadPhaseEntry {
    component_index: usize,
    segment_index: usize,
    bounds: kurbo::Rect,
}

#[derive(Clone, Copy)]
enum SweepAxis {
    X,
    Y,
}

impl SweepAxis {
    fn minimum(self, bounds: kurbo::Rect) -> f64 {
        match self {
            Self::X => bounds.x0,
            Self::Y => bounds.y0,
        }
    }

    fn maximum(self, bounds: kurbo::Rect) -> f64 {
        match self {
            Self::X => bounds.x1,
            Self::Y => bounds.y1,
        }
    }
}

#[derive(Default)]
struct Budget {
    work: usize,
    contacts: usize,
    separation_work: usize,
}

impl Budget {
    fn step(&mut self, cancel: &AtomicBool) -> Result<(), PathValidationError> {
        if cancel.load(Ordering::Relaxed) {
            return Err(PathValidationError::Cancelled);
        }
        self.work = self
            .work
            .checked_add(1)
            .ok_or(PathValidationError::ResourceLimit(
                "path contact work counter overflowed",
            ))?;
        if self.work > MAX_WORK {
            return Err(PathValidationError::ResourceLimit(
                "path contact comparison exceeds the complete work budget",
            ));
        }
        Ok(())
    }

    fn contact(&mut self) -> Result<(), PathValidationError> {
        self.contacts += 1;
        if self.contacts > MAX_CONTACTS {
            return Err(PathValidationError::ResourceLimit(
                "path contact count exceeds the complete result budget",
            ));
        }
        Ok(())
    }
}

pub fn segment_contacts(
    first: PathSeg,
    second: PathSeg,
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<Vec<SegmentContact>, PathValidationError> {
    validate_tolerance(tolerance_mm)?;
    validate_segment(first)?;
    validate_segment(second)?;
    let mut budget = Budget::default();
    contacts_with_budget(
        first,
        second,
        tolerance_mm,
        cancel,
        &mut budget,
        CurvePairProof::Separation,
    )
}

pub fn validate_compound(
    paths: &[BezPath],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<CompoundTopology, PathValidationError> {
    validate_compound_with_join_proof(paths, tolerance_mm, cancel, JoinProof::ControlHull)
}

#[derive(Clone, Copy)]
pub(crate) enum JoinProof {
    AxisAligned,
    ControlHull,
}

pub(crate) fn validate_compound_with_join_proof(
    paths: &[BezPath],
    tolerance_mm: f64,
    cancel: &AtomicBool,
    proof: JoinProof,
) -> Result<CompoundTopology, PathValidationError> {
    validate_tolerance(tolerance_mm)?;
    let components = parse(paths, cancel)?;
    let mut budget = Budget::default();
    validate_contacts(&components, tolerance_mm, cancel, &mut budget, proof)?;
    topology(&components, cancel, &mut budget)
}

pub fn validate_equivalent_compound(
    source: &[BezPath],
    output: &[BezPath],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<CompoundTopology, PathValidationError> {
    let source_topology = validate_compound(source, tolerance_mm, cancel)?;
    validate_output_against(&source_topology, output, tolerance_mm, cancel)
}

pub(crate) fn validate_output_against(
    source_topology: &CompoundTopology,
    output: &[BezPath],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<CompoundTopology, PathValidationError> {
    let output_topology = validate_compound(output, tolerance_mm, cancel)?;
    if source_topology.components.len() != output_topology.components.len() {
        return Err(PathValidationError::Topology(
            "path operation changed the compound component count",
        ));
    }
    for (before, after) in source_topology
        .components
        .iter()
        .zip(&output_topology.components)
    {
        if before.closed != after.closed {
            return Err(PathValidationError::Topology(
                "path operation changed an open or closed component",
            ));
        }
        if before.closed
            && (before.winding_sign != after.winding_sign
                || before.nesting_depth != after.nesting_depth)
        {
            return Err(PathValidationError::Topology(
                "path operation changed winding or hole nesting",
            ));
        }
    }
    Ok(output_topology)
}

fn validate_tolerance(tolerance: f64) -> Result<(), PathValidationError> {
    if tolerance.is_finite() && (1e-12..=10.0).contains(&tolerance) {
        Ok(())
    } else {
        Err(PathValidationError::InvalidTolerance)
    }
}

fn validate_segment(segment: PathSeg) -> Result<(), PathValidationError> {
    let finite = match segment {
        PathSeg::Line(value) => [value.p0, value.p1].into_iter().all(finite_point),
        PathSeg::Quad(value) => [value.p0, value.p1, value.p2].into_iter().all(finite_point),
        PathSeg::Cubic(value) => [value.p0, value.p1, value.p2, value.p3]
            .into_iter()
            .all(finite_point),
    };
    if !finite {
        return Err(PathValidationError::InvalidPath {
            path: 0,
            element: 0,
            reason: "curve coordinates must be finite",
        });
    }
    if segment.eval(0.0).distance(segment.eval(1.0)) <= 1e-15 && matches!(segment, PathSeg::Line(_))
    {
        return Err(PathValidationError::InvalidPath {
            path: 0,
            element: 0,
            reason: "zero-length line is not a valid contour segment",
        });
    }
    Ok(())
}

fn finite_point(point: Point) -> bool {
    point.x.is_finite() && point.y.is_finite()
}

fn parse(paths: &[BezPath], cancel: &AtomicBool) -> Result<Vec<Component>, PathValidationError> {
    if paths.is_empty() || paths.len() > MAX_PATHS {
        return Err(PathValidationError::ResourceLimit(
            "compound validation requires 1 to 256 paths",
        ));
    }
    let mut components = Vec::new();
    let mut total_elements = 0usize;
    let mut total_segments = 0usize;
    for (path_index, path) in paths.iter().enumerate() {
        let mut current: Option<Component> = None;
        let mut point = None;
        let mut start = None;
        let mut subpath_index = 0usize;
        for (element_index, element) in path.elements().iter().copied().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err(PathValidationError::Cancelled);
            }
            total_elements += 1;
            if total_elements > MAX_ELEMENTS {
                return Err(PathValidationError::ResourceLimit(
                    "compound source exceeds 100000 path elements",
                ));
            }
            match element {
                PathEl::MoveTo(next) => {
                    if !finite_point(next) {
                        return invalid(path_index, element_index, "move coordinate is not finite");
                    }
                    finish_component(&mut current, &mut components)?;
                    let mut component_path = BezPath::new();
                    component_path.move_to(next);
                    current = Some(Component {
                        path_index,
                        subpath_index,
                        path: component_path,
                        segments: Vec::new(),
                        closed: false,
                    });
                    subpath_index += 1;
                    point = Some(next);
                    start = Some(next);
                }
                PathEl::LineTo(next) => {
                    let from = required_point(path_index, element_index, point)?;
                    add_segment(
                        &mut current,
                        PathSeg::Line(kurbo::Line::new(from, next)),
                        element,
                        path_index,
                        element_index,
                        &mut total_segments,
                    )?;
                    point = Some(next);
                }
                PathEl::QuadTo(control, next) => {
                    let from = required_point(path_index, element_index, point)?;
                    add_segment(
                        &mut current,
                        PathSeg::Quad(kurbo::QuadBez::new(from, control, next)),
                        element,
                        path_index,
                        element_index,
                        &mut total_segments,
                    )?;
                    point = Some(next);
                }
                PathEl::CurveTo(first, second, next) => {
                    let from = required_point(path_index, element_index, point)?;
                    add_segment(
                        &mut current,
                        PathSeg::Cubic(kurbo::CubicBez::new(from, first, second, next)),
                        element,
                        path_index,
                        element_index,
                        &mut total_segments,
                    )?;
                    point = Some(next);
                }
                PathEl::ClosePath => {
                    let from = required_point(path_index, element_index, point)?;
                    let first = start.ok_or(PathValidationError::InvalidPath {
                        path: path_index,
                        element: element_index,
                        reason: "close has no subpath start",
                    })?;
                    if from.distance(first) > 1e-15 {
                        let segment = PathSeg::Line(kurbo::Line::new(from, first));
                        validate_segment(segment).map_err(|_| {
                            PathValidationError::InvalidPath {
                                path: path_index,
                                element: element_index,
                                reason: "implicit close segment is invalid",
                            }
                        })?;
                        total_segments += 1;
                        if total_segments > MAX_SEGMENTS {
                            return Err(PathValidationError::ResourceLimit(
                                "compound source exceeds 100000 segments",
                            ));
                        }
                        let component =
                            current.as_mut().ok_or(PathValidationError::InvalidPath {
                                path: path_index,
                                element: element_index,
                                reason: "close has no active subpath",
                            })?;
                        component.segments.push(SegmentRecord {
                            location: SegmentLocation {
                                path_index,
                                subpath_index: component.subpath_index,
                                segment_index: component.segments.len(),
                                parameter: 0.0,
                            },
                            segment,
                        });
                    }
                    let component = current.as_mut().ok_or(PathValidationError::InvalidPath {
                        path: path_index,
                        element: element_index,
                        reason: "close has no active subpath",
                    })?;
                    component.path.close_path();
                    component.closed = true;
                    finish_component(&mut current, &mut components)?;
                    point = None;
                    start = None;
                }
            }
        }
        finish_component(&mut current, &mut components)?;
    }
    if components.is_empty() {
        return Err(PathValidationError::Topology(
            "compound contains no drawable components",
        ));
    }
    Ok(components)
}

fn invalid<T>(path: usize, element: usize, reason: &'static str) -> Result<T, PathValidationError> {
    Err(PathValidationError::InvalidPath {
        path,
        element,
        reason,
    })
}

fn required_point(
    path: usize,
    element: usize,
    point: Option<Point>,
) -> Result<Point, PathValidationError> {
    point.ok_or(PathValidationError::InvalidPath {
        path,
        element,
        reason: "drawing command must follow move",
    })
}

fn add_segment(
    current: &mut Option<Component>,
    segment: PathSeg,
    element: PathEl,
    path_index: usize,
    element_index: usize,
    total_segments: &mut usize,
) -> Result<(), PathValidationError> {
    validate_segment(segment).map_err(|_| PathValidationError::InvalidPath {
        path: path_index,
        element: element_index,
        reason: "curve is nonfinite or degenerate",
    })?;
    *total_segments += 1;
    if *total_segments > MAX_SEGMENTS {
        return Err(PathValidationError::ResourceLimit(
            "compound source exceeds 100000 segments",
        ));
    }
    let component = current.as_mut().ok_or(PathValidationError::InvalidPath {
        path: path_index,
        element: element_index,
        reason: "drawing command must follow move",
    })?;
    component.path.push(element);
    component.segments.push(SegmentRecord {
        location: SegmentLocation {
            path_index,
            subpath_index: component.subpath_index,
            segment_index: component.segments.len(),
            parameter: 0.0,
        },
        segment,
    });
    Ok(())
}

fn finish_component(
    current: &mut Option<Component>,
    components: &mut Vec<Component>,
) -> Result<(), PathValidationError> {
    if let Some(component) = current.take() {
        if component.segments.is_empty() {
            return Err(PathValidationError::Topology(
                "compound contains an empty move-only component",
            ));
        }
        components.push(component);
    }
    Ok(())
}

fn validate_contacts(
    components: &[Component],
    tolerance: f64,
    cancel: &AtomicBool,
    budget: &mut Budget,
    proof: JoinProof,
) -> Result<(), PathValidationError> {
    let mut entries = Vec::new();
    for (component_index, component) in components.iter().enumerate() {
        for (segment_index, segment) in component.segments.iter().enumerate() {
            validate_intra_segment(segment, tolerance, cancel, budget)?;
            entries.push(BroadPhaseEntry {
                component_index,
                segment_index,
                bounds: ParamCurveExtrema::bounding_box(&segment.segment).inset(tolerance),
            });
        }
    }
    let x_extent = entries
        .iter()
        .map(|entry| entry.bounds.x1)
        .fold(f64::NEG_INFINITY, f64::max)
        - entries
            .iter()
            .map(|entry| entry.bounds.x0)
            .fold(f64::INFINITY, f64::min);
    let y_extent = entries
        .iter()
        .map(|entry| entry.bounds.y1)
        .fold(f64::NEG_INFINITY, f64::max)
        - entries
            .iter()
            .map(|entry| entry.bounds.y0)
            .fold(f64::INFINITY, f64::min);
    let sweep_axis = if y_extent > x_extent {
        SweepAxis::Y
    } else {
        SweepAxis::X
    };
    entries.sort_by(|first, second| {
        sweep_axis
            .minimum(first.bounds)
            .total_cmp(&sweep_axis.minimum(second.bounds))
            .then(
                sweep_axis
                    .maximum(first.bounds)
                    .total_cmp(&sweep_axis.maximum(second.bounds)),
            )
            .then(first.component_index.cmp(&second.component_index))
            .then(first.segment_index.cmp(&second.segment_index))
    });

    let mut active: Vec<BroadPhaseEntry> = Vec::new();
    for current in entries {
        if cancel.load(Ordering::Relaxed) {
            return Err(PathValidationError::Cancelled);
        }
        active.retain(|candidate| {
            sweep_axis.maximum(candidate.bounds) >= sweep_axis.minimum(current.bounds)
        });
        for candidate in &active {
            budget.step(cancel)?;
            if candidate.bounds.y1 < current.bounds.y0
                || current.bounds.y1 < candidate.bounds.y0
                || candidate.bounds.intersect(current.bounds).area() <= 0.0
            {
                continue;
            }
            let same_component = candidate.component_index == current.component_index;
            let (first_entry, second_entry) =
                if same_component && candidate.segment_index > current.segment_index {
                    (current, *candidate)
                } else {
                    (*candidate, current)
                };
            let first =
                &components[first_entry.component_index].segments[first_entry.segment_index];
            let second =
                &components[second_entry.component_index].segments[second_entry.segment_index];
            let adjacent = same_component
                && (second_entry.segment_index == first_entry.segment_index + 1
                    || (components[first_entry.component_index].closed
                        && first_entry.segment_index == 0
                        && second_entry.segment_index + 1
                            == components[first_entry.component_index].segments.len()));
            validate_pair(first, second, adjacent, tolerance, cancel, budget, proof)?;
        }
        active.push(current);
    }
    Ok(())
}

fn validate_intra_segment(
    record: &SegmentRecord,
    tolerance: f64,
    cancel: &AtomicBool,
    budget: &mut Budget,
) -> Result<(), PathValidationError> {
    if matches!(record.segment, PathSeg::Line(_)) {
        return Ok(());
    }
    if record.segment.eval(0.0).distance(record.segment.eval(1.0)) <= tolerance {
        return Err(PathValidationError::Contact(PathContact {
            kind: ContactKind::Touch,
            first: located(record.location, 0.0),
            second: located(record.location, 1.0),
            point: Some(record.segment.eval(0.0)),
        }));
    }
    let mut cuts = vec![0.0];
    cuts.extend(record.segment.extrema().iter().copied());
    cuts.push(1.0);
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() <= 1e-12);
    for first in 0..cuts.len().saturating_sub(1) {
        for second in first + 1..cuts.len().saturating_sub(1) {
            budget.step(cancel)?;
            let a = record.segment.subsegment(cuts[first]..cuts[first + 1]);
            let b = record.segment.subsegment(cuts[second]..cuts[second + 1]);
            let contacts =
                contacts_with_budget(a, b, tolerance, cancel, budget, CurvePairProof::None)?;
            if let Some(contact) = contacts.into_iter().find(|contact| {
                !(second == first + 1 && expected_analytic_split_join(a, b, *contact, tolerance))
            }) {
                return Err(PathValidationError::Contact(PathContact {
                    kind: contact.kind,
                    first: located(
                        record.location,
                        remap(contact.first_parameter, cuts[first], cuts[first + 1]),
                    ),
                    second: located(
                        record.location,
                        remap(contact.second_parameter, cuts[second], cuts[second + 1]),
                    ),
                    point: contact.point,
                }));
            }
        }
    }
    Ok(())
}

fn expected_analytic_split_join(
    first: PathSeg,
    second: PathSeg,
    contact: SegmentContact,
    _tolerance: f64,
) -> bool {
    if contact.kind == ContactKind::Overlap {
        return false;
    }
    let join = first.eval(1.0);
    let first_bounds = ParamCurveExtrema::bounding_box(&first);
    let second_bounds = ParamCurveExtrema::bounding_box(&second);
    let separated_in_one_monotone_axis = axis_interiors_meet_only_at(
        first_bounds.x0,
        first_bounds.x1,
        second_bounds.x0,
        second_bounds.x1,
        join.x,
    ) || axis_interiors_meet_only_at(
        first_bounds.y0,
        first_bounds.y1,
        second_bounds.y0,
        second_bounds.y1,
        join.y,
    );
    separated_in_one_monotone_axis
        && join.distance(second.eval(0.0)) <= 1e-12
        && contact.first_parameter.is_finite()
        && contact.second_parameter.is_finite()
        && (0.0..=1.0).contains(&contact.first_parameter)
        && (0.0..=1.0).contains(&contact.second_parameter)
}

fn axis_interiors_meet_only_at(
    first_min: f64,
    first_max: f64,
    second_min: f64,
    second_max: f64,
    join: f64,
) -> bool {
    let overlap_min = first_min.max(second_min);
    let overlap_max = first_max.min(second_max);
    let scale = first_min
        .abs()
        .max(first_max.abs())
        .max(second_min.abs())
        .max(second_max.abs())
        .max(join.abs())
        .max(1.0);
    let ulp_band = scale * f64::EPSILON * 32.0;
    first_max - first_min > ulp_band
        && second_max - second_min > ulp_band
        && overlap_max <= overlap_min + ulp_band
        && (overlap_min - join).abs() <= ulp_band
        && (overlap_max - join).abs() <= ulp_band
}

fn remap(parameter: f64, start: f64, end: f64) -> f64 {
    start + parameter * (end - start)
}

fn located(mut location: SegmentLocation, parameter: f64) -> SegmentLocation {
    location.parameter = parameter;
    location
}

fn validate_pair(
    first: &SegmentRecord,
    second: &SegmentRecord,
    adjacent: bool,
    tolerance: f64,
    cancel: &AtomicBool,
    budget: &mut Budget,
    proof: JoinProof,
) -> Result<(), PathValidationError> {
    let contacts = if adjacent
        && (separated_at_join(first.segment, second.segment, proof)
            || separated_at_join(second.segment, first.segment, proof))
    {
        // Separated hulls rule out a shared interval. Still respect the
        // existing rejection of a full retrace within model tolerance.
        let Some(contact) = overlap(first.segment, second.segment, tolerance) else {
            return Ok(());
        };
        budget.contact()?;
        vec![contact]
    } else {
        let curve_proof = match (proof, adjacent) {
            (JoinProof::AxisAligned, _) => CurvePairProof::None,
            (JoinProof::ControlHull, true) => CurvePairProof::Join,
            (JoinProof::ControlHull, false) => CurvePairProof::Separation,
        };
        contacts_with_budget(
            first.segment,
            second.segment,
            tolerance,
            cancel,
            budget,
            curve_proof,
        )?
    };
    for contact in contacts {
        if adjacent && expected_join(first.segment, second.segment, contact) {
            continue;
        }
        return Err(PathValidationError::Contact(PathContact {
            kind: contact.kind,
            first: located(first.location, contact.first_parameter),
            second: located(second.location, contact.second_parameter),
            point: contact.point,
        }));
    }
    Ok(())
}

fn separated_at_join(first: PathSeg, second: PathSeg, proof: JoinProof) -> bool {
    let join = first.end();
    if join != second.start() {
        return false;
    }
    let before = controls_before_end(first);
    let after = controls_before_end(second.reverse());
    if projections_separate(before.map(|p| p.x), after.map(|p| p.x), join.x)
        || projections_separate(before.map(|p| p.y), after.map(|p| p.y), join.y)
    {
        return true;
    }
    if matches!(proof, JoinProof::AxisAligned) {
        return false;
    }
    [join - before[2], after[2] - join].iter().any(|&axis| {
        before
            .iter()
            .all(|&point| strictly_positive_projection(join - point, axis))
            && after
                .iter()
                .all(|&point| strictly_positive_projection(point - join, axis))
    })
}

fn projections_separate(first: [f64; 3], second: [f64; 3], join: f64) -> bool {
    let separated = |below: &[f64; 3], above: &[f64; 3]| {
        below.iter().all(|&p| p <= join)
            && above.iter().all(|&p| p >= join)
            // The remote endpoint has positive weight everywhere except at
            // the join. Its strict sign lets the opposite hull lie on the line.
            && (below[0] < join || above[0] > join)
    };
    separated(&first, &second) || separated(&second, &first)
}

fn controls_before_end(segment: PathSeg) -> [Point; 3] {
    match segment {
        PathSeg::Line(line) => [line.p0; 3],
        PathSeg::Quad(quad) => [quad.p0, quad.p1, quad.p1],
        PathSeg::Cubic(cubic) => [cubic.p0, cubic.p1, cubic.p2],
    }
}

fn project_segment(segment: PathSeg, mut project: impl FnMut(Point) -> Point) -> PathSeg {
    match segment {
        PathSeg::Line(line) => Line::new(project(line.p0), project(line.p1)).into(),
        PathSeg::Quad(quad) => {
            QuadBez::new(project(quad.p0), project(quad.p1), project(quad.p2)).into()
        }
        PathSeg::Cubic(cubic) => CubicBez::new(
            project(cubic.p0),
            project(cubic.p1),
            project(cubic.p2),
            project(cubic.p3),
        )
        .into(),
    }
}

fn strictly_positive_projection(relative: Vec2, axis: Vec2) -> bool {
    // Strict, well-conditioned projections separate the Bézier hulls everywhere
    // except their shared end. This threshold only accounts for rounding.
    let x = relative.x * axis.x;
    let y = relative.y * axis.y;
    let scale = x.abs() + y.abs();
    scale.is_finite() && x + y > 64.0 * f64::EPSILON * scale
}

fn expected_join(first: PathSeg, second: PathSeg, contact: SegmentContact) -> bool {
    if contact.kind == ContactKind::Overlap
        || !contact.first_parameter.is_finite()
        || !contact.second_parameter.is_finite()
        || !(0.0..=1.0).contains(&contact.first_parameter)
        || !(0.0..=1.0).contains(&contact.second_parameter)
    {
        return false;
    }
    let forward_join = first.eval(1.0);
    let closed_join = first.eval(0.0);
    let forward_points_match = points_equal_at_ulp(forward_join, second.eval(0.0));
    let closed_points_match = points_equal_at_ulp(closed_join, second.eval(1.0));
    let exact_forward_parameters = contact.kind != ContactKind::Ambiguous
        && contact.first_parameter >= 1.0 - 1e-12
        && contact.second_parameter <= 1e-12;
    let exact_closed_parameters = contact.kind != ContactKind::Ambiguous
        && contact.first_parameter <= 1e-12
        && contact.second_parameter >= 1.0 - 1e-12;
    let forward = forward_points_match && exact_forward_parameters;
    let closed = closed_points_match && exact_closed_parameters;
    forward || closed
}

fn points_equal_at_ulp(first: Point, second: Point) -> bool {
    let scale = first
        .x
        .abs()
        .max(first.y.abs())
        .max(second.x.abs())
        .max(second.y.abs())
        .max(1.0);
    first.distance(second) <= scale * f64::EPSILON * 32.0
}

enum CurvePairProof {
    None,
    Join,
    Separation,
}

fn contacts_with_budget(
    first: PathSeg,
    second: PathSeg,
    tolerance: f64,
    cancel: &AtomicBool,
    budget: &mut Budget,
    proof: CurvePairProof,
) -> Result<Vec<SegmentContact>, PathValidationError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(PathValidationError::Cancelled);
    }
    if let Some(pair) = collinear::ProjectedPair::new(first, second, tolerance) {
        budget.step(cancel)?;
        let contact = pair.contact(first, second, tolerance);
        if contact.is_some() {
            budget.contact()?;
        }
        return Ok(contact.into_iter().collect());
    }
    if let Some(contact) = overlap(first, second, tolerance) {
        budget.contact()?;
        return Ok(vec![contact]);
    }
    if let (PathSeg::Line(first_line), PathSeg::Line(second_line)) = (first, second) {
        budget.step(cancel)?;
        let first_vector = first_line.p1 - first_line.p0;
        let second_vector = second_line.p1 - second_line.p0;
        let denominator = cross(first_vector, second_vector);
        if denominator.abs() <= 1e-15 {
            for (first_parameter, first_point) in [(0.0, first_line.p0), (1.0, first_line.p1)] {
                for (second_parameter, second_point) in
                    [(0.0, second_line.p0), (1.0, second_line.p1)]
                {
                    if first_point.distance(second_point) <= tolerance {
                        budget.contact()?;
                        return Ok(vec![SegmentContact {
                            kind: ContactKind::Touch,
                            first_parameter,
                            second_parameter,
                            point: Some(Point::new(
                                (first_point.x + second_point.x) * 0.5,
                                (first_point.y + second_point.y) * 0.5,
                            )),
                        }]);
                    }
                }
            }
            return Ok(Vec::new());
        }
        let between_starts = second_line.p0 - first_line.p0;
        let first_parameter = cross(between_starts, second_vector) / denominator;
        let second_parameter = cross(between_starts, first_vector) / denominator;
        let parameter_slack = 1e-12;
        if !(-parameter_slack..=1.0 + parameter_slack).contains(&first_parameter)
            || !(-parameter_slack..=1.0 + parameter_slack).contains(&second_parameter)
        {
            return Ok(Vec::new());
        }
        budget.contact()?;
        let first_parameter = first_parameter.clamp(0.0, 1.0);
        let second_parameter = second_parameter.clamp(0.0, 1.0);
        return Ok(vec![classify(
            first,
            second,
            first_parameter,
            second_parameter,
            tolerance,
        )]);
    }
    if let PathSeg::Line(line) = second {
        return curve_line_contacts(first, line, true, tolerance, cancel, budget);
    }
    if let PathSeg::Line(line) = first {
        return curve_line_contacts(second, line, false, tolerance, cancel, budget);
    }
    if matches!(proof, CurvePairProof::Separation)
        && (projection::separates(first, second, tolerance)
            || subdivision::separates(
                first,
                second,
                tolerance,
                cancel,
                &mut budget.separation_work,
            )?)
    {
        budget.step(cancel)?;
        return Ok(Vec::new());
    }
    let mut candidates = Vec::new();
    intersect_recursive(
        first,
        second,
        0.0,
        1.0,
        0.0,
        1.0,
        tolerance,
        0,
        budget,
        &mut candidates,
        cancel,
    )?;
    if candidates
        .iter()
        .any(|(first, second)| !first.is_finite() || !second.is_finite())
    {
        budget.contact()?;
        return Ok(vec![ambiguous(f64::NAN, f64::NAN)]);
    }
    if matches!(proof, CurvePairProof::Join)
        && join::certify(first, second, &candidates, tolerance, cancel, budget)?
    {
        return Ok(Vec::new());
    }
    coalesce(&mut candidates, first, tolerance);
    let mut result = Vec::new();
    for (first_parameter, second_parameter) in candidates {
        budget.step(cancel)?;
        let contact = classify(first, second, first_parameter, second_parameter, tolerance);
        budget.contact()?;
        result.push(contact);
    }
    result.sort_by(|a, b| {
        a.first_parameter
            .total_cmp(&b.first_parameter)
            .then(a.second_parameter.total_cmp(&b.second_parameter))
    });
    Ok(result)
}

fn curve_line_contacts(
    curve: PathSeg,
    line: Line,
    curve_first: bool,
    tolerance: f64,
    cancel: &AtomicBool,
    budget: &mut Budget,
) -> Result<Vec<SegmentContact>, PathValidationError> {
    let mut result = Vec::new();
    let parameter_range = -1e-12..=1.0 + 1e-12;
    let classify_contact = |curve_t: f64, line_t: f64| {
        let curve_t = curve_t.clamp(0.0, 1.0);
        let line_t = line_t.clamp(0.0, 1.0);
        if curve_first {
            classify(curve, line.into(), curve_t, line_t, tolerance)
        } else {
            classify(line.into(), curve, line_t, curve_t, tolerance)
        }
    };
    for hit in curve.intersect_line(line) {
        budget.step(cancel)?;
        if parameter_range.contains(&hit.segment_t) && parameter_range.contains(&hit.line_t) {
            budget.contact()?;
            result.push(classify_contact(hit.segment_t, hit.line_t));
        }
    }

    let along = line.p1 - line.p0;
    let length = along.hypot();
    let unit = along / length;
    let mut scale: f64 = 0.0;
    let signed = project_segment(curve, |point| {
        let relative = point - line.p0;
        let x = unit.x * relative.y;
        let y = unit.y * relative.x;
        scale = scale.max(x.abs() + y.abs());
        Point::new(0.0, x - y)
    });
    if !scale.is_finite() || scale == 0.0 {
        return Ok(result);
    }
    let rounding = scale * 64.0 * f64::EPSILON;
    // Intersections with a double root can be lost in the cubic solver.
    // Check stationary signed distances at rounding scale, not at model tolerance.
    for t in signed.extrema() {
        budget.step(cancel)?;
        let distance = signed.eval(t).y.abs();
        if !distance.is_finite() || distance > rounding {
            continue;
        }
        let point = curve.eval(t);
        let line_t = (point - line.p0).dot(unit) / length;
        if !parameter_range.contains(&line_t)
            || point.distance(line.eval(line_t.clamp(0.0, 1.0))) > tolerance
        {
            continue;
        }
        if result.iter().any(|hit| {
            let known_t = if curve_first {
                hit.first_parameter
            } else {
                hit.second_parameter
            };
            (known_t - t).abs() <= 1e-7 && curve.eval(known_t).distance(point) <= tolerance
        }) {
            continue;
        }
        budget.contact()?;
        result.push(classify_contact(t, line_t));
    }
    Ok(result)
}

#[allow(clippy::too_many_arguments)]
fn intersect_recursive(
    first: PathSeg,
    second: PathSeg,
    first_start: f64,
    first_end: f64,
    second_start: f64,
    second_end: f64,
    tolerance: f64,
    depth: u8,
    budget: &mut Budget,
    result: &mut Vec<(f64, f64)>,
    cancel: &AtomicBool,
) -> Result<(), PathValidationError> {
    budget.step(cancel)?;
    let first_curve_bounds = ParamCurveExtrema::bounding_box(&first);
    let second_curve_bounds = ParamCurveExtrema::bounding_box(&second);
    let first_bounds = first_curve_bounds.inset(tolerance);
    let second_bounds = second_curve_bounds.inset(tolerance);
    if first_bounds.intersect(second_bounds).area() <= 0.0 {
        return Ok(());
    }
    let scale = first_curve_bounds
        .width()
        .max(first_curve_bounds.height())
        .max(second_curve_bounds.width())
        .max(second_curve_bounds.height());
    if scale <= tolerance {
        result.push((
            (first_start + first_end) * 0.5,
            (second_start + second_end) * 0.5,
        ));
        return Ok(());
    }
    if depth >= MAX_DEPTH {
        result.push((f64::NAN, f64::NAN));
        return Ok(());
    }
    let first_middle = (first_start + first_end) * 0.5;
    let second_middle = (second_start + second_end) * 0.5;
    let first_halves = [
        (first.subsegment(0.0..0.5), first_start, first_middle),
        (first.subsegment(0.5..1.0), first_middle, first_end),
    ];
    let second_halves = [
        (second.subsegment(0.0..0.5), second_start, second_middle),
        (second.subsegment(0.5..1.0), second_middle, second_end),
    ];
    for (first_half, next_first_start, next_first_end) in first_halves {
        for (second_half, next_second_start, next_second_end) in second_halves {
            intersect_recursive(
                first_half,
                second_half,
                next_first_start,
                next_first_end,
                next_second_start,
                next_second_end,
                tolerance,
                depth + 1,
                budget,
                result,
                cancel,
            )?;
        }
    }
    Ok(())
}

fn coalesce(candidates: &mut Vec<(f64, f64)>, segment: PathSeg, tolerance: f64) {
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    candidates.dedup_by(|a, b| segment.eval(a.0).distance(segment.eval(b.0)) <= tolerance);
}

fn classify(
    first: PathSeg,
    second: PathSeg,
    first_parameter: f64,
    second_parameter: f64,
    tolerance: f64,
) -> SegmentContact {
    let first_point = first.eval(first_parameter);
    let second_point = second.eval(second_parameter);
    if first_point.distance(second_point) > tolerance * 2.0 {
        return SegmentContact {
            kind: ContactKind::Ambiguous,
            first_parameter,
            second_parameter,
            point: None,
        };
    }
    let Some(first_tangent) = stable_tangent(first, first_parameter) else {
        return ambiguous(first_parameter, second_parameter);
    };
    let Some(second_tangent) = stable_tangent(second, second_parameter) else {
        return ambiguous(first_parameter, second_parameter);
    };
    let determinant = cross(first_tangent, second_tangent).abs();
    let kind = if determinant > 1e-3 {
        ContactKind::Cross
    } else {
        let delta = 1e-4;
        let low = (first_parameter - delta).max(0.0);
        let high = (first_parameter + delta).min(1.0);
        if low == first_parameter || high == first_parameter {
            ContactKind::Touch
        } else {
            let before = signed_side(second, first.eval(low));
            let after = signed_side(second, first.eval(high));
            if before.abs() <= tolerance * 0.1 || after.abs() <= tolerance * 0.1 {
                ContactKind::Touch
            } else if before.is_sign_positive() != after.is_sign_positive() {
                ContactKind::Cross
            } else {
                ContactKind::Touch
            }
        }
    };
    SegmentContact {
        kind,
        first_parameter,
        second_parameter,
        point: Some(Point::new(
            (first_point.x + second_point.x) * 0.5,
            (first_point.y + second_point.y) * 0.5,
        )),
    }
}

fn ambiguous(first_parameter: f64, second_parameter: f64) -> SegmentContact {
    SegmentContact {
        kind: ContactKind::Ambiguous,
        first_parameter,
        second_parameter,
        point: None,
    }
}

fn stable_tangent(segment: PathSeg, parameter: f64) -> Option<Vec2> {
    let derivative = match segment {
        PathSeg::Line(line) => line.p1 - line.p0,
        PathSeg::Quad(quad) => {
            ((quad.p1 - quad.p0) * (1.0 - parameter) + (quad.p2 - quad.p1) * parameter) * 2.0
        }
        PathSeg::Cubic(cubic) => {
            let remaining = 1.0 - parameter;
            ((cubic.p1 - cubic.p0) * remaining * remaining
                + (cubic.p2 - cubic.p1) * 2.0 * remaining * parameter
                + (cubic.p3 - cubic.p2) * parameter * parameter)
                * 3.0
        }
    };
    let length = derivative.hypot();
    if length.is_finite() && length > 1e-12 {
        return Some(derivative / length);
    }
    for step in [1e-8, 1e-7, 1e-6, 1e-5, 1e-4, 1e-3] {
        let low = (parameter - step).max(0.0);
        let high = (parameter + step).min(1.0);
        let tangent = segment.eval(high) - segment.eval(low);
        let length = tangent.hypot();
        if length.is_finite() && length > 1e-12 {
            return Some(tangent / length);
        }
    }
    None
}

fn signed_side(segment: PathSeg, point: Point) -> f64 {
    let nearest = segment.nearest(point, 1e-6);
    let parameter = nearest.t.clamp(0.0, 1.0);
    stable_tangent(segment, parameter).map_or(0.0, |tangent| {
        cross(tangent, point - segment.eval(parameter))
    })
}

fn cross(first: Vec2, second: Vec2) -> f64 {
    first.x * second.y - first.y * second.x
}

fn overlap(first: PathSeg, second: PathSeg, tolerance: f64) -> Option<SegmentContact> {
    if let (PathSeg::Line(first), PathSeg::Line(second)) = (first, second) {
        let first_vector = first.p1 - first.p0;
        let second_vector = second.p1 - second.p0;
        let length = first_vector.hypot();
        if length > 0.0
            && second_vector.hypot() > 0.0
            && cross(first_vector / length, second_vector / second_vector.hypot()).abs() <= 1e-9
            && cross(first_vector / length, second.p0 - first.p0).abs() <= tolerance
        {
            let denominator = first_vector.dot(first_vector);
            let start = (second.p0 - first.p0).dot(first_vector) / denominator;
            let end = (second.p1 - first.p0).dot(first_vector) / denominator;
            let overlap_start = 0.0_f64.max(start.min(end));
            let overlap_end = 1.0_f64.min(start.max(end));
            if (overlap_end - overlap_start) * length > tolerance {
                return Some(SegmentContact {
                    kind: ContactKind::Overlap,
                    first_parameter: (overlap_start + overlap_end) * 0.5,
                    second_parameter: 0.5,
                    point: Some(first.p0 + first_vector * ((overlap_start + overlap_end) * 0.5)),
                });
            }
        }
    }
    let same = [0.0, 0.25, 0.5, 0.75, 1.0]
        .into_iter()
        .all(|parameter| first.eval(parameter).distance(second.eval(parameter)) <= tolerance);
    let reverse = [0.0, 0.25, 0.5, 0.75, 1.0]
        .into_iter()
        .all(|parameter| first.eval(parameter).distance(second.eval(1.0 - parameter)) <= tolerance);
    (same || reverse).then(|| SegmentContact {
        kind: ContactKind::Overlap,
        first_parameter: 0.5,
        second_parameter: 0.5,
        point: Some(first.eval(0.5)),
    })
}

fn topology(
    components: &[Component],
    cancel: &AtomicBool,
    budget: &mut Budget,
) -> Result<CompoundTopology, PathValidationError> {
    let mut result = Vec::with_capacity(components.len());
    for component in components {
        budget.step(cancel)?;
        let area = component.path.area();
        let winding_sign = if component.closed {
            if !area.is_finite() || area.abs() <= 1e-15 {
                return Err(PathValidationError::Topology(
                    "closed path has zero or indeterminate signed area",
                ));
            }
            if area.is_sign_positive() {
                1
            } else {
                -1
            }
        } else {
            0
        };
        let representative = component.segments[0].segment.eval(0.5);
        let mut nesting_depth = 0;
        if component.closed {
            for other in components {
                if std::ptr::eq(component, other) || !other.closed {
                    continue;
                }
                budget.step(cancel)?;
                if other.path.winding(representative) != 0 {
                    nesting_depth += 1;
                }
            }
        }
        result.push(ComponentTopology {
            path_index: component.path_index,
            subpath_index: component.subpath_index,
            closed: component.closed,
            winding_sign,
            nesting_depth,
        });
    }
    Ok(CompoundTopology { components: result })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{CubicBez, Line, QuadBez};

    fn cancel() -> AtomicBool {
        AtomicBool::new(false)
    }

    fn rectangle(min: (f64, f64), max: (f64, f64), clockwise: bool) -> BezPath {
        let points = if clockwise {
            vec![min, (min.0, max.1), max, (max.0, min.1)]
        } else {
            vec![min, (max.0, min.1), max, (min.0, max.1)]
        };
        let mut path = BezPath::new();
        path.move_to(points[0]);
        for point in &points[1..] {
            path.line_to(*point);
        }
        path.close_path();
        path
    }

    #[test]
    fn classifies_cross_touch_overlap_and_near_contact() {
        let crossing = segment_contacts(
            Line::new((0., 0.), (10., 10.)).into(),
            Line::new((0., 10.), (10., 0.)).into(),
            1e-6,
            &cancel(),
        )
        .unwrap();
        assert_eq!(crossing[0].kind, ContactKind::Cross);

        let tangent = segment_contacts(
            QuadBez::new((0., 1.), (1., -1.), (2., 1.)).into(),
            Line::new((0., 0.), (2., 0.)).into(),
            1e-6,
            &cancel(),
        )
        .unwrap();
        assert!(tangent
            .iter()
            .any(|contact| contact.kind == ContactKind::Touch));

        let overlap = segment_contacts(
            Line::new((0., 0.), (10., 0.)).into(),
            Line::new((4., 0.), (8., 0.)).into(),
            1e-6,
            &cancel(),
        )
        .unwrap();
        assert_eq!(overlap[0].kind, ContactKind::Overlap);

        let separate = segment_contacts(
            Line::new((0., 0.), (10., 0.)).into(),
            Line::new((0., 0.01), (10., 0.01)).into(),
            1e-4,
            &cancel(),
        )
        .unwrap();
        assert!(separate.is_empty());
    }

    #[test]
    fn collinear_overlap_resolves_original_parameters_across_degrees_and_poses() {
        use kurbo::Affine;

        let first = [
            PathSeg::from(Line::new((0., 0.), (10., 0.))),
            PathSeg::from(QuadBez::new((0., 0.), (2., 0.), (10., 0.))),
        ];
        let second = [
            PathSeg::from(Line::new((7., 0.), (12., 0.))),
            PathSeg::from(CubicBez::new((7., 0.), (7.25, 0.), (8., 0.), (12., 0.))),
        ];
        for transform in [
            Affine::IDENTITY,
            Affine::translate((10000., 20000.)) * Affine::rotate(0.27),
        ] {
            let expected = transform * Point::new(8.5, 0.0);
            for a in first {
                for b in second {
                    let (a, b) = (transform * a, transform * b);
                    for (a, b) in [(a, b), (b.reverse(), a.reverse())] {
                        let hits = segment_contacts(a, b, 0.001, &cancel()).unwrap();
                        let [hit] = hits.as_slice() else {
                            panic!("expected one overlap witness, got {}", hits.len());
                        };
                        assert_eq!(hit.kind, ContactKind::Overlap);
                        assert!(hit.point.unwrap().distance(expected) < 1e-9);
                        assert!(a.eval(hit.first_parameter).distance(expected) < 1e-9);
                        assert!(b.eval(hit.second_parameter).distance(expected) < 1e-9);
                    }
                }
            }
        }
    }

    #[test]
    fn collinear_intervals_use_actual_curve_extent() {
        let curve = QuadBez::new((3., 0.), (-5., 0.), (3., 0.)).into();
        let line = Line::new((-2., 0.), (0., 0.)).into();
        let hits = segment_contacts(line, curve, 0.001, &cancel()).unwrap();
        assert_eq!(hits.len(), 1);
        let hit = hits[0];
        let expected = Point::new(-0.5, 0.0);
        assert_eq!(hit.kind, ContactKind::Overlap);
        assert!(line.eval(hit.first_parameter).distance(expected) < 1e-10);
        assert!(curve.eval(hit.second_parameter).distance(expected) < 1e-10);

        let beyond_curve = Line::new((-4., 0.), (-2., 0.)).into();
        assert!(segment_contacts(beyond_curve, curve, 0.001, &cancel())
            .unwrap()
            .is_empty());
        let distinct_support: PathSeg = CubicBez::new(
            (-1.5, 0.0001),
            (-1.25, 0.0001),
            (-1., 0.0001),
            (-0.75, 0.0001),
        )
        .into();
        for x in [0.0, 1e11] {
            let translate = kurbo::Affine::translate((x, 0.0));
            assert!(segment_contacts(
                translate * line,
                translate * distinct_support,
                0.001,
                &cancel()
            )
            .unwrap()
            .is_empty());
        }
    }

    #[test]
    fn collinear_adjacent_segments_allow_only_the_shared_end() {
        let mut line = BezPath::new();
        line.move_to((0., 0.));
        line.line_to((10., 0.));

        let mut continuation = line.clone();
        // The second handle lies behind the join, but the derivative is
        // strictly positive. The curve image starts at x=10.
        continuation.curve_to((16., 0.), (9., 0.), (18., 0.));
        let mut retrace = line.clone();
        retrace.curve_to((9., 0.), (8., 0.), (7., 0.));
        for proof in [JoinProof::AxisAligned, JoinProof::ControlHull] {
            for path in [continuation.clone(), continuation.reverse_subpaths()] {
                validate_compound_with_join_proof(&[path], 0.001, &cancel(), proof).unwrap();
            }
            for path in [retrace.clone(), retrace.reverse_subpaths()] {
                assert!(matches!(
                    validate_compound_with_join_proof(&[path], 0.001, &cancel(), proof),
                    Err(PathValidationError::Contact(PathContact {
                        kind: ContactKind::Overlap,
                        ..
                    }))
                ));
            }
        }

        let mut separate = BezPath::new();
        separate.move_to((10., 0.));
        separate.push(continuation.elements()[2]);
        assert!(matches!(
            validate_compound(&[line, separate], 0.001, &cancel()),
            Err(PathValidationError::Contact(PathContact {
                kind: ContactKind::Touch,
                ..
            }))
        ));
    }

    #[test]
    fn a_collinear_turn_reports_overlap_within_one_segment() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.quad_to((10., 0.), (5., 0.));
        let Err(PathValidationError::Contact(contact)) =
            validate_compound(std::slice::from_ref(&path), 0.001, &cancel())
        else {
            panic!("expected a contact on the two sides of the turn");
        };
        assert_eq!(contact.kind, ContactKind::Overlap);
        assert_eq!(contact.first.segment_index, contact.second.segment_index);
        assert!(contact.first.parameter < 2.0 / 3.0 && contact.second.parameter > 2.0 / 3.0);
        let segment = path.segments().next().unwrap();
        let witness = Point::new(35.0 / 6.0, 0.0);
        assert!(segment.eval(contact.first.parameter).distance(witness) < 1e-10);
        assert!(segment.eval(contact.second.parameter).distance(witness) < 1e-10);
    }

    #[test]
    fn adjacent_endpoints_are_allowed_but_bow_tie_is_not() {
        validate_compound(&[rectangle((0., 0.), (10., 10.), false)], 1e-6, &cancel()).unwrap();
        let mut bow = BezPath::new();
        bow.move_to((0., 0.));
        bow.line_to((10., 10.));
        bow.line_to((0., 10.));
        bow.line_to((10., 0.));
        bow.close_path();
        assert!(matches!(
            validate_compound(&[bow], 1e-6, &cancel()),
            Err(PathValidationError::Contact(PathContact {
                kind: ContactKind::Cross,
                ..
            }))
        ));
    }

    #[test]
    fn adjacent_arc_line_tangent_is_valid_but_nonadjacent_touch_is_not() {
        let kappa = 0.552_284_749_830_793_6;
        let mut tangent_join = BezPath::new();
        tangent_join.move_to((0.0, 1.0));
        tangent_join.curve_to((kappa, 1.0), (1.0, kappa), (1.0, 0.0));
        tangent_join.line_to((2.0, 0.0));
        validate_compound(&[tangent_join], 1e-6, &cancel()).unwrap();

        let mut first = BezPath::new();
        first.move_to((0.0, 0.0));
        first.line_to((1.0, 0.0));
        let mut second = BezPath::new();
        second.move_to((1.0, 0.0));
        second.line_to((2.0, 0.0));
        assert!(matches!(
            validate_compound(&[first, second], 1e-6, &cancel()),
            Err(PathValidationError::Contact(_))
        ));
    }

    #[test]
    fn oblique_shared_join_is_valid_when_both_axis_projections_overlap() {
        use kurbo::Affine;

        let mut path = BezPath::new();
        path.move_to((1., -4.));
        path.curve_to((-4., 1.), (-1., -1.), (0., 0.));
        path.curve_to((1., 1.), (-1., 4.), (4., -1.));
        assert!(matches!(
            validate_compound_with_join_proof(
                std::slice::from_ref(&path),
                0.001,
                &cancel(),
                JoinProof::AxisAligned
            ),
            Err(PathValidationError::Contact(_))
        ));
        for candidate in [
            path.clone(),
            path.reverse_subpaths(),
            Affine::translate((500., 300.)) * path.clone(),
            Affine::rotate(0.15) * path,
        ] {
            assert_eq!(
                validate_compound(&[candidate], 0.001, &cancel())
                    .unwrap()
                    .components
                    .len(),
                1
            );
        }
    }

    #[test]
    fn axis_projection_of_a_line_does_not_hide_another_crossing_or_touch() {
        // Both curves cross or touch the line again at their midpoint.
        for (first, second, end, kind) in [
            ((9., 6.), (3., -6.), (2., 0.), ContactKind::Cross),
            ((9., 1.), (4., -2.), (2., 3.), ContactKind::Touch),
        ] {
            let mut path = BezPath::new();
            path.move_to((0., 0.));
            path.line_to((10., 0.));
            path.curve_to(first, second, end);
            for proof in [JoinProof::AxisAligned, JoinProof::ControlHull] {
                let result = validate_compound_with_join_proof(
                    std::slice::from_ref(&path),
                    0.001,
                    &cancel(),
                    proof,
                );
                assert!(
                    matches!(result, Err(PathValidationError::Contact(contact)) if contact.kind == kind)
                );
            }
        }
    }

    #[test]
    fn certified_join_still_refuses_retracing_within_tolerance() {
        let mut path = BezPath::new();
        path.move_to((-0.0001, 5.));
        path.curve_to((-0.0001, 2.5), (-0.0001, 0.), (0., 0.));
        path.curve_to((0.0001, 0.), (0.0001, 2.5), (0.0001, 5.));
        assert!(matches!(
            validate_compound(&[path], 0.001, &cancel()),
            Err(PathValidationError::Contact(PathContact {
                kind: ContactKind::Overlap,
                ..
            }))
        ));
    }

    #[test]
    fn cubic_self_loop_is_rejected() {
        let mut looped = BezPath::new();
        looped.move_to((0., 0.));
        looped.curve_to((10., 15.), (-10., 15.), (0., 0.));
        looped.line_to((20., 0.));
        assert!(validate_compound(&[looped], 1e-5, &cancel()).is_err());
    }

    #[test]
    fn analytic_split_exception_rejects_near_join_backtracking_loop() {
        let incoming: PathSeg = Line::new((0.0, 0.0), (1.0, 1.0)).into();
        let backtracking: PathSeg = Line::new((1.0, 1.0), (0.5, 0.5)).into();
        let candidate = SegmentContact {
            kind: ContactKind::Ambiguous,
            first_parameter: 1.0 - 1e-9,
            second_parameter: 1e-9,
            point: None,
        };
        assert!(!expected_analytic_split_join(
            incoming,
            backtracking,
            candidate,
            1e-6
        ));
    }

    #[test]
    fn preserves_hole_nesting_and_winding() {
        let source = vec![
            rectangle((0., 0.), (20., 20.), false),
            rectangle((5., 5.), (15., 15.), true),
        ];
        let same = validate_equivalent_compound(&source, &source, 1e-6, &cancel()).unwrap();
        assert_eq!(same.components[0].nesting_depth, 0);
        assert_eq!(same.components[1].nesting_depth, 1);

        let reversed_hole = vec![
            rectangle((0., 0.), (20., 20.), false),
            rectangle((5., 5.), (15., 15.), false),
        ];
        assert!(matches!(
            validate_equivalent_compound(&source, &reversed_hole, 1e-6, &cancel()),
            Err(PathValidationError::Topology(_))
        ));
    }

    #[test]
    fn separate_nested_components_are_not_mistaken_for_contacts() {
        let topology = validate_compound(
            &[
                rectangle((0., 0.), (20., 20.), false),
                rectangle((5., 5.), (15., 15.), true),
            ],
            1e-6,
            &cancel(),
        )
        .unwrap();
        assert_eq!(topology.components.len(), 2);
    }

    #[test]
    fn exact_quadratic_and_cubic_sources_remain_supported() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.quad_to((5., 3.), (10., 0.));
        path.curve_to((12., -2.), (18., -2.), (20., 0.));
        let topology = validate_compound(&[path], 1e-6, &cancel()).unwrap();
        assert!(!topology.components[0].closed);

        let contacts = segment_contacts(
            CubicBez::new((0., 0.), (3., 0.), (7., 0.), (10., 0.)).into(),
            Line::new((5., -2.), (5., 2.)).into(),
            1e-6,
            &cancel(),
        )
        .unwrap();
        assert_eq!(contacts[0].kind, ContactKind::Cross);
    }

    #[test]
    fn cancellation_and_invalid_tolerance_fail_before_publication() {
        let stopped = AtomicBool::new(true);
        let line = Line::new((0., 0.), (10., 0.)).into();
        assert_eq!(
            segment_contacts(line, line, 0.001, &stopped),
            Err(PathValidationError::Cancelled)
        );
        assert_eq!(
            validate_compound(&[rectangle((0., 0.), (1., 1.), false)], 1e-6, &stopped),
            Err(PathValidationError::Cancelled)
        );
        assert_eq!(
            validate_compound(&[rectangle((0., 0.), (1., 1.), false)], f64::NAN, &cancel()),
            Err(PathValidationError::InvalidTolerance)
        );
    }

    #[test]
    fn source_element_budget_is_checked_during_parse() {
        let mut oversized = BezPath::new();
        oversized.move_to((0.0, 0.0));
        for index in 0..MAX_ELEMENTS {
            oversized.line_to((index as f64 + 1.0, 0.0));
        }
        assert_eq!(
            validate_compound(&[oversized], 1e-6, &cancel()),
            Err(PathValidationError::ResourceLimit(
                "compound source exceeds 100000 path elements"
            ))
        );
    }

    #[test]
    fn sweep_broadphase_accepts_1500_sparse_segments_within_work_budget() {
        let mut horizontal = BezPath::new();
        for index in 0..1_500 {
            let x = index as f64 * 10.0;
            horizontal.move_to((x, 0.0));
            horizontal.line_to((x + 1.0, 0.0));
        }
        let topology = validate_compound(&[horizontal], 1e-6, &cancel()).unwrap();
        assert_eq!(topology.components.len(), 1_500);

        let mut vertical = BezPath::new();
        for index in 0..1_500 {
            let y = index as f64 * 10.0;
            vertical.move_to((0.0, y));
            vertical.line_to((0.0, y + 1.0));
        }
        let topology = validate_compound(&[vertical], 1e-6, &cancel()).unwrap();
        assert_eq!(topology.components.len(), 1_500);
    }

    #[test]
    fn sweep_broadphase_still_reports_crossing_among_sparse_segments() {
        let mut sparse = BezPath::new();
        for index in 0..1_500 {
            let x = index as f64 * 10.0;
            sparse.move_to((x, 0.0));
            sparse.line_to((x + 1.0, 0.0));
        }
        sparse.move_to((500.5, -1.0));
        sparse.line_to((500.5, 1.0));
        assert!(matches!(
            validate_compound(&[sparse], 1e-6, &cancel()),
            Err(PathValidationError::Contact(PathContact {
                kind: ContactKind::Cross,
                ..
            }))
        ));
    }
}
