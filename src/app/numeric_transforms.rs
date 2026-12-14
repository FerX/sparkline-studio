//! Aggregate selection read models and toolbar edits in one explicit owner frame.
use super::localization::text;
use super::selection_transform::TransformSelection;
use super::ui::{
    ASPECT_LOCK_ID, TOOLBAR_ROW_HEIGHT, TRANSFORM_LABEL_WIDTH, TRANSFORM_MM_WIDTH,
    TRANSFORM_PERCENT_WIDTH,
};
use super::*;
use crate::commands::{self, ArtworkCommand};
use crate::document::ArtworkLocation;
use crate::placement::AffinePlacement;

pub(super) struct NumericDraft {
    widget: egui::Id,
    field: NumericField,
    ids: Vec<u64>,
    location: ArtworkLocation,
    project_epoch: u64,
    revision: u64,
    reference: usize,
    command: ArtworkCommand,
    pub(super) projection: AffinePlacement,
    percent: [f64; 2],
}

impl NumericDraft {
    pub(super) fn includes(&self, id: u64) -> bool {
        self.ids.binary_search(&id).is_ok()
    }
}

#[derive(Clone, Copy, Hash)]
enum NumericField {
    Position(usize),
    Dimension(usize),
    Percentage(usize),
}

impl NumericField {
    fn axis(self) -> usize {
        match self {
            Self::Position(axis) | Self::Dimension(axis) | Self::Percentage(axis) => axis,
        }
    }
}

pub(super) fn reference_point(bounds: kurbo::Rect, index: usize) -> [f64; 2] {
    let index = index.min(8);
    [
        bounds.x0 + bounds.width() * (index % 3) as f64 * 0.5,
        bounds.y0 + bounds.height() * (index / 3) as f64 * 0.5,
    ]
}

impl Studio {
    pub(super) fn choose_transform_reference(&mut self, index: usize) {
        if index > 8 || self.selection_reference == index {
            return;
        }
        self.finish_edit();
        self.selection_reference = index;
        self.rotation_pivot.reset();
        self.rotation_handles.drag = None;
        self.scale_handles.drag = None;
    }
    pub(super) fn numeric_draft(&self) -> Option<&NumericDraft> {
        self.numeric_edit
            .as_ref()
            .filter(|draft| self.numeric_draft_current(draft))
    }
    pub(super) fn numeric_draft_current(&self, draft: &NumericDraft) -> bool {
        let selected_count = self.selection.len()
            + usize::from(
                self.selected
                    .is_some_and(|id| !self.selection.contains(&id)),
            );
        draft.project_epoch == self.project_epoch
            && draft.revision == self.revision
            && draft.location == self.editing_location()
            && draft.reference == self.selection_reference
            && draft.ids.len() == selected_count
            && draft.ids.iter().all(|id| self.is_selected(*id))
            && self.numeric_dispatch_allowed()
    }
    pub(super) fn retain_numeric_edit_after_link_refresh(
        &mut self,
        previous: &Document,
        previous_revision: u64,
    ) {
        let Some(draft) = self.numeric_edit.as_mut() else {
            return;
        };
        if draft.revision == previous_revision
            && previous
                .objects_at(draft.location)
                .filter(|object| draft.includes(object.id))
                .eq(self
                    .doc
                    .objects_at(draft.location)
                    .filter(|object| draft.includes(object.id)))
        {
            draft.revision = self.revision;
        }
    }
    fn numeric_display_bounds(&self, confirmed: kurbo::Rect) -> kurbo::Rect {
        self.numeric_draft().map_or_else(
            || self.artwork_drag_display_bounds(confirmed),
            |draft| draft.projection.map_bounds(confirmed),
        )
    }
    pub(super) fn finish_numeric_edit(&mut self) {
        let Some(draft) = self.numeric_edit.take() else {
            return;
        };
        if !self.numeric_draft_current(&draft) || draft.projection.is_identity() {
            return;
        }
        match commands::propose(&self.doc, &draft.ids, draft.command) {
            Ok(proposal) => {
                let before = std::mem::replace(&mut self.doc, proposal.document);
                self.commit_change(before);
            }
            Err(error) => self.fail_notice("transform.command_failed", error),
        }
    }
    fn finish_numeric_field(&mut self, widget: egui::Id) {
        if self
            .numeric_edit
            .as_ref()
            .is_some_and(|draft| draft.widget == widget)
        {
            self.finish_numeric_edit();
        }
    }
    pub(super) fn cancel_numeric_edit(&mut self, ctx: &egui::Context) -> bool {
        let Some(draft) = self.numeric_edit.take() else {
            return false;
        };
        super::numeric_stepper::cancel_value_edit(ctx, draft.widget);
        true
    }
    fn numeric_change(
        &self,
        selection: &TransformSelection,
        field: NumericField,
        value: f64,
        locked: bool,
    ) -> Result<(ArtworkCommand, AffinePlacement, [f64; 2]), String> {
        let axis = field.axis();
        let pivot = reference_point(selection.bounds, self.selection_reference);
        if matches!(field, NumericField::Position(_)) {
            let mut delta = [0., 0.];
            delta[axis] = value - pivot[axis];
            return Ok((
                ArtworkCommand::Translate { delta },
                AffinePlacement::identity().translate_world(delta)?,
                [100., 100.],
            ));
        }
        let size = [selection.bounds.width(), selection.bounds.height()];
        let mut factors = [1., 1.];
        let mut percent = [100., 100.];
        if matches!(field, NumericField::Percentage(_)) {
            percent[axis] = value;
            factors[axis] = value / 100.;
            if locked {
                percent[1 - axis] = value;
                if size[1 - axis] > 0. {
                    factors[1 - axis] = factors[axis];
                }
            }
        } else {
            factors[axis] = value / size[axis];
            if locked {
                factors[1 - axis] = factors[axis];
            }
        }
        Ok((
            ArtworkCommand::ScaleAbout { factors, pivot },
            commands::scale_about_transform(factors, pivot)?,
            percent,
        ))
    }
    fn stage_numeric_field(
        &mut self,
        field: NumericField,
        value: f64,
        locked: bool,
        widget: egui::Id,
    ) -> bool {
        if !self.numeric_dispatch_allowed() || field.axis() > 1 || !value.is_finite() {
            return false;
        }
        if self
            .numeric_edit
            .as_ref()
            .is_some_and(|draft| draft.widget == widget && !self.numeric_draft_current(draft))
        {
            return false;
        }
        let Some(selection) = self.numeric_selection() else {
            return false;
        };
        let size = [selection.bounds.width(), selection.bounds.height()];
        if !matches!(field, NumericField::Position(_))
            && (value <= 0. || selection.linked_output || size[field.axis()] <= 0.)
        {
            return false;
        }
        let (command, projection, percent) =
            match self.numeric_change(&selection, field, value, locked) {
                Ok(change) => change,
                Err(error) => {
                    self.fail_notice("transform.command_failed", error);
                    return false;
                }
            };
        let validation = selection
            .objects(&self.doc)
            .try_for_each(|object| object.placement.then(projection).map(|_| ()));
        if let Err(error) = validation {
            self.fail_notice("transform.command_failed", error);
            return false;
        }
        let new_field = self.numeric_edit.as_ref().is_some_and(|draft| {
            if draft.widget == widget {
                return false;
            }
            // The linked field already displays a percentage of this draft's base.
            !(locked
                && matches!(field, NumericField::Percentage(_))
                && matches!(draft.field, NumericField::Percentage(_))
                && draft.percent[0] == draft.percent[1]
                && self.numeric_draft_current(draft))
        });
        if self.quick_recipe_edit.is_some() || new_field {
            // A newly acquired field uses the preceding field's confirmed result.
            self.finish_edit();
            return self.stage_numeric_field(field, value, locked, widget);
        }
        let unchanged = self.numeric_edit.as_ref().map_or_else(
            || projection.is_identity(),
            |draft| draft.projection == projection && draft.percent == percent,
        );
        if unchanged {
            return false;
        }
        if self.numeric_edit.is_none() {
            self.end_live_shape();
            self.cancel_preview_preparation();
        }
        self.numeric_edit = Some(NumericDraft {
            widget,
            field,
            ids: selection.ids.to_vec(),
            location: selection.location,
            project_epoch: self.project_epoch,
            revision: self.revision,
            reference: self.selection_reference,
            command,
            projection,
            percent,
        });
        true
    }

    #[cfg(test)]
    pub(super) fn stage_test_translation(&mut self, delta_x: f64) -> bool {
        let selection = self
            .numeric_selection()
            .expect("select an object before staging a test edit");
        let x = reference_point(selection.bounds, self.selection_reference)[0];
        self.stage_numeric_field(
            NumericField::Position(0),
            x + delta_x,
            false,
            egui::Id::new("test-numeric-translation"),
        )
    }
    pub(super) fn numeric_transform_row(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        axis: usize,
    ) {
        let selection = self.numeric_selection();
        let available = self.numeric_dispatch_allowed() && ctx.input(|input| input.focused);
        let position_label = if axis == 0 { "X" } else { "Y" };
        let size_label = if axis == 0 { "W" } else { "H" };
        let decimals = self.preferences.display.decimal_places as usize;
        let label = |ui: &mut egui::Ui, value: &str| {
            ui.add_sized(
                [TRANSFORM_LABEL_WIDTH, TOOLBAR_ROW_HEIGHT],
                egui::Label::new(egui::RichText::new(value).size(11.).strong()),
            );
        };
        let Some(selection) = selection else {
            ui.add_enabled_ui(false, |ui| {
                super::form_controls::numeric_surface(ui);
                label(ui, position_label);
                ui.add_sized(
                    [TRANSFORM_MM_WIDTH, TOOLBAR_ROW_HEIGHT],
                    egui::Button::new("-- mm"),
                );
                label(ui, size_label);
                ui.add_sized(
                    [TRANSFORM_MM_WIDTH, TOOLBAR_ROW_HEIGHT],
                    egui::Button::new("-- mm"),
                );
                let base = ui
                    .style()
                    .number_formatter
                    .format(100., decimals..=decimals);
                let mut value = egui::RichText::new(format!("{base} %"));
                if decimals >= 3 {
                    // Leave room for six decimal places without moving the lock and anchors.
                    ui.spacing_mut().button_padding.x = 3.;
                    value = value.size(11.);
                }
                ui.add_sized(
                    [TRANSFORM_PERCENT_WIDTH, TOOLBAR_ROW_HEIGHT],
                    egui::Button::new(value),
                );
            });
            return;
        };
        let offset = self.position_display_offset(selection.location);
        let displayed = self.page_device_point(
            selection.location,
            reference_point(
                self.numeric_display_bounds(selection.bounds),
                self.selection_reference,
            ),
            false,
        );
        let mut position = displayed[axis] + offset[axis];
        label(ui, position_label);
        let response = ui
            .add_enabled_ui(available, |ui| {
                super::form_controls::numeric_surface(ui);
                ui.add_sized(
                    [TRANSFORM_MM_WIDTH, TOOLBAR_ROW_HEIGHT],
                    crate::app::numeric_stepper::DragValue::new(&mut position)
                        .speed(0.25)
                        .range((-100_000. + offset[axis])..=(100_000. + offset[axis]))
                        .clamp_existing_to_range(false)
                        .fixed_decimals(decimals)
                        .suffix(" mm"),
                )
            })
            .inner;
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new(("position-field-test", axis)), response.rect)
        });
        response
            .clone()
            .on_hover_text(text(ctx, "transform.position_hint"));
        if response.changed() {
            let mut target = displayed;
            target[axis] = position - offset[axis];
            let local = self.page_device_point(selection.location, target, true);
            self.stage_numeric_field(
                NumericField::Position(axis),
                local[axis],
                false,
                response.id,
            );
        }
        if response.drag_stopped() || response.lost_focus() {
            self.finish_numeric_field(response.id);
        }

        let selection = self.numeric_selection().unwrap_or(selection);
        let display_bounds = self.numeric_display_bounds(selection.bounds);
        let current_size = [display_bounds.width(), display_bounds.height()];
        let enabled = available && !selection.linked_output && current_size[axis] > 0.;
        let mut dimension = current_size[axis];
        label(ui, size_label);
        let response = ui
            .add_enabled_ui(enabled, |ui| {
                super::form_controls::numeric_surface(ui);
                ui.add_sized(
                    [TRANSFORM_MM_WIDTH, TOOLBAR_ROW_HEIGHT],
                    crate::app::numeric_stepper::DragValue::new(&mut dimension)
                        .speed(0.25)
                        .range(0.1..=10_000.)
                        .clamp_existing_to_range(false)
                        .fixed_decimals(decimals)
                        .suffix(" mm"),
                )
            })
            .inner;
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new(("dimension-field-test", axis)), response.rect)
        });
        response
            .clone()
            .on_disabled_hover_text(text(
                ctx,
                if selection.linked_output {
                    "linked_source_resize"
                } else {
                    "transform.zero_axis"
                },
            ))
            .on_hover_text(text(ctx, "transform.dimension_hint"));
        let locked = ctx
            .data_mut(|data| data.get_temp::<bool>(egui::Id::new(ASPECT_LOCK_ID)))
            .unwrap_or(true);
        if response.changed() {
            self.stage_numeric_field(
                NumericField::Dimension(axis),
                dimension,
                locked,
                response.id,
            );
        }
        if response.drag_stopped() || response.lost_focus() {
            self.finish_numeric_field(response.id);
        }

        let mut percent = self
            .numeric_draft()
            .map_or(100., |draft| draft.percent[axis]);
        let response = ui
            .add_enabled_ui(enabled, |ui| {
                super::form_controls::numeric_surface(ui);
                ui.add_sized(
                    [TRANSFORM_PERCENT_WIDTH, TOOLBAR_ROW_HEIGHT],
                    crate::app::numeric_stepper::DragValue::new(&mut percent)
                        .range(0.1..=10_000.)
                        .clamp_existing_to_range(false)
                        .fixed_decimals(decimals)
                        .suffix(" %"),
                )
            })
            .inner;
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new(("percent-field-test", axis)), response.rect)
        });
        response
            .clone()
            .on_disabled_hover_text(text(ctx, "linked_source_independent"))
            .on_hover_text(text(ctx, "transform.percent_hint"));
        if response.changed() {
            self.stage_numeric_field(NumericField::Percentage(axis), percent, locked, response.id);
        }
        if response.drag_stopped() || response.lost_focus() {
            self.finish_numeric_field(response.id);
        }
    }
}

#[cfg(test)]
mod tests;
