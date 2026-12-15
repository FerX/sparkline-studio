//! Draft parameters and the bounded worker for post-creation shape editing.
use super::*;
use crate::commands::{live_shapes::Parameters, Proposal};
use crate::document::{ArtworkLocation, Object};
use std::time::Duration;

mod corners;
mod fields;

struct Binding {
    id: u64,
    object_index: usize,
    location: ArtworkLocation,
    tool: Tool,
    project_epoch: u64,
    revision: u64,
    source: Arc<Document>,
    parameters: Parameters,
}

struct Draft {
    serial: u64,
    parameters: Parameters,
    field: Option<egui::Id>,
    queued: bool,
    completed: Option<Completed>,
}

struct Completed {
    serial: u64,
    proposal: Proposal,
}

struct Job {
    serial: u64,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<Proposal, String>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
#[derive(Default)]
pub(super) struct State {
    binding: Option<Binding>,
    job: Option<Job>,
    draft: Option<Draft>,
    serial: u64,
    field: Option<egui::Id>,
    typing: bool,
    /// Last rounding chosen in this session, offered when it is switched on again.
    rounding_memory: Option<(f64, [bool; 4])>,
    /// Last variant values chosen in this session for circle and polygon.
    variant_memory: fields::VariantMemory,
}
impl State {
    pub(super) fn interaction_active(&self) -> bool {
        self.draft.is_some() || self.field.is_some()
    }
    fn update_field(&mut self, field: Option<egui::Id>, typing: bool) {
        self.field = field;
        self.typing = typing;
        if let Some(draft) = &mut self.draft {
            if draft.field != field {
                draft.field = None;
            }
        }
    }
    pub(super) fn displayed_shape(&self) -> Option<&Object> {
        let binding = self.binding.as_ref()?;
        let completed = self.draft.as_ref()?.completed.as_ref()?;
        completed
            .proposal
            .document
            .objects
            .get(binding.object_index)
            .filter(|object| object.id == binding.id)
    }
    pub(super) fn invalidate(&mut self) {
        self.binding = None;
        self.field = None;
        self.typing = false;
        self.discard_draft();
    }
    fn discard_draft(&mut self) {
        self.draft = None;
        self.cancel_job();
    }
    fn cancel_job(&self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
        // Retain the single job slot until completion, including after cancellation.
    }
    fn busy(&self) -> bool {
        self.job.is_some() || self.draft.as_ref().is_some_and(|draft| draft.queued)
    }
}

impl Studio {
    pub(super) fn ellipse_axis_options(&mut self, ctx: &egui::Context) -> bool {
        let Some(mut ratio) = self.ellipse_axis_ratio else {
            return false;
        };
        if self.tool != Tool::Ellipse {
            return false;
        }
        super::ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            super::ui::header(ui, &localization::text(ctx, "rail.ellipse_axis"));
            ui.label(localization::text(ctx, "drawing.ellipse_axis.hint"));
            ui.add_space(12.);
            ui.label(localization::text(ctx, "drawing.ellipse_axis.ratio"));
            ui.add(
                super::numeric_stepper::DragValue::new(&mut ratio)
                    .update_while_editing(false)
                    .range(0.001..=1.)
                    .speed(0.01),
            );
        });
        if ratio.is_finite() && ratio > 0. && ratio <= 1. {
            self.ellipse_axis_ratio = Some(ratio);
        }
        true
    }
    pub(super) fn end_live_shape(&mut self) {
        self.live_shapes.invalidate();
    }
    pub(super) fn bind_created_shape(&mut self, id: u64) {
        self.end_live_shape();
        let Some((object_index, o)) = self
            .doc
            .objects
            .iter()
            .enumerate()
            .find(|(_, o)| o.id == id)
        else {
            return;
        };
        let parameters = match self.tool {
            Tool::Rectangle => Parameters::Rectangle { size: o.size },
            Tool::Circle => Parameters::Circle {
                radius: o.size[0] * 0.5,
            },
            Tool::Ellipse => Parameters::Ellipse { axes: o.size },
            Tool::Drawing(crate::drawing::DrawingKind::RegularPolygon { sides }) => {
                let Some(crate::document::ContentSource::Drawing(source)) = &o.content_source
                else {
                    return;
                };
                let [a, b, ..] = source.points.as_slice() else {
                    return;
                };
                let radius = (b[0] - a[0]).hypot(b[1] - a[1]);
                Parameters::Polygon {
                    sides,
                    side_length: Some(
                        2. * radius * (std::f64::consts::PI / f64::from(sides)).sin(),
                    ),
                }
            }
            Tool::Drawing(crate::drawing::DrawingKind::Star { tips, inner_ratio }) => {
                Parameters::Star { tips, inner_ratio }
            }
            Tool::Drawing(crate::drawing::DrawingKind::DualStar {
                pairs,
                inner_ratio,
                secondary_ratio,
            }) => Parameters::DualStar {
                pairs,
                inner_ratio,
                secondary_ratio,
            },
            _ => return,
        };
        self.live_shapes.binding = Some(Binding {
            id,
            object_index,
            location: self.editing_location(),
            tool: self.tool,
            project_epoch: self.project_epoch,
            revision: self.revision,
            source: Arc::new(self.doc.clone()),
            parameters,
        });
    }
    /// Diagnostic view of the panel for an existing rectangle, ellipse, circle or
    /// regular polygon. `round` only shows the rounding controls and proposes
    /// nothing; `capsule` and `ring` request that shape through the panel's own path.
    pub(super) fn reveal_live_shape(&mut self, id: u64, section: Option<&str>) -> bool {
        let Some(object) = self.doc.objects.iter().find(|o| o.id == id) else {
            return false;
        };
        match (&object.geometry, &object.content_source) {
            (Geometry::Rectangle, None) => self.activate_tool(Tool::Rectangle),
            (Geometry::Ellipse, None) if object.size[0] == object.size[1] => {
                self.activate_tool(Tool::Circle)
            }
            (Geometry::Ellipse, None) => self.activate_tool(Tool::Ellipse),
            (_, Some(crate::document::ContentSource::Drawing(source)))
                if matches!(
                    source.kind,
                    crate::drawing::DrawingKind::RegularPolygon { .. }
                ) =>
            {
                let kind = source.kind;
                self.start_drawing(kind);
            }
            _ => return false,
        }
        self.select_single(Some(id));
        self.bind_created_shape(id);
        let Some(binding) = self.live_shapes.binding.as_mut() else {
            return false;
        };
        match (section, binding.parameters) {
            (None, _) => {}
            (Some("round"), Parameters::Rectangle { size }) => {
                binding.parameters = Parameters::RoundedRectangle {
                    size,
                    radius: size[0].min(size[1]) * 0.2,
                    corners: [true, true, false, true],
                };
            }
            (Some("round"), Parameters::Polygon { sides, side_length }) => {
                binding.parameters = Parameters::RoundedPolygon {
                    sides,
                    side_length,
                    radius: side_length.map_or(1., |side| side * 0.2),
                };
            }
            (Some("capsule"), Parameters::Rectangle { size }) => {
                let capsule = Parameters::RoundedRectangle {
                    size,
                    radius: size[0].min(size[1]) * 0.5,
                    corners: [true; 4],
                };
                self.request_live_shape(capsule, None);
            }
            (Some(variant), Parameters::Circle { radius }) => {
                let variant = match variant {
                    "ring" => Parameters::Ring {
                        radius,
                        inner_radius: radius * 0.5,
                    },
                    "sector" => Parameters::Sector {
                        radius,
                        start_degrees: 30.,
                        sweep_degrees: 240.,
                    },
                    "spiral" => Parameters::Spiral {
                        radius,
                        inner_radius: 0.,
                        turns: 4.,
                    },
                    "rosette" => Parameters::Rosette {
                        radius,
                        inner_radius: radius * 0.5,
                        petals: 6,
                    },
                    "gear" => Parameters::Gear {
                        radius,
                        inner_radius: radius * 0.8,
                        teeth: 12,
                    },
                    _ => return false,
                };
                self.request_live_shape(variant, None);
            }
            (Some("star_step"), Parameters::Polygon { sides, side_length }) => {
                let star = Parameters::StepStar {
                    sides,
                    side_length,
                    step: 2,
                };
                self.request_live_shape(star, None);
            }
            _ => return false,
        }
        self.live_shape_current()
    }
    pub(super) fn live_shape_current(&self) -> bool {
        self.live_shapes.binding.as_ref().is_some_and(|b| {
            b.project_epoch == self.project_epoch
                && b.revision == self.revision
                && b.tool == self.tool
                && b.location == self.editing_location()
                && self.selected == Some(b.id)
                && self.selection.len() == 1
                && self.selection.contains(&b.id)
        })
    }

    pub(super) fn live_shape_blocks_output(&mut self) -> bool {
        if self.live_shape_current()
            && (self.live_shapes.draft.is_some() || self.live_shapes.typing)
        {
            self.notice = self.notice_text("drawing.live.finish_before_output");
            return true;
        }
        false
    }

    fn cancel_live_shape_input(&mut self, ctx: &egui::Context) {
        self.live_shapes.discard_draft();
        self.live_shapes.typing = false;
        if let Some(field) = self.live_shapes.field.take() {
            super::numeric_stepper::cancel_value_edit(ctx, field);
        }
        ctx.request_repaint();
    }

    fn request_live_shape(&mut self, parameters: Parameters, field: Option<egui::Id>) {
        if !self.live_shape_current() {
            self.end_live_shape();
            return;
        }
        let valid = match parameters {
            Parameters::DualStar {
                pairs,
                inner_ratio,
                secondary_ratio,
            } => {
                (3..=512).contains(&pairs)
                    && inner_ratio.is_finite()
                    && secondary_ratio.is_finite()
                    && inner_ratio > 0.
                    && inner_ratio < secondary_ratio
                    && secondary_ratio < 1.
            }
            Parameters::Rectangle { size } | Parameters::Ellipse { axes: size } => {
                size.iter().all(|v| v.is_finite() && *v > 0.)
            }
            Parameters::RoundedRectangle {
                size,
                radius,
                corners,
            } => {
                if size.iter().all(|v| v.is_finite() && *v > 0.) && radius.is_finite() {
                    let fits = crate::commands::live_shapes::max_corner_radius(size, corners);
                    if corners != [false; 4] && radius > fits {
                        self.live_shapes.discard_draft();
                        self.notice = self.notice_with(
                            "drawing.live.radius_too_large",
                            &[("max", format!("{fits:.3}"))],
                        );
                        return;
                    }
                }
                size.iter().all(|v| v.is_finite() && *v > 0.) && radius.is_finite() && radius > 0.
            }
            Parameters::Circle { radius } => {
                radius.is_finite() && radius > 0. && (2. * radius).is_finite()
            }
            Parameters::Ring {
                radius,
                inner_radius,
            } => {
                let circle = radius.is_finite() && radius > 0. && (2. * radius).is_finite();
                if circle
                    && inner_radius.is_finite()
                    && (inner_radius <= 0. || inner_radius >= radius)
                {
                    self.live_shapes.discard_draft();
                    self.notice = self.notice_with(
                        "drawing.live.ring_inner_too_large",
                        &[("max", format!("{:.3}", 2. * radius))],
                    );
                    return;
                }
                circle && inner_radius.is_finite() && inner_radius > 0.
            }
            Parameters::Sector {
                radius,
                start_degrees,
                sweep_degrees,
            } => {
                radius.is_finite()
                    && radius > 0.
                    && (2. * radius).is_finite()
                    && start_degrees.is_finite()
                    && start_degrees.abs() <= 360.
                    && sweep_degrees.is_finite()
                    && sweep_degrees > 0.
                    && sweep_degrees < 360.
            }
            Parameters::Spiral {
                radius,
                inner_radius,
                turns,
            } => {
                let circle = radius.is_finite() && radius > 0. && (2. * radius).is_finite();
                if circle && inner_radius.is_finite() && inner_radius >= radius {
                    self.live_shapes.discard_draft();
                    self.notice = self.notice_with(
                        "drawing.live.inner_too_large",
                        &[("max", format!("{:.3}", 2. * radius))],
                    );
                    return;
                }
                circle
                    && inner_radius.is_finite()
                    && inner_radius >= 0.
                    && turns.is_finite()
                    && turns > 0.
                    && turns <= crate::commands::live_shapes::MAX_SPIRAL_TURNS
            }
            Parameters::Rosette {
                radius,
                inner_radius,
                petals,
            } => {
                let circle = radius.is_finite() && radius > 0. && (2. * radius).is_finite();
                if circle
                    && inner_radius.is_finite()
                    && (inner_radius <= 0. || inner_radius >= radius)
                {
                    self.live_shapes.discard_draft();
                    self.notice = self.notice_with(
                        "drawing.live.ring_inner_too_large",
                        &[("max", format!("{:.3}", 2. * radius))],
                    );
                    return;
                }
                circle
                    && inner_radius.is_finite()
                    && (2..=crate::commands::live_shapes::MAX_ROSETTE_PETALS).contains(&petals)
            }
            Parameters::Gear {
                radius,
                inner_radius,
                teeth,
            } => {
                let circle = radius.is_finite() && radius > 0. && (2. * radius).is_finite();
                if circle
                    && inner_radius.is_finite()
                    && (inner_radius <= 0. || inner_radius >= radius)
                {
                    self.live_shapes.discard_draft();
                    self.notice = self.notice_with(
                        "drawing.live.gear_root_range",
                        &[("max", format!("{:.3}", 2. * radius))],
                    );
                    return;
                }
                circle
                    && inner_radius.is_finite()
                    && (3..=crate::commands::live_shapes::MAX_GEAR_TEETH).contains(&teeth)
            }
            Parameters::StepStar {
                sides,
                side_length,
                step,
            } => {
                let shape = (3..=1024).contains(&sides)
                    && side_length.is_none_or(|v| v.is_finite() && v > 0.);
                let largest = crate::commands::live_shapes::max_star_step(sides);
                if shape && !(2..=largest).contains(&step) {
                    self.live_shapes.discard_draft();
                    self.notice = if largest < 2 {
                        self.notice_text("drawing.live.star_step_needs_sides")
                    } else {
                        self.notice_with(
                            "drawing.live.star_step_too_large",
                            &[("max", largest.to_string())],
                        )
                    };
                    return;
                }
                shape
            }
            Parameters::Polygon { sides, side_length } => {
                (3..=1024).contains(&sides) && side_length.is_none_or(|v| v.is_finite() && v > 0.)
            }
            Parameters::RoundedPolygon {
                sides,
                side_length,
                radius,
            } => {
                let shape = (3..=1024).contains(&sides)
                    && side_length.is_none_or(|v| v.is_finite() && v > 0.);
                if let Some(side) = side_length.filter(|_| shape && radius.is_finite()) {
                    let fits = crate::commands::live_shapes::max_polygon_corner_radius(sides, side);
                    // The same margin the proposal grants to a radius typed at the limit.
                    if radius > fits * (1. + 1e-12) {
                        self.live_shapes.discard_draft();
                        self.notice = self.notice_with(
                            "drawing.live.polygon_radius_too_large",
                            &[("max", format!("{fits:.3}"))],
                        );
                        return;
                    }
                }
                shape && radius.is_finite() && radius > 0.
            }
            Parameters::Star { tips, inner_ratio } => {
                (3..=1024).contains(&tips)
                    && inner_ratio.is_finite()
                    && inner_ratio > 0.
                    && inner_ratio < 1.
            }
        };
        if !valid {
            self.live_shapes.discard_draft();
            if matches!(parameters, Parameters::DualStar { .. }) {
                self.notice = self.notice_text("drawing.dual.invalid");
                return;
            }
            self.fail_notice("drawing.notice.options_failed", "Invalid shape parameters");
            return;
        }
        let state = &mut self.live_shapes;
        let confirmed = state.binding.as_ref().unwrap().parameters;
        if confirmed == parameters {
            state.discard_draft();
            return;
        }
        if state
            .draft
            .as_ref()
            .is_some_and(|draft| draft.parameters == parameters)
        {
            return;
        }
        if state.draft.is_none() {
            self.cancel_preview_preparation();
        }
        let state = &mut self.live_shapes;
        state.serial = state
            .serial
            .checked_add(1)
            .expect("Live shape sequence exhausted");
        let completed = state.draft.take().and_then(|draft| draft.completed);
        state.draft = Some(Draft {
            serial: state.serial,
            parameters,
            field,
            queued: true,
            completed,
        });
        state.cancel_job();
    }

    fn adopt_live_shape_defaults(&mut self, parameters: Parameters) {
        let kind = match parameters {
            Parameters::DualStar {
                pairs,
                inner_ratio,
                secondary_ratio,
            } => Some(crate::drawing::DrawingKind::DualStar {
                pairs,
                inner_ratio,
                secondary_ratio,
            }),
            Parameters::Polygon { sides, .. }
            | Parameters::RoundedPolygon { sides, .. }
            | Parameters::StepStar { sides, .. } => {
                Some(crate::drawing::DrawingKind::RegularPolygon { sides })
            }
            Parameters::Star { tips, inner_ratio } => {
                Some(crate::drawing::DrawingKind::Star { tips, inner_ratio })
            }
            _ => None,
        };
        if let Some(kind) = kind {
            if let Some(session) = self.drawing_session.as_mut() {
                if let Err(error) = session.set_kind_preserving_source(kind) {
                    self.fail_notice("drawing.notice.options_failed", error.to_string());
                    return;
                }
            }
            self.tool = Tool::Drawing(kind);
        }
    }
    fn finish_live_shape_transaction(&mut self) {
        if !self.live_shapes.draft.as_ref().is_some_and(|draft| {
            draft.field.is_none()
                && draft
                    .completed
                    .as_ref()
                    .is_some_and(|completed| completed.serial == draft.serial)
        }) {
            return;
        }
        self.finish_edit();
        if !self.live_shape_current() {
            self.end_live_shape();
            return;
        }
        let mut binding = self.live_shapes.binding.take().unwrap();
        let draft = self.live_shapes.draft.take().unwrap();
        let (field, typing) = (self.live_shapes.field, self.live_shapes.typing);
        self.adopt_artwork_proposal(draft.completed.unwrap().proposal);
        if binding.revision != self.revision {
            self.adopt_live_shape_defaults(draft.parameters);
            binding.parameters = draft.parameters;
            binding.revision = self.revision;
            binding.tool = self.tool;
        }
        self.live_shapes.binding = Some(binding);
        self.live_shapes.field = field;
        self.live_shapes.typing = typing;
    }
    pub(super) fn poll_live_shape(&mut self, ctx: &egui::Context) {
        if self.live_shapes.binding.is_some() && !self.live_shape_current() {
            self.cancel_live_shape_input(ctx);
            self.end_live_shape();
        }
        if self.live_shapes.interaction_active()
            && (!ctx.input(|input| input.focused)
                || self.chat.visible
                || self.snap_panel_open
                || self.optimization_editor.is_some()
                || ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, Key::Escape)))
        {
            self.cancel_live_shape_input(ctx);
        }
        let completed = self
            .live_shapes
            .job
            .as_ref()
            .and_then(|job| match job.rx.try_recv() {
                Ok(result) => Some(result),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    Some(Err("Live shape worker stopped".into()))
                }
            });
        if let Some(result) = completed {
            let job = self.live_shapes.job.take().unwrap();
            if let Some(draft) =
                self.live_shapes.draft.as_mut().filter(|draft| {
                    draft.serial == job.serial && !job.cancel.load(Ordering::Acquire)
                })
            {
                match result {
                    Ok(proposal) => {
                        draft.completed = Some(Completed {
                            serial: job.serial,
                            proposal,
                        })
                    }
                    Err(error) => {
                        self.live_shapes.discard_draft();
                        self.fail_notice("drawing.notice.options_failed", error);
                    }
                }
            }
        }
        if self.live_shapes.job.is_none() && self.live_shape_current() {
            if let Some(draft) = self.live_shapes.draft.as_mut().filter(|draft| draft.queued) {
                draft.queued = false;
                let (serial, parameters) = (draft.serial, draft.parameters);
                let b = self.live_shapes.binding.as_ref().unwrap();
                let source = Arc::clone(&b.source);
                let id = b.id;
                let cancel = Arc::new(AtomicBool::new(false));
                let worker_cancel = Arc::clone(&cancel);
                let (tx, rx) = mpsc::sync_channel(1);
                let repaint = ctx.clone();
                match std::thread::Builder::new()
                    .name("live-shape-proposal".into())
                    .spawn(move || {
                        let result = crate::commands::live_shapes::propose(
                            &source,
                            id,
                            parameters,
                            &worker_cancel,
                        );
                        let _ = tx.send(result);
                        repaint.request_repaint_of(egui::ViewportId::ROOT);
                    }) {
                    Ok(_) => self.live_shapes.job = Some(Job { serial, cancel, rx }),
                    Err(error) => {
                        self.live_shapes.discard_draft();
                        self.fail_notice("drawing.notice.options_failed", error.to_string());
                    }
                }
            }
        }
        if self.live_shapes.busy() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        self.finish_live_shape_transaction();
    }
}

/// Major-axis endpoints plus an explicit numeric minor/major ratio.
/// Keep the native analytic ellipse and encode orientation only in placement.
pub(super) fn axis_ellipse_frame(
    start: [f64; 2],
    delta: [f64; 2],
    ratio: f64,
    constrain: bool,
) -> Option<([f64; 2], [f64; 2], crate::placement::AffinePlacement, Point)> {
    let length = delta[0].hypot(delta[1]);
    if !length.is_finite() || length <= 1e-9 || !ratio.is_finite() || ratio <= 0. || ratio > 1. {
        return None;
    }
    let angle = delta[1].atan2(delta[0]);
    let angle = if constrain {
        (angle / std::f64::consts::FRAC_PI_4).round() * std::f64::consts::FRAC_PI_4
    } else {
        angle
    };
    let (sin, cos) = angle.sin_cos();
    let a = length * 0.5;
    let b = a * ratio;
    let center = [start[0] + a * cos, start[1] + a * sin];
    let placement =
        crate::placement::AffinePlacement::new([cos, sin, -sin, cos, center[0], center[1]]).ok()?;
    Some((
        [-a, -b],
        [2. * a, 2. * b],
        placement,
        Point::new(start[0] + length * cos, start[1] + length * sin),
    ))
}

#[cfg(test)]
mod tests;
