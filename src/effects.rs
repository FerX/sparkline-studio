//! Pure, source-preserving planar effects with explicit approximation contracts.

use kurbo::{
    Affine, BezPath, CubicBez, ParamCurve, ParamCurveArclen, ParamCurveDeriv, PathEl, Point, Rect,
    Shape, Vec2,
};
use std::sync::atomic::{AtomicBool, Ordering};

#[path = "effects/curves.rs"]
mod curves;
#[path = "effects/flatten.rs"]
mod flatten;
#[path = "effects/operators/mod.rs"]
pub mod operators;

const MIN_EXTENT: f64 = 1.0e-9;
const MAX_SUBDIVISION_DEPTH: usize = 48;
const MAX_GUIDE_SPANS: usize = 256;
const MAX_GUIDE_PIECES: usize = 65_536;
const MAX_GUIDE_CERT_DEPTH: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Frame {
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Result<Self, EffectError> {
        let frame = Self {
            x,
            y,
            width,
            height,
        };
        frame.validate()?;
        Ok(frame)
    }

    /// Build a two-dimensional parameter frame around exact source bounds without
    /// changing the source geometry. A horizontal or vertical path is centered in
    /// the padded axis; a point-only input remains invalid.
    pub(crate) fn covering_bounds(
        bounds: Rect,
        minimum_extent_mm: f64,
    ) -> Result<Self, EffectError> {
        let width = bounds.width();
        let height = bounds.height();
        if ![
            bounds.x0,
            bounds.y0,
            bounds.x1,
            bounds.y1,
            minimum_extent_mm,
        ]
        .into_iter()
        .all(f64::is_finite)
            || minimum_extent_mm <= MIN_EXTENT
            || width < 0.0
            || height < 0.0
            || (width == 0.0 && height == 0.0)
        {
            return Err(EffectError::InvalidFrame);
        }
        let (x, width) = padded_axis(bounds.x0, bounds.x1, minimum_extent_mm);
        let (y, height) = padded_axis(bounds.y0, bounds.y1, minimum_extent_mm);
        Self::new(x, y, width, height)
    }

    fn validate(self) -> Result<(), EffectError> {
        if ![self.x, self.y, self.width, self.height]
            .into_iter()
            .all(f64::is_finite)
            || self.width <= MIN_EXTENT
            || self.height <= MIN_EXTENT
        {
            return Err(EffectError::InvalidFrame);
        }
        Ok(())
    }

    fn rect(self) -> Rect {
        Rect::new(self.x, self.y, self.x + self.width, self.y + self.height)
    }

    fn local(self, point: Point) -> Point {
        Point::new(point.x - self.x, point.y - self.y)
    }
}

fn padded_axis(minimum: f64, maximum: f64, minimum_extent: f64) -> (f64, f64) {
    let extent = maximum - minimum;
    if extent >= minimum_extent {
        (minimum, extent)
    } else {
        let center = minimum + extent * 0.5;
        (center - minimum_extent * 0.5, minimum_extent)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FramePolicy {
    Strict,
    FitInput,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CubicBoundary {
    pub controls: [Point; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BendFit {
    PreserveLength,
    StretchToGuide,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CircularBend {
    pub center: Point,
    pub radius_mm: f64,
    pub start_radians: f64,
    pub sweep_radians: f64,
    pub baseline_mm: f64,
    pub offset_mm: f64,
    pub reverse: bool,
    pub fit: BendFit,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GuideBend {
    pub guide: Vec<CubicBoundary>,
    pub baseline_mm: f64,
    pub offset_mm: f64,
    pub reverse: bool,
    pub fit: BendFit,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    Affine(Affine),
    Perspective {
        corners: [Point; 4],
    },
    Envelope {
        corners: [Point; 4],
    },
    CurvedEnvelope {
        boundaries: [CubicBoundary; 4],
    },
    CircularBend(CircularBend),
    /// One bicubic patch with all sixteen controls free. `points[i][j]` is the
    /// control `i` across and `j` up the source frame.
    Lattice {
        points: [[Point; 4]; 4],
    },
    GuideBend(GuideBend),
    /// Rewrites the whole path instead of mapping its points.
    Operator(operators::PathOperator),
}

#[derive(Clone, Debug, PartialEq)]
pub struct EffectStage {
    pub id: String,
    pub enabled: bool,
    pub source_frame: Frame,
    pub frame_policy: FramePolicy,
    pub effect: Effect,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EffectChain {
    pub stages: Vec<EffectStage>,
    pub tolerance_mm: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EffectDiagnostic {
    pub stage: usize,
    pub code: &'static str,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct EffectProposal {
    pub paths: Vec<BezPath>,
    pub bounds: Rect,
    pub max_error_mm: f64,
    pub diagnostics: Vec<EffectDiagnostic>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EffectError {
    EmptyInput,
    InvalidPath {
        path: usize,
        element: usize,
    },
    InvalidFrame,
    InvalidTolerance,
    InvalidStage {
        stage: usize,
        reason: String,
    },
    OutsideFrame {
        stage: usize,
    },
    FoldedMap {
        stage: usize,
    },
    UncertifiableMap {
        stage: usize,
    },
    UnsupportedGuide {
        stage: usize,
    },
    ApproximationLimit {
        stage: usize,
    },
    OutputCapacity {
        maximum: usize,
    },
    ErrorBudgetExceeded {
        estimated_mm: f64,
        requested_mm: f64,
    },
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvelopePreset {
    Arc,
    Wave,
    Bulge,
    ArchTop,
    Pinch,
    Fan,
}

/// Construct the legacy named presets as ordinary envelope definitions.
pub fn envelope_preset(
    frame: Frame,
    preset: EnvelopePreset,
    strength: f64,
) -> Result<Effect, EffectError> {
    frame.validate()?;
    if !strength.is_finite() {
        return Err(EffectError::InvalidStage {
            stage: 0,
            reason: "preset strength must be finite".into(),
        });
    }
    let x = frame.x;
    let y = frame.y;
    let w = frame.width;
    let h = frame.height;
    let corners = [
        Point::new(x, y),
        Point::new(x + w, y),
        Point::new(x + w, y + h),
        Point::new(x, y + h),
    ];
    if preset == EnvelopePreset::Fan {
        return Ok(Effect::Perspective {
            corners: [
                corners[0],
                corners[1],
                Point::new(x + w * (1.0 + strength), y + h),
                Point::new(x - w * strength, y + h),
            ],
        });
    }
    let line = |a: Point, b: Point| CubicBoundary {
        controls: [
            a,
            lerp_point(a, b, 1.0 / 3.0),
            lerp_point(a, b, 2.0 / 3.0),
            b,
        ],
    };
    let mut boundaries = [
        line(corners[0], corners[1]),
        line(corners[1], corners[2]),
        line(corners[3], corners[2]),
        line(corners[0], corners[3]),
    ];
    let delta = strength * h;
    for index in 1..=2 {
        match preset {
            EnvelopePreset::Arc | EnvelopePreset::ArchTop => {
                boundaries[2].controls[index].y += delta;
                if preset == EnvelopePreset::Arc {
                    boundaries[0].controls[index].y += delta;
                }
            }
            EnvelopePreset::Wave => {
                boundaries[2].controls[index].y += if index == 1 { delta } else { -delta };
                boundaries[0].controls[index].y += if index == 1 { delta } else { -delta };
            }
            EnvelopePreset::Bulge => {
                boundaries[2].controls[index].y += delta;
                boundaries[0].controls[index].y -= delta;
            }
            EnvelopePreset::Pinch => {
                boundaries[1].controls[index].x -= strength * w;
                boundaries[3].controls[index].x += strength * w;
            }
            EnvelopePreset::Fan => unreachable!(),
        }
    }
    Ok(Effect::CurvedEnvelope { boundaries })
}

/// Evaluate an ordered effect chain from immutable source geometry.
pub fn evaluate(
    source: &[BezPath],
    chain: &EffectChain,
    cancelled: &AtomicBool,
) -> Result<EffectProposal, EffectError> {
    evaluate_with_path_limit(source, chain, cancelled, usize::MAX)
}

/// Evaluate with an element limit for each input and reconstructed path.
pub fn evaluate_with_path_limit(
    source: &[BezPath],
    chain: &EffectChain,
    cancelled: &AtomicBool,
    maximum: usize,
) -> Result<EffectProposal, EffectError> {
    validate_paths(source)?;
    if !chain.tolerance_mm.is_finite() || chain.tolerance_mm <= 0.0 {
        return Err(EffectError::InvalidTolerance);
    }
    check_cancelled(cancelled)?;
    // Every transformation preserves or expands the operation count of a valid path.
    if source.iter().any(|path| path.elements().len() > maximum) {
        return Err(EffectError::OutputCapacity { maximum });
    }
    let enabled = chain.stages.iter().filter(|stage| stage.enabled).count();
    if enabled == 0 {
        let bounds = paths_bounds(source)?;
        return Ok(EffectProposal {
            paths: source.to_vec(),
            bounds,
            max_error_mm: 0.0,
            diagnostics: Vec::new(),
        });
    }

    let mut paths = source.to_vec();
    let mut accumulated_error = 0.0;
    let mut diagnostics = Vec::new();
    let mut remaining = enabled;
    for (stage_index, stage) in chain.stages.iter().enumerate() {
        if !stage.enabled {
            continue;
        }
        check_cancelled(cancelled)?;
        if let Effect::Operator(operator) = &stage.effect {
            let limits = operators::Limits {
                cancel: cancelled,
                maximum,
                stage: stage_index,
            };
            paths = paths
                .iter()
                .map(|path| operator.apply(path, &limits))
                .collect::<Result<_, _>>()?;
            remaining -= 1;
            diagnostics.push(EffectDiagnostic {
                stage: stage_index,
                code: operator.code(),
                message: format!("{} rewrote the path", stage.id),
            });
            continue;
        }
        stage
            .source_frame
            .validate()
            .map_err(|_| EffectError::InvalidStage {
                stage: stage_index,
                reason: "invalid source frame".into(),
            })?;
        let current_bounds = paths_bounds(&paths)?;
        let frame = match stage.frame_policy {
            FramePolicy::Strict => {
                if !rect_contains(stage.source_frame.rect(), current_bounds) {
                    return Err(EffectError::OutsideFrame { stage: stage_index });
                }
                stage.source_frame
            }
            FramePolicy::FitInput => Frame::covering_bounds(current_bounds, chain.tolerance_mm)
                .map_err(|_| EffectError::InvalidStage {
                    stage: stage_index,
                    reason: "the preceding result has no finite drawable extent".into(),
                })?,
        };
        let available = chain.tolerance_mm - accumulated_error;
        let stage_budget = available / remaining as f64;
        let map = PreparedMap::new(
            &stage.effect,
            frame,
            stage_index,
            stage_budget * 0.25,
            cancelled,
        )?;
        let exact_identity = effect_is_exact_identity(&stage.effect, frame);
        accumulated_error *= map.lipschitz();
        if accumulated_error >= chain.tolerance_mm {
            return Err(EffectError::ErrorBudgetExceeded {
                estimated_mm: accumulated_error,
                requested_mm: chain.tolerance_mm,
            });
        }
        // Reserve an equal share of the error still available after propagating
        // earlier stages. A later expansive map may consume that reserve and fail
        // explicitly; it never causes the requested tolerance to be relaxed.
        let stage_budget = (chain.tolerance_mm - accumulated_error) / remaining as f64;
        let intrinsic_error = map.intrinsic_error();
        if intrinsic_error >= stage_budget {
            return Err(EffectError::UncertifiableMap { stage: stage_index });
        }
        let reconstruction_budget = stage_budget - intrinsic_error;
        // Identity envelope/projective controls are common when an editor is opened
        // and applied without moving a handle. Keep the authoritative source elements
        // byte-for-byte instead of reconstructing a mathematically unchanged path.
        if !exact_identity {
            if let Some(affine) = map.affine() {
                paths = paths
                    .iter()
                    .map(|path| map_affine_path(path, affine))
                    .collect();
            } else {
                let (mapped, reconstruction_error) = map_paths_adaptive(
                    &paths,
                    &map,
                    reconstruction_budget,
                    stage_index,
                    cancelled,
                    maximum,
                )?;
                paths = mapped;
                accumulated_error += reconstruction_error + intrinsic_error;
            }
        }
        remaining -= 1;
        diagnostics.push(EffectDiagnostic {
            stage: stage_index,
            code: map.code(),
            message: format!(
                "{} evaluated with accumulated error at most {:.6} mm",
                stage.id, accumulated_error
            ),
        });
        if accumulated_error > chain.tolerance_mm {
            return Err(EffectError::ErrorBudgetExceeded {
                estimated_mm: accumulated_error,
                requested_mm: chain.tolerance_mm,
            });
        }
    }
    validate_paths(&paths)?;
    Ok(EffectProposal {
        bounds: paths_bounds(&paths)?,
        paths,
        max_error_mm: accumulated_error,
        diagnostics,
    })
}

/// Evenly spaced controls, which leave the frame unchanged.
pub fn identity_lattice(frame: Frame) -> [[Point; 4]; 4] {
    std::array::from_fn(|i| {
        std::array::from_fn(|j| {
            Point::new(
                frame.x + frame.width * i as f64 / 3.0,
                frame.y + frame.height * j as f64 / 3.0,
            )
        })
    })
}

fn effect_is_exact_identity(effect: &Effect, frame: Frame) -> bool {
    let corners = [
        Point::new(frame.x, frame.y),
        Point::new(frame.x + frame.width, frame.y),
        Point::new(frame.x + frame.width, frame.y + frame.height),
        Point::new(frame.x, frame.y + frame.height),
    ];
    match effect {
        Effect::Perspective { corners: actual } | Effect::Envelope { corners: actual } => {
            *actual == corners
        }
        Effect::CurvedEnvelope { boundaries } => {
            let straight = |a: Point, b: Point| CubicBoundary {
                controls: [
                    a,
                    lerp_point(a, b, 1.0 / 3.0),
                    lerp_point(a, b, 2.0 / 3.0),
                    b,
                ],
            };
            *boundaries
                == [
                    straight(corners[0], corners[1]),
                    straight(corners[1], corners[2]),
                    straight(corners[3], corners[2]),
                    straight(corners[0], corners[3]),
                ]
        }
        Effect::Lattice { points } => *points == identity_lattice(frame),
        Effect::Affine(_)
        | Effect::CircularBend(_)
        | Effect::GuideBend(_)
        | Effect::Operator(_) => false,
    }
}

fn validate_paths(paths: &[BezPath]) -> Result<(), EffectError> {
    if paths.is_empty() {
        return Err(EffectError::EmptyInput);
    }
    for (path_index, path) in paths.iter().enumerate() {
        if path.elements().is_empty() {
            return Err(EffectError::InvalidPath {
                path: path_index,
                element: 0,
            });
        }
        let mut open = false;
        for (element_index, element) in path.elements().iter().enumerate() {
            let finite = |point: &Point| point.x.is_finite() && point.y.is_finite();
            let points_finite = match element {
                PathEl::MoveTo(point) | PathEl::LineTo(point) => finite(point),
                PathEl::QuadTo(a, b) => finite(a) && finite(b),
                PathEl::CurveTo(a, b, c) => finite(a) && finite(b) && finite(c),
                PathEl::ClosePath => true,
            };
            if !points_finite {
                return Err(EffectError::InvalidPath {
                    path: path_index,
                    element: element_index,
                });
            }
            match element {
                PathEl::MoveTo(_) => open = true,
                PathEl::LineTo(_) | PathEl::QuadTo(..) | PathEl::CurveTo(..) if !open => {
                    return Err(EffectError::InvalidPath {
                        path: path_index,
                        element: element_index,
                    });
                }
                PathEl::ClosePath if !open => {
                    return Err(EffectError::InvalidPath {
                        path: path_index,
                        element: element_index,
                    });
                }
                PathEl::ClosePath => open = false,
                _ => {}
            }
        }
    }
    Ok(())
}

fn paths_bounds(paths: &[BezPath]) -> Result<Rect, EffectError> {
    let mut bounds: Option<Rect> = None;
    for path in paths {
        let next = path.bounding_box();
        bounds = Some(match bounds {
            Some(value) => value.union(next),
            None => next,
        });
    }
    bounds.ok_or(EffectError::EmptyInput)
}

fn rect_contains(outer: Rect, inner: Rect) -> bool {
    let scale = outer.width().abs().max(outer.height().abs()).max(1.0);
    let epsilon = 64.0 * f64::EPSILON * scale;
    inner.x0 >= outer.x0 - epsilon
        && inner.y0 >= outer.y0 - epsilon
        && inner.x1 <= outer.x1 + epsilon
        && inner.y1 <= outer.y1 + epsilon
}

fn check_cancelled(cancelled: &AtomicBool) -> Result<(), EffectError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(EffectError::Cancelled)
    } else {
        Ok(())
    }
}

#[derive(Clone)]
enum PreparedMap {
    Affine(Affine),
    Projective(ProjectiveMap),
    Patch(PatchMap),
    Bend(BendMap),
    GuideBend(GuideBendMap),
}

impl PreparedMap {
    fn new(
        effect: &Effect,
        frame: Frame,
        stage: usize,
        map_tolerance: f64,
        cancelled: &AtomicBool,
    ) -> Result<Self, EffectError> {
        match effect {
            Effect::Affine(affine) => {
                if affine.as_coeffs().into_iter().all(f64::is_finite) {
                    Ok(Self::Affine(*affine))
                } else {
                    Err(EffectError::InvalidStage {
                        stage,
                        reason: "affine coefficients must be finite".into(),
                    })
                }
            }
            Effect::Perspective { corners } => Ok(Self::Projective(ProjectiveMap::new(
                frame, *corners, stage,
            )?)),
            Effect::Envelope { corners } => {
                Ok(Self::Patch(PatchMap::from_corners(frame, *corners, stage)?))
            }
            Effect::CurvedEnvelope { boundaries } => Ok(Self::Patch(PatchMap::from_boundaries(
                frame,
                *boundaries,
                stage,
            )?)),
            Effect::Lattice { points } => {
                Ok(Self::Patch(PatchMap::from_net(frame, *points, stage)?))
            }
            Effect::CircularBend(bend) => Ok(Self::Bend(BendMap::new(frame, *bend, stage)?)),
            Effect::GuideBend(bend) => Ok(Self::GuideBend(GuideBendMap::new(
                frame,
                bend.clone(),
                stage,
                map_tolerance,
                cancelled,
            )?)),
            // Operators are applied before any map is prepared.
            Effect::Operator(_) => Err(EffectError::UncertifiableMap { stage }),
        }
    }

    fn point(&self, point: Point) -> Point {
        match self {
            Self::Affine(map) => *map * point,
            Self::Projective(map) => map.point(point),
            Self::Patch(map) => map.point(point),
            Self::Bend(map) => map.point(point),
            Self::GuideBend(map) => map.point(point),
        }
    }

    fn lipschitz(&self) -> f64 {
        match self {
            Self::Affine(map) => affine_lipschitz(*map),
            Self::Projective(map) => map.lipschitz,
            Self::Patch(map) => map.lipschitz,
            Self::Bend(map) => map.lipschitz,
            Self::GuideBend(map) => map.lipschitz,
        }
    }

    fn hessian(&self) -> f64 {
        match self {
            Self::Affine(_) => 0.0,
            Self::Projective(map) => map.hessian,
            Self::Patch(map) => map.hessian,
            Self::Bend(map) => map.hessian,
            Self::GuideBend(map) => map.hessian,
        }
    }

    fn affine(&self) -> Option<Affine> {
        if let Self::Affine(value) = self {
            Some(*value)
        } else {
            None
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Affine(_) => "exact-affine",
            Self::Projective(_) => "bounded-perspective",
            Self::Patch(_) => "bounded-envelope",
            Self::Bend(_) => "bounded-circular-bend",
            Self::GuideBend(_) => "bounded-open-guide-bend",
        }
    }

    fn intrinsic_error(&self) -> f64 {
        match self {
            Self::GuideBend(map) => map.inversion_error,
            _ => 0.0,
        }
    }
}

fn affine_lipschitz(affine: Affine) -> f64 {
    let [a, b, c, d, _, _] = affine.as_coeffs();
    (a * a + b * b + c * c + d * d).sqrt()
}

fn map_affine_path(path: &BezPath, affine: Affine) -> BezPath {
    BezPath::from_vec(
        path.elements()
            .iter()
            .map(|element| match element {
                PathEl::MoveTo(p) => PathEl::MoveTo(affine * *p),
                PathEl::LineTo(p) => PathEl::LineTo(affine * *p),
                PathEl::QuadTo(a, b) => PathEl::QuadTo(affine * *a, affine * *b),
                PathEl::CurveTo(a, b, c) => PathEl::CurveTo(affine * *a, affine * *b, affine * *c),
                PathEl::ClosePath => PathEl::ClosePath,
            })
            .collect(),
    )
}

fn map_paths_adaptive(
    paths: &[BezPath],
    map: &PreparedMap,
    budget: f64,
    stage: usize,
    cancelled: &AtomicBool,
    maximum: usize,
) -> Result<(Vec<BezPath>, f64), EffectError> {
    if !budget.is_finite()
        || budget <= 0.0
        || !map.lipschitz().is_finite()
        || !map.hessian().is_finite()
    {
        return Err(EffectError::UncertifiableMap { stage });
    }
    let source_tolerance = budget / (2.0 * map.lipschitz().max(1.0));
    let map_budget = budget / 2.0;
    let line_context = MappedLineContext {
        map,
        budget: map_budget,
        stage,
        cancelled,
        maximum,
    };
    let mut output = Vec::with_capacity(paths.len());
    let mut maximum_chord_error: f64 = 0.0;
    let mut has_source_curves = false;
    if matches!(
        map,
        PreparedMap::Projective(_) | PreparedMap::Patch(_) | PreparedMap::Bend(_)
    ) {
        let context = MappedLineContext {
            budget,
            ..line_context
        };
        let mut bound: f64 = 0.0;
        for path in paths {
            let (result, error) = curves::map_path(path, &context)?;
            bound = bound.max(error);
            output.push(result);
        }
        return Ok((output, bound));
    }
    for path in paths {
        let mut result = BezPath::new();
        let mut source_current: Option<Point> = None;
        let mut source_start: Option<Point> = None;
        has_source_curves |= flatten::try_flatten(path, source_tolerance, cancelled, |element| {
            match element {
                PathEl::MoveTo(point) => {
                    line_context.check_room(&result)?;
                    result.move_to(map.point(point));
                    source_current = Some(point);
                    source_start = Some(point);
                }
                PathEl::LineTo(point) => {
                    let start = source_current.ok_or(EffectError::InvalidPath {
                        path: 0,
                        element: 0,
                    })?;
                    maximum_chord_error = maximum_chord_error.max(append_mapped_line(
                        &mut result,
                        &line_context,
                        start,
                        point,
                        0,
                    )?);
                    source_current = Some(point);
                }
                PathEl::ClosePath => {
                    // Flatten forwards the close marker, not its implicit source edge.
                    if let (Some(start), Some(end)) = (source_current, source_start) {
                        if start != end {
                            maximum_chord_error = maximum_chord_error.max(append_mapped_line(
                                &mut result,
                                &line_context,
                                start,
                                end,
                                0,
                            )?);
                        }
                    }
                    line_context.check_room(&result)?;
                    result.close_path();
                    source_current = None;
                    source_start = None;
                }
                PathEl::QuadTo(..) | PathEl::CurveTo(..) => {
                    unreachable!("flattening emits only moves, lines and closes")
                }
            }
            Ok(())
        })?;
        output.push(result);
    }
    // Pointwise distance bounds combine across subpaths by maximum. Only curves
    // consume flattening error; explicit and implicit source lines remain exact.
    let flattening_error = if has_source_curves {
        source_tolerance * map.lipschitz()
    } else {
        0.0
    };
    Ok((output, maximum_chord_error + flattening_error))
}

struct MappedLineContext<'a> {
    map: &'a PreparedMap,
    budget: f64,
    stage: usize,
    cancelled: &'a AtomicBool,
    maximum: usize,
}

impl MappedLineContext<'_> {
    fn check_room(&self, path: &BezPath) -> Result<(), EffectError> {
        check_cancelled(self.cancelled)?;
        if path.elements().len() >= self.maximum {
            return Err(EffectError::OutputCapacity {
                maximum: self.maximum,
            });
        }
        Ok(())
    }
}

fn append_mapped_line(
    output: &mut BezPath,
    context: &MappedLineContext<'_>,
    start: Point,
    end: Point,
    depth: usize,
) -> Result<f64, EffectError> {
    context.check_room(output)?;
    let length = (end - start).hypot();
    let error = context.map.hessian() * length * length / 8.0;
    if error <= context.budget {
        output.line_to(context.map.point(end));
        return Ok(error);
    }
    if depth >= MAX_SUBDIVISION_DEPTH || start == end {
        return Err(EffectError::ApproximationLimit {
            stage: context.stage,
        });
    }
    let middle = lerp_point(start, end, 0.5);
    let left = append_mapped_line(output, context, start, middle, depth + 1)?;
    let right = append_mapped_line(output, context, middle, end, depth + 1)?;
    Ok(left.max(right))
}

#[derive(Clone)]
struct ProjectiveMap {
    frame: Frame,
    matrix: [f64; 9],
    lipschitz: f64,
    hessian: f64,
}

impl ProjectiveMap {
    fn new(frame: Frame, corners: [Point; 4], stage: usize) -> Result<Self, EffectError> {
        validate_points(&corners, stage)?;
        if !strict_convex(corners) {
            return Err(EffectError::FoldedMap { stage });
        }
        let unit = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)];
        let mut a = [[0.0; 9]; 8];
        for (index, ((u, v), point)) in unit.into_iter().zip(corners).enumerate() {
            a[index * 2] = [
                u,
                v,
                1.0,
                0.0,
                0.0,
                0.0,
                -point.x * u,
                -point.x * v,
                point.x,
            ];
            a[index * 2 + 1] = [
                0.0,
                0.0,
                0.0,
                u,
                v,
                1.0,
                -point.y * u,
                -point.y * v,
                point.y,
            ];
        }
        let solution = solve_8(a).ok_or(EffectError::UncertifiableMap { stage })?;
        let matrix = [
            solution[0],
            solution[1],
            solution[2],
            solution[3],
            solution[4],
            solution[5],
            solution[6],
            solution[7],
            1.0,
        ];
        let denominators = unit.map(|(u, v)| matrix[6] * u + matrix[7] * v + 1.0);
        let minimum = denominators.into_iter().fold(f64::INFINITY, f64::min);
        if minimum <= 1.0e-10 {
            return Err(EffectError::FoldedMap { stage });
        }
        let max_nx = corners.iter().map(|p| p.x.abs()).fold(0.0, f64::max)
            * denominators.into_iter().fold(0.0, f64::max);
        let max_ny = corners.iter().map(|p| p.y.abs()).fold(0.0, f64::max)
            * denominators.into_iter().fold(0.0, f64::max);
        let derivative = |n: f64, ni: f64, di: f64, scale: f64| {
            (ni.abs() / minimum + n * di.abs() / (minimum * minimum)) / scale
        };
        let xu = derivative(max_nx, matrix[0], matrix[6], frame.width);
        let xv = derivative(max_nx, matrix[1], matrix[7], frame.height);
        let yu = derivative(max_ny, matrix[3], matrix[6], frame.width);
        let yv = derivative(max_ny, matrix[4], matrix[7], frame.height);
        let lipschitz = (xu * xu + xv * xv + yu * yu + yv * yv).sqrt().max(1.0e-12);
        let second = |n: f64, ni: f64, nj: f64, di: f64, dj: f64, si: f64, sj: f64| {
            ((ni.abs() * dj.abs() + nj.abs() * di.abs()) / (minimum * minimum)
                + 2.0 * n * di.abs() * dj.abs() / (minimum * minimum * minimum))
                / (si * sj)
        };
        let hessian = [
            second(
                max_nx,
                matrix[0],
                matrix[0],
                matrix[6],
                matrix[6],
                frame.width,
                frame.width,
            ),
            second(
                max_nx,
                matrix[0],
                matrix[1],
                matrix[6],
                matrix[7],
                frame.width,
                frame.height,
            ),
            second(
                max_nx,
                matrix[1],
                matrix[1],
                matrix[7],
                matrix[7],
                frame.height,
                frame.height,
            ),
            second(
                max_ny,
                matrix[3],
                matrix[3],
                matrix[6],
                matrix[6],
                frame.width,
                frame.width,
            ),
            second(
                max_ny,
                matrix[3],
                matrix[4],
                matrix[6],
                matrix[7],
                frame.width,
                frame.height,
            ),
            second(
                max_ny,
                matrix[4],
                matrix[4],
                matrix[7],
                matrix[7],
                frame.height,
                frame.height,
            ),
        ]
        .into_iter()
        .sum::<f64>();
        Ok(Self {
            frame,
            matrix,
            lipschitz,
            hessian,
        })
    }
    fn point(&self, point: Point) -> Point {
        let p = self.frame.local(point);
        let u = p.x / self.frame.width;
        let v = p.y / self.frame.height;
        let d = self.matrix[6] * u + self.matrix[7] * v + 1.0;
        Point::new(
            (self.matrix[0] * u + self.matrix[1] * v + self.matrix[2]) / d,
            (self.matrix[3] * u + self.matrix[4] * v + self.matrix[5]) / d,
        )
    }
}

// Index pairs mirror the matrix and control-net notation of the formulas.
#[allow(clippy::needless_range_loop)]
fn solve_8(mut rows: [[f64; 9]; 8]) -> Option<[f64; 8]> {
    for pivot in 0..8 {
        let row =
            (pivot..8).max_by(|a, b| rows[*a][pivot].abs().total_cmp(&rows[*b][pivot].abs()))?;
        if rows[row][pivot].abs() <= 1.0e-14 {
            return None;
        }
        rows.swap(pivot, row);
        let divisor = rows[pivot][pivot];
        for column in pivot..=8 {
            rows[pivot][column] /= divisor;
        }
        for other in 0..8 {
            if other != pivot {
                let factor = rows[other][pivot];
                for column in pivot..=8 {
                    rows[other][column] -= factor * rows[pivot][column];
                }
            }
        }
    }
    Some(std::array::from_fn(|i| rows[i][8]))
}

#[derive(Clone)]
struct PatchMap {
    frame: Frame,
    net: [[Point; 4]; 4],
    lipschitz: f64,
    hessian: f64,
}

impl PatchMap {
    fn from_corners(frame: Frame, corners: [Point; 4], stage: usize) -> Result<Self, EffectError> {
        validate_points(&corners, stage)?;
        let line = |a: Point, b: Point| CubicBoundary {
            controls: [
                a,
                lerp_point(a, b, 1.0 / 3.0),
                lerp_point(a, b, 2.0 / 3.0),
                b,
            ],
        };
        Self::from_boundaries(
            frame,
            [
                line(corners[0], corners[1]),
                line(corners[1], corners[2]),
                line(corners[3], corners[2]),
                line(corners[0], corners[3]),
            ],
            stage,
        )
    }
    fn from_boundaries(
        frame: Frame,
        b: [CubicBoundary; 4],
        stage: usize,
    ) -> Result<Self, EffectError> {
        let corners = [
            b[0].controls[0],
            b[0].controls[3],
            b[2].controls[3],
            b[2].controls[0],
        ];
        validate_points(
            &b.iter().flat_map(|x| x.controls).collect::<Vec<_>>(),
            stage,
        )?;
        let epsilon = 1.0e-9;
        let expected = [
            (b[0].controls[0], b[3].controls[0]),
            (b[0].controls[3], b[1].controls[0]),
            (b[2].controls[3], b[1].controls[3]),
            (b[2].controls[0], b[3].controls[3]),
        ];
        if expected.iter().any(|(a, c)| (*a - *c).hypot() > epsilon) {
            return Err(EffectError::InvalidStage {
                stage,
                reason: "curved envelope boundaries do not share corners".into(),
            });
        }
        let mut net = [[Point::ORIGIN; 4]; 4];
        for (i, row) in net.iter_mut().enumerate() {
            for (j, cell) in row.iter_mut().enumerate() {
                let u = i as f64 / 3.0;
                let v = j as f64 / 3.0;
                let blend = corners[0].to_vec2() * ((1.0 - u) * (1.0 - v))
                    + corners[1].to_vec2() * (u * (1.0 - v))
                    + corners[2].to_vec2() * (u * v)
                    + corners[3].to_vec2() * ((1.0 - u) * v);
                *cell = Point::ORIGIN
                    + b[0].controls[i].to_vec2() * (1.0 - v)
                    + b[2].controls[i].to_vec2() * v
                    + b[3].controls[j].to_vec2() * (1.0 - u)
                    + b[1].controls[j].to_vec2() * u
                    - blend;
            }
        }
        Self::from_net(frame, net, stage)
    }

    fn from_net(frame: Frame, net: [[Point; 4]; 4], stage: usize) -> Result<Self, EffectError> {
        validate_points(&net.concat(), stage)?;
        certify_patch(net, frame, stage, 0)?;
        let du = max_first(net, true) / frame.width;
        let dv = max_first(net, false) / frame.height;
        let lipschitz = (du * du + dv * dv).sqrt().max(1.0e-12);
        let hessian = max_second(net, true, true) / (frame.width * frame.width)
            + 2.0 * max_second(net, true, false) / (frame.width * frame.height)
            + max_second(net, false, false) / (frame.height * frame.height);
        Ok(Self {
            frame,
            net,
            lipschitz,
            hessian,
        })
    }
    fn point(&self, p: Point) -> Point {
        let p = self.frame.local(p);
        eval_net(self.net, p.x / self.frame.width, p.y / self.frame.height)
    }
}

fn lerp_point(a: Point, b: Point, t: f64) -> Point {
    a + (b - a) * t
}
fn eval_cubic(points: [Point; 4], t: f64) -> Point {
    let a = lerp_point(points[0], points[1], t);
    let b = lerp_point(points[1], points[2], t);
    let c = lerp_point(points[2], points[3], t);
    lerp_point(lerp_point(a, b, t), lerp_point(b, c, t), t)
}
fn eval_net(net: [[Point; 4]; 4], u: f64, v: f64) -> Point {
    eval_cubic(std::array::from_fn(|i| eval_cubic(net[i], v)), u)
}
// Index pairs mirror the matrix and control-net notation of the formulas.
#[allow(clippy::needless_range_loop)]
fn max_first(net: [[Point; 4]; 4], u: bool) -> f64 {
    let mut m: f64 = 0.0;
    if u {
        for i in 0..3 {
            for j in 0..4 {
                m = m.max(((net[i + 1][j] - net[i][j]) * 3.0).hypot());
            }
        }
    } else {
        for row in &net {
            for j in 0..3 {
                m = m.max(((row[j + 1] - row[j]) * 3.0).hypot());
            }
        }
    }
    m
}
// Index pairs mirror the matrix and control-net notation of the formulas.
#[allow(clippy::needless_range_loop)]
fn max_second(net: [[Point; 4]; 4], a: bool, b: bool) -> f64 {
    let mut m: f64 = 0.0;
    match (a, b) {
        (true, true) => {
            for i in 0..2 {
                for j in 0..4 {
                    m = m.max(
                        ((net[i + 2][j].to_vec2() - net[i + 1][j].to_vec2() * 2.0
                            + net[i][j].to_vec2())
                            * 6.0)
                            .hypot(),
                    );
                }
            }
        }
        (false, false) => {
            for row in &net {
                for j in 0..2 {
                    m = m.max(
                        ((row[j + 2].to_vec2() - row[j + 1].to_vec2() * 2.0 + row[j].to_vec2())
                            * 6.0)
                            .hypot(),
                    );
                }
            }
        }
        _ => {
            for i in 0..3 {
                for j in 0..3 {
                    m = m.max(
                        ((net[i + 1][j + 1].to_vec2()
                            - net[i + 1][j].to_vec2()
                            - net[i][j + 1].to_vec2()
                            + net[i][j].to_vec2())
                            * 9.0)
                            .hypot(),
                    );
                }
            }
        }
    }
    m
}

// Index pairs mirror the matrix and control-net notation of the formulas.
#[allow(clippy::needless_range_loop)]
fn certify_patch(
    net: [[Point; 4]; 4],
    frame: Frame,
    stage: usize,
    depth: usize,
) -> Result<(), EffectError> {
    let mut ux = (f64::INFINITY, f64::NEG_INFINITY);
    let mut uy = ux;
    let mut vx = ux;
    let mut vy = ux;
    for i in 0..3 {
        for j in 0..4 {
            let d = (net[i + 1][j] - net[i][j]) * 3.0 / frame.width;
            grow(&mut ux, d.x);
            grow(&mut uy, d.y);
        }
    }
    for row in &net {
        for j in 0..3 {
            let d = (row[j + 1] - row[j]) * 3.0 / frame.height;
            grow(&mut vx, d.x);
            grow(&mut vy, d.y);
        }
    }
    let det = sub_interval(mul_interval(ux, vy), mul_interval(uy, vx));
    if det.0 > 0.0 {
        return Ok(());
    }
    if det.1 <= 0.0 {
        return Err(EffectError::FoldedMap { stage });
    }
    if depth >= 24 {
        return Err(EffectError::UncertifiableMap { stage });
    }
    for child in split_net(net) {
        certify_patch(child, frame, stage, depth + 1)?;
    }
    Ok(())
}
fn grow(range: &mut (f64, f64), value: f64) {
    range.0 = range.0.min(value);
    range.1 = range.1.max(value)
}
fn mul_interval(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    let v = [a.0 * b.0, a.0 * b.1, a.1 * b.0, a.1 * b.1];
    (
        v.into_iter().fold(f64::INFINITY, f64::min),
        v.into_iter().fold(f64::NEG_INFINITY, f64::max),
    )
}
fn sub_interval(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    (a.0 - b.1, a.1 - b.0)
}
fn split_curve(p: [Point; 4]) -> ([Point; 4], [Point; 4]) {
    let a = lerp_point(p[0], p[1], 0.5);
    let b = lerp_point(p[1], p[2], 0.5);
    let c = lerp_point(p[2], p[3], 0.5);
    let d = lerp_point(a, b, 0.5);
    let e = lerp_point(b, c, 0.5);
    let f = lerp_point(d, e, 0.5);
    ([p[0], a, d, f], [f, e, c, p[3]])
}
fn split_net(net: [[Point; 4]; 4]) -> [[[Point; 4]; 4]; 4] {
    let mut l = [[Point::ORIGIN; 4]; 4];
    let mut r = l;
    for i in 0..4 {
        let (a, b) = split_curve(net[i]);
        l[i] = a;
        r[i] = b;
    }
    let mut out = [[[Point::ORIGIN; 4]; 4]; 4];
    for (half, base) in [l, r].into_iter().enumerate() {
        let mut low = [[Point::ORIGIN; 4]; 4];
        let mut high = low;
        for j in 0..4 {
            let column = std::array::from_fn(|i| base[i][j]);
            let (a, b) = split_curve(column);
            for i in 0..4 {
                low[i][j] = a[i];
                high[i][j] = b[i];
            }
        }
        out[half * 2] = low;
        out[half * 2 + 1] = high;
    }
    out
}

#[derive(Clone)]
struct BendMap {
    frame: Frame,
    bend: CircularBend,
    factor: f64,
    start: f64,
    sweep: f64,
    lipschitz: f64,
    hessian: f64,
}
impl BendMap {
    fn new(frame: Frame, mut bend: CircularBend, stage: usize) -> Result<Self, EffectError> {
        if ![
            bend.center.x,
            bend.center.y,
            bend.radius_mm,
            bend.start_radians,
            bend.sweep_radians,
            bend.baseline_mm,
            bend.offset_mm,
        ]
        .into_iter()
        .all(f64::is_finite)
            || bend.radius_mm <= MIN_EXTENT
            || bend.sweep_radians.abs() <= MIN_EXTENT
            || bend.sweep_radians.abs() >= std::f64::consts::TAU
        {
            return Err(EffectError::UnsupportedGuide { stage });
        }
        if bend.reverse {
            bend.start_radians += bend.sweep_radians;
            bend.sweep_radians = -bend.sweep_radians;
        }
        let length = bend.radius_mm * bend.sweep_radians.abs();
        let factor = match bend.fit {
            BendFit::PreserveLength => {
                if frame.width > length + 1.0e-9 {
                    return Err(EffectError::OutsideFrame { stage });
                }
                1.0
            }
            BendFit::StretchToGuide => length / frame.width,
        };
        let sign = bend.sweep_radians.signum();
        let z0 = bend.offset_mm - bend.baseline_mm;
        let z1 = z0 + frame.height;
        if [z0, z1]
            .into_iter()
            .map(|z| bend.radius_mm - sign * z)
            .fold(f64::INFINITY, f64::min)
            <= 1.0e-9
        {
            return Err(EffectError::FoldedMap { stage });
        }
        let zmax = z0.abs().max(z1.abs());
        let curvature = 1.0 / bend.radius_mm;
        let lipschitz = (factor * factor * (1.0 + curvature * zmax).powi(2) + 1.0).sqrt();
        let hessian =
            factor * factor * curvature * (1.0 + curvature * zmax) + 2.0 * factor * curvature;
        Ok(Self {
            frame,
            start: bend.start_radians,
            sweep: bend.sweep_radians,
            bend,
            factor,
            lipschitz,
            hessian,
        })
    }
    fn point(&self, p: Point) -> Point {
        let local = self.frame.local(p);
        let sign = self.sweep.signum();
        let angle = self.start + sign * local.x * self.factor / self.bend.radius_mm;
        let z = local.y - self.bend.baseline_mm + self.bend.offset_mm;
        let radius = self.bend.radius_mm - sign * z;
        Point::new(
            self.bend.center.x + radius * angle.cos(),
            self.bend.center.y + radius * angle.sin(),
        )
    }
}

#[derive(Clone)]
struct GuideSpan {
    curve: CubicBez,
    start_mm: f64,
    length_mm: f64,
}

#[derive(Clone)]
struct GuideBendMap {
    frame: Frame,
    bend: GuideBend,
    spans: Vec<GuideSpan>,
    length_mm: f64,
    factor: f64,
    arclen_accuracy_mm: f64,
    inversion_error: f64,
    lipschitz: f64,
    hessian: f64,
}

#[derive(Clone, Copy)]
struct GuideBounds {
    speed_min: f64,
    speed_max: f64,
    acceleration_max: f64,
    jerk_max: f64,
    curvature_max: f64,
    curvature_rate_max: f64,
}

type Interval = (f64, f64);

#[derive(Clone, Copy)]
struct DerivativeIntervals {
    dx: Interval,
    dy: Interval,
    ddx: Interval,
    ddy: Interval,
}

impl GuideBendMap {
    fn new(
        frame: Frame,
        mut bend: GuideBend,
        stage: usize,
        map_tolerance: f64,
        cancelled: &AtomicBool,
    ) -> Result<Self, EffectError> {
        if bend.guide.is_empty()
            || bend.guide.len() > MAX_GUIDE_SPANS
            || !map_tolerance.is_finite()
            || map_tolerance <= 0.0
            || ![bend.baseline_mm, bend.offset_mm]
                .into_iter()
                .all(f64::is_finite)
        {
            return Err(EffectError::UnsupportedGuide { stage });
        }
        for boundary in &bend.guide {
            validate_points(&boundary.controls, stage)?;
        }
        if bend.reverse {
            bend.guide.reverse();
            for boundary in &mut bend.guide {
                boundary.controls.reverse();
            }
        }
        let join_epsilon = 1.0e-8 * frame.width.max(frame.height).max(1.0);
        for pair in bend.guide.windows(2) {
            let left = pair[0].controls;
            let right = pair[1].controls;
            if (left[3] - right[0]).hypot() > join_epsilon {
                return Err(EffectError::InvalidStage {
                    stage,
                    reason: "open bend guide spans must be connected".into(),
                });
            }
            let a = left[3] - left[2];
            let b = right[1] - right[0];
            if a.hypot() <= MIN_EXTENT
                || b.hypot() <= MIN_EXTENT
                || a.cross(b).abs() > 1.0e-9 * a.hypot() * b.hypot()
                || a.dot(b) <= 0.0
            {
                return Err(EffectError::InvalidStage {
                    stage,
                    reason: "open bend guide joins need one continuous forward tangent".into(),
                });
            }
        }
        let arclen_accuracy_mm = (map_tolerance / (8.0 * bend.guide.len() as f64)).max(1.0e-12);
        let mut spans = Vec::with_capacity(bend.guide.len());
        let mut length_mm = 0.0;
        for boundary in &bend.guide {
            check_cancelled(cancelled)?;
            let c = boundary.controls;
            let curve = CubicBez::new(c[0], c[1], c[2], c[3]);
            let length = curve.arclen(arclen_accuracy_mm);
            if !length.is_finite() || length <= MIN_EXTENT {
                return Err(EffectError::UnsupportedGuide { stage });
            }
            spans.push(GuideSpan {
                curve,
                start_mm: length_mm,
                length_mm: length,
            });
            length_mm += length;
        }
        let factor = match bend.fit {
            BendFit::PreserveLength => {
                if frame.width > length_mm + arclen_accuracy_mm * bend.guide.len() as f64 {
                    return Err(EffectError::OutsideFrame { stage });
                }
                1.0
            }
            BendFit::StretchToGuide => length_mm / frame.width,
        };
        let z0 = bend.offset_mm - bend.baseline_mm;
        let z1 = z0 + frame.height;
        let z = (z0.min(z1), z0.max(z1));
        let middle = guide_value(&spans, length_mm * 0.5, arclen_accuracy_mm);
        let tangent = middle.1 / middle.1.hypot();
        if !tangent.x.is_finite() || !tangent.y.is_finite() {
            return Err(EffectError::UnsupportedGuide { stage });
        }
        let mut aggregate = GuideBounds {
            speed_min: f64::INFINITY,
            speed_max: 0.0,
            acceleration_max: 0.0,
            jerk_max: 0.0,
            curvature_max: 0.0,
            curvature_rate_max: 0.0,
        };
        let mut pieces = 0usize;
        for span in &spans {
            certify_guide_strip(
                span.curve,
                factor,
                z,
                tangent,
                stage,
                cancelled,
                0,
                &mut pieces,
                &mut aggregate,
            )?;
        }
        let zmax = z.0.abs().max(z.1.abs());
        let lipschitz =
            (factor.powi(2) * (1.0 + aggregate.curvature_max * zmax).powi(2) + 1.0).sqrt();
        let hessian = factor.powi(2)
            * (aggregate.curvature_rate_max * zmax
                + aggregate.curvature_max * (1.0 + aggregate.curvature_max * zmax))
            + 2.0 * factor * aggregate.curvature_max;
        let inversion_error = arclen_accuracy_mm
            * bend.guide.len() as f64
            * (1.0 + aggregate.curvature_max * zmax)
            * factor.max(1.0);
        if !lipschitz.is_finite()
            || !hessian.is_finite()
            || !inversion_error.is_finite()
            || inversion_error >= map_tolerance
        {
            return Err(EffectError::UncertifiableMap { stage });
        }
        Ok(Self {
            frame,
            bend,
            spans,
            length_mm,
            factor,
            arclen_accuracy_mm,
            inversion_error,
            lipschitz,
            hessian,
        })
    }

    fn point(&self, point: Point) -> Point {
        let local = self.frame.local(point);
        let distance = (local.x * self.factor).clamp(0.0, self.length_mm);
        let (guide, tangent) = guide_value(&self.spans, distance, self.arclen_accuracy_mm);
        let normal = Vec2::new(-tangent.y, tangent.x) / tangent.hypot();
        let z = local.y - self.bend.baseline_mm + self.bend.offset_mm;
        guide + normal * z
    }
}

fn guide_value(spans: &[GuideSpan], distance: f64, accuracy: f64) -> (Point, Vec2) {
    let index = spans
        .partition_point(|span| span.start_mm + span.length_mm < distance)
        .min(spans.len() - 1);
    let span = &spans[index];
    let local = (distance - span.start_mm).clamp(0.0, span.length_mm);
    let t = span.curve.inv_arclen(local, accuracy).clamp(0.0, 1.0);
    (span.curve.eval(t), span.curve.deriv().eval(t).to_vec2())
}

#[allow(clippy::too_many_arguments)]
fn certify_guide_strip(
    curve: CubicBez,
    factor: f64,
    z: (f64, f64),
    reference: Vec2,
    stage: usize,
    cancelled: &AtomicBool,
    depth: usize,
    pieces: &mut usize,
    aggregate: &mut GuideBounds,
) -> Result<(), EffectError> {
    check_cancelled(cancelled)?;
    *pieces += 1;
    if *pieces > MAX_GUIDE_PIECES {
        return Err(EffectError::ApproximationLimit { stage });
    }
    let bounds = guide_derivative_bounds(curve);
    if bounds.speed_min <= 1.0e-12 {
        if depth >= MAX_GUIDE_CERT_DEPTH {
            return Err(EffectError::UnsupportedGuide { stage });
        }
        let (a, b) = curve.subdivide();
        certify_guide_strip(
            a,
            factor,
            z,
            reference,
            stage,
            cancelled,
            depth + 1,
            pieces,
            aggregate,
        )?;
        return certify_guide_strip(
            b,
            factor,
            z,
            reference,
            stage,
            cancelled,
            depth + 1,
            pieces,
            aggregate,
        );
    }
    let d = derivative_intervals(curve);
    let speed = (bounds.speed_min, bounds.speed_max);
    let tangent_x = div_interval_positive(d.dx, speed);
    let tangent_y = div_interval_positive(d.dy, speed);
    let normal_x = (-tangent_y.1, -tangent_y.0);
    let normal_y = tangent_x;
    let cross = sub_interval(mul_interval(d.dx, d.ddy), mul_interval(d.dy, d.ddx));
    let curvature = div_interval_positive(cross, (speed.0.powi(3), speed.1.powi(3)));
    let radius = sub_interval((1.0, 1.0), mul_interval(curvature, z));
    let column0_x = scale_interval(mul_interval(tangent_x, radius), factor);
    let column0_y = scale_interval(mul_interval(tangent_y, radius), factor);
    let inv0 = (reference.x / factor, reference.y / factor);
    let inv1 = (-reference.y, reference.x);
    let j00 = add_interval(
        scale_interval(column0_x, inv0.0),
        scale_interval(column0_y, inv0.1),
    );
    let j10 = add_interval(
        scale_interval(column0_x, inv1.0),
        scale_interval(column0_y, inv1.1),
    );
    let j01 = add_interval(
        scale_interval(normal_x, inv0.0),
        scale_interval(normal_y, inv0.1),
    );
    let j11 = add_interval(
        scale_interval(normal_x, inv1.0),
        scale_interval(normal_y, inv1.1),
    );
    let off = scale_interval(add_interval(j01, j10), 0.5);
    let off_max = off.0.abs().max(off.1.abs());
    let certified = radius.0 > 1.0e-9
        && j00.0 > 1.0e-9
        && j11.0 > 1.0e-9
        && j00.0 * j11.0 - off_max * off_max > 1.0e-9;
    if !certified {
        if depth >= MAX_GUIDE_CERT_DEPTH {
            let derivative = curve.deriv().eval(0.5).to_vec2();
            let second = curve.deriv().deriv().eval(0.5).to_vec2();
            let curvature = derivative.cross(second) / derivative.hypot().powi(3);
            if [z.0, z.1]
                .into_iter()
                .any(|value| 1.0 - curvature * value <= 1.0e-9)
            {
                return Err(EffectError::FoldedMap { stage });
            }
            return Err(EffectError::UncertifiableMap { stage });
        }
        let (a, b) = curve.subdivide();
        certify_guide_strip(
            a,
            factor,
            z,
            reference,
            stage,
            cancelled,
            depth + 1,
            pieces,
            aggregate,
        )?;
        return certify_guide_strip(
            b,
            factor,
            z,
            reference,
            stage,
            cancelled,
            depth + 1,
            pieces,
            aggregate,
        );
    }
    aggregate.speed_min = aggregate.speed_min.min(bounds.speed_min);
    aggregate.speed_max = aggregate.speed_max.max(bounds.speed_max);
    aggregate.acceleration_max = aggregate.acceleration_max.max(bounds.acceleration_max);
    aggregate.jerk_max = aggregate.jerk_max.max(bounds.jerk_max);
    aggregate.curvature_max = aggregate.curvature_max.max(bounds.curvature_max);
    aggregate.curvature_rate_max = aggregate.curvature_rate_max.max(bounds.curvature_rate_max);
    Ok(())
}

fn derivative_intervals(curve: CubicBez) -> DerivativeIntervals {
    let d1 = [
        (curve.p1 - curve.p0) * 3.0,
        (curve.p2 - curve.p1) * 3.0,
        (curve.p3 - curve.p2) * 3.0,
    ];
    let d2 = [(d1[1] - d1[0]) * 2.0, (d1[2] - d1[1]) * 2.0];
    DerivativeIntervals {
        dx: component_interval(&d1, |v| v.x),
        dy: component_interval(&d1, |v| v.y),
        ddx: component_interval(&d2, |v| v.x),
        ddy: component_interval(&d2, |v| v.y),
    }
}

fn guide_derivative_bounds(curve: CubicBez) -> GuideBounds {
    let d1 = [
        (curve.p1 - curve.p0) * 3.0,
        (curve.p2 - curve.p1) * 3.0,
        (curve.p3 - curve.p2) * 3.0,
    ];
    let d2 = [(d1[1] - d1[0]) * 2.0, (d1[2] - d1[1]) * 2.0];
    let d3 = d2[1] - d2[0];
    let x = component_interval(&d1, |v| v.x);
    let y = component_interval(&d1, |v| v.y);
    let component_distance = |range: (f64, f64)| {
        if range.0 <= 0.0 && range.1 >= 0.0 {
            0.0
        } else {
            range.0.abs().min(range.1.abs())
        }
    };
    let speed_min = component_distance(x).hypot(component_distance(y));
    let speed_max = d1.iter().map(|v| v.hypot()).fold(0.0, f64::max);
    let acceleration_max = d2.iter().map(|v| v.hypot()).fold(0.0, f64::max);
    let jerk_max = d3.hypot();
    let curvature_max = if speed_min > 0.0 {
        speed_max * acceleration_max / speed_min.powi(3)
    } else {
        f64::INFINITY
    };
    let curvature_rate_max = if speed_min > 0.0 {
        speed_max * jerk_max / speed_min.powi(4)
            + 3.0 * speed_max.powi(2) * acceleration_max.powi(2) / speed_min.powi(6)
    } else {
        f64::INFINITY
    };
    GuideBounds {
        speed_min,
        speed_max,
        acceleration_max,
        jerk_max,
        curvature_max,
        curvature_rate_max,
    }
}

fn component_interval(values: &[Vec2], component: impl Fn(Vec2) -> f64) -> (f64, f64) {
    values
        .iter()
        .copied()
        .map(component)
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), value| {
            (lo.min(value), hi.max(value))
        })
}
fn add_interval(a: (f64, f64), b: (f64, f64)) -> (f64, f64) {
    (a.0 + b.0, a.1 + b.1)
}
fn scale_interval(value: (f64, f64), factor: f64) -> (f64, f64) {
    if factor >= 0.0 {
        (value.0 * factor, value.1 * factor)
    } else {
        (value.1 * factor, value.0 * factor)
    }
}
fn div_interval_positive(value: (f64, f64), denominator: (f64, f64)) -> (f64, f64) {
    mul_interval(value, (1.0 / denominator.1, 1.0 / denominator.0))
}

fn validate_points(points: &[Point], stage: usize) -> Result<(), EffectError> {
    if points.iter().all(|p| p.x.is_finite() && p.y.is_finite()) {
        Ok(())
    } else {
        Err(EffectError::InvalidStage {
            stage,
            reason: "effect controls must be finite".into(),
        })
    }
}
fn strict_convex(points: [Point; 4]) -> bool {
    let mut sign = 0.0;
    for i in 0..4 {
        let a = points[i];
        let b = points[(i + 1) % 4];
        let c = points[(i + 2) % 4];
        let cross = (b - a).cross(c - b);
        if cross.abs() <= 1.0e-12 {
            return false;
        }
        if sign == 0.0 {
            sign = cross.signum();
        } else if cross.signum() != sign {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame() -> Frame {
        Frame::new(0.0, 0.0, 10.0, 10.0).unwrap()
    }
    fn curve() -> BezPath {
        let mut p = BezPath::new();
        p.move_to((0.0, 0.0));
        p.curve_to((2.0, 8.0), (8.0, 2.0), (10.0, 10.0));
        p
    }
    fn rect() -> BezPath {
        BezPath::from_vec(vec![
            PathEl::MoveTo((0.0, 0.0).into()),
            PathEl::LineTo((10.0, 0.0).into()),
            PathEl::LineTo((10.0, 10.0).into()),
            PathEl::LineTo((0.0, 10.0).into()),
            PathEl::ClosePath,
        ])
    }
    fn line(start: (f64, f64), end: (f64, f64)) -> BezPath {
        BezPath::from_vec(vec![
            PathEl::MoveTo(start.into()),
            PathEl::LineTo(end.into()),
        ])
    }
    fn chain(effect: Effect) -> EffectChain {
        EffectChain {
            stages: vec![EffectStage {
                id: "one".into(),
                enabled: true,
                source_frame: frame(),
                frame_policy: FramePolicy::Strict,
                effect,
            }],
            tolerance_mm: 0.01,
        }
    }
    #[test]
    fn default_editor_chain_reproduction() {
        use crate::effect_stack::{StoredEffect as S, StoredStage};
        let frame = [32., 32., 94., 60.];
        let source = Rect::new(32., 32., 126., 92.).to_path(0.001);
        for curved in [false, true] {
            let mut effects = vec![
                S::identity_envelope(frame).unwrap(),
                S::identity_affine(),
                S::default_guide_bend(frame).unwrap(),
            ];
            if curved {
                effects.extend([
                    S::identity_perspective(frame).unwrap(),
                    S::identity_curved(frame).unwrap(),
                ]);
            } else {
                effects.push(S::default_bend(frame).unwrap());
            }
            let stages: Vec<_> = effects
                .into_iter()
                .enumerate()
                .map(|(i, effect)| StoredStage {
                    id: format!("stage-{i}"),
                    enabled: true,
                    frame,
                    fit_input: true,
                    effect,
                })
                .collect();
            let chain = crate::effect_stack::to_chain(&stages, 0.01).unwrap();
            let started = std::time::Instant::now();
            let result = evaluate(
                std::slice::from_ref(&source),
                &chain,
                &AtomicBool::new(false),
            );
            eprintln!(
                "default chain curved={curved}, time={:?}, result={:?}",
                started.elapsed(),
                result
                    .as_ref()
                    .map(|r| (r.max_error_mm, r.paths[0].elements().len()))
            );
            let result = result.unwrap();
            assert!(result.max_error_mm <= chain.tolerance_mm);
            assert_eq!(source, Rect::new(32., 32., 126., 92.).to_path(0.001));
        }
    }

    #[test]
    fn nonlinear_closing_edges_curves_and_subpaths_obey_the_reported_bound() {
        use kurbo::ParamCurveNearest;
        let mut closed = BezPath::new();
        closed.move_to((0., 0.));
        closed.line_to((10., 0.));
        closed.line_to((10., 10.));
        closed.close_path(); // Diagonal implicit edge becomes a curved spiral.
        closed.move_to((2., 2.));
        closed.line_to((8., 2.));
        closed.line_to((8., 8.));
        closed.close_path();
        let mut curved = BezPath::new();
        curved.move_to((0., 0.));
        curved.curve_to((0., 10.), (10., 10.), (10., 0.));
        let original = vec![closed, curved];
        let snapshot = original.clone();
        let request = chain(Effect::CircularBend(CircularBend {
            center: Point::ORIGIN,
            radius_mm: 20.,
            start_radians: 0.,
            sweep_radians: std::f64::consts::FRAC_PI_2,
            baseline_mm: 0.,
            offset_mm: 0.,
            reverse: false,
            fit: BendFit::StretchToGuide,
        }));
        let result = evaluate(&original, &request, &AtomicBool::new(false)).unwrap();
        assert_eq!(original, snapshot);
        assert_eq!(result.paths.len(), 2);
        assert_eq!(
            result.paths[0]
                .elements()
                .iter()
                .filter(|e| matches!(e, PathEl::ClosePath))
                .count(),
            2
        );
        assert_eq!(
            result.paths[0]
                .elements()
                .iter()
                .filter(|e| matches!(e, PathEl::MoveTo(_)))
                .count(),
            2
        );
        let mut worst: f64 = 0.;
        for (source, output) in original.iter().zip(&result.paths) {
            for segment in source.segments() {
                for step in 0..=500 {
                    let p = segment.eval(step as f64 / 500.);
                    // Independent closed-form circular mapping for this exact request.
                    let angle = p.x * std::f64::consts::FRAC_PI_2 / 10.;
                    let expected = Point::new((20. - p.y) * angle.cos(), (20. - p.y) * angle.sin());
                    let distance = output
                        .segments()
                        .map(|line| line.nearest(expected, 1.0e-10).distance_sq)
                        .fold(f64::INFINITY, f64::min)
                        .sqrt();
                    worst = worst.max(distance);
                }
            }
        }
        assert!(
            worst <= result.max_error_mm + 1.0e-8,
            "sampled {worst}, reported {}",
            result.max_error_mm
        );
        assert!(result.max_error_mm <= request.tolerance_mm);
    }

    #[test]
    fn linear_input_does_not_pay_a_curve_flattening_allowance() {
        let source = line((0., 0.), (10., 10.));
        let prepared = PreparedMap::Affine(Affine::IDENTITY);
        let (result, error) = map_paths_adaptive(
            std::slice::from_ref(&source),
            &prepared,
            0.01,
            0,
            &AtomicBool::new(false),
            usize::MAX,
        )
        .unwrap();
        assert_eq!(result, vec![source]);
        assert_eq!(error, 0.);
    }

    #[test]
    fn reconstruction_counts_the_implicit_closing_edge_and_close_marker() {
        let mut source = line((0.0, 0.0), (10.0, 10.0));
        source.close_path();
        let prepared = PreparedMap::Affine(Affine::IDENTITY);
        let cancelled = AtomicBool::new(false);
        let map = |maximum| {
            map_paths_adaptive(
                std::slice::from_ref(&source),
                &prepared,
                0.01,
                0,
                &cancelled,
                maximum,
            )
        };
        let (paths, error) = map(4).unwrap();
        assert_eq!(error, 0.0);
        assert_eq!(
            paths[0].elements(),
            &[
                PathEl::MoveTo(Point::ORIGIN),
                PathEl::LineTo(Point::new(10.0, 10.0)),
                PathEl::LineTo(Point::ORIGIN),
                PathEl::ClosePath,
            ]
        );
        for maximum in [2, 3] {
            assert_eq!(map(maximum), Err(EffectError::OutputCapacity { maximum }));
        }
        cancelled.store(true, Ordering::Relaxed);
        assert_eq!(map(2), Err(EffectError::Cancelled));
    }

    #[test]
    fn affine_preserves_curves_and_source() {
        let source = curve();
        let proposal = evaluate(
            std::slice::from_ref(&source),
            &chain(Effect::Affine(Affine::translate((5.0, 2.0)))),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(matches!(
            proposal.paths[0].elements()[1],
            PathEl::CurveTo(..)
        ));
        assert_eq!(source, curve());
        assert_eq!(proposal.max_error_mm, 0.0);
    }
    #[test]
    fn covering_frame_pads_only_collapsed_axis_symmetrically() {
        let horizontal = Frame::covering_bounds(Rect::new(2.0, 4.0, 12.0, 4.0), 0.02).unwrap();
        assert_eq!(horizontal.x, 2.0);
        assert_eq!(horizontal.width, 10.0);
        assert!((horizontal.y - 3.99).abs() <= 1.0e-12);
        assert_eq!(horizontal.height, 0.02);

        let vertical = Frame::covering_bounds(Rect::new(7.0, -3.0, 7.0, 5.0), 0.02).unwrap();
        assert!((vertical.x - 6.99).abs() <= 1.0e-12);
        assert_eq!(vertical.width, 0.02);
        assert_eq!((vertical.y, vertical.height), (-3.0, 8.0));

        let ordinary = Frame::covering_bounds(Rect::new(1.0, 2.0, 8.0, 11.0), 0.02).unwrap();
        assert_eq!(ordinary, Frame::new(1.0, 2.0, 7.0, 9.0).unwrap());
        assert!(Frame::covering_bounds(Rect::new(3.0, 4.0, 3.0, 4.0), 0.02).is_err());
        assert!(Frame::covering_bounds(Rect::new(0.0, 0.0, 1.0, 0.0), f64::NAN).is_err());
    }
    #[test]
    fn degenerate_lines_support_exact_affine_and_nonlinear_identity() {
        for source in [line((2.0, 4.0), (12.0, 4.0)), line((7.0, -3.0), (7.0, 5.0))] {
            let bounds = source.bounding_box();
            let source_frame = Frame::covering_bounds(bounds, 0.01).unwrap();
            let affine = EffectChain {
                stages: vec![EffectStage {
                    id: "affine".into(),
                    enabled: true,
                    source_frame,
                    frame_policy: FramePolicy::Strict,
                    effect: Effect::Affine(Affine::translate((3.0, -2.0))),
                }],
                tolerance_mm: 0.01,
            };
            let affine_result = evaluate(
                std::slice::from_ref(&source),
                &affine,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(
                affine_result.paths[0],
                map_affine_path(&source, Affine::translate((3.0, -2.0)))
            );
            assert_eq!(affine_result.max_error_mm, 0.0);

            let corners = [
                Point::new(source_frame.x, source_frame.y),
                Point::new(source_frame.x + source_frame.width, source_frame.y),
                Point::new(
                    source_frame.x + source_frame.width,
                    source_frame.y + source_frame.height,
                ),
                Point::new(source_frame.x, source_frame.y + source_frame.height),
            ];
            let nonlinear = EffectChain {
                stages: vec![EffectStage {
                    id: "envelope".into(),
                    enabled: true,
                    source_frame,
                    frame_policy: FramePolicy::Strict,
                    effect: Effect::Envelope { corners },
                }],
                tolerance_mm: 0.01,
            };
            let nonlinear_result = evaluate(
                std::slice::from_ref(&source),
                &nonlinear,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(nonlinear_result.paths[0], source);
            assert!(!matches!(
                nonlinear_result.paths[0].elements().last(),
                Some(PathEl::ClosePath)
            ));
        }
    }
    #[test]
    fn fitted_stage_normalizes_degenerate_preceding_result() {
        let source = line((2.0, 4.0), (12.0, 4.0));
        let frame = Frame::covering_bounds(source.bounding_box(), 0.01).unwrap();
        let corners = [
            Point::new(frame.x, frame.y),
            Point::new(frame.x + frame.width, frame.y),
            Point::new(frame.x + frame.width, frame.y + frame.height),
            Point::new(frame.x, frame.y + frame.height),
        ];
        let proposal = evaluate(
            std::slice::from_ref(&source),
            &EffectChain {
                stages: vec![
                    EffectStage {
                        id: "exact-affine".into(),
                        enabled: true,
                        source_frame: frame,
                        frame_policy: FramePolicy::Strict,
                        effect: Effect::Affine(Affine::IDENTITY),
                    },
                    EffectStage {
                        id: "fitted-envelope".into(),
                        enabled: true,
                        source_frame: frame,
                        frame_policy: FramePolicy::FitInput,
                        effect: Effect::Envelope { corners },
                    },
                ],
                tolerance_mm: 0.01,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(proposal.paths[0], source);
    }
    #[test]
    fn perspective_identity_and_crossed_rejection() {
        let corners = [
            (0.0, 0.0).into(),
            (10.0, 0.0).into(),
            (10.0, 10.0).into(),
            (0.0, 10.0).into(),
        ];
        let p = evaluate(
            &[rect()],
            &chain(Effect::Perspective { corners }),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(p.max_error_mm <= 0.01);
        let crossed = [corners[0], corners[2], corners[1], corners[3]];
        assert!(matches!(
            evaluate(
                &[rect()],
                &chain(Effect::Perspective { corners: crossed }),
                &AtomicBool::new(false)
            ),
            Err(EffectError::FoldedMap { .. })
        ));
    }
    #[test]
    fn curved_envelope_is_closed_and_bounded() {
        let effect = envelope_preset(frame(), EnvelopePreset::Arc, 0.1).unwrap();
        let p = evaluate(&[rect()], &chain(effect), &AtomicBool::new(false)).unwrap();
        assert_eq!(p.paths.len(), 1);
        assert!(matches!(
            p.paths[0].elements().last(),
            Some(PathEl::ClosePath)
        ));
        assert!(p.max_error_mm <= 0.01);
    }
    #[test]
    fn circular_bend_and_fold_guard() {
        let bend = CircularBend {
            center: (0.0, 0.0).into(),
            radius_mm: 20.0,
            start_radians: 0.0,
            sweep_radians: 1.0,
            baseline_mm: 0.0,
            offset_mm: 0.0,
            reverse: false,
            fit: BendFit::StretchToGuide,
        };
        let p = evaluate(
            &[curve()],
            &chain(Effect::CircularBend(bend)),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(p.bounds.width() > 0.0);
        let bad = CircularBend {
            radius_mm: 5.0,
            ..bend
        };
        assert!(matches!(
            evaluate(
                &[rect()],
                &chain(Effect::CircularBend(bad)),
                &AtomicBool::new(false)
            ),
            Err(EffectError::FoldedMap { .. })
        ));
    }
    #[test]
    fn explicit_fit_allows_ordered_horizontal_then_vertical() {
        let horizontal = Effect::Envelope {
            corners: [
                (0.0, 0.0).into(),
                (12.0, 0.0).into(),
                (12.0, 10.0).into(),
                (0.0, 10.0).into(),
            ],
        };
        let vertical = Effect::Envelope {
            corners: [
                (0.0, 0.0).into(),
                (12.0, 0.0).into(),
                (12.0, 14.0).into(),
                (0.0, 14.0).into(),
            ],
        };
        let mut stages = vec![
            EffectStage {
                id: "h".into(),
                enabled: true,
                source_frame: frame(),
                frame_policy: FramePolicy::Strict,
                effect: horizontal,
            },
            EffectStage {
                id: "v".into(),
                enabled: true,
                source_frame: frame(),
                frame_policy: FramePolicy::Strict,
                effect: vertical,
            },
        ];
        assert!(matches!(
            evaluate(
                &[rect()],
                &EffectChain {
                    stages: stages.clone(),
                    tolerance_mm: 0.02,
                },
                &AtomicBool::new(false),
            ),
            Err(EffectError::OutsideFrame { stage: 1 })
        ));
        stages[1].frame_policy = FramePolicy::FitInput;
        let p = evaluate(
            &[rect()],
            &EffectChain {
                stages,
                tolerance_mm: 0.02,
            },
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(p.bounds.height() > 13.9);
    }
    #[test]
    fn cancellation_and_disabled_stage_are_atomic() {
        let cancelled = AtomicBool::new(true);
        assert!(matches!(
            evaluate(
                &[rect()],
                &chain(Effect::Affine(Affine::IDENTITY)),
                &cancelled
            ),
            Err(EffectError::Cancelled)
        ));
        let mut c = chain(Effect::Affine(Affine::translate((5.0, 0.0))));
        c.stages[0].enabled = false;
        let p = evaluate(&[rect()], &c, &AtomicBool::new(false)).unwrap();
        assert_eq!(p.paths[0], rect());
    }

    fn gentle_s_guide() -> GuideBend {
        GuideBend {
            guide: vec![
                CubicBoundary {
                    controls: [
                        Point::new(0.0, 0.0),
                        Point::new(16.0, 0.0),
                        Point::new(34.0, 5.0),
                        Point::new(50.0, 5.0),
                    ],
                },
                CubicBoundary {
                    controls: [
                        Point::new(50.0, 5.0),
                        Point::new(66.0, 5.0),
                        Point::new(84.0, 0.0),
                        Point::new(100.0, 0.0),
                    ],
                },
            ],
            baseline_mm: 0.0,
            offset_mm: 0.0,
            reverse: false,
            fit: BendFit::StretchToGuide,
        }
    }

    fn wide_rect() -> BezPath {
        BezPath::from_vec(vec![
            PathEl::MoveTo(Point::new(0.0, 0.0)),
            PathEl::LineTo(Point::new(100.0, 0.0)),
            PathEl::LineTo(Point::new(100.0, 8.0)),
            PathEl::LineTo(Point::new(0.0, 8.0)),
            PathEl::ClosePath,
        ])
    }

    #[test]
    fn smooth_open_guide_bend_preserves_complete_contour_and_error_budget() {
        let chain = EffectChain {
            stages: vec![EffectStage {
                id: "guide".into(),
                enabled: true,
                source_frame: Frame::new(0.0, 0.0, 100.0, 8.0).unwrap(),
                frame_policy: FramePolicy::Strict,
                effect: Effect::GuideBend(gentle_s_guide()),
            }],
            tolerance_mm: 0.02,
        };
        let result = evaluate(&[wide_rect()], &chain, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.paths.len(), 1);
        assert!(matches!(
            result.paths[0].elements().last(),
            Some(PathEl::ClosePath)
        ));
        assert!(result.max_error_mm <= chain.tolerance_mm);
        assert!(result.diagnostics[0].message.contains("guide"));
    }

    #[test]
    fn open_guide_bend_rejects_cusp_and_sharp_join_without_partial_output() {
        let mut bend = gentle_s_guide();
        bend.guide[1].controls[1] = bend.guide[1].controls[0];
        let chain = EffectChain {
            stages: vec![EffectStage {
                id: "invalid-guide".into(),
                enabled: true,
                source_frame: Frame::new(0.0, 0.0, 100.0, 8.0).unwrap(),
                frame_policy: FramePolicy::Strict,
                effect: Effect::GuideBend(bend),
            }],
            tolerance_mm: 0.02,
        };
        assert!(matches!(
            evaluate(&[wide_rect()], &chain, &AtomicBool::new(false)),
            Err(EffectError::InvalidStage { .. }) | Err(EffectError::UnsupportedGuide { .. })
        ));
    }

    #[test]
    fn three_complex_stages_remain_bounded_and_report_physical_error() {
        let start = std::time::Instant::now();
        let source_frame = Frame::new(0.0, 0.0, 100.0, 8.0).unwrap();
        let stages = vec![
            EffectStage {
                id: "guide".into(),
                enabled: true,
                source_frame,
                frame_policy: FramePolicy::Strict,
                effect: Effect::GuideBend(gentle_s_guide()),
            },
            EffectStage {
                id: "shear".into(),
                enabled: true,
                source_frame,
                frame_policy: FramePolicy::FitInput,
                effect: Effect::Affine(Affine::new([1.0, 0.04, 0.08, 1.0, 2.0, 1.0])),
            },
            EffectStage {
                id: "envelope".into(),
                enabled: true,
                source_frame,
                frame_policy: FramePolicy::FitInput,
                effect: Effect::Envelope {
                    corners: [
                        Point::new(0.0, 0.0),
                        Point::new(105.0, 2.0),
                        Point::new(103.0, 13.0),
                        Point::new(-1.0, 10.0),
                    ],
                },
            },
        ];
        let chain = EffectChain {
            stages,
            tolerance_mm: 0.05,
        };
        let result = evaluate(&[wide_rect()], &chain, &AtomicBool::new(false)).unwrap();
        let elapsed = start.elapsed();
        assert_eq!(result.diagnostics.len(), 3);
        assert!(result.max_error_mm <= chain.tolerance_mm);
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "elapsed {elapsed:?}"
        );
        eprintln!("TG10 three-stage reference elapsed: {elapsed:?}");
    }
}
