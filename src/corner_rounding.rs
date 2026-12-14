//! Pure selectable-corner rounding over exact line and Bézier source pieces.

use kurbo::{
    Arc, BezPath, ParamCurve, ParamCurveArclen, ParamCurveDeriv, PathEl, PathSeg, Point, Vec2,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_PATHS: usize = 256;
const MAX_ELEMENTS: usize = 100_000;
const MAX_CANDIDATES: usize = 10_000;
const MAX_SELECTED: usize = 256;
const SEED_STEPS: usize = 6;
const MAX_REFINEMENT_STEPS: usize = 32;
const MAX_SOLVE_WORK: usize = 2_000_000;
const MAX_OUTPUT_ELEMENTS: usize = 200_000;
const MIN_TOLERANCE_MM: f64 = 1e-9;
const MAX_TOLERANCE_MM: f64 = 1.0;
const MAX_RADIUS_MM: f64 = 1_000_000.0;
const ENDPOINT_ELEMENT: usize = usize::MAX;

/// Shape that replaces a selected corner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CornerStyle {
    /// Tangent circular arc.
    #[default]
    Round,
    /// Straight cut between the two points where that arc would touch.
    Chamfer,
    /// The tangent arc mirrored across that cut, curving into the shape.
    InverseRound,
    /// Circular relief through the vertex, for square parts entering a slot.
    Dogbone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CornerId {
    pub source_index: usize,
    pub subpath_index: usize,
    pub incoming_element: usize,
    pub outgoing_element: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CornerSupport {
    Supported,
    OpenEndpoint,
    SmoothJoin,
    DegenerateTangent,
    UnsupportedTopology,
    WorkLimit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CornerCandidate {
    pub id: CornerId,
    pub point: Point,
    pub support: CornerSupport,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CornerDiagnostic {
    pub id: CornerId,
    pub entry: Point,
    pub exit: Point,
    pub center: Point,
    pub incoming_parameter: f64,
    pub outgoing_parameter: f64,
    pub residual_mm: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CornerProposal {
    pub paths: Vec<BezPath>,
    /// (source, subpath, original anchor ordinal, output anchor ordinal).
    pub retained_anchors: Vec<(usize, usize, usize, usize)>,
    pub diagnostics: Vec<CornerDiagnostic>,
    pub max_residual_mm: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CornerError {
    Cancelled,
    InvalidTolerance,
    InvalidRadius,
    InvalidPath {
        source: usize,
        element: usize,
        reason: &'static str,
    },
    WorkLimit(&'static str),
    EmptySelection,
    TooManySelected,
    UnknownCorner(CornerId),
    UnsupportedCorner(CornerId, CornerSupport),
    SourceTopology(String),
    Topology(String),
    NoTangentSolution(CornerId),
    AmbiguousSolution(CornerId),
    InteractingFillets(CornerId, CornerId),
}

impl fmt::Display for CornerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => f.write_str("corner rounding cancelled"),
            Self::InvalidTolerance => f.write_str("corner tolerance must be positive and finite"),
            Self::InvalidRadius => f.write_str("corner radius must be positive and finite"),
            Self::InvalidPath {
                source,
                element,
                reason,
            } => write!(f, "source {source}, element {element}: {reason}"),
            Self::WorkLimit(reason) => f.write_str(reason),
            Self::EmptySelection => f.write_str("select at least one supported corner"),
            Self::TooManySelected => f.write_str("select at most 256 corners"),
            Self::UnknownCorner(id) => write!(f, "unknown corner {id:?}"),
            Self::UnsupportedCorner(id, reason) => {
                write!(f, "corner {id:?} is unsupported: {reason:?}")
            }
            Self::SourceTopology(reason) | Self::Topology(reason) => {
                write!(f, "corner topology validation failed: {reason}")
            }
            Self::NoTangentSolution(id) => write!(f, "no tangent solution for corner {id:?}"),
            Self::AmbiguousSolution(id) => write!(f, "ambiguous tangent solution for {id:?}"),
            Self::InteractingFillets(a, b) => {
                write!(f, "selected fillets overlap between {a:?} and {b:?}")
            }
        }
    }
}

impl std::error::Error for CornerError {}

#[derive(Clone)]
struct Piece {
    element: usize,
    original: PathEl,
    segment: PathSeg,
    implicit_close: bool,
}

#[derive(Clone)]
struct Subpath {
    source: usize,
    index: usize,
    start: Point,
    pieces: Vec<Piece>,
    closed: bool,
}

#[derive(Clone, Debug)]
struct Solution {
    id: CornerId,
    incoming_parameter: f64,
    outgoing_parameter: f64,
    entry: Point,
    exit: Point,
    center: Point,
    sweep: f64,
    /// The corner is replaced by the chord instead of the arc.
    straight: bool,
    /// The arc meets the next edge at an angle, so it must end exactly on it.
    exact_end: bool,
    error_bound: f64,
}

pub fn candidates(
    paths: &[BezPath],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<Vec<CornerCandidate>, CornerError> {
    validate_tolerance(tolerance_mm)?;
    let subpaths = parse(paths, cancel)?;
    discover(&subpaths, tolerance_mm, cancel)
}

pub fn propose(
    paths: &[BezPath],
    selected: &BTreeSet<CornerId>,
    radius_mm: f64,
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<CornerProposal, CornerError> {
    propose_styled(
        paths,
        selected,
        radius_mm,
        CornerStyle::Round,
        tolerance_mm,
        cancel,
    )
}

pub fn propose_styled(
    paths: &[BezPath],
    selected: &BTreeSet<CornerId>,
    radius_mm: f64,
    style: CornerStyle,
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<CornerProposal, CornerError> {
    validate_tolerance(tolerance_mm)?;
    if !radius_mm.is_finite() || radius_mm <= 0.0 || radius_mm > MAX_RADIUS_MM {
        return Err(CornerError::InvalidRadius);
    }
    if selected.is_empty() {
        return Err(CornerError::EmptySelection);
    }
    if selected.len() > MAX_SELECTED {
        return Err(CornerError::TooManySelected);
    }
    let subpaths = parse(paths, cancel)?;
    let discovered = discover(&subpaths, tolerance_mm, cancel)?;
    let by_id = discovered
        .iter()
        .map(|candidate| (candidate.id, candidate))
        .collect::<BTreeMap<_, _>>();
    for id in selected {
        let candidate = by_id.get(id).ok_or(CornerError::UnknownCorner(*id))?;
        if candidate.support != CornerSupport::Supported {
            return Err(CornerError::UnsupportedCorner(*id, candidate.support));
        }
    }

    let mut solutions = BTreeMap::new();
    let mut solve_work = 0usize;
    for id in selected {
        check_cancel(cancel)?;
        let subpath = subpaths
            .iter()
            .find(|subpath| subpath.source == id.source_index && subpath.index == id.subpath_index)
            .ok_or(CornerError::UnknownCorner(*id))?;
        let incoming = subpath
            .pieces
            .iter()
            .find(|piece| piece.element == id.incoming_element)
            .ok_or(CornerError::UnknownCorner(*id))?;
        let outgoing = subpath
            .pieces
            .iter()
            .find(|piece| piece.element == id.outgoing_element)
            .ok_or(CornerError::UnknownCorner(*id))?;
        let solution = if style == CornerStyle::Dogbone {
            solve_dogbone(incoming, outgoing, *id, radius_mm, tolerance_mm)?
        } else {
            restyle(
                solve(
                    incoming,
                    outgoing,
                    *id,
                    radius_mm,
                    tolerance_mm,
                    cancel,
                    &mut solve_work,
                )?,
                style,
            )
        };
        solutions.insert(*id, solution);
    }
    let index = SolutionIndex::new(&solutions)?;
    validate_interactions(&subpaths, &index, tolerance_mm, cancel)?;

    let mut output = vec![BezPath::new(); paths.len()];
    let mut output_elements = 0usize;
    let mut retained_anchors = Vec::new();
    for subpath in &subpaths {
        check_cancel(cancel)?;
        rebuild(
            subpath,
            &index,
            tolerance_mm,
            &mut output[subpath.source],
            (&mut output_elements, &mut retained_anchors),
            cancel,
        )?;
    }
    for (source, rebuilt) in paths.iter().zip(&output) {
        let topology = crate::path_contacts::validate_compound(
            std::slice::from_ref(source),
            tolerance_mm,
            cancel,
        )
        .map_err(|error| map_topology_error(error, CornerError::SourceTopology))?;
        crate::path_contacts::validate_output_against(
            &topology,
            std::slice::from_ref(rebuilt),
            tolerance_mm,
            cancel,
        )
        .map_err(|error| map_topology_error(error, CornerError::Topology))?;
    }
    let diagnostics = selected
        .iter()
        .map(|id| {
            let solution = &solutions[id];
            CornerDiagnostic {
                id: *id,
                entry: solution.entry,
                exit: solution.exit,
                center: solution.center,
                incoming_parameter: solution.incoming_parameter,
                outgoing_parameter: solution.outgoing_parameter,
                residual_mm: solution.error_bound,
            }
        })
        .collect::<Vec<_>>();
    let max_residual_mm = diagnostics
        .iter()
        .map(|diagnostic| diagnostic.residual_mm)
        .fold(0.0, f64::max);
    Ok(CornerProposal {
        paths: output,
        retained_anchors,
        diagnostics,
        max_residual_mm,
    })
}

fn map_topology_error(
    error: crate::path_contacts::PathValidationError,
    classify: fn(String) -> CornerError,
) -> CornerError {
    match error {
        crate::path_contacts::PathValidationError::Cancelled => CornerError::Cancelled,
        crate::path_contacts::PathValidationError::ResourceLimit(reason) => {
            CornerError::WorkLimit(reason)
        }
        error => classify(error.to_string()),
    }
}

fn validate_tolerance(tolerance: f64) -> Result<(), CornerError> {
    if tolerance.is_finite() && (MIN_TOLERANCE_MM..=MAX_TOLERANCE_MM).contains(&tolerance) {
        Ok(())
    } else {
        Err(CornerError::InvalidTolerance)
    }
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), CornerError> {
    if cancel.load(Ordering::Relaxed) {
        Err(CornerError::Cancelled)
    } else {
        Ok(())
    }
}

fn parse(paths: &[BezPath], cancel: &AtomicBool) -> Result<Vec<Subpath>, CornerError> {
    if paths.len() > MAX_PATHS {
        return Err(CornerError::WorkLimit("corner source exceeds 256 paths"));
    }
    let mut total = 0usize;
    let mut parsed = Vec::new();
    for (source, path) in paths.iter().enumerate() {
        let mut current: Option<Subpath> = None;
        let mut point = Point::ZERO;
        let mut subpath_index = 0usize;
        for (element, item) in path.elements().iter().copied().enumerate() {
            if element.is_multiple_of(256) {
                check_cancel(cancel)?;
            }
            total = total
                .checked_add(1)
                .ok_or(CornerError::WorkLimit("corner element count overflow"))?;
            if total > MAX_ELEMENTS {
                return Err(CornerError::WorkLimit(
                    "corner source exceeds 100,000 elements",
                ));
            }
            if !finite_element(item) {
                return Err(CornerError::InvalidPath {
                    source,
                    element,
                    reason: "path contains non-finite coordinates",
                });
            }
            match item {
                PathEl::MoveTo(start) => {
                    if let Some(previous) = current.take() {
                        finish_subpath(previous, &mut parsed)?;
                        subpath_index += 1;
                    }
                    current = Some(Subpath {
                        source,
                        index: subpath_index,
                        start,
                        pieces: Vec::new(),
                        closed: false,
                    });
                    point = start;
                }
                PathEl::LineTo(end) => {
                    let active = current.as_mut().ok_or(CornerError::InvalidPath {
                        source,
                        element,
                        reason: "drawing element precedes MoveTo",
                    })?;
                    if active.closed {
                        return Err(CornerError::InvalidPath {
                            source,
                            element,
                            reason: "drawing continues after ClosePath",
                        });
                    }
                    active.pieces.push(Piece {
                        element,
                        original: item,
                        segment: PathSeg::Line(kurbo::Line::new(point, end)),
                        implicit_close: false,
                    });
                    point = end;
                }
                PathEl::QuadTo(control, end) => {
                    let active = current.as_mut().ok_or(CornerError::InvalidPath {
                        source,
                        element,
                        reason: "drawing element precedes MoveTo",
                    })?;
                    if active.closed {
                        return Err(CornerError::InvalidPath {
                            source,
                            element,
                            reason: "drawing continues after ClosePath",
                        });
                    }
                    active.pieces.push(Piece {
                        element,
                        original: item,
                        segment: PathSeg::Quad(kurbo::QuadBez::new(point, control, end)),
                        implicit_close: false,
                    });
                    point = end;
                }
                PathEl::CurveTo(control1, control2, end) => {
                    let active = current.as_mut().ok_or(CornerError::InvalidPath {
                        source,
                        element,
                        reason: "drawing element precedes MoveTo",
                    })?;
                    if active.closed {
                        return Err(CornerError::InvalidPath {
                            source,
                            element,
                            reason: "drawing continues after ClosePath",
                        });
                    }
                    active.pieces.push(Piece {
                        element,
                        original: item,
                        segment: PathSeg::Cubic(kurbo::CubicBez::new(
                            point, control1, control2, end,
                        )),
                        implicit_close: false,
                    });
                    point = end;
                }
                PathEl::ClosePath => {
                    let active = current.as_mut().ok_or(CornerError::InvalidPath {
                        source,
                        element,
                        reason: "ClosePath precedes MoveTo",
                    })?;
                    if active.closed {
                        return Err(CornerError::InvalidPath {
                            source,
                            element,
                            reason: "subpath contains repeated ClosePath",
                        });
                    }
                    if point != active.start {
                        active.pieces.push(Piece {
                            element,
                            original: item,
                            segment: PathSeg::Line(kurbo::Line::new(point, active.start)),
                            implicit_close: true,
                        });
                    }
                    active.closed = true;
                    point = active.start;
                }
            }
        }
        if let Some(previous) = current.take() {
            finish_subpath(previous, &mut parsed)?;
        }
    }
    Ok(parsed)
}

fn finish_subpath(subpath: Subpath, parsed: &mut Vec<Subpath>) -> Result<(), CornerError> {
    if subpath.pieces.is_empty() {
        return Err(CornerError::InvalidPath {
            source: subpath.source,
            element: 0,
            reason: "subpath has no drawing elements",
        });
    }
    parsed.push(subpath);
    Ok(())
}

fn finite_element(element: PathEl) -> bool {
    let finite = |point: Point| point.x.is_finite() && point.y.is_finite();
    match element {
        PathEl::MoveTo(point) | PathEl::LineTo(point) => finite(point),
        PathEl::QuadTo(a, b) => finite(a) && finite(b),
        PathEl::CurveTo(a, b, c) => finite(a) && finite(b) && finite(c),
        PathEl::ClosePath => true,
    }
}

fn discover(
    subpaths: &[Subpath],
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<Vec<CornerCandidate>, CornerError> {
    let mut output = Vec::new();
    for subpath in subpaths {
        check_cancel(cancel)?;
        if !subpath.closed {
            push_candidate(
                &mut output,
                CornerCandidate {
                    id: CornerId {
                        source_index: subpath.source,
                        subpath_index: subpath.index,
                        incoming_element: ENDPOINT_ELEMENT,
                        outgoing_element: subpath.pieces[0].element,
                    },
                    point: subpath.pieces[0].segment.eval(0.0),
                    support: CornerSupport::OpenEndpoint,
                },
            )?;
        }
        for pair in subpath.pieces.windows(2) {
            push_candidate(
                &mut output,
                candidate(subpath, &pair[0], &pair[1], tolerance),
            )?;
        }
        if subpath.closed {
            push_candidate(
                &mut output,
                candidate(
                    subpath,
                    subpath.pieces.last().expect("non-empty subpath"),
                    &subpath.pieces[0],
                    tolerance,
                ),
            )?;
        } else {
            push_candidate(
                &mut output,
                CornerCandidate {
                    id: CornerId {
                        source_index: subpath.source,
                        subpath_index: subpath.index,
                        incoming_element: subpath.pieces.last().expect("non-empty subpath").element,
                        outgoing_element: ENDPOINT_ELEMENT,
                    },
                    point: subpath.pieces.last().unwrap().segment.eval(1.0),
                    support: CornerSupport::OpenEndpoint,
                },
            )?;
        }
    }
    Ok(output)
}

fn push_candidate(
    output: &mut Vec<CornerCandidate>,
    candidate: CornerCandidate,
) -> Result<(), CornerError> {
    if output.len() == MAX_CANDIDATES {
        return Err(CornerError::WorkLimit(
            "corner source exceeds 10,000 candidates",
        ));
    }
    output.push(candidate);
    Ok(())
}

fn candidate(
    subpath: &Subpath,
    incoming: &Piece,
    outgoing: &Piece,
    tolerance: f64,
) -> CornerCandidate {
    let point = incoming.segment.eval(1.0);
    let continuity = point.distance(outgoing.segment.eval(0.0));
    let incoming_tangent = tangent_unit(&incoming.segment, 1.0, tolerance);
    let outgoing_tangent = tangent_unit(&outgoing.segment, 0.0, tolerance);
    let support = match (incoming_tangent, outgoing_tangent) {
        _ if incoming.element == outgoing.element => CornerSupport::UnsupportedTopology,
        _ if continuity > tolerance => CornerSupport::UnsupportedTopology,
        (Some(a), Some(b)) => {
            let cross = a.cross(b).abs();
            let dot = a.dot(b);
            if cross <= angular_tolerance(tolerance) && dot > 0.0 {
                CornerSupport::SmoothJoin
            } else if cross <= 1e-12 && dot < 0.0 {
                CornerSupport::DegenerateTangent
            } else {
                CornerSupport::Supported
            }
        }
        _ => CornerSupport::DegenerateTangent,
    };
    CornerCandidate {
        id: CornerId {
            source_index: subpath.source,
            subpath_index: subpath.index,
            incoming_element: incoming.element,
            outgoing_element: outgoing.element,
        },
        point,
        support,
    }
}

fn angular_tolerance(tolerance: f64) -> f64 {
    (tolerance * 0.01).clamp(1e-10, 1e-5)
}

fn tangent(segment: &PathSeg, parameter: f64) -> Vec2 {
    match segment {
        PathSeg::Line(line) => line.deriv().eval(parameter).to_vec2(),
        PathSeg::Quad(quad) => quad.deriv().eval(parameter).to_vec2(),
        PathSeg::Cubic(cubic) => cubic.deriv().eval(parameter).to_vec2(),
    }
}

fn unit(vector: Vec2) -> Option<Vec2> {
    let length = vector.hypot();
    (length.is_finite() && length > 1e-12).then_some(vector / length)
}

fn tangent_unit(segment: &PathSeg, parameter: f64, tolerance: f64) -> Option<Vec2> {
    let derivative = tangent(segment, parameter);
    let scale = segment.arclen(tolerance.max(MIN_TOLERANCE_MM)).max(1.0);
    let threshold = (scale * 128.0 * f64::EPSILON).max(tolerance * 1e-9);
    let length = derivative.hypot();
    (length.is_finite() && length > threshold).then_some(derivative / length)
}

fn normal(segment: &PathSeg, parameter: f64, side: f64, tolerance: f64) -> Option<Vec2> {
    let tangent = tangent_unit(segment, parameter, tolerance)?;
    Some(Vec2::new(-tangent.y, tangent.x) * side)
}

fn solve(
    incoming: &Piece,
    outgoing: &Piece,
    id: CornerId,
    radius: f64,
    tolerance: f64,
    cancel: &AtomicBool,
    work: &mut usize,
) -> Result<Solution, CornerError> {
    let mut admitted = Vec::new();
    for incoming_side in [-1.0, 1.0] {
        for outgoing_side in [-1.0, 1.0] {
            for incoming_seed in 0..=SEED_STEPS {
                for outgoing_seed in 0..=SEED_STEPS {
                    *work = work
                        .checked_add(1)
                        .ok_or(CornerError::WorkLimit("corner solve work overflow"))?;
                    if *work > MAX_SOLVE_WORK {
                        return Err(CornerError::WorkLimit(
                            "corner solve exceeds comparison budget",
                        ));
                    }
                    if (incoming_seed * (SEED_STEPS + 1) + outgoing_seed).is_multiple_of(16) {
                        check_cancel(cancel)?;
                    }
                    let mut a = incoming_seed as f64 / SEED_STEPS as f64;
                    let mut b = outgoing_seed as f64 / SEED_STEPS as f64;
                    if refine(
                        &incoming.segment,
                        &outgoing.segment,
                        radius,
                        incoming_side,
                        outgoing_side,
                        &mut a,
                        &mut b,
                        tolerance,
                        cancel,
                        work,
                    )? {
                        if a <= 1e-8 || a >= 1.0 - 1e-8 || b <= 1e-8 || b >= 1.0 - 1e-8 {
                            continue;
                        }
                        let entry = incoming.segment.eval(a);
                        let exit = outgoing.segment.eval(b);
                        let Some(n1) = normal(&incoming.segment, a, incoming_side, tolerance)
                        else {
                            continue;
                        };
                        let Some(n2) = normal(&outgoing.segment, b, outgoing_side, tolerance)
                        else {
                            continue;
                        };
                        let c1 = entry + n1 * radius;
                        let c2 = exit + n2 * radius;
                        let center = Point::new((c1.x + c2.x) / 2.0, (c1.y + c2.y) / 2.0);
                        let center_residual = c1.distance(c2);
                        let radial_residual = ((entry - center).hypot() - radius)
                            .abs()
                            .max(((exit - center).hypot() - radius).abs());
                        let Some(incoming_tangent) = tangent_unit(&incoming.segment, a, tolerance)
                        else {
                            continue;
                        };
                        let Some(outgoing_tangent) = tangent_unit(&outgoing.segment, b, tolerance)
                        else {
                            continue;
                        };
                        let start_radial = unit(entry - center).expect("positive radius checked");
                        let end_radial = unit(exit - center).expect("positive radius checked");
                        let tangency_distance = radius
                            * incoming_tangent
                                .dot(start_radial)
                                .abs()
                                .max(outgoing_tangent.dot(end_radial).abs());
                        let local_error =
                            center_residual.max(radial_residual).max(tangency_distance);
                        if local_error > tolerance {
                            continue;
                        }
                        let Some(sweep) = tangent_sweep(
                            center,
                            entry,
                            exit,
                            incoming_tangent,
                            outgoing_tangent,
                            tolerance,
                        ) else {
                            continue;
                        };
                        let vertex = incoming.segment.eval(1.0);
                        if !intended_local_turn(
                            vertex,
                            entry,
                            exit,
                            center,
                            incoming_tangent,
                            outgoing_tangent,
                            sweep,
                            radius,
                            tolerance,
                        ) {
                            continue;
                        }
                        let solution = Solution {
                            id,
                            incoming_parameter: a,
                            outgoing_parameter: b,
                            entry,
                            exit,
                            center,
                            sweep,
                            straight: false,
                            exact_end: false,
                            // Conservative composition: local centre/radial/tangent
                            // admission + cubic approximation + emitted endpoint bound.
                            error_bound: local_error + tolerance / 4.0 + tolerance,
                        };
                        if !admitted.iter().any(|existing: &Solution| {
                            (existing.incoming_parameter - a).abs() <= 1e-4
                                && (existing.outgoing_parameter - b).abs() <= 1e-4
                                && existing.center.distance(center) <= tolerance * 4.0
                        }) {
                            admitted.push(solution);
                        }
                    }
                }
            }
        }
    }
    match admitted.len() {
        0 => Err(CornerError::NoTangentSolution(id)),
        1 => Ok(admitted.pop().unwrap()),
        _ => Err(CornerError::AmbiguousSolution(id)),
    }
}

/// Derive the other tangent-based styles from the admitted round solution.
fn restyle(mut solution: Solution, style: CornerStyle) -> Solution {
    match style {
        CornerStyle::Round | CornerStyle::Dogbone => {}
        CornerStyle::Chamfer => solution.straight = true,
        CornerStyle::InverseRound => {
            let chord = solution.exit - solution.entry;
            if let Some(axis) = unit(chord) {
                let offset = solution.center - solution.entry;
                let along = axis * offset.dot(axis);
                solution.center = solution.entry + along * 2.0 - offset;
                solution.sweep = -solution.sweep;
                solution.exact_end = true;
            }
        }
    }
    solution
}

/// A circle of the given radius through the vertex, centred on the inner
/// bisector, cut out beyond both straight edges.
fn solve_dogbone(
    incoming: &Piece,
    outgoing: &Piece,
    id: CornerId,
    radius: f64,
    tolerance: f64,
) -> Result<Solution, CornerError> {
    let (PathSeg::Line(first), PathSeg::Line(second)) = (incoming.segment, outgoing.segment) else {
        return Err(CornerError::UnsupportedCorner(
            id,
            CornerSupport::UnsupportedTopology,
        ));
    };
    let failure = CornerError::NoTangentSolution(id);
    let vertex = first.p1;
    let back = first.p0 - vertex;
    let ahead = second.p1 - vertex;
    let (back_unit, ahead_unit) = match (unit(back), unit(ahead)) {
        (Some(a), Some(b)) => (a, b),
        _ => return Err(failure),
    };
    let bisector = unit(back_unit + ahead_unit).ok_or(failure.clone())?;
    let setback = 2.0 * radius * bisector.dot(back_unit);
    if setback <= tolerance
        || setback >= back.hypot() - tolerance
        || setback >= ahead.hypot() - tolerance
    {
        return Err(failure);
    }
    let center = vertex + bisector * radius;
    let entry = vertex + back_unit * setback;
    let exit = vertex + ahead_unit * setback;
    let start = (entry - center).atan2();
    let turn = |point: Point| ((point - center).atan2() - start).rem_euclid(core::f64::consts::TAU);
    let (to_vertex, to_exit) = (turn(vertex), turn(exit));
    // Travel from the entry to the exit on the side that passes through the vertex.
    let sweep = if to_vertex < to_exit {
        to_exit
    } else {
        to_exit - core::f64::consts::TAU
    };
    Ok(Solution {
        id,
        incoming_parameter: 1.0 - setback / back.hypot(),
        outgoing_parameter: setback / ahead.hypot(),
        entry,
        exit,
        center,
        sweep,
        straight: false,
        exact_end: true,
        error_bound: tolerance,
    })
}

#[allow(clippy::too_many_arguments)]
fn refine(
    incoming: &PathSeg,
    outgoing: &PathSeg,
    radius: f64,
    incoming_side: f64,
    outgoing_side: f64,
    a: &mut f64,
    b: &mut f64,
    tolerance: f64,
    cancel: &AtomicBool,
    work: &mut usize,
) -> Result<bool, CornerError> {
    for iteration in 0..MAX_REFINEMENT_STEPS {
        *work = work
            .checked_add(1)
            .ok_or(CornerError::WorkLimit("corner solve work overflow"))?;
        if *work > MAX_SOLVE_WORK {
            return Err(CornerError::WorkLimit(
                "corner solve exceeds comparison budget",
            ));
        }
        if iteration.is_multiple_of(8) {
            check_cancel(cancel)?;
        }
        let Some(value) = offset_difference(
            incoming,
            outgoing,
            (*a, *b),
            radius,
            (incoming_side, outgoing_side),
            tolerance,
        ) else {
            return Ok(false);
        };
        if value.hypot() <= tolerance * 0.5 {
            return Ok(true);
        }
        let h = 1e-5;
        let a1 = (*a + h).min(1.0);
        let b1 = (*b + h).min(1.0);
        if a1 == *a || b1 == *b {
            return Ok(false);
        }
        let Some(da_value) = offset_difference(
            incoming,
            outgoing,
            (a1, *b),
            radius,
            (incoming_side, outgoing_side),
            tolerance,
        ) else {
            return Ok(false);
        };
        let Some(db_value) = offset_difference(
            incoming,
            outgoing,
            (*a, b1),
            radius,
            (incoming_side, outgoing_side),
            tolerance,
        ) else {
            return Ok(false);
        };
        let da = (da_value - value) / (a1 - *a);
        let db = (db_value - value) / (b1 - *b);
        let determinant = da.x * db.y - da.y * db.x;
        if !determinant.is_finite() || determinant.abs() <= 1e-14 {
            return Ok(false);
        }
        let delta_a = (-value.x * db.y + value.y * db.x) / determinant;
        let delta_b = (-da.x * value.y + da.y * value.x) / determinant;
        let scale = 1.0_f64.min(0.25 / delta_a.abs().max(delta_b.abs()).max(1e-12));
        *a = (*a + delta_a * scale).clamp(0.0, 1.0);
        *b = (*b + delta_b * scale).clamp(0.0, 1.0);
    }
    Ok(false)
}

fn offset_difference(
    incoming: &PathSeg,
    outgoing: &PathSeg,
    parameters: (f64, f64),
    radius: f64,
    sides: (f64, f64),
    tolerance: f64,
) -> Option<Vec2> {
    let (a, b) = parameters;
    let (incoming_side, outgoing_side) = sides;
    let first = incoming.eval(a) + normal(incoming, a, incoming_side, tolerance)? * radius;
    let second = outgoing.eval(b) + normal(outgoing, b, outgoing_side, tolerance)? * radius;
    Some(first - second)
}

fn tangent_sweep(
    center: Point,
    entry: Point,
    exit: Point,
    incoming: Vec2,
    outgoing: Vec2,
    tolerance: f64,
) -> Option<f64> {
    let incoming = unit(incoming)?;
    let outgoing = unit(outgoing)?;
    let start_radius = entry - center;
    let end_radius = exit - center;
    let ccw_start = unit(Vec2::new(-start_radius.y, start_radius.x))?;
    let tangency_limit = tolerance / start_radius.hypot().max(tolerance);
    let ccw_alignment = ccw_start.dot(incoming);
    let sign = if (1.0 - ccw_alignment).abs() <= tangency_limit {
        1.0
    } else if (1.0 + ccw_alignment).abs() <= tangency_limit {
        -1.0
    } else {
        return None;
    };
    let end_tangent = if sign > 0.0 {
        unit(Vec2::new(-end_radius.y, end_radius.x))?
    } else {
        unit(Vec2::new(end_radius.y, -end_radius.x))?
    };
    if (1.0 - end_tangent.dot(outgoing)).abs() > tangency_limit {
        return None;
    }
    let start = start_radius.atan2();
    let end = end_radius.atan2();
    let mut sweep = end - start;
    if sign > 0.0 {
        while sweep < 0.0 {
            sweep += 2.0 * core::f64::consts::PI;
        }
    } else {
        while sweep > 0.0 {
            sweep -= 2.0 * core::f64::consts::PI;
        }
    }
    (sweep.abs() > 1e-8 && sweep.abs() <= core::f64::consts::PI + tangency_limit).then_some(sweep)
}

#[allow(clippy::too_many_arguments)]
fn intended_local_turn(
    vertex: Point,
    entry: Point,
    exit: Point,
    center: Point,
    incoming: Vec2,
    outgoing: Vec2,
    sweep: f64,
    radius: f64,
    tolerance: f64,
) -> bool {
    let turn = incoming.cross(outgoing);
    if turn.abs() <= tolerance / radius.max(tolerance) || turn.signum() != sweep.signum() {
        return false;
    }
    let Some(wedge) = unit(-incoming + outgoing) else {
        return false;
    };
    let center_from_vertex = center - vertex;
    if center_from_vertex.dot(wedge) <= tolerance {
        return false;
    }
    let incoming_trim = vertex - entry;
    let outgoing_trim = exit - vertex;
    if incoming_trim.dot(incoming) <= tolerance || outgoing_trim.dot(outgoing) <= tolerance {
        return false;
    }
    center.distance(vertex) >= radius + tolerance
}

struct SolutionIndex<'a> {
    at_start: BTreeMap<(usize, usize, usize), &'a Solution>,
    at_end: BTreeMap<(usize, usize, usize), &'a Solution>,
}

impl<'a> SolutionIndex<'a> {
    fn new(solutions: &'a BTreeMap<CornerId, Solution>) -> Result<Self, CornerError> {
        let mut at_start = BTreeMap::new();
        let mut at_end = BTreeMap::new();
        for solution in solutions.values() {
            let prefix = (solution.id.source_index, solution.id.subpath_index);
            if at_start
                .insert((prefix.0, prefix.1, solution.id.outgoing_element), solution)
                .is_some()
                || at_end
                    .insert((prefix.0, prefix.1, solution.id.incoming_element), solution)
                    .is_some()
            {
                return Err(CornerError::WorkLimit(
                    "multiple selected corners address one segment endpoint",
                ));
            }
        }
        Ok(Self { at_start, at_end })
    }

    fn start(&self, subpath: &Subpath, piece: &Piece) -> Option<&'a Solution> {
        self.at_start
            .get(&(subpath.source, subpath.index, piece.element))
            .copied()
    }

    fn end(&self, subpath: &Subpath, piece: &Piece) -> Option<&'a Solution> {
        self.at_end
            .get(&(subpath.source, subpath.index, piece.element))
            .copied()
    }
}

fn validate_interactions(
    subpaths: &[Subpath],
    solutions: &SolutionIndex<'_>,
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<(), CornerError> {
    check_cancel(cancel)?;
    let mut comparisons = 0usize;
    for subpath in subpaths {
        for piece in &subpath.pieces {
            comparisons += 1;
            if comparisons.is_multiple_of(256) {
                check_cancel(cancel)?;
            }
            let at_start = solutions.start(subpath, piece);
            let at_end = solutions.end(subpath, piece);
            if let (Some(start), Some(end)) = (at_start, at_end) {
                if start.outgoing_parameter >= end.incoming_parameter {
                    return Err(CornerError::InteractingFillets(start.id, end.id));
                }
                let retained = piece
                    .segment
                    .subsegment(start.outgoing_parameter..end.incoming_parameter)
                    .arclen((tolerance / 4.0).max(MIN_TOLERANCE_MM));
                if !retained.is_finite() || retained <= tolerance {
                    return Err(CornerError::InteractingFillets(start.id, end.id));
                }
            }
        }
    }
    Ok(())
}

fn rebuild(
    subpath: &Subpath,
    solutions: &SolutionIndex<'_>,
    tolerance: f64,
    output: &mut BezPath,
    emission: (&mut usize, &mut Vec<(usize, usize, usize, usize)>),
    cancel: &AtomicBool,
) -> Result<(), CornerError> {
    let (output_elements, retained_anchors) = emission;
    let first_element = output.elements().len();
    let start_trim = trim_start(subpath, &subpath.pieces[0], solutions);
    push_output(
        output,
        PathEl::MoveTo(subpath.pieces[0].segment.eval(start_trim)),
        output_elements,
    )?;
    for (anchor, piece) in subpath.pieces.iter().enumerate() {
        if (*output_elements).is_multiple_of(256) {
            check_cancel(cancel)?;
        }
        let start = trim_start(subpath, piece, solutions);
        let end = trim_end(subpath, piece, solutions);
        if start == 0.0 {
            retained_anchors.push((
                subpath.source,
                subpath.index,
                anchor,
                output.elements().len() - first_element - 1,
            ));
        }
        if start == 0.0 && end == 1.0 && !piece.implicit_close {
            push_output(output, piece.original, output_elements)?;
        } else if start != 0.0 || end != 1.0 {
            append_segment(
                output,
                piece.segment.subsegment(start..end),
                output_elements,
            )?;
        }
        if let Some(solution) = solutions.end(subpath, piece) {
            append_arc(output, solution, tolerance, output_elements, cancel)?;
        }
    }
    if subpath.closed {
        push_output(output, PathEl::ClosePath, output_elements)?;
    } else if subpath
        .pieces
        .last()
        .is_some_and(|piece| trim_end(subpath, piece, solutions) == 1.0)
    {
        retained_anchors.push((
            subpath.source,
            subpath.index,
            subpath.pieces.len(),
            output.elements().len() - first_element - 1,
        ));
    }
    Ok(())
}

fn trim_start(subpath: &Subpath, piece: &Piece, solutions: &SolutionIndex<'_>) -> f64 {
    solutions
        .start(subpath, piece)
        .map_or(0.0, |solution| solution.outgoing_parameter)
}

fn trim_end(subpath: &Subpath, piece: &Piece, solutions: &SolutionIndex<'_>) -> f64 {
    solutions
        .end(subpath, piece)
        .map_or(1.0, |solution| solution.incoming_parameter)
}

fn append_segment(
    path: &mut BezPath,
    segment: PathSeg,
    output_elements: &mut usize,
) -> Result<(), CornerError> {
    let element = match segment {
        PathSeg::Line(line) => PathEl::LineTo(line.p1),
        PathSeg::Quad(quad) => PathEl::QuadTo(quad.p1, quad.p2),
        PathSeg::Cubic(cubic) => PathEl::CurveTo(cubic.p1, cubic.p2, cubic.p3),
    };
    push_output(path, element, output_elements)
}

fn append_arc(
    path: &mut BezPath,
    solution: &Solution,
    tolerance: f64,
    output_elements: &mut usize,
    cancel: &AtomicBool,
) -> Result<(), CornerError> {
    if solution.straight {
        return push_output(path, PathEl::LineTo(solution.exit), output_elements);
    }
    let start = (solution.entry - solution.center).atan2();
    let radius = (solution.entry - solution.center).hypot();
    let mut endpoint = None;
    for (index, element) in Arc::new(
        solution.center,
        Vec2::new(radius, radius),
        start,
        solution.sweep,
        0.0,
    )
    .append_iter(tolerance / 4.0)
    .enumerate()
    {
        if index.is_multiple_of(64) {
            check_cancel(cancel)?;
        }
        if !matches!(element, PathEl::MoveTo(_)) {
            endpoint = element.end_point();
            push_output(path, element, output_elements)?;
        }
    }
    let endpoint_error = endpoint
        .ok_or(CornerError::WorkLimit(
            "corner arc emitted no drawing elements",
        ))?
        .distance(solution.exit);
    if endpoint_error > tolerance {
        return Err(CornerError::NoTangentSolution(solution.id));
    }
    if solution.exact_end {
        if let Some(last) = path.elements_mut().last_mut() {
            match last {
                PathEl::CurveTo(_, _, end) | PathEl::QuadTo(_, end) | PathEl::LineTo(end) => {
                    *end = solution.exit;
                }
                PathEl::MoveTo(_) | PathEl::ClosePath => {}
            }
        }
    }
    Ok(())
}

fn push_output(
    path: &mut BezPath,
    element: PathEl,
    output_elements: &mut usize,
) -> Result<(), CornerError> {
    if *output_elements == MAX_OUTPUT_ELEMENTS {
        return Err(CornerError::WorkLimit(
            "corner output exceeds 200,000 elements",
        ));
    }
    *output_elements += 1;
    path.push(element);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open_corner() -> BezPath {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((10., 0.));
        path.line_to((10., 10.));
        path
    }

    fn supported(path: &BezPath) -> Vec<CornerCandidate> {
        candidates(std::slice::from_ref(path), 1e-6, &AtomicBool::new(false))
            .unwrap()
            .into_iter()
            .filter(|candidate| candidate.support == CornerSupport::Supported)
            .collect()
    }

    #[test]
    fn corner_styles_cut_a_square_corner_where_expected_713() {
        use kurbo::{ParamCurveNearest, Shape};
        let path = kurbo::Rect::new(0.0, 0.0, 20.0, 20.0).to_path(0.001);
        let cancel = AtomicBool::new(false);
        let all = supported(&path)
            .into_iter()
            .map(|candidate| candidate.id)
            .collect::<BTreeSet<_>>();
        assert_eq!(all.len(), 4);
        let build = |style| {
            propose_styled(
                std::slice::from_ref(&path),
                &all,
                4.0,
                style,
                0.001,
                &cancel,
            )
            .unwrap_or_else(|e| panic!("{style:?} {e}"))
            .paths
            .remove(0)
        };
        let gap = |path: &BezPath, point: Point| {
            path.segments()
                .map(|s| s.nearest(point, 1e-12).distance_sq)
                .fold(f64::INFINITY, f64::min)
                .sqrt()
        };
        let diagonal = std::f64::consts::FRAC_1_SQRT_2;
        let chamfer = build(CornerStyle::Chamfer);
        assert!(chamfer
            .elements()
            .iter()
            .all(|e| !matches!(e, PathEl::CurveTo(..) | PathEl::QuadTo(..))));
        assert!(gap(&chamfer, Point::new(2.0, 2.0)) < 2e-3);
        assert!((chamfer.area().abs() - (400.0 - 4.0 * 8.0)).abs() < 2e-2);
        // Mirrored arc: a quarter circle centred on the vertex.
        let inverse = build(CornerStyle::InverseRound);
        assert!(gap(&inverse, Point::new(4.0 * diagonal, 4.0 * diagonal)) < 3e-3);
        let quarter = std::f64::consts::PI * 4.0 * 4.0 / 4.0;
        assert!((inverse.area().abs() - (400.0 - 4.0 * quarter)).abs() < 2e-2);
        // Relief: passes through the vertex and bulges past both edges.
        let bone = build(CornerStyle::Dogbone);
        assert!(gap(&bone, Point::ORIGIN) < 3e-3);
        let bounds = bone.bounding_box();
        let past = 4.0 * (1.0 - diagonal);
        assert!((bounds.x0 + past).abs() < 2e-2, "{bounds:?}");
        assert!((bounds.y1 - 20.0 - past).abs() < 2e-2, "{bounds:?}");
        assert!(bone.area().abs() > 400.0);
        assert!(matches!(
            propose_styled(
                std::slice::from_ref(&path),
                &all,
                15.0,
                CornerStyle::Dogbone,
                0.001,
                &cancel
            ),
            Err(CornerError::NoTangentSolution(_) | CornerError::InteractingFillets(..))
        ));
    }

    #[test]
    fn discovers_open_middle_and_closed_seam_with_stable_element_ids() {
        let open = open_corner();
        let found = candidates(&[open], 1e-6, &AtomicBool::new(false)).unwrap();
        assert_eq!(found.len(), 3);
        assert_eq!(found[0].support, CornerSupport::OpenEndpoint);
        assert_eq!(found[1].support, CornerSupport::Supported);
        assert_eq!(found[2].support, CornerSupport::OpenEndpoint);
        assert_eq!(
            (found[1].id.incoming_element, found[1].id.outgoing_element),
            (1, 2)
        );

        let mut closed = BezPath::new();
        closed.move_to((0., 0.));
        closed.line_to((10., 0.));
        closed.line_to((10., 10.));
        closed.line_to((0., 10.));
        closed.close_path();
        let found = candidates(&[closed], 1e-6, &AtomicBool::new(false)).unwrap();
        assert_eq!(found.len(), 4);
        assert!(found
            .iter()
            .all(|candidate| candidate.support == CornerSupport::Supported));
        assert_eq!(found.last().unwrap().point, Point::new(0., 0.));
    }

    #[test]
    fn rounds_one_line_corner_and_preserves_unaffected_source_element() {
        let path = open_corner();
        let corner = supported(&path)[0].id;
        let proposal = propose(
            std::slice::from_ref(&path),
            &BTreeSet::from([corner]),
            2.0,
            1e-6,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(proposal.diagnostics.len(), 1);
        assert!(proposal.max_residual_mm <= 2.251e-6);
        assert!(proposal.paths[0]
            .elements()
            .iter()
            .any(|element| matches!(element, PathEl::CurveTo(..))));
        assert_eq!(
            proposal.paths[0].elements().last(),
            Some(&PathEl::LineTo(Point::new(10., 10.)))
        );
    }

    #[test]
    fn rounds_all_four_rectangle_corners_with_certified_adjacent_joins() {
        let mut rectangle = BezPath::new();
        rectangle.move_to((10., 20.));
        rectangle.line_to((50., 20.));
        rectangle.line_to((50., 45.));
        rectangle.line_to((10., 45.));
        rectangle.close_path();
        let selected = supported(&rectangle)
            .into_iter()
            .map(|candidate| candidate.id)
            .collect::<BTreeSet<_>>();
        assert_eq!(selected.len(), 4);
        let proposal =
            propose(&[rectangle], &selected, 2.0, 0.001, &AtomicBool::new(false)).unwrap();
        assert_eq!(proposal.diagnostics.len(), 4);
        assert!(
            proposal.paths[0]
                .elements()
                .iter()
                .filter(|element| matches!(element, PathEl::CurveTo(..)))
                .count()
                >= 4
        );
        assert_eq!(
            proposal.paths[0].elements().last(),
            Some(&PathEl::ClosePath)
        );
    }

    #[test]
    fn mixed_line_quadratic_and_cubic_joins_are_tangent_solved() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((10., 0.));
        path.quad_to((10., 5.), (15., 5.));
        path.curve_to((15., 10.), (20., 10.), (20., 15.));
        let found = supported(&path);
        assert_eq!(found.len(), 2);
        for candidate in found {
            let proposal = propose(
                std::slice::from_ref(&path),
                &BTreeSet::from([candidate.id]),
                1.0,
                1e-5,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert!(proposal.max_residual_mm <= 2.251e-5);
        }
    }

    #[test]
    fn rounding_an_independent_corner_preserves_the_oblique_bezier_join() {
        let mut path = BezPath::new();
        path.move_to((1., -4.));
        path.curve_to((-4., 1.), (-1., -1.), (0., 0.));
        path.curve_to((1., 1.), (-1., 4.), (4., -1.));
        path.line_to((8., -5.));
        path.line_to((12., -1.));
        let corner = supported(&path)
            .into_iter()
            .find(|candidate| candidate.point == Point::new(8., -5.))
            .unwrap();

        let proposal = propose(
            std::slice::from_ref(&path),
            &BTreeSet::from([corner.id]),
            1.0,
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(&proposal.paths[0].elements()[..3], &path.elements()[..3]);
        assert_eq!(proposal.diagnostics.len(), 1);
    }

    #[test]
    fn rounding_a_remote_corner_preserves_cubics_with_overlapping_hulls() {
        let mut path = BezPath::new();
        path.move_to((-4., 4.));
        path.curve_to((2., 2.), (-1., 0.), (0., 0.));
        path.curve_to((1., 0.), (-2., 2.), (4., 4.));
        path.line_to((16., 4.));
        path.line_to((16., 14.));
        let corner = supported(&path)
            .into_iter()
            .find(|candidate| candidate.point == Point::new(16., 4.))
            .unwrap();
        let proposal = propose(
            std::slice::from_ref(&path),
            &BTreeSet::from([corner.id]),
            2.0,
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(&proposal.paths[0].elements()[..3], &path.elements()[..3]);
        assert_eq!(proposal.diagnostics.len(), 1);
    }

    #[test]
    fn rounding_a_remote_corner_preserves_separate_arches_with_overlapping_projections() {
        use kurbo::Affine;

        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.curve_to((4., 1.), (8., 1.), (12., 0.));
        path.line_to((26., 0.));
        path.line_to((26., 14.));
        path.move_to((0., 0.0023));
        path.quad_to((6., 1.5023), (12., 0.0023));
        let turn = Affine::rotate(std::f64::consts::FRAC_PI_4);
        let path = turn * path;
        let corner = supported(&path)
            .into_iter()
            .find(|candidate| candidate.point == turn * Point::new(26., 0.))
            .unwrap();

        let proposal = propose(
            std::slice::from_ref(&path),
            &BTreeSet::from([corner.id]),
            2.0,
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap();
        let elements = proposal.paths[0].elements();
        assert_eq!(&elements[..2], &path.elements()[..2]);
        assert_eq!(&elements[elements.len() - 2..], &path.elements()[4..]);
        assert_eq!(proposal.diagnostics.len(), 1);
    }

    #[test]
    fn rounding_a_remote_corner_refuses_a_collinear_retrace() {
        let mut path = BezPath::new();
        path.move_to((0., 7.));
        path.line_to((0., 0.));
        path.line_to((10., 0.));
        path.curve_to((9., 0.), (8., 0.), (7., 0.));
        let corner = supported(&path)
            .into_iter()
            .find(|candidate| candidate.point == Point::ZERO)
            .unwrap();
        assert!(matches!(
            propose(
                &[path],
                &BTreeSet::from([corner.id]),
                1.0,
                0.001,
                &AtomicBool::new(false),
            ),
            Err(CornerError::SourceTopology(detail)) if detail.contains("Overlap")
        ));
    }

    #[test]
    fn rounding_that_reaches_a_hole_reports_result_topology() {
        use kurbo::Shape;

        let mut path = kurbo::Rect::new(10., 20., 50., 50.).to_path(0.001);
        path.extend(
            kurbo::Circle::new((46., 24.), 1.)
                .to_path(0.001)
                .elements()
                .iter()
                .copied(),
        );
        let cancel = AtomicBool::new(false);
        crate::path_contacts::validate_compound(std::slice::from_ref(&path), 0.001, &cancel)
            .unwrap();
        let corner = supported(&path)
            .into_iter()
            .find(|candidate| candidate.point == Point::new(50., 20.))
            .unwrap();
        assert!(matches!(
            propose(&[path], &BTreeSet::from([corner.id]), 14.0, 0.001, &cancel),
            Err(CornerError::Topology(_))
        ));
    }

    #[test]
    fn compound_paths_keep_subpath_identity_and_equal_coordinates_distinct() {
        let mut path = open_corner();
        path.move_to((0., 0.));
        path.line_to((10., 0.));
        path.line_to((10., -10.));
        let found = supported(&path);
        assert_eq!(found.len(), 2);
        assert_ne!(found[0].id.subpath_index, found[1].id.subpath_index);
        assert_eq!(found[0].point, Point::new(10., 0.));
        assert_eq!(found[1].point, Point::new(10., 0.));
    }

    #[test]
    fn smooth_degenerate_and_unsupported_selections_are_explicit() {
        let mut smooth = BezPath::new();
        smooth.move_to((0., 0.));
        smooth.line_to((10., 0.));
        smooth.line_to((20., 0.));
        let found = candidates(&[smooth], 1e-6, &AtomicBool::new(false)).unwrap();
        assert_eq!(found[1].support, CornerSupport::SmoothJoin);
        let mut degenerate = BezPath::new();
        degenerate.move_to((0., 0.));
        degenerate.line_to((10., 0.));
        degenerate.line_to((10., 0.));
        let found = candidates(&[degenerate], 1e-6, &AtomicBool::new(false)).unwrap();
        assert_eq!(found[1].support, CornerSupport::DegenerateTangent);
        assert!(matches!(
            propose(
                &[open_corner()],
                &BTreeSet::from([CornerId {
                    source_index: 0,
                    subpath_index: 0,
                    incoming_element: ENDPOINT_ELEMENT,
                    outgoing_element: 1,
                }]),
                1.0,
                1e-6,
                &AtomicBool::new(false),
            ),
            Err(CornerError::UnsupportedCorner(
                _,
                CornerSupport::OpenEndpoint
            ))
        ));
    }

    #[test]
    fn adjacent_oversized_fillets_fail_as_one_complete_proposal() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((10., 0.));
        path.line_to((10., 2.));
        path.line_to((20., 2.));
        let ids = supported(&path)
            .into_iter()
            .map(|candidate| candidate.id)
            .collect();
        assert!(matches!(
            propose(&[path], &ids, 2.0, 1e-6, &AtomicBool::new(false)),
            Err(CornerError::InteractingFillets(..)) | Err(CornerError::NoTangentSolution(_))
        ));
    }

    #[test]
    fn cancellation_invalid_numbers_and_source_budget_are_bounded() {
        let cancelled = AtomicBool::new(true);
        assert_eq!(
            candidates(&[open_corner()], 1e-6, &cancelled),
            Err(CornerError::Cancelled)
        );
        assert_eq!(
            candidates(&[open_corner()], f64::NAN, &AtomicBool::new(false)),
            Err(CornerError::InvalidTolerance)
        );
        assert_eq!(
            candidates(
                &[open_corner()],
                MIN_TOLERANCE_MM / 2.0,
                &AtomicBool::new(false)
            ),
            Err(CornerError::InvalidTolerance)
        );
        assert_eq!(
            candidates(
                &[open_corner()],
                MAX_TOLERANCE_MM * 2.0,
                &AtomicBool::new(false)
            ),
            Err(CornerError::InvalidTolerance)
        );
        let paths = vec![open_corner(); MAX_PATHS + 1];
        assert!(matches!(
            candidates(&paths, 1e-6, &AtomicBool::new(false)),
            Err(CornerError::WorkLimit(_))
        ));
        let selected = (0..=MAX_SELECTED)
            .map(|element| CornerId {
                source_index: 0,
                subpath_index: 0,
                incoming_element: element,
                outgoing_element: element + 1,
            })
            .collect();
        assert_eq!(
            propose(
                &[open_corner()],
                &selected,
                1.0,
                1e-6,
                &AtomicBool::new(false),
            ),
            Err(CornerError::TooManySelected)
        );
        let corner = supported(&open_corner())[0].id;
        assert_eq!(
            propose(
                &[open_corner()],
                &BTreeSet::from([corner]),
                MAX_RADIUS_MM * 2.0,
                1e-6,
                &AtomicBool::new(false),
            ),
            Err(CornerError::InvalidRadius)
        );
    }

    #[test]
    fn analytic_endpoint_derivative_refuses_true_cusp() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.curve_to((3., 0.), (10., 0.), (10., 0.));
        path.line_to((10., 10.));
        let found = candidates(&[path], 1e-6, &AtomicBool::new(false)).unwrap();
        assert_eq!(found[1].support, CornerSupport::DegenerateTangent);
    }

    #[test]
    fn clockwise_and_counterclockwise_local_wedges_use_matching_sweeps() {
        for path in [open_corner(), {
            let mut path = BezPath::new();
            path.move_to((0., 0.));
            path.line_to((10., 0.));
            path.line_to((10., -10.));
            path
        }] {
            let corner = supported(&path)[0].id;
            let proposal = propose(
                &[path],
                &BTreeSet::from([corner]),
                2.0,
                1e-6,
                &AtomicBool::new(false),
            )
            .unwrap();
            let diagnostic = &proposal.diagnostics[0];
            assert!(diagnostic.residual_mm.is_finite());
            assert!(diagnostic.residual_mm <= 2.251e-6);
        }
    }

    #[test]
    fn retained_gap_uses_curve_arclength_not_endpoint_chord() {
        let segment = PathSeg::Cubic(kurbo::CubicBez::new(
            (0., 0.),
            (100., 0.),
            (-100., 0.),
            (0., 0.),
        ));
        let piece = Piece {
            element: 1,
            original: PathEl::CurveTo((100., 0.).into(), (-100., 0.).into(), (0., 0.).into()),
            segment,
            implicit_close: false,
        };
        let subpath = Subpath {
            source: 0,
            index: 0,
            start: Point::ZERO,
            pieces: vec![piece],
            closed: false,
        };
        let start_id = CornerId {
            source_index: 0,
            subpath_index: 0,
            incoming_element: 0,
            outgoing_element: 1,
        };
        let end_id = CornerId {
            source_index: 0,
            subpath_index: 0,
            incoming_element: 1,
            outgoing_element: 2,
        };
        let solution = |id, incoming_parameter, outgoing_parameter| Solution {
            id,
            incoming_parameter,
            outgoing_parameter,
            entry: Point::ZERO,
            exit: Point::ZERO,
            center: Point::new(0., 1.),
            sweep: 1.,
            straight: false,
            exact_end: false,
            error_bound: 0.,
        };
        let solutions = BTreeMap::from([
            (start_id, solution(start_id, 0.0, 0.2)),
            (end_id, solution(end_id, 0.8, 1.0)),
        ]);
        let index = SolutionIndex::new(&solutions).unwrap();
        validate_interactions(&[subpath], &index, 1e-6, &AtomicBool::new(false)).unwrap();
    }

    #[test]
    fn arc_emission_obeys_cancellation_and_output_budget() {
        let solution = Solution {
            id: CornerId {
                source_index: 0,
                subpath_index: 0,
                incoming_element: 1,
                outgoing_element: 2,
            },
            incoming_parameter: 0.5,
            outgoing_parameter: 0.5,
            entry: Point::new(1., 0.),
            exit: Point::new(0., 1.),
            center: Point::ZERO,
            sweep: core::f64::consts::FRAC_PI_2,
            straight: false,
            exact_end: false,
            error_bound: 0.,
        };
        let mut path = BezPath::new();
        let mut count = 0;
        assert_eq!(
            append_arc(
                &mut path,
                &solution,
                1e-6,
                &mut count,
                &AtomicBool::new(true)
            ),
            Err(CornerError::Cancelled)
        );
        let mut count = MAX_OUTPUT_ELEMENTS;
        assert!(matches!(
            append_arc(
                &mut path,
                &solution,
                1e-6,
                &mut count,
                &AtomicBool::new(false)
            ),
            Err(CornerError::WorkLimit(_))
        ));
    }

    #[test]
    fn untouched_quadratic_and_cubic_elements_remain_exact() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.quad_to((2., 0.), (4., 0.));
        path.line_to((4., 4.));
        path.curve_to((6., 4.), (8., 4.), (10., 4.));
        let original_cubic = path.elements()[3];
        let corner = supported(&path)[0].id;
        let proposal = propose(
            &[path],
            &BTreeSet::from([corner]),
            0.5,
            1e-5,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(proposal.paths[0].elements().last(), Some(&original_cubic));
    }
}
