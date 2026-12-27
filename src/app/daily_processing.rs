//! Daily processing owns immutable inputs; it never moves editable artwork.
use super::*;
mod placement_control;
use crate::{
    machine::{CapturedStartAdmission, CoordinateObservation, FrameAnchor, MachineProfile},
    processing::{
        daily_key::DailyInputKey, placement::Placement, scope::PreparationScope, DailyRequest,
    },
};
use sha2::{Digest, Sha256};

pub(super) use crate::processing::daily_options::{Options, StartFrom};
#[derive(Clone)]
pub(super) struct Capture {
    generation: u64,
    profile: MachineProfile,
    coordinates: CoordinateObservation,
    epoch: u64,
    admission: CapturedStartAdmission,
}
#[derive(Clone)]
pub(super) struct Context {
    pub key: DailyInputKey,
    pub request: DailyRequest,
    pub profile: Option<crate::processing::MachineExportProfile>,
    options: Options,
    start: Option<Capture>,
    /// Parking the plan ends on, in work coordinates.
    finish: Option<[f64; 2]>,
}
impl Context {
    pub fn admission(&self) -> Option<CapturedStartAdmission> {
        self.start.as_ref().map(|capture| capture.admission.clone())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PreparationAction {
    Preview,
    Verify,
    Start,
    Frame,
}

#[derive(Default)]
pub(super) struct DailyState {
    pub options: Options,
    fixed: Option<Capture>,
    pub show_head: bool,
    pub pending: Option<Context>,
    pub action: Option<PreparationAction>,
    pub action_epoch: Option<u64>,
    pub accepted: Option<Context>,
    pub error: Option<String>,
    page_boundary_notice: Option<String>,
}
impl Studio {
    pub(super) fn publish_preview_preparation_error(&mut self, ctx: &egui::Context, error: String) {
        self.notice = localization::preparation_failure_feedback(ctx, &self.doc, &error).0;
        self.daily.page_boundary_notice =
            localization::page_boundary_error(&error).then(|| self.notice.clone());
        self.diagnostics
            .record(crate::diagnostics::EventKind::Failure {
                key: "preview_ui.preparation_failed".into(),
            });
        self.daily.error = Some(error);
    }

    pub(super) fn clear_page_boundary_feedback(&mut self) {
        if self
            .daily
            .error
            .as_deref()
            .is_some_and(localization::page_boundary_error)
        {
            self.daily.error = None;
        }
        if self.daily.page_boundary_notice.take().as_deref() == Some(self.notice.as_str()) {
            self.notice.clear();
        }
    }

    pub(super) fn clear_resolved_assignment_error(&mut self) {
        if self.daily.error.as_deref() == Some(crate::processing::UNASSIGNED_ARTWORK_ERROR)
            && self.unassigned_preparation_ids().is_empty()
        {
            self.daily.error = None;
            self.notice = self.notice_text("preview_ui.assignment_cleared");
        }
    }
    pub(super) fn unassigned_preparation_ids(&self) -> BTreeSet<u64> {
        self.doc
            .active_objects()
            .filter(|object| {
                object.visible
                    && !object.is_no_go()
                    && !object.processing_assigned
                    && object.processing_policy
                        != crate::document::ArtworkProcessingPolicy::ReferenceOnly
                    && (!self.daily.options.selected_only || self.is_selected(object.id))
            })
            .map(|object| object.id)
            .collect()
    }

    pub(super) fn select_unassigned_preparation(&mut self, ctx: &egui::Context) {
        let ids = self.unassigned_preparation_ids();
        if ids.is_empty() || self.machine_busy() || self.job.is_some() {
            return;
        }
        self.return_to_page_editing();
        self.set_tool(Tool::Select);
        self.selection = ids;
        self.selected = self.selection.iter().next().copied();
        self.notice = localization::text(ctx, "preview_ui.assignment_guidance");
    }

    pub(super) fn preparation_recovery_controls(&mut self, ui: &mut egui::Ui) {
        if let Some((_, guidance)) = self
            .daily_error_detail()
            .and_then(|error| localization::preparation_boundary_feedback(ui.ctx(), error))
        {
            ui.add(egui::Label::new(guidance).wrap());
            return;
        }
        if self.daily_error_detail() != Some(crate::processing::UNASSIGNED_ARTWORK_ERROR)
            || self.unassigned_preparation_ids().is_empty()
        {
            return;
        }
        ui.label(localization::text(
            ui.ctx(),
            "preview_ui.assignment_guidance",
        ));
        if ui
            .add_enabled(
                !self.machine_busy() && self.job.is_none(),
                egui::Button::new(localization::text(ui.ctx(), "preview_ui.select_unassigned")),
            )
            .clicked()
        {
            self.select_unassigned_preparation(ui.ctx());
        }
    }

    pub(super) fn install_daily_preview(
        &mut self,
        ctx: &egui::Context,
        result: crate::preview::ResultData,
        revision: u64,
        context: Option<Context>,
    ) -> Result<(), String> {
        if revision != self.revision
            || (context.is_none() && self.requires_daily_capture())
            || context
                .as_ref()
                .is_some_and(|context| !self.daily_context_current(context))
        {
            return Err("Processing inputs changed before native Preview adoption".into());
        }
        self.notice = localization::text_with(
            ctx,
            "preview_ui.ready",
            &[
                ("count", result.moves.to_string()),
                ("elapsed", format!("{:.0}", result.elapsed * 1000.)),
            ],
        );
        self.preview_time = 0.;
        self.preview_playing = false;
        self.verification = Default::default();
        self.daily.accepted = context;
        self.preview = Some(result);
        self.preview_revision = Some(revision);
        Ok(())
    }
    fn capture_daily_position(&self) -> Result<Capture, String> {
        let (profile, coordinates, epoch) = self.daily_coordinate_context()?;
        let admission = CapturedStartAdmission::capture(&profile, &coordinates, epoch)?;
        Ok(Capture {
            generation: self
                .daily_reference_generation()
                .ok_or("Missing controller reference")?,
            profile,
            coordinates,
            epoch,
            admission,
        })
    }
    pub(super) fn daily_profile_identity(&self) -> Result<Option<(String, String)>, String> {
        self.active_machine_profile()
            .map(|profile| {
                profile.validate()?;
                let bytes = serde_json::to_vec(&(&profile, self.air_plan()))
                    .map_err(|error| error.to_string())?;
                Ok((profile.id.clone(), format!("{:x}", Sha256::digest(bytes))))
            })
            .transpose()
    }
    pub(super) fn daily_scope(&self) -> PreparationScope {
        if self.daily.options.selected_only {
            PreparationScope::Selected {
                roots: self.selected_ids().into_iter().collect(),
            }
        } else {
            PreparationScope::ActivePage
        }
    }
    fn capture_current(&self, capture: &Capture) -> Result<(), String> {
        let (profile, coordinates, epoch) = self.daily_coordinate_context()?;
        capture
            .admission
            .validate_current(&profile, &coordinates, epoch)
    }
    /// Same device, connection and work origin; the head may have moved.
    fn capture_basis_current(&self, capture: &Capture) -> Result<(), String> {
        let (profile, coordinates, epoch) = self.daily_coordinate_context()?;
        if self.daily_reference_generation() == Some(capture.generation)
            && profile == capture.profile
            && epoch == capture.epoch
            && coordinates.basis_revision == capture.coordinates.basis_revision
            && coordinates.wco_mm == capture.coordinates.wco_mm
        {
            Ok(())
        } else {
            Err("The completed job belongs to a different device, connection or work origin".into())
        }
    }
    /// A placement anchor is not an admission to start from that old position.
    pub(super) fn pin_daily_position(&mut self) -> Result<(), String> {
        self.daily.fixed = Some(self.capture_daily_position()?);
        self.daily.options.start = StartFrom::FixedPoint;
        self.daily.error = None;
        self.invalidate_daily_preview();
        Ok(())
    }
    fn fixed_capture(&self) -> Option<&Capture> {
        let capture = self.daily.fixed.as_ref()?;
        self.capture_basis_current(capture).ok()?;
        Some(capture)
    }
    pub(super) fn daily_fixed_position(&self) -> Option<[f64; 2]> {
        if self.daily.options.start != StartFrom::FixedPoint {
            return None;
        }
        let capture = self.fixed_capture()?;
        Some(
            capture
                .profile
                .origin
                .map_point(capture.coordinates.work_mm, capture.profile.workspace_mm),
        )
    }
    fn fixed_anchor_current(&self, context: &Context) -> bool {
        if context.options.start != StartFrom::FixedPoint {
            return true;
        }
        self.daily_fixed_position()
            .and_then(|xy| crate::machine::quantize_frame_point(xy).ok())
            .is_some_and(|target| {
                context
                    .request
                    .placement
                    .as_ref()
                    .and_then(|placement| placement.anchor_target)
                    == Some((self.daily.options.anchor, target))
            })
    }
    /// Whether the plan of `context` still ends where the device parks.
    fn parking_unchanged(&self, context: &Context) -> bool {
        context.finish
            == context
                .options
                .return_to_finish
                .then(|| self.parking_after_job())
                .flatten()
    }
    fn requires_daily_capture(&self) -> bool {
        self.daily_machine_connected()
            || self.daily.options.start != StartFrom::WorkZero
            || self.daily.options.return_to_finish
    }

    pub(super) fn build_daily_context(&self) -> Result<Context, String> {
        let options = self.daily.options.clone();
        let profile =
            self.active_machine_profile()
                .map(|profile| {
                    crate::processing::MachineExportProfile {
                        air: self.air_plan(),
                        origin: profile.origin,
                policy: match &profile.coordinate_mode {
                    crate::machine::CoordinateMode::DeclaredBounds => {
                        crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds
                    }
                    crate::machine::CoordinateMode::ManualPositioning => {
                        crate::processing::coordinate_policy::CoordinatePolicy::ManualPositioning
                    }
                },
                s_max: profile.s_max,
                workspace_mm: profile.workspace_mm,
            }
                });
        let needs_start = self.requires_daily_capture();
        let start = needs_start
            .then(|| self.capture_daily_position())
            .transpose()?;
        let finish = if options.return_to_finish {
            Some(
                self.parking_after_job()
                    .ok_or("Set a parking point before parking after a job")?,
            )
        } else {
            None
        };
        let coordinate_identity = start
            .as_ref()
            .map(|capture| capture.admission.fingerprint());
        let placement = if let Some(start) = &start {
            let position = crate::machine::quantize_frame_point(
                start
                    .profile
                    .origin
                    .map_point(start.coordinates.work_mm, start.profile.workspace_mm),
            )?;
            Some(Placement {
                policy: match &start.profile.coordinate_mode {
                    crate::machine::CoordinateMode::DeclaredBounds => {
                        crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds
                    }
                    crate::machine::CoordinateMode::ManualPositioning => {
                        crate::processing::coordinate_policy::CoordinatePolicy::ManualPositioning
                    }
                },
                initial_um: position,
                translation_um: [0, 0],
                anchor_target: match options.start {
                    StartFrom::WorkZero => None,
                    StartFrom::CurrentPosition => Some((options.anchor, position)),
                    StartFrom::FixedPoint => Some((
                        options.anchor,
                        crate::machine::quantize_frame_point(
                            self.daily_fixed_position()
                                .ok_or_else(|| self.notice_text("daily.need_fixed_point"))?,
                        )?,
                    )),
                },
                finish_um: finish
                    .map(|point| {
                        crate::machine::quantize_frame_point(
                            start
                                .profile
                                .origin
                                .map_point(point, start.profile.workspace_mm),
                        )
                    })
                    .transpose()?,
                workspace_mm: start.profile.workspace_mm,
                signature: format!(
                    "{}:{}",
                    start.admission.fingerprint(),
                    finish.map_or_else(String::new, |point| format!("park:{point:?}"))
                ),
            })
        } else {
            None
        };
        let request = DailyRequest {
            scope: self.daily_scope(),
            placement,
        };
        let key = DailyInputKey::capture(
            &self.doc,
            self.revision,
            &request,
            self.daily_profile_identity()?,
            coordinate_identity,
        )?;
        Ok(Context {
            key,
            request,
            profile,
            options,
            start,
            finish,
        })
    }
    pub(super) fn daily_context_current(&self, context: &Context) -> bool {
        if context.start.is_some() != self.requires_daily_capture()
            || context.options != self.daily.options
            || context.request.scope != self.daily_scope()
            || !self.fixed_anchor_current(context)
        {
            return false;
        }
        if context
            .start
            .as_ref()
            .is_some_and(|capture| self.capture_current(capture).is_err())
            || !self.parking_unchanged(context)
        {
            return false;
        }
        let identity = context
            .start
            .as_ref()
            .map(|capture| capture.admission.fingerprint());
        self.daily_profile_identity().is_ok_and(|profile| {
            context.key.matches(
                &self.doc,
                self.revision,
                &context.request,
                profile,
                identity,
            )
        })
    }
    pub(super) fn daily_preview_current(&self) -> bool {
        self.preview.is_some()
            && self.preview_revision == Some(self.revision)
            && self
                .daily
                .accepted
                .as_ref()
                .is_none_or(|context| self.daily_context_current(context))
            && (self.daily.accepted.is_some()
                || (!self.requires_daily_capture() && self.daily.options == Options::default()))
    }
    pub(super) fn retained_daily_program(
        &self,
    ) -> Result<Arc<crate::processing::BoundProgram>, String> {
        if !self.daily_preview_current() {
            return Err("Processing inputs changed; prepare the current job again".into());
        }
        self.preview
            .as_ref()
            .and_then(|preview| preview.bound.as_ref())
            .ok_or("Prepare the current job again to bind the reviewed program")?
            .clone()
    }
    pub(super) fn invalidate_daily_preview(&mut self) {
        self.clear_page_boundary_feedback();
        if self.preview.is_some() {
            self.notice = localization::text_for(
                localization::locale_for_preference(self.preferences.display.language),
                "daily.preview_invalidated",
            );
        }
        self.cancel_preview_preparation();
        self.daily.pending = None;
        self.daily.accepted = None;
        self.preview_progress = None;
        self.preview_refinement.cancel();
        self.preview_workers.clear();
        self.preview = None;
        self.preview_revision = None;
        self.preview_open = false;
        self.preview_playing = false;
        self.clear_daily_machine_reviews();
    }
    fn completed_daily_position_matches(&self, context: &Context) -> bool {
        // Only a completed current-position program may explain changed head position.
        // Retain document/options/profile/epoch/basis checks independently of position.
        let Some(start) = &context.start else {
            return false;
        };
        let Some(bound) = self
            .preview
            .as_ref()
            .and_then(|preview| preview.bound.as_ref()?.as_ref().ok())
        else {
            return false;
        };
        if self.completed_machine_program_id() != Some(bound.source_plan_id.as_str()) {
            return false;
        }
        if context.options != self.daily.options
            || context.request.scope != self.daily_scope()
            || !self.fixed_anchor_current(context)
        {
            return false;
        }
        if self.capture_basis_current(start).is_err() || !self.parking_unchanged(context) {
            return false;
        }
        self.daily_profile_identity().is_ok_and(|profile| {
            context.key.matches(
                &self.doc,
                self.revision,
                &context.request,
                profile,
                Some(start.admission.fingerprint()),
            )
        })
    }
    pub(super) fn refresh_daily_preview(&mut self) {
        if self.machine_busy() {
            return;
        }
        self.sync_parking_option();
        if self
            .daily
            .accepted
            .as_ref()
            .is_some_and(|context| !self.daily_context_current(context))
        {
            let completed = self
                .daily
                .accepted
                .as_ref()
                .is_some_and(|context| self.completed_daily_position_matches(context));
            self.invalidate_daily_preview();
            if completed {
                self.daily.error = None;
                self.notice = self.notice_text("daily.completed_position");
            } else {
                self.daily.error = Some(
                    "Processing inputs or captured position changed; prepare Preview again".into(),
                );
            }
        }
    }
    pub(super) fn daily_processing_controls(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        use localization::text as tr;
        let before = self.daily.options.clone();
        let options = ui.add_enabled_ui(!self.machine_busy(), |ui| {
            let compact = ctx
                .data_mut(|d| d.get_temp::<bool>(egui::Id::new("processing-compact-473")))
                .unwrap_or_default();
            ui.spacing_mut().item_spacing.y = if compact { 3. } else { 6. };
            let width = ui.available_width();
            let placement_width = (width - 90. - 12.).max(100.);
            let heading = |key| {
                egui::RichText::new(tr(ctx, key))
                    .size(if compact { 11. } else { 12. })
                    .strong()
            };
            let position = ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 12.;
                ui.allocate_ui_with_layout(
                    Vec2::new(placement_width, 0.),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(placement_width);
                        ui.label(heading("daily.start_from"));
                        let start = self.placement_control(ui, ctx, placement_width);
                        #[cfg(test)]
                        ctx.data_mut(|data| {
                            data.insert_temp(egui::Id::new("processing-placement-467"), start.rect)
                        });
                        #[cfg(not(test))]
                        let _ = start;
                        ui.checkbox(
                            &mut self.daily.options.selected_only,
                            tr(ctx, "daily.selected_only"),
                        );
                        let mut park = self.parking_after_job().is_some();
                        let toggled = ui
                            .add_enabled_ui(self.parking().is_some(), |ui| {
                                ui.checkbox(&mut park, tr(ctx, "daily.return_finish"))
                                    .on_disabled_hover_text(tr(ctx, "processing.finish_hint"))
                                    .changed()
                            })
                            .inner;
                        if toggled {
                            self.set_parking_after_job(park);
                        }
                    },
                );
                ui.allocate_ui_with_layout(
                    Vec2::new(90., 0.),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(90.);
                        ui.label(heading("daily.job_origin"));
                        ui.add_enabled_ui(self.daily.options.start != StartFrom::WorkZero, |ui| {
                            let mut selected = FrameAnchor::ALL
                                .iter()
                                .position(|anchor| *anchor == self.daily.options.anchor)
                                .unwrap_or(6);
                            let origin = super::ui::job_anchor_selector(ui, &mut selected, true);
                            self.daily.options.anchor = FrameAnchor::ALL[selected];
                            #[cfg(test)]
                            ctx.data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new("processing-origin-467"),
                                    origin.rect,
                                )
                            });
                            #[cfg(not(test))]
                            let _ = origin;
                        });
                    },
                );
            });
            let line = ui.visuals().widgets.noninteractive.bg_stroke;
            let block = position.response.rect;
            ui.painter()
                .vline(block.left() + placement_width + 6., block.y_range(), line);
            ui.horizontal(|ui| {
                let head = ui.checkbox(&mut self.daily.show_head, tr(ctx, "daily.show_head"));
                if self.daily_observed_position().is_none() {
                    head.on_hover_text(tr(ctx, "daily.wait_position"));
                }
            });
        });
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("processing-options-467"),
                options.response.rect,
            )
        });
        #[cfg(not(test))]
        let _ = options;
        if self.daily.options != before {
            self.daily.error = None;
            self.invalidate_daily_preview();
        }
    }
    pub(super) fn daily_error_detail(&self) -> Option<&str> {
        self.daily.error.as_deref().or_else(|| {
            self.preview
                .as_ref()
                .and_then(|preview| preview.bound.as_ref())
                .and_then(|bound| bound.as_ref().err())
                .map(String::as_str)
        })
    }
    pub(super) fn daily_head_position(&self) -> Option<[f64; 2]> {
        if !self.daily.show_head {
            return None;
        }
        self.daily_observed_position()
    }
}
