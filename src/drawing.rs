//! Pure drawing-tool sessions.
//!
//! The UI supplies already-snapped document coordinates in millimetres. This
//! module owns gesture state and returns immutable curve proposals; it never
//! mutates a document and never converts source curves to polylines.

mod star;

use std::f64::consts::{PI, TAU};

use kurbo::{BezPath, Point, Vec2};

const MIN_DISTANCE_MM: f64 = 1e-9;
const MAX_ARC_SEGMENTS: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ArcDirection {
    /// Clockwise in SparkLine's document coordinates (Y increases down).
    Clockwise,
    /// Counter-clockwise in SparkLine's document coordinates (Y increases down).
    CounterClockwise,
}

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub enum DrawingKind {
    Line,
    Polyline,
    RegularPolygon {
        sides: u16,
    },
    Star {
        tips: u16,
        inner_ratio: f64,
    },
    DualStar {
        pairs: u16,
        inner_ratio: f64,
        secondary_ratio: f64,
    },
    ArcThreePoint,
    ArcCenterStartEnd {
        direction: ArcDirection,
    },
    /// Cubic path whose smooth nodes are created by click-drag gestures.
    BezierPath,
    /// Cubic interpolating spline through the picked points.
    BSpline {
        periodic: bool,
    },
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrawingSource {
    pub kind: DrawingKind,
    pub points: Vec<[f64; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handles: Vec<[[f64; 2]; 2]>,
    pub closed: bool,
}

impl DrawingSource {
    pub fn validate(&self) -> Result<(), DrawingError> {
        if self.points.len() > 100_000
            || self.points.iter().flatten().any(|v| !v.is_finite())
            || self
                .handles
                .iter()
                .flatten()
                .flatten()
                .any(|v| !v.is_finite())
        {
            return Err(DrawingError::InvalidSettings(
                "drawing source points are invalid",
            ));
        }
        DrawingSettings::new(self.kind).validate()?;
        let required = match self.kind {
            DrawingKind::Line | DrawingKind::RegularPolygon { .. } => 2,
            DrawingKind::Star { .. } | DrawingKind::DualStar { .. } => 3,
            DrawingKind::ArcThreePoint | DrawingKind::ArcCenterStartEnd { .. } => 3,
            DrawingKind::BSpline { periodic: true } => 3,
            DrawingKind::Polyline
            | DrawingKind::BezierPath
            | DrawingKind::BSpline { periodic: false } => 2,
        };
        require_points_count(self.points.len(), required)?;
        if matches!(
            self.kind,
            DrawingKind::Star { .. } | DrawingKind::DualStar { .. }
        ) {
            if !self.closed {
                return Err(DrawingError::InvalidSettings(
                    "a star source must be closed",
                ));
            }
            star::validate_source(&self.points)?;
        }
        if matches!(self.kind, DrawingKind::BezierPath) && self.handles.len() != self.points.len() {
            return Err(DrawingError::InvalidSettings(
                "Bezier source handles do not match its points",
            ));
        }
        if !matches!(self.kind, DrawingKind::BezierPath) && !self.handles.is_empty() {
            return Err(DrawingError::InvalidSettings(
                "only Bezier sources may contain handles",
            ));
        }
        if let DrawingKind::BSpline { periodic } = self.kind {
            if periodic != self.closed {
                return Err(DrawingError::InvalidSettings(
                    "B-spline periodic and closed state disagree",
                ));
            }
        }
        Ok(())
    }
}

/// Evaluate explicit editable source using the native drawing geometry services.
/// Source coordinates are before the artwork's affine placement.
pub fn evaluate_source(
    source: &DrawingSource,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<DrawingProposal, DrawingError> {
    use std::sync::atomic::Ordering;
    let checkpoint = || {
        if cancel.load(Ordering::Acquire) {
            Err(DrawingError::Cancelled)
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    source.validate()?;
    let exact = match source.kind {
        DrawingKind::Line | DrawingKind::RegularPolygon { .. } => Some(2),
        DrawingKind::Star { .. } | DrawingKind::DualStar { .. } => Some(3),
        DrawingKind::ArcThreePoint | DrawingKind::ArcCenterStartEnd { .. } => Some(3),
        _ => None,
    };
    if exact.is_some_and(|count| count != source.points.len()) {
        return Err(DrawingError::InvalidSettings(
            "fixed drawing kind has extra source anchors",
        ));
    }
    if (matches!(
        source.kind,
        DrawingKind::Line | DrawingKind::ArcThreePoint | DrawingKind::ArcCenterStartEnd { .. }
    ) && source.closed)
        || (matches!(
            source.kind,
            DrawingKind::RegularPolygon { .. }
                | DrawingKind::Star { .. }
                | DrawingKind::DualStar { .. }
        ) && !source.closed)
    {
        return Err(DrawingError::InvalidSettings(
            "drawing kind and closed state disagree",
        ));
    }
    let proposal =
        if let DrawingKind::BSpline { periodic } = source.kind {
            let points: Vec<_> = source
                .points
                .iter()
                .map(|p| Point::new(p[0], p[1]))
                .collect();
            DrawingProposal {
                path: interpolating_bspline_path_cancellable(&points, periodic, &|| {
                    cancel.load(Ordering::Acquire)
                })?,
                closed: periodic,
                max_curve_error_mm: 0.,
                source_points: source.points.clone(),
                source_handles: vec![],
            }
        } else {
            DrawingSession::from_source(source, 0)?.preview()?.ok_or(
                DrawingError::InvalidSettings("drawing source is incomplete"),
            )?
        };
    checkpoint()?;
    Ok(proposal)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawingSettings {
    pub kind: DrawingKind,
    /// Angular increment used by Shift constraints.
    pub constraint_angle_degrees: f64,
    /// Maximum requested error when circular arcs are represented as cubics.
    pub arc_tolerance_mm: f64,
}

impl DrawingSettings {
    pub fn new(kind: DrawingKind) -> Self {
        Self {
            kind,
            constraint_angle_degrees: 45.0,
            arc_tolerance_mm: 0.001,
        }
    }

    fn validate(self) -> Result<Self, DrawingError> {
        if !self.constraint_angle_degrees.is_finite()
            || !(0.0..=180.0).contains(&self.constraint_angle_degrees)
            || self.constraint_angle_degrees == 0.0
        {
            return Err(DrawingError::InvalidSettings(
                "constraint angle must be finite and in (0, 180] degrees",
            ));
        }
        if !self.arc_tolerance_mm.is_finite() || self.arc_tolerance_mm <= 0.0 {
            return Err(DrawingError::InvalidSettings(
                "arc tolerance must be finite and greater than zero",
            ));
        }
        if let DrawingKind::RegularPolygon { sides } = self.kind {
            if !(3..=1024).contains(&sides) {
                return Err(DrawingError::InvalidSettings(
                    "regular polygon side count must be between 3 and 1024",
                ));
            }
        }
        if let DrawingKind::Star { tips, inner_ratio } = self.kind {
            star::validate_settings(tips, inner_ratio)?;
        }
        if let DrawingKind::DualStar {
            pairs,
            inner_ratio,
            secondary_ratio,
        } = self.kind
        {
            star::validate_dual_settings(pairs, inner_ratio, secondary_ratio)?;
        }
        Ok(self)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrawingModifiers {
    pub shift: bool,
}

/// Pointer coordinates are already snapped by the caller.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DrawingEvent {
    PointerMove {
        world: Point,
        modifiers: DrawingModifiers,
    },
    Click {
        world: Point,
        modifiers: DrawingModifiers,
    },
    PointerDown {
        world: Point,
        modifiers: DrawingModifiers,
    },
    PointerDrag {
        world: Point,
        modifiers: DrawingModifiers,
    },
    PointerUp {
        world: Point,
        modifiers: DrawingModifiers,
    },
    DoubleClick {
        world: Point,
        modifiers: DrawingModifiers,
    },
    Close,
    Finish,
    Escape,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DrawingProposal {
    pub path: BezPath,
    pub closed: bool,
    /// Zero for analytic lines; circular arcs are cubic approximations bounded
    /// by the requested session tolerance.
    pub max_curve_error_mm: f64,
    pub source_points: Vec<[f64; 2]>,
    pub source_handles: Vec<[[f64; 2]; 2]>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DrawingUpdate {
    Active(Option<DrawingProposal>),
    Committed(DrawingProposal),
    Cancelled,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DrawingError {
    InvalidSettings(&'static str),
    Cancelled,
    SessionNotActive,
    NonFinitePoint,
    CoincidentPoint,
    CollinearArcPoints,
    ArcToleranceTooFine {
        required_segments: usize,
        maximum_segments: usize,
    },
    NotEnoughPoints {
        required: usize,
        actual: usize,
    },
    UnsupportedEvent(&'static str),
}

impl std::fmt::Display for DrawingError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidSettings(message) | Self::UnsupportedEvent(message) => {
                formatter.write_str(message)
            }
            Self::Cancelled => formatter.write_str("the drawing calculation was cancelled"),
            Self::SessionNotActive => {
                formatter.write_str("the drawing session is no longer active")
            }
            Self::NonFinitePoint => formatter.write_str("the drawing point is not finite"),
            Self::CoincidentPoint => {
                formatter.write_str("the new point must be different from the previous point")
            }
            Self::CollinearArcPoints => {
                formatter.write_str("three collinear points cannot define a circular arc")
            }
            Self::ArcToleranceTooFine {
                required_segments,
                maximum_segments,
            } => write!(
                formatter,
                "arc tolerance needs {required_segments} curve segments; the safety limit is {maximum_segments}"
            ),
            Self::NotEnoughPoints { required, actual } => write!(
                formatter,
                "the drawing needs at least {required} points; {actual} supplied"
            ),
        }
    }
}

impl std::error::Error for DrawingError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionStatus {
    Active,
    Finished,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct BezierNode {
    anchor: Point,
    incoming: Point,
    outgoing: Point,
}

impl BezierNode {
    fn sharp(anchor: Point) -> Self {
        Self {
            anchor,
            incoming: anchor,
            outgoing: anchor,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PendingBezier {
    anchor: Point,
    drag: Point,
}

/// One drawing gesture. A completed proposal is returned exactly once and is
/// intended to be adopted by the caller as one Undo transaction.
#[derive(Clone, Debug)]
pub struct DrawingSession {
    settings: DrawingSettings,
    points: Vec<Point>,
    bezier_nodes: Vec<BezierNode>,
    cursor: Option<Point>,
    pending_bezier: Option<PendingBezier>,
    pending_radial: Option<Point>,
    status: SessionStatus,
    replace_object_id: Option<u64>,
    source_closed: bool,
}

impl DrawingSession {
    pub fn new(settings: DrawingSettings) -> Result<Self, DrawingError> {
        Ok(Self {
            settings: settings.validate()?,
            points: Vec::new(),
            bezier_nodes: Vec::new(),
            cursor: None,
            pending_bezier: None,
            pending_radial: None,
            status: SessionStatus::Active,
            replace_object_id: None,
            source_closed: false,
        })
    }

    pub fn from_source(source: &DrawingSource, object_id: u64) -> Result<Self, DrawingError> {
        source.validate()?;
        let mut session = Self::new(DrawingSettings::new(source.kind))?;
        if matches!(source.kind, DrawingKind::BezierPath) {
            session.bezier_nodes = source
                .points
                .iter()
                .zip(&source.handles)
                .map(|(p, h)| BezierNode {
                    anchor: Point::new(p[0], p[1]),
                    incoming: Point::new(h[0][0], h[0][1]),
                    outgoing: Point::new(h[1][0], h[1][1]),
                })
                .collect();
        } else {
            session.points = source
                .points
                .iter()
                .map(|p| Point::new(p[0], p[1]))
                .collect();
        }
        session.source_closed = source.closed;
        session.replace_object_id = Some(object_id);
        Ok(session)
    }

    pub fn replace_object_id(&self) -> Option<u64> {
        self.replace_object_id
    }

    pub fn source_points(&self) -> Vec<[f64; 2]> {
        if self.settings.kind == DrawingKind::BezierPath {
            self.bezier_nodes
                .iter()
                .map(|node| [node.anchor.x, node.anchor.y])
                .collect()
        } else {
            self.points.iter().map(|p| [p.x, p.y]).collect()
        }
    }

    pub fn source_point_count(&self) -> usize {
        if self.settings.kind == DrawingKind::BezierPath {
            self.bezier_nodes.len()
        } else {
            self.points.len()
        }
    }

    pub fn source_point(&self, index: usize) -> Option<[f64; 2]> {
        if self.settings.kind == DrawingKind::BezierPath {
            self.bezier_nodes
                .get(index)
                .map(|node| [node.anchor.x, node.anchor.y])
        } else {
            self.points.get(index).map(|point| [point.x, point.y])
        }
    }

    pub fn set_source_point(&mut self, index: usize, point: [f64; 2]) -> Result<(), DrawingError> {
        self.ensure_active()?;
        let point = validate_point(Point::new(point[0], point[1]))?;
        if self.settings.kind == DrawingKind::BezierPath {
            if index >= self.bezier_nodes.len() {
                return Err(DrawingError::InvalidSettings(
                    "drawing point index is out of range",
                ));
            }
            let delta = point - self.bezier_nodes[index].anchor;
            self.bezier_nodes[index].anchor = point;
            self.bezier_nodes[index].incoming += delta;
            self.bezier_nodes[index].outgoing += delta;
            return Ok(());
        }
        if index >= self.points.len() {
            return Err(DrawingError::InvalidSettings(
                "drawing point index is out of range",
            ));
        }
        if index > 0 && points_near(self.points[index - 1], point)
            || index + 1 < self.points.len() && points_near(self.points[index + 1], point)
        {
            return Err(DrawingError::CoincidentPoint);
        }
        self.points[index] = point;
        Ok(())
    }

    pub fn remove_last_source_point(&mut self) -> Result<(), DrawingError> {
        self.ensure_active()?;
        let removed = if self.settings.kind == DrawingKind::BezierPath {
            self.bezier_nodes.pop().is_some()
        } else {
            self.points.pop().is_some()
        };
        if !removed {
            return Err(DrawingError::NotEnoughPoints {
                required: 1,
                actual: 0,
            });
        }
        self.cursor = None;
        Ok(())
    }

    pub fn cancel_pending_press(&mut self) {
        self.pending_bezier = None;
        // A radial press immediately inserts the temporary center.
        if self.pending_radial.take().is_some() {
            self.points.clear();
        }
        self.cursor = None;
    }

    pub fn kind(&self) -> DrawingKind {
        self.settings.kind
    }

    pub fn set_kind_preserving_source(&mut self, kind: DrawingKind) -> Result<(), DrawingError> {
        self.ensure_active()?;
        DrawingSettings::new(kind).validate()?;
        let compatible = matches!(
            (self.settings.kind, kind),
            (
                DrawingKind::RegularPolygon { .. },
                DrawingKind::RegularPolygon { .. }
            ) | (
                DrawingKind::ArcCenterStartEnd { .. },
                DrawingKind::ArcCenterStartEnd { .. }
            ) | (DrawingKind::Star { .. }, DrawingKind::Star { .. })
                | (DrawingKind::DualStar { .. }, DrawingKind::DualStar { .. })
                | (DrawingKind::BSpline { .. }, DrawingKind::BSpline { .. })
        );
        if !compatible {
            return Err(DrawingError::InvalidSettings(
                "the drawing option is not compatible with the active source",
            ));
        }
        self.settings.kind = kind;
        Ok(())
    }

    pub fn reference_point(&self) -> Option<Point> {
        self.points
            .last()
            .copied()
            .or_else(|| self.bezier_nodes.last().map(|n| n.anchor))
    }

    /// Resolve the exact point this session will accept for the supplied input.
    /// Canvas feedback uses this to avoid showing a snap candidate that Shift
    /// subsequently moves to the configured angular constraint.
    pub fn resolved_point(
        &self,
        world: Point,
        modifiers: DrawingModifiers,
    ) -> Result<Point, DrawingError> {
        self.constrained_point(world, modifiers)
    }

    /// Only the host may rearm a complete draft after rejecting its document proposal.
    pub(crate) fn retry_after_rejected_publication(&mut self, closed: bool) {
        if self.status == SessionStatus::Finished {
            self.status = SessionStatus::Active;
            self.source_closed = closed;
        }
    }

    pub fn is_active(&self) -> bool {
        self.status == SessionStatus::Active
    }

    pub fn is_dragging_handle(&self) -> bool {
        self.pending_bezier.is_some()
    }
    pub fn is_dragging_radial(&self) -> bool {
        self.pending_radial.is_some()
    }

    /// Whether the committed source anchors are sufficient to finish the
    /// drawing without closing it. This is intentionally a cheap admission
    /// check: canonical geometry validation remains in `finish`.
    pub fn can_finish(&self) -> bool {
        self.status == SessionStatus::Active
            && self.pending_bezier.is_none()
            && self.source_point_count() >= minimum_source_points(self.settings.kind, false)
    }

    /// Whether this drawing kind exposes an explicit close action and has
    /// enough committed source anchors for it. A periodic B-spline is already
    /// closed by its kind, so it has no separate close action.
    pub fn can_close(&self) -> bool {
        self.status == SessionStatus::Active
            && self.pending_bezier.is_none()
            && supports_explicit_close(self.settings.kind)
            && self.source_point_count() >= minimum_source_points(self.settings.kind, true)
    }

    pub fn preview(&self) -> Result<Option<DrawingProposal>, DrawingError> {
        self.ensure_active()?;
        self.build_proposal(true).map(Some).or_else(|error| {
            if matches!(error, DrawingError::NotEnoughPoints { .. }) {
                Ok(None)
            } else {
                Err(error)
            }
        })
    }

    pub fn handle(&mut self, event: DrawingEvent) -> Result<DrawingUpdate, DrawingError> {
        let before = self.clone();
        match self.handle_inner(event) {
            Ok(update) => Ok(update),
            Err(error) => {
                *self = before;
                Err(error)
            }
        }
    }

    fn handle_inner(&mut self, event: DrawingEvent) -> Result<DrawingUpdate, DrawingError> {
        self.ensure_active()?;
        match event {
            DrawingEvent::PointerMove { world, modifiers } => {
                self.cursor = Some(self.constrained_point(world, modifiers)?);
                Ok(DrawingUpdate::Active(self.preview()?))
            }
            DrawingEvent::Click { world, modifiers } => self.click(world, modifiers),
            DrawingEvent::PointerDown { world, modifiers } => {
                if matches!(
                    self.settings.kind,
                    DrawingKind::RegularPolygon { .. }
                        | DrawingKind::Star { .. }
                        | DrawingKind::DualStar { .. }
                ) && self.replace_object_id.is_none()
                {
                    self.points.clear();
                    let anchor = self.constrained_point(world, modifiers)?;
                    self.push_point(anchor)?;
                    self.pending_radial = Some(anchor);
                    self.cursor = Some(anchor);
                    return Ok(DrawingUpdate::Active(self.preview()?));
                }
                if self.settings.kind != DrawingKind::BezierPath {
                    return Err(DrawingError::UnsupportedEvent(
                        "pointer-down is only used by the Bezier path tool",
                    ));
                }
                let anchor = self.constrained_point(world, modifiers)?;
                self.pending_bezier = Some(PendingBezier {
                    anchor,
                    drag: anchor,
                });
                self.cursor = Some(anchor);
                Ok(DrawingUpdate::Active(self.preview()?))
            }
            DrawingEvent::PointerDrag { world, modifiers } => {
                if self.pending_radial.is_some() {
                    self.cursor = Some(self.constrained_point(world, modifiers)?);
                    return Ok(DrawingUpdate::Active(self.preview()?));
                }
                let Some(pending) = self.pending_bezier else {
                    return Err(DrawingError::UnsupportedEvent(
                        "pointer-drag requires an active Bezier pointer-down",
                    ));
                };
                let drag = constrain_from(
                    pending.anchor,
                    validate_point(world)?,
                    modifiers.shift,
                    self.settings.constraint_angle_degrees,
                );
                self.pending_bezier = Some(PendingBezier {
                    anchor: pending.anchor,
                    drag,
                });
                self.cursor = Some(drag);
                Ok(DrawingUpdate::Active(self.preview()?))
            }
            DrawingEvent::PointerUp { world, modifiers } => {
                if let Some(anchor) = self.pending_radial.take() {
                    let endpoint = self.constrained_point(world, modifiers)?;
                    if points_near(anchor, endpoint) {
                        self.points.clear();
                        self.cursor = None;
                        return Ok(DrawingUpdate::Active(None));
                    }
                    return self.click(endpoint, modifiers);
                }
                if self.settings.kind != DrawingKind::BezierPath {
                    return Err(DrawingError::UnsupportedEvent(
                        "pointer-up is only used by the Bezier path tool",
                    ));
                }
                let Some(pending) = self.pending_bezier.take() else {
                    return Err(DrawingError::UnsupportedEvent(
                        "pointer-up requires an active Bezier pointer-down",
                    ));
                };
                let drag = constrain_from(
                    pending.anchor,
                    validate_point(world)?,
                    modifiers.shift,
                    self.settings.constraint_angle_degrees,
                );
                self.push_bezier_node(bezier_node_from_drag(pending.anchor, drag))?;
                self.cursor = Some(pending.anchor);
                Ok(DrawingUpdate::Active(self.preview()?))
            }
            DrawingEvent::DoubleClick { world, modifiers } => {
                if self.settings.kind != DrawingKind::Polyline
                    && self.settings.kind != DrawingKind::BezierPath
                    && !matches!(self.settings.kind, DrawingKind::BSpline { .. })
                {
                    return Err(DrawingError::UnsupportedEvent(
                        "double-click finish is only available for polyline and Bezier path",
                    ));
                }
                let point = self.constrained_point(world, modifiers)?;
                if self.settings.kind == DrawingKind::Polyline
                    || matches!(self.settings.kind, DrawingKind::BSpline { .. })
                {
                    if self
                        .points
                        .last()
                        .is_none_or(|last| !points_near(*last, point))
                    {
                        self.push_point(point)?;
                    }
                } else if self
                    .bezier_nodes
                    .last()
                    .is_none_or(|last| !points_near(last.anchor, point))
                {
                    self.push_bezier_node(BezierNode::sharp(point))?;
                }
                self.finish(false)
            }
            DrawingEvent::Close => self.finish(true),
            DrawingEvent::Finish => self.finish(false),
            DrawingEvent::Escape => {
                self.status = SessionStatus::Cancelled;
                self.points.clear();
                self.bezier_nodes.clear();
                self.pending_bezier = None;
                self.pending_radial = None;
                self.cursor = None;
                Ok(DrawingUpdate::Cancelled)
            }
        }
    }

    fn click(
        &mut self,
        world: Point,
        modifiers: DrawingModifiers,
    ) -> Result<DrawingUpdate, DrawingError> {
        let point = self.constrained_point(world, modifiers)?;
        match self.settings.kind {
            DrawingKind::BezierPath => {
                self.push_bezier_node(BezierNode::sharp(point))?;
            }
            _ => self.push_point(point)?,
        }
        self.cursor = Some(point);

        let should_finish = match self.settings.kind {
            DrawingKind::Line
            | DrawingKind::RegularPolygon { .. }
            | DrawingKind::Star { .. }
            | DrawingKind::DualStar { .. } => self.points.len() == 2,
            DrawingKind::ArcThreePoint | DrawingKind::ArcCenterStartEnd { .. } => {
                self.points.len() == 3
            }
            DrawingKind::Polyline | DrawingKind::BezierPath | DrawingKind::BSpline { .. } => false,
        };
        if should_finish {
            self.finish(false)
        } else {
            Ok(DrawingUpdate::Active(self.preview()?))
        }
    }

    fn finish(&mut self, close: bool) -> Result<DrawingUpdate, DrawingError> {
        let proposal = self.build_final_proposal(close)?;
        self.status = SessionStatus::Finished;
        self.cursor = None;
        self.pending_bezier = None;
        self.pending_radial = None;
        Ok(DrawingUpdate::Committed(proposal))
    }

    fn constrained_point(
        &self,
        world: Point,
        modifiers: DrawingModifiers,
    ) -> Result<Point, DrawingError> {
        let world = validate_point(world)?;
        let origin = match self.settings.kind {
            DrawingKind::BezierPath => self.bezier_nodes.last().map(|node| node.anchor),
            _ => self.points.last().copied(),
        };
        Ok(origin.map_or(world, |origin| {
            constrain_from(
                origin,
                world,
                modifiers.shift,
                self.settings.constraint_angle_degrees,
            )
        }))
    }

    fn push_point(&mut self, point: Point) -> Result<(), DrawingError> {
        if matches!(
            self.settings.kind,
            DrawingKind::Star { .. } | DrawingKind::DualStar { .. }
        ) && self.points.len() >= 2
        {
            return Err(DrawingError::InvalidSettings(
                "edit an existing star using its parameters or source frame",
            ));
        }
        validate_point(point)?;
        if self
            .points
            .last()
            .is_some_and(|last| points_near(*last, point))
        {
            return Err(DrawingError::CoincidentPoint);
        }
        self.points.push(point);
        Ok(())
    }

    fn push_bezier_node(&mut self, node: BezierNode) -> Result<(), DrawingError> {
        if self
            .bezier_nodes
            .last()
            .is_some_and(|last| points_near(last.anchor, node.anchor))
        {
            return Err(DrawingError::CoincidentPoint);
        }
        self.bezier_nodes.push(node);
        Ok(())
    }

    fn build_proposal(&self, include_cursor: bool) -> Result<DrawingProposal, DrawingError> {
        match self.settings.kind {
            DrawingKind::BezierPath => {
                let mut nodes = self.bezier_nodes.clone();
                if let Some(pending) = self.pending_bezier {
                    nodes.push(bezier_node_from_drag(pending.anchor, pending.drag));
                } else if include_cursor {
                    if let Some(cursor) = self.cursor {
                        if nodes
                            .last()
                            .is_none_or(|last| !points_near(last.anchor, cursor))
                        {
                            nodes.push(BezierNode::sharp(cursor));
                        }
                    }
                }
                bezier_proposal(&nodes, self.source_closed)
            }
            _ => {
                let mut points = self.points.clone();
                if include_cursor
                    && !(matches!(
                        self.settings.kind,
                        DrawingKind::Star { .. } | DrawingKind::DualStar { .. }
                    ) && points.len() >= 2)
                {
                    if let Some(cursor) = self.cursor {
                        if points.last().is_none_or(|last| !points_near(*last, cursor)) {
                            points.push(cursor);
                        }
                    }
                }
                proposal_for_points(self.settings, &points, self.source_closed)
            }
        }
    }

    fn build_final_proposal(&self, close: bool) -> Result<DrawingProposal, DrawingError> {
        let close = close || self.source_closed;
        match self.settings.kind {
            DrawingKind::BezierPath => bezier_proposal(&self.bezier_nodes, close),
            _ => proposal_for_points(self.settings, &self.points, close),
        }
    }

    fn ensure_active(&self) -> Result<(), DrawingError> {
        if self.status == SessionStatus::Active {
            Ok(())
        } else {
            Err(DrawingError::SessionNotActive)
        }
    }
}

fn proposal_for_points(
    settings: DrawingSettings,
    points: &[Point],
    close: bool,
) -> Result<DrawingProposal, DrawingError> {
    match settings.kind {
        DrawingKind::Line => line_proposal(points),
        DrawingKind::Polyline => polyline_proposal(points, close),
        DrawingKind::RegularPolygon { sides } => polygon_proposal(points, sides),
        DrawingKind::Star { tips, inner_ratio } => star::proposal(points, tips, inner_ratio),
        DrawingKind::DualStar {
            pairs,
            inner_ratio,
            secondary_ratio,
        } => star::dual_proposal(points, pairs, inner_ratio, secondary_ratio),
        DrawingKind::ArcThreePoint => arc_three_point_proposal(points, settings.arc_tolerance_mm),
        DrawingKind::ArcCenterStartEnd { direction } => {
            arc_center_proposal(points, direction, settings.arc_tolerance_mm)
        }
        DrawingKind::BSpline { periodic } => bspline_proposal(points, periodic || close),
        DrawingKind::BezierPath => unreachable!("Bezier paths use their node representation"),
    }
}

fn supports_explicit_close(kind: DrawingKind) -> bool {
    matches!(
        kind,
        DrawingKind::Polyline | DrawingKind::BezierPath | DrawingKind::BSpline { periodic: false }
    )
}

fn minimum_source_points(kind: DrawingKind, close: bool) -> usize {
    match kind {
        DrawingKind::Line
        | DrawingKind::RegularPolygon { .. }
        | DrawingKind::Star { .. }
        | DrawingKind::DualStar { .. } => 2,
        DrawingKind::ArcThreePoint | DrawingKind::ArcCenterStartEnd { .. } => 3,
        DrawingKind::Polyline | DrawingKind::BezierPath => {
            if close {
                3
            } else {
                2
            }
        }
        DrawingKind::BSpline { periodic } => {
            if periodic || close {
                3
            } else {
                2
            }
        }
    }
}

fn line_proposal(points: &[Point]) -> Result<DrawingProposal, DrawingError> {
    require_points(points, 2)?;
    ensure_distinct(points[0], points[1])?;
    let mut path = BezPath::new();
    path.move_to(points[0]);
    path.line_to(points[1]);
    Ok(DrawingProposal {
        path,
        closed: false,
        max_curve_error_mm: 0.0,
        source_points: point_data(points),
        source_handles: Vec::new(),
    })
}

fn polyline_proposal(points: &[Point], close: bool) -> Result<DrawingProposal, DrawingError> {
    require_points(points, if close { 3 } else { 2 })?;
    let mut path = BezPath::new();
    path.move_to(points[0]);
    for pair in points.windows(2) {
        ensure_distinct(pair[0], pair[1])?;
        path.line_to(pair[1]);
    }
    if close {
        ensure_distinct(*points.last().expect("nonempty"), points[0])?;
        path.close_path();
    }
    Ok(DrawingProposal {
        path,
        closed: close,
        max_curve_error_mm: 0.0,
        source_points: point_data(points),
        source_handles: Vec::new(),
    })
}

fn polygon_proposal(points: &[Point], sides: u16) -> Result<DrawingProposal, DrawingError> {
    require_points(points, 2)?;
    let center = points[0];
    let radius = center.distance(points[1]);
    if radius <= MIN_DISTANCE_MM {
        return Err(DrawingError::CoincidentPoint);
    }
    let start = (points[1].y - center.y).atan2(points[1].x - center.x);
    let mut path = BezPath::new();
    for index in 0..sides {
        let angle = start + TAU * f64::from(index) / f64::from(sides);
        let point = center + radius * Vec2::new(angle.cos(), angle.sin());
        if index == 0 {
            path.move_to(point);
        } else {
            path.line_to(point);
        }
    }
    path.close_path();
    Ok(DrawingProposal {
        path,
        closed: true,
        max_curve_error_mm: 0.0,
        source_points: point_data(points),
        source_handles: Vec::new(),
    })
}

fn arc_three_point_proposal(
    points: &[Point],
    tolerance_mm: f64,
) -> Result<DrawingProposal, DrawingError> {
    require_points(points, 3)?;
    for pair in points.windows(2) {
        ensure_distinct(pair[0], pair[1])?;
    }
    ensure_distinct(points[0], points[2])?;

    let (center, radius) = circumcircle(points[0], points[1], points[2])?;
    let start = point_angle(center, points[0]);
    let middle = point_angle(center, points[1]);
    let end = point_angle(center, points[2]);
    let positive_sweep = positive_delta(start, end);
    let sweep = if positive_delta(start, middle) <= positive_sweep + 1e-12 {
        positive_sweep
    } else {
        positive_sweep - TAU
    };
    let mut proposal = arc_proposal(center, radius, start, sweep, tolerance_mm)?;
    proposal.source_points = point_data(points);
    Ok(proposal)
}

fn arc_center_proposal(
    points: &[Point],
    direction: ArcDirection,
    tolerance_mm: f64,
) -> Result<DrawingProposal, DrawingError> {
    require_points(points, 3)?;
    let center = points[0];
    let start_point = points[1];
    let end_pointer = points[2];
    let radius = center.distance(start_point);
    if radius <= MIN_DISTANCE_MM || center.distance(end_pointer) <= MIN_DISTANCE_MM {
        return Err(DrawingError::CoincidentPoint);
    }
    let start = point_angle(center, start_point);
    let end = point_angle(center, end_pointer);
    let sweep = match direction {
        ArcDirection::Clockwise => positive_delta(start, end),
        ArcDirection::CounterClockwise => -positive_delta(end, start),
    };
    if sweep.abs() <= 1e-12 {
        return Err(DrawingError::CoincidentPoint);
    }
    let mut proposal = arc_proposal(center, radius, start, sweep, tolerance_mm)?;
    proposal.source_points = point_data(points);
    Ok(proposal)
}

fn arc_proposal(
    center: Point,
    radius: f64,
    start: f64,
    sweep: f64,
    tolerance_mm: f64,
) -> Result<DrawingProposal, DrawingError> {
    if !radius.is_finite() || radius <= MIN_DISTANCE_MM || !sweep.is_finite() {
        return Err(DrawingError::CoincidentPoint);
    }
    // Subdivide conservatively from the chord sagitta. A standard cubic circular
    // arc for a span no larger than a quadrant lies between its chord and circle,
    // so this bound is intentionally looser than the cubic's actual radial error.
    let max_angle = if tolerance_mm >= radius {
        PI / 2.0
    } else {
        2.0 * (1.0 - tolerance_mm / radius).acos()
    };
    let segment_count_f64 = (sweep.abs() / max_angle.min(PI / 2.0)).ceil().max(1.0);
    if !segment_count_f64.is_finite() || segment_count_f64 > MAX_ARC_SEGMENTS as f64 {
        return Err(DrawingError::ArcToleranceTooFine {
            required_segments: if segment_count_f64.is_finite() {
                segment_count_f64.min(usize::MAX as f64) as usize
            } else {
                usize::MAX
            },
            maximum_segments: MAX_ARC_SEGMENTS,
        });
    }
    let segment_count = segment_count_f64 as usize;
    let angle_step = sweep / segment_count as f64;
    let start_point = center + radius * Vec2::new(start.cos(), start.sin());
    let mut path = BezPath::new();
    path.move_to(start_point);
    for index in 0..segment_count {
        let angle0 = start + index as f64 * angle_step;
        let angle1 = angle0 + angle_step;
        let arm = 4.0 / 3.0 * (angle_step / 4.0).tan() * radius;
        let p0 = center + radius * Vec2::new(angle0.cos(), angle0.sin());
        let p3 = center + radius * Vec2::new(angle1.cos(), angle1.sin());
        let tangent0 = Vec2::new(-angle0.sin(), angle0.cos());
        let tangent1 = Vec2::new(-angle1.sin(), angle1.cos());
        path.curve_to(p0 + arm * tangent0, p3 - arm * tangent1, p3);
    }
    Ok(DrawingProposal {
        path,
        closed: false,
        max_curve_error_mm: tolerance_mm,
        source_points: Vec::new(),
        source_handles: Vec::new(),
    })
}

fn bezier_proposal(nodes: &[BezierNode], close: bool) -> Result<DrawingProposal, DrawingError> {
    require_points_count(nodes.len(), if close { 3 } else { 2 })?;
    let mut path = BezPath::new();
    path.move_to(nodes[0].anchor);
    for pair in nodes.windows(2) {
        append_bezier_segment(&mut path, pair[0], pair[1])?;
    }
    if close {
        append_bezier_segment(
            &mut path,
            *nodes.last().expect("validated nonempty"),
            nodes[0],
        )?;
        path.close_path();
    }
    Ok(DrawingProposal {
        path,
        closed: close,
        max_curve_error_mm: 0.0,
        source_points: nodes
            .iter()
            .map(|node| [node.anchor.x, node.anchor.y])
            .collect(),
        source_handles: nodes
            .iter()
            .map(|node| {
                [
                    [node.incoming.x, node.incoming.y],
                    [node.outgoing.x, node.outgoing.y],
                ]
            })
            .collect(),
    })
}

fn bspline_proposal(points: &[Point], periodic: bool) -> Result<DrawingProposal, DrawingError> {
    let path = interpolating_bspline_path(points, periodic)?;
    Ok(DrawingProposal {
        path,
        closed: periodic,
        max_curve_error_mm: 0.,
        source_points: point_data(points),
        source_handles: Vec::new(),
    })
}

/// Build the canonical chord-length interpolating curve used by the B-spline
/// drawing tool. Callers must supply source anchors, never display tessellation.
pub fn interpolating_bspline_path(
    points: &[Point],
    periodic: bool,
) -> Result<BezPath, DrawingError> {
    interpolating_bspline_path_cancellable(points, periodic, &|| false)
}

/// Build an interpolating curve while allowing background callers to stop work.
/// Existing drawing-tool callers use [`interpolating_bspline_path`] unchanged.
pub fn interpolating_bspline_path_cancellable(
    points: &[Point],
    periodic: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<BezPath, DrawingError> {
    check_interpolation_cancelled(cancelled)?;
    require_points(points, if periodic { 3 } else { 2 })?;
    for (index, pair) in points.windows(2).enumerate() {
        if index % 256 == 0 {
            check_interpolation_cancelled(cancelled)?;
        }
        ensure_distinct(pair[0], pair[1])?;
    }
    if periodic {
        ensure_distinct(*points.last().expect("nonempty"), points[0])?;
    }
    let derivatives = interpolating_derivatives(points, periodic, cancelled)?;
    let mut path = BezPath::new();
    path.move_to(points[0]);
    let spans = if periodic {
        points.len()
    } else {
        points.len() - 1
    };
    for i in 0..spans {
        if i % 256 == 0 {
            check_interpolation_cancelled(cancelled)?;
        }
        let j = (i + 1) % points.len();
        let h = points[i].distance(points[j]);
        path.curve_to(
            points[i] + derivatives[i] * (h / 3.),
            points[j] - derivatives[j] * (h / 3.),
            points[j],
        );
    }
    if periodic {
        path.close_path();
    }
    Ok(path)
}

fn check_interpolation_cancelled(cancelled: &dyn Fn() -> bool) -> Result<(), DrawingError> {
    if cancelled() {
        Err(DrawingError::Cancelled)
    } else {
        Ok(())
    }
}

fn interpolating_derivatives(
    points: &[Point],
    periodic: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<Vec2>, DrawingError> {
    let n = points.len();
    let spans = if periodic { n } else { n - 1 };
    let mut h = Vec::with_capacity(spans);
    let mut slope = Vec::with_capacity(spans);
    for i in 0..spans {
        if i % 256 == 0 {
            check_interpolation_cancelled(cancelled)?;
        }
        let j = (i + 1) % n;
        let length = points[i].distance(points[j]);
        if length <= MIN_DISTANCE_MM {
            return Err(DrawingError::CoincidentPoint);
        }
        h.push(length);
        slope.push((points[j] - points[i]) / length);
    }
    let (mut a, mut b, mut c, mut rhs) =
        (vec![0.; n], vec![0.; n], vec![0.; n], vec![Vec2::ZERO; n]);
    if periodic {
        for i in 0..n {
            if i % 256 == 0 {
                check_interpolation_cancelled(cancelled)?;
            }
            let prev = (i + n - 1) % n;
            let hp = h[prev];
            let hn = h[i];
            a[i] = hn;
            b[i] = 2. * (hp + hn);
            c[i] = hp;
            rhs[i] = 3. * (hn * slope[prev] + hp * slope[i]);
        }
        solve_cyclic(&a, &b, &c, &rhs, cancelled)
    } else {
        b[0] = 2.;
        c[0] = 1.;
        rhs[0] = 3. * slope[0];
        a[n - 1] = 1.;
        b[n - 1] = 2.;
        rhs[n - 1] = 3. * slope[n - 2];
        for i in 1..n - 1 {
            if i % 256 == 0 {
                check_interpolation_cancelled(cancelled)?;
            }
            let hp = h[i - 1];
            let hn = h[i];
            a[i] = hn;
            b[i] = 2. * (hp + hn);
            c[i] = hp;
            rhs[i] = 3. * (hn * slope[i - 1] + hp * slope[i]);
        }
        solve_tridiagonal(&a, &b, &c, &rhs, cancelled)
    }
}

fn solve_tridiagonal(
    a: &[f64],
    b: &[f64],
    c: &[f64],
    rhs: &[Vec2],
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<Vec2>, DrawingError> {
    let n = b.len();
    let mut cp = vec![0.; n];
    let mut dp = vec![Vec2::ZERO; n];
    if b[0].abs() <= f64::EPSILON {
        return Err(DrawingError::InvalidSettings("singular spline system"));
    }
    cp[0] = c[0] / b[0];
    dp[0] = rhs[0] / b[0];
    for i in 1..n {
        if i % 256 == 0 {
            check_interpolation_cancelled(cancelled)?;
        }
        let divisor = b[i] - a[i] * cp[i - 1];
        if divisor.abs() <= f64::EPSILON {
            return Err(DrawingError::InvalidSettings("singular spline system"));
        }
        cp[i] = if i + 1 < n { c[i] / divisor } else { 0. };
        dp[i] = (rhs[i] - a[i] * dp[i - 1]) / divisor;
    }
    let mut out = vec![Vec2::ZERO; n];
    out[n - 1] = dp[n - 1];
    for i in (0..n - 1).rev() {
        if i % 256 == 0 {
            check_interpolation_cancelled(cancelled)?;
        }
        out[i] = dp[i] - cp[i] * out[i + 1]
    }
    Ok(out)
}

fn solve_cyclic(
    a: &[f64],
    b: &[f64],
    c: &[f64],
    rhs: &[Vec2],
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<Vec2>, DrawingError> {
    let n = b.len();
    let alpha = a[0];
    let beta = c[n - 1];
    let gamma = -b[0];
    let mut diagonal = b.to_vec();
    diagonal[0] -= gamma;
    diagonal[n - 1] -= alpha * beta / gamma;
    let mut lower = a.to_vec();
    let mut upper = c.to_vec();
    lower[0] = 0.;
    upper[n - 1] = 0.;
    let mut solution = solve_tridiagonal(&lower, &diagonal, &upper, rhs, cancelled)?;
    let mut u = vec![Vec2::ZERO; n];
    u[0] = Vec2::new(gamma, gamma);
    u[n - 1] = Vec2::new(alpha, alpha);
    let z = solve_tridiagonal(&lower, &diagonal, &upper, &u, cancelled)?;
    let denominator = 1. + z[0].x + beta * z[n - 1].x / gamma;
    if denominator.abs() <= f64::EPSILON {
        return Err(DrawingError::InvalidSettings(
            "singular periodic spline system",
        ));
    }
    let factor_x = (solution[0].x + beta * solution[n - 1].x / gamma) / denominator;
    let denominator_y = 1. + z[0].y + beta * z[n - 1].y / gamma;
    let factor_y = (solution[0].y + beta * solution[n - 1].y / gamma) / denominator_y;
    for (i, value) in solution.iter_mut().enumerate() {
        if i % 256 == 0 {
            check_interpolation_cancelled(cancelled)?;
        }
        value.x -= factor_x * z[i].x;
        value.y -= factor_y * z[i].y;
    }
    Ok(solution)
}

fn point_data(points: &[Point]) -> Vec<[f64; 2]> {
    points.iter().map(|p| [p.x, p.y]).collect()
}

fn append_bezier_segment(
    path: &mut BezPath,
    from: BezierNode,
    to: BezierNode,
) -> Result<(), DrawingError> {
    ensure_distinct(from.anchor, to.anchor)?;
    if points_near(from.outgoing, from.anchor) && points_near(to.incoming, to.anchor) {
        path.line_to(to.anchor);
    } else {
        path.curve_to(from.outgoing, to.incoming, to.anchor);
    }
    Ok(())
}

fn bezier_node_from_drag(anchor: Point, drag: Point) -> BezierNode {
    let delta = drag - anchor;
    BezierNode {
        anchor,
        incoming: anchor - delta,
        outgoing: anchor + delta,
    }
}

/// Recover a circular arc's local semantic center without changing its source.
pub(crate) fn source_arc_center(source: &DrawingSource) -> Option<Point> {
    if !matches!(
        source.kind,
        DrawingKind::ArcThreePoint | DrawingKind::ArcCenterStartEnd { .. }
    ) {
        return None;
    }
    source.validate().ok()?;
    let p = |index: usize| Point::new(source.points[index][0], source.points[index][1]);
    let center = match source.kind {
        DrawingKind::ArcThreePoint => {
            // Translation-conditioned construction avoids a large absolute-origin
            // determinant while preserving the existing degeneracy policy.
            let a = p(0);
            let b = p(1) - a;
            let c = p(2) - a;
            let (relative, _) =
                circumcircle(Point::ZERO, Point::new(b.x, b.y), Point::new(c.x, c.y)).ok()?;
            a + relative.to_vec2()
        }
        DrawingKind::ArcCenterStartEnd { .. } => p(0),
        _ => return None,
    };
    (center.x.is_finite() && center.y.is_finite()).then_some(center)
}

pub(crate) fn circumcircle(a: Point, b: Point, c: Point) -> Result<(Point, f64), DrawingError> {
    let determinant = 2.0 * (a.x * (b.y - c.y) + b.x * (c.y - a.y) + c.x * (a.y - b.y));
    let scale = a
        .to_vec2()
        .hypot2()
        .max(b.to_vec2().hypot2())
        .max(c.to_vec2().hypot2())
        .max(1.0);
    if determinant.abs() <= f64::EPSILON.sqrt() * scale {
        return Err(DrawingError::CollinearArcPoints);
    }
    let a2 = a.to_vec2().hypot2();
    let b2 = b.to_vec2().hypot2();
    let c2 = c.to_vec2().hypot2();
    let center = Point::new(
        (a2 * (b.y - c.y) + b2 * (c.y - a.y) + c2 * (a.y - b.y)) / determinant,
        (a2 * (c.x - b.x) + b2 * (a.x - c.x) + c2 * (b.x - a.x)) / determinant,
    );
    let radius = center.distance(a);
    if !center.x.is_finite() || !center.y.is_finite() || !radius.is_finite() {
        return Err(DrawingError::CollinearArcPoints);
    }
    Ok((center, radius))
}

fn point_angle(center: Point, point: Point) -> f64 {
    (point.y - center.y).atan2(point.x - center.x)
}

fn positive_delta(from: f64, to: f64) -> f64 {
    (to - from).rem_euclid(TAU)
}

fn constrain_from(origin: Point, point: Point, enabled: bool, step_degrees: f64) -> Point {
    if !enabled || points_near(origin, point) {
        return point;
    }
    let delta = point - origin;
    let length = delta.hypot();
    let step = step_degrees.to_radians();
    let angle = delta.y.atan2(delta.x);
    let constrained = (angle / step).round() * step;
    origin + length * Vec2::new(constrained.cos(), constrained.sin())
}

fn validate_point(point: Point) -> Result<Point, DrawingError> {
    if point.x.is_finite() && point.y.is_finite() {
        Ok(point)
    } else {
        Err(DrawingError::NonFinitePoint)
    }
}

fn points_near(a: Point, b: Point) -> bool {
    a.distance(b) <= MIN_DISTANCE_MM
}

fn ensure_distinct(a: Point, b: Point) -> Result<(), DrawingError> {
    if points_near(a, b) {
        Err(DrawingError::CoincidentPoint)
    } else {
        Ok(())
    }
}

fn require_points(points: &[Point], required: usize) -> Result<(), DrawingError> {
    require_points_count(points.len(), required)
}

fn require_points_count(actual: usize, required: usize) -> Result<(), DrawingError> {
    if actual < required {
        Err(DrawingError::NotEnoughPoints { required, actual })
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{ParamCurve, PathEl};

    fn click(session: &mut DrawingSession, x: f64, y: f64) -> DrawingUpdate {
        session
            .handle(DrawingEvent::Click {
                world: Point::new(x, y),
                modifiers: DrawingModifiers::default(),
            })
            .unwrap()
    }

    fn committed(update: DrawingUpdate) -> DrawingProposal {
        match update {
            DrawingUpdate::Committed(proposal) => proposal,
            other => panic!("expected committed proposal, got {other:?}"),
        }
    }

    #[test]
    fn line_is_one_proposal_and_shift_constrains_to_angle_increment() {
        let mut session = DrawingSession::new(DrawingSettings::new(DrawingKind::Line)).unwrap();
        assert!(matches!(
            click(&mut session, 1.0, 2.0),
            DrawingUpdate::Active(_)
        ));
        let proposal = committed(
            session
                .handle(DrawingEvent::Click {
                    world: Point::new(9.0, 4.0),
                    modifiers: DrawingModifiers { shift: true },
                })
                .unwrap(),
        );
        assert_eq!(
            proposal.path.elements()[0],
            PathEl::MoveTo(Point::new(1.0, 2.0))
        );
        let PathEl::LineTo(end) = proposal.path.elements()[1] else {
            panic!("expected line")
        };
        assert!((end.y - 2.0).abs() < 1e-12);
        assert!(!session.is_active());
        assert_eq!(
            session.handle(DrawingEvent::Escape),
            Err(DrawingError::SessionNotActive)
        );
    }

    #[test]
    fn duplicate_line_point_is_rejected_without_finishing_or_repairing() {
        let mut session = DrawingSession::new(DrawingSettings::new(DrawingKind::Line)).unwrap();
        click(&mut session, 4.0, 5.0);
        assert_eq!(
            session.handle(DrawingEvent::Click {
                world: Point::new(4.0, 5.0),
                modifiers: DrawingModifiers::default(),
            }),
            Err(DrawingError::CoincidentPoint)
        );
        assert!(session.is_active());
        assert!(session.preview().unwrap().is_none());
    }

    #[test]
    fn polyline_double_click_finishes_open_and_close_requires_three_points() {
        let mut session = DrawingSession::new(DrawingSettings::new(DrawingKind::Polyline)).unwrap();
        click(&mut session, 0.0, 0.0);
        click(&mut session, 10.0, 0.0);
        let proposal = committed(
            session
                .handle(DrawingEvent::DoubleClick {
                    world: Point::new(10.0, 10.0),
                    modifiers: DrawingModifiers::default(),
                })
                .unwrap(),
        );
        assert!(!proposal.closed);
        assert_eq!(proposal.path.elements().len(), 3);

        let mut too_short =
            DrawingSession::new(DrawingSettings::new(DrawingKind::Polyline)).unwrap();
        click(&mut too_short, 0.0, 0.0);
        click(&mut too_short, 1.0, 0.0);
        assert_eq!(
            too_short.handle(DrawingEvent::Close),
            Err(DrawingError::NotEnoughPoints {
                required: 3,
                actual: 2,
            })
        );
        assert!(too_short.is_active());
    }

    #[test]
    fn drawing_action_readiness_uses_committed_source_anchor_counts() {
        let mut polyline =
            DrawingSession::new(DrawingSettings::new(DrawingKind::Polyline)).unwrap();
        assert!(!polyline.can_finish());
        assert!(!polyline.can_close());
        click(&mut polyline, 0.0, 0.0);
        assert!(!polyline.can_finish());
        assert!(!polyline.can_close());
        click(&mut polyline, 10.0, 0.0);
        assert!(polyline.can_finish());
        assert!(!polyline.can_close());
        click(&mut polyline, 10.0, 10.0);
        assert!(polyline.can_finish());
        assert!(polyline.can_close());

        let mut bezier =
            DrawingSession::new(DrawingSettings::new(DrawingKind::BezierPath)).unwrap();
        click(&mut bezier, 0.0, 0.0);
        click(&mut bezier, 10.0, 0.0);
        assert!(bezier.can_finish());
        bezier
            .handle(DrawingEvent::PointerDown {
                world: Point::new(20.0, 10.0),
                modifiers: DrawingModifiers::default(),
            })
            .unwrap();
        assert_eq!(bezier.source_point_count(), 2);
        assert!(!bezier.can_finish());
        assert!(!bezier.can_close());
        bezier
            .handle(DrawingEvent::PointerUp {
                world: Point::new(23.0, 10.0),
                modifiers: DrawingModifiers::default(),
            })
            .unwrap();
        assert_eq!(bezier.source_point_count(), 3);
        assert!(bezier.can_finish());
        assert!(bezier.can_close());
    }

    #[test]
    fn source_editing_and_periodic_spline_readiness_preserve_kind_semantics() {
        let open = DrawingSource {
            kind: DrawingKind::BSpline { periodic: false },
            points: vec![[0.0, 0.0], [10.0, 5.0]],
            handles: Vec::new(),
            closed: false,
        };
        let open = DrawingSession::from_source(&open, 41).unwrap();
        assert!(open.can_finish());
        assert!(!open.can_close());

        let periodic = DrawingSource {
            kind: DrawingKind::BSpline { periodic: true },
            points: vec![[0.0, 0.0], [10.0, 0.0], [5.0, 8.0]],
            handles: Vec::new(),
            closed: true,
        };
        let periodic = DrawingSession::from_source(&periodic, 42).unwrap();
        assert!(periodic.can_finish());
        assert!(!periodic.can_close());
    }

    #[test]
    fn reopening_a_closed_source_preserves_closure_on_preview_and_finish() {
        for kind in [DrawingKind::Polyline, DrawingKind::BezierPath] {
            let points = vec![[10., 10.], [50., 10.], [50., 40.], [10., 40.]];
            let handles = if kind == DrawingKind::BezierPath {
                points.iter().map(|p| [*p, *p]).collect()
            } else {
                Vec::new()
            };
            for closed in [false, true] {
                let source = DrawingSource {
                    kind,
                    points: points.clone(),
                    handles: handles.clone(),
                    closed,
                };
                let mut session = DrawingSession::from_source(&source, 43).unwrap();
                let before = session.preview().unwrap().unwrap();
                assert_eq!(before.closed, closed);
                assert_eq!(
                    before.path.elements().last() == Some(&PathEl::ClosePath),
                    closed
                );
                let result = committed(session.handle(DrawingEvent::Finish).unwrap());
                assert_eq!(result.path, before.path);
                assert_eq!(result.source_points, source.points);
                assert_eq!(result.source_handles, source.handles);
                assert_eq!(result.closed, closed);
            }
        }
    }

    #[test]
    fn editing_a_closed_source_point_retains_close_and_escape_discards() {
        let source = DrawingSource {
            kind: DrawingKind::Polyline,
            points: vec![[10., 10.], [50., 10.], [50., 40.], [10., 40.]],
            handles: Vec::new(),
            closed: true,
        };
        let mut session = DrawingSession::from_source(&source, 44).unwrap();
        session.set_source_point(1, [55., 10.]).unwrap();
        let preview = session.preview().unwrap().unwrap();
        assert!(preview.closed);
        assert_eq!(preview.source_points[1], [55., 10.]);
        assert_eq!(
            session.handle(DrawingEvent::Escape).unwrap(),
            DrawingUpdate::Cancelled
        );
        assert!(matches!(
            session.handle(DrawingEvent::Finish),
            Err(DrawingError::SessionNotActive)
        ));
        assert_eq!(source.points[1], [50., 10.]);
    }

    #[test]
    fn readiness_does_not_replace_canonical_geometry_validation() {
        let source = DrawingSource {
            kind: DrawingKind::ArcThreePoint,
            points: vec![[0.0, 0.0], [5.0, 0.0], [10.0, 0.0]],
            handles: Vec::new(),
            closed: false,
        };
        let mut session = DrawingSession::from_source(&source, 43).unwrap();
        assert!(session.can_finish());
        assert_eq!(
            session.handle(DrawingEvent::Finish),
            Err(DrawingError::CollinearArcPoints)
        );
        assert!(session.is_active());
    }

    #[test]
    fn regular_polygon_uses_exact_requested_side_count() {
        let mut session = DrawingSession::new(DrawingSettings::new(DrawingKind::RegularPolygon {
            sides: 5,
        }))
        .unwrap();
        click(&mut session, 20.0, 20.0);
        let proposal = committed(click(&mut session, 30.0, 20.0));
        assert!(proposal.closed);
        assert_eq!(
            proposal
                .path
                .elements()
                .iter()
                .filter(|el| matches!(el, PathEl::LineTo(_)))
                .count(),
            4
        );
        assert!(matches!(
            proposal.path.elements().last(),
            Some(PathEl::ClosePath)
        ));
    }

    #[test]
    fn arbitrary_polygon_side_count_is_not_limited_to_presets() {
        let mut session = DrawingSession::new(DrawingSettings::new(DrawingKind::RegularPolygon {
            sides: 37,
        }))
        .unwrap();
        click(&mut session, 0., 0.);
        let proposal = committed(click(&mut session, 12., 0.));
        assert_eq!(
            proposal
                .path
                .elements()
                .iter()
                .filter(|element| matches!(element, PathEl::LineTo(_)))
                .count(),
            36
        );
        assert_eq!(proposal.source_points, vec![[0., 0.], [12., 0.]]);
    }

    #[test]
    fn open_bspline_interpolates_picked_points_with_c1_continuity() {
        let points = [
            Point::new(0., 0.),
            Point::new(8., 12.),
            Point::new(20., -3.),
            Point::new(31., 7.),
        ];
        let proposal = bspline_proposal(&points, false).unwrap();
        let segments: Vec<_> = proposal.path.segments().collect();
        assert_eq!(segments.len(), points.len() - 1);
        for (index, segment) in segments.iter().enumerate() {
            assert!(segment.eval(0.).distance(points[index]) < 1e-10);
            assert!(segment.eval(1.).distance(points[index + 1]) < 1e-10);
        }
        for pair in segments.windows(2) {
            let left = unit_tangent(pair[0].eval(1.) - pair[0].eval(1. - 1e-6));
            let right = unit_tangent(pair[1].eval(1e-6) - pair[1].eval(0.));
            assert!((left - right).hypot() < 1e-5);
        }
        assert_eq!(
            proposal.source_points,
            points
                .iter()
                .map(|point| [point.x, point.y])
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn periodic_bspline_closes_smoothly_and_interpolates_all_points() {
        let points = [
            Point::new(0., 0.),
            Point::new(15., 2.),
            Point::new(12., 14.),
            Point::new(-2., 11.),
        ];
        let proposal = bspline_proposal(&points, true).unwrap();
        assert!(proposal.closed);
        let segments: Vec<_> = proposal.path.segments().collect();
        assert_eq!(segments.len(), points.len());
        for (index, segment) in segments.iter().enumerate() {
            assert!(segment.eval(0.).distance(points[index]) < 1e-9);
            assert!(
                segment
                    .eval(1.)
                    .distance(points[(index + 1) % points.len()])
                    < 1e-9
            );
        }
        let first = unit_tangent(segments[0].eval(1e-6) - segments[0].eval(0.));
        let last_segment = segments.last().unwrap();
        let last = unit_tangent(last_segment.eval(1.) - last_segment.eval(1. - 1e-6));
        assert!((first - last).hypot() < 1e-5);
    }

    #[test]
    fn bspline_interpolation_stops_cooperatively_when_cancelled() {
        let points = (0..10_000)
            .map(|index| Point::new(index as f64, (index as f64 * 0.01).sin()))
            .collect::<Vec<_>>();
        let checks = std::cell::Cell::new(0usize);
        let result = interpolating_bspline_path_cancellable(&points, false, &|| {
            checks.set(checks.get() + 1);
            checks.get() > 3
        });
        assert_eq!(result, Err(DrawingError::Cancelled));
        assert!(checks.get() <= 5);
    }

    fn unit_tangent(vector: Vec2) -> Vec2 {
        vector / vector.hypot()
    }

    #[test]
    fn three_point_arc_passes_start_middle_and_end_as_cubic_curves() {
        let mut settings = DrawingSettings::new(DrawingKind::ArcThreePoint);
        settings.arc_tolerance_mm = 0.001;
        let mut session = DrawingSession::new(settings).unwrap();
        click(&mut session, 10.0, 0.0);
        click(&mut session, 0.0, 10.0);
        let proposal = committed(click(&mut session, -10.0, 0.0));
        assert_eq!(
            proposal.path.elements()[0],
            PathEl::MoveTo(Point::new(10.0, 0.0))
        );
        assert!(proposal
            .path
            .elements()
            .iter()
            .any(|el| matches!(el, PathEl::CurveTo(..))));
        assert!(!proposal
            .path
            .elements()
            .iter()
            .any(|el| matches!(el, PathEl::LineTo(_))));
        let end = match proposal.path.elements().last().unwrap() {
            PathEl::CurveTo(_, _, end) => *end,
            other => panic!("unexpected final arc element {other:?}"),
        };
        assert!(end.distance(Point::new(-10.0, 0.0)) < 1e-10);
        assert_eq!(proposal.max_curve_error_mm, 0.001);
        for segment in proposal.path.segments() {
            for step in 0..=20 {
                let point = segment.eval(f64::from(step) / 20.0);
                assert!((point.distance(Point::ZERO) - 10.0).abs() <= 0.001);
            }
        }
    }

    #[test]
    fn collinear_arc_fails_and_remains_active() {
        let mut session =
            DrawingSession::new(DrawingSettings::new(DrawingKind::ArcThreePoint)).unwrap();
        click(&mut session, 0.0, 0.0);
        click(&mut session, 5.0, 0.0);
        assert_eq!(
            session.handle(DrawingEvent::Click {
                world: Point::new(10.0, 0.0),
                modifiers: DrawingModifiers::default(),
            }),
            Err(DrawingError::CollinearArcPoints)
        );
        assert!(session.is_active());
        assert_eq!(
            session.points.len(),
            2,
            "failed event must roll back its point"
        );
    }

    #[test]
    fn center_arc_direction_is_explicit_in_y_down_coordinates() {
        let make = |direction| {
            let mut session =
                DrawingSession::new(DrawingSettings::new(DrawingKind::ArcCenterStartEnd {
                    direction,
                }))
                .unwrap();
            click(&mut session, 0.0, 0.0);
            click(&mut session, 10.0, 0.0);
            committed(click(&mut session, 0.0, 10.0))
        };
        let clockwise = make(ArcDirection::Clockwise);
        let counter = make(ArcDirection::CounterClockwise);
        assert!(clockwise.path.elements().len() < counter.path.elements().len());
    }

    #[test]
    fn bezier_click_drag_keeps_cubic_source_curve_and_double_click_finishes() {
        let mut session =
            DrawingSession::new(DrawingSettings::new(DrawingKind::BezierPath)).unwrap();
        session
            .handle(DrawingEvent::PointerDown {
                world: Point::new(0.0, 0.0),
                modifiers: DrawingModifiers::default(),
            })
            .unwrap();
        session
            .handle(DrawingEvent::PointerUp {
                world: Point::new(4.0, 0.0),
                modifiers: DrawingModifiers::default(),
            })
            .unwrap();
        let proposal = committed(
            session
                .handle(DrawingEvent::DoubleClick {
                    world: Point::new(10.0, 10.0),
                    modifiers: DrawingModifiers::default(),
                })
                .unwrap(),
        );
        assert!(matches!(proposal.path.elements()[1], PathEl::CurveTo(..)));
        assert!(!proposal.closed);
    }

    #[test]
    fn escape_discards_draft_without_proposal() {
        let mut session = DrawingSession::new(DrawingSettings::new(DrawingKind::Polyline)).unwrap();
        click(&mut session, 0.0, 0.0);
        click(&mut session, 1.0, 1.0);
        assert_eq!(
            session.handle(DrawingEvent::Escape).unwrap(),
            DrawingUpdate::Cancelled
        );
        assert!(!session.is_active());
        assert_eq!(session.preview(), Err(DrawingError::SessionNotActive));
    }

    #[test]
    fn invalid_settings_are_rejected_before_a_session_exists() {
        let mut invalid = DrawingSettings::new(DrawingKind::RegularPolygon { sides: 2 });
        assert!(matches!(
            DrawingSession::new(invalid),
            Err(DrawingError::InvalidSettings(_))
        ));
        invalid = DrawingSettings::new(DrawingKind::ArcThreePoint);
        invalid.arc_tolerance_mm = 0.0;
        assert!(matches!(
            DrawingSession::new(invalid),
            Err(DrawingError::InvalidSettings(_))
        ));
    }
}
