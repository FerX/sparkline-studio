mod division;
use super::*;
use crate::document::{JobId, MoveCoordinates, PageId};
use crate::job_layers::LayerTransferPolicy;

#[derive(Clone, Debug)]
enum WorkspaceAction {
    JobPageDefaults(JobId),
    CopyJob(JobId),
    DeleteJob(JobId),
    EditPage(PageId),
    CopyPage(PageId),
    DividePage(PageId),
    DeletePage(PageId),
    ArrangeWorkspace,
    MoveSelection { ids: Vec<u64>, unplaced: bool },
    DetachSelection(Vec<u64>),
}

pub(super) struct WorkspaceDialog {
    action: WorkspaceAction,
    division: Option<division::State>,
    name: String,
    target_job: JobId,
    target_page: PageId,
    coordinates: MoveCoordinates,
    page_size: [f64; 2],
    use_job_page_defaults: bool,
    /// Draft of the Job notes, edited only by the Job settings window.
    notes: String,
    /// Diagnostic bridge: act as if Apply were pressed on the next frame.
    auto_apply: bool,
    revision: Option<u64>,
    error: Option<String>,
    error_is_detail: bool,
}

impl WorkspaceDialog {
    fn named(action: WorkspaceAction, name: String, doc: &Document) -> Self {
        Self {
            action,
            name,
            target_job: doc.active_job,
            target_page: doc.active_page,
            coordinates: MoveCoordinates::PreservePageLocal,
            page_size: doc.page_size(),
            use_job_page_defaults: false,
            notes: String::new(),
            auto_apply: false,
            revision: None,
            error: None,
            division: None,
            error_is_detail: false,
        }
    }

    fn move_selection(ids: Vec<u64>, doc: &Document) -> Self {
        // The source is captured with this revision-bound dialog. Repainting
        // or choosing a destination never changes where the selection came from.
        let unplaced = ids_are_unplaced(doc, &ids);
        let target_page = if unplaced {
            doc.active_page
        } else {
            doc.pages
                .iter()
                .find(|page| page.id != doc.active_page)
                .map_or(doc.active_page, |page| page.id)
        };
        Self {
            action: WorkspaceAction::MoveSelection { ids, unplaced },
            division: None,
            name: String::new(),
            target_job: doc.active_job,
            target_page,
            coordinates: if unplaced {
                MoveCoordinates::PreserveWorkspace
            } else {
                MoveCoordinates::PreservePageLocal
            },
            page_size: doc.page_size(),
            use_job_page_defaults: false,
            notes: String::new(),
            auto_apply: false,
            revision: None,
            error: None,
            error_is_detail: false,
        }
    }
}

impl Studio {
    pub(super) fn create_job_from_defaults(&mut self) {
        self.return_to_page_editing();
        self.finish_edit();
        self.cancel_drag();
        let before = self.doc.clone();
        let name = format!("Job {}", self.doc.next_job_id + 1);
        let page_size = self.preferences.creation.new_job_page_size_mm;
        let origin = crate::workspace_canvas::suggest_job_origin(&self.doc, page_size);
        match self.doc.add_job(&name) {
            Ok(_) => {
                if let Some(page) = self
                    .doc
                    .pages
                    .iter_mut()
                    .find(|page| page.id == self.doc.active_page)
                {
                    page.origin = origin;
                    page.size = page_size;
                }
                self.commit_change(before);
                self.select_single(None);
                self.fit = true;
            }
            Err(e) => self.fail_notice("workspace.notice.failed", e),
        }
    }

    fn reorder_workspace_item(&mut self, page: Option<PageId>, direction: i8) {
        self.finish_edit();
        self.cancel_drag();
        let before = self.doc.clone();
        let result = match page {
            Some(id) => self.doc.reorder_page(id, direction),
            None => self.doc.reorder_job(self.doc.active_job, direction),
        };
        self.finish_document_action(before, result);
    }

    pub(super) fn create_page_from_defaults(&mut self) {
        self.return_to_page_editing();
        self.finish_edit();
        self.cancel_drag();
        let before = self.doc.clone();
        let name = format!(
            "Page {}",
            self.doc
                .pages
                .iter()
                .filter(|p| p.job_id == self.doc.active_job)
                .count()
                + 1
        );
        let origin = crate::workspace_canvas::suggest_page_origin(&self.doc, self.doc.active_job);
        let Some((_, size)) = self.doc.job_page_format(self.doc.active_job) else {
            self.fail_notice("workspace.notice.failed", "Job has no reference Page");
            return;
        };
        match self.doc.add_page(self.doc.active_job, &name, size, origin) {
            Ok(id) => {
                self.doc.set_active_page(id).expect("new Page exists");
                self.commit_change(before);
                self.select_single(None);
                self.fit = true;
            }
            Err(error) => self.fail_notice("workspace.notice.failed", error),
        }
    }

    pub(super) fn dispatch_workspace_menu(
        &mut self,
        action: crate::native_menu::Action,
        target: Option<u64>,
    ) -> bool {
        use crate::native_menu::Action as A;
        let job = self.doc.jobs.iter().find(|j| Some(j.id) == target).cloned();
        let page = self
            .doc
            .pages
            .iter()
            .find(|p| Some(p.id) == target)
            .cloned();
        let named = match action {
            A::JobPageDefaults => job.map(|j| (WorkspaceAction::JobPageDefaults(j.id), j.name)),
            A::CopyJob => job.map(|j| (WorkspaceAction::CopyJob(j.id), format!("{} copy", j.name))),
            A::DeleteJob => job.map(|j| (WorkspaceAction::DeleteJob(j.id), j.name)),
            A::DividePage => page
                .filter(|p| p.id == self.doc.active_page && self.editing_pool.is_none())
                .map(|p| (WorkspaceAction::DividePage(p.id), p.name)),
            A::CopyPage => {
                page.map(|p| (WorkspaceAction::CopyPage(p.id), format!("{} copy", p.name)))
            }
            A::DeletePage => page.map(|p| (WorkspaceAction::DeletePage(p.id), p.name)),
            A::ArrangeWorkspace => Some((WorkspaceAction::ArrangeWorkspace, String::new())),
            A::DetachSelectionPage => Some((
                WorkspaceAction::DetachSelection(self.selected_ids()),
                String::new(),
            )),
            _ => None,
        };
        if let Some((kind, name)) = named {
            let mut dialog = WorkspaceDialog::named(kind, name, &self.doc);
            if let WorkspaceAction::JobPageDefaults(id) = dialog.action {
                if let Some(job) = self.doc.jobs.iter().find(|job| job.id == id) {
                    dialog.notes = job.notes.clone();
                }
                if let Some((_, size)) = self.doc.job_page_format(id) {
                    dialog.page_size = size;
                    dialog.use_job_page_defaults = self
                        .doc
                        .jobs
                        .iter()
                        .any(|job| job.id == id && job.default_page_size_mm.is_some());
                }
            }
            if let WorkspaceAction::DividePage(id) = dialog.action {
                dialog.division = Some(division::State::new(self, id));
            }
            dialog.revision = Some(self.revision);
            self.workspace_dialog = Some(dialog);
            return true;
        }
        match action {
            A::SelectPage => {
                let Some(id) = target else { return false };
                self.switch_page(id);
            }
            A::SelectUnplaced => {
                let Some(id) = target else { return false };
                if let Err(error) = self.activate_unplaced(id) {
                    self.fail_notice("workspace.notice.failed", error);
                }
            }
            A::NewJob => self.create_job_from_defaults(),
            A::ImportJobs => self.choose_job_import(),
            A::ExportJob => {
                let Some(id) = target.filter(|id| self.doc.jobs.iter().any(|j| j.id == *id)) else {
                    return false;
                };
                self.choose_job_export(id);
            }
            A::AddPage => self.create_page_from_defaults(),
            A::JobUp | A::JobDown => {
                if target != Some(self.doc.active_job) {
                    return false;
                }
                self.reorder_workspace_item(None, if action == A::JobUp { -1 } else { 1 });
            }
            A::PageLeft | A::PageRight => {
                if target != Some(self.doc.active_page) {
                    return false;
                }
                self.reorder_workspace_item(target, if action == A::PageLeft { -1 } else { 1 });
            }
            A::PageSettings => {
                let Some(id) = target else { return false };
                self.open_page_settings_from_canvas(id);
            }
            A::MoveSelectionPage => {
                self.workspace_dialog = Some(WorkspaceDialog::move_selection(
                    self.selected_ids(),
                    &self.doc,
                ))
            }
            A::PageSize400 | A::PageSize300 | A::PageSizeA4Landscape | A::PageSizeA4Portrait => {
                self.finish_edit();
                let before = self.doc.clone();
                let size = match action {
                    A::PageSize400 => [400., 400.],
                    A::PageSize300 => [300., 220.],
                    A::PageSizeA4Landscape => [297., 210.],
                    _ => [210., 297.],
                };
                let result = self.doc.set_page_size(size);
                self.finish_document_action(before, result);
                self.fit = true;
            }
            A::FitUnplaced => self.fit = true,
            _ => return false,
        }
        if let Some(dialog) = self.workspace_dialog.as_mut() {
            dialog.revision = Some(self.revision);
        }
        true
    }

    fn switch_page(&mut self, id: PageId) {
        let leaving = self.doc.active_page != id || self.editing_pool.is_some();
        if let Err(error) = self.activate_page_from_canvas(id) {
            self.fail_notice("workspace.notice.failed", error);
        } else if leaving {
            self.recall_page_view();
        }
    }

    pub(super) fn activate_page_from_canvas(&mut self, id: PageId) -> Result<(), String> {
        if id == self.doc.active_page && self.editing_pool.is_none() {
            return Ok(());
        }
        if !self.doc.pages.iter().any(|page| page.id == id) {
            return Err(super::localization::text_for(
                super::localization::locale_for_preference(self.preferences.display.language),
                "workspace.page_missing_recovery",
            ));
        }
        if let Some(frame) =
            crate::workspace_canvas::WorkspaceLayout::from_document(&self.doc).active()
        {
            self.remember_page_view(frame);
        }
        self.settle_editing_context();
        self.editing_pool = None;
        self.doc.set_active_page(id)?;
        let _ = self.saved.set_active_page(id);
        self.select_single(None);
        self.modifier = None;
        self.editing_context_changed();
        self.fit = false;
        self.notice = super::localization::text_for(
            super::localization::locale_for_preference(self.preferences.display.language),
            "workspace.page_selected",
        );
        Ok(())
    }

    pub(super) fn open_page_settings_from_canvas(&mut self, id: PageId) {
        if let Err(error) = self.activate_page_from_canvas(id) {
            self.fail_notice("workspace.notice.failed", error);
            return;
        }
        let Some(page) = self.doc.pages.iter().find(|page| page.id == id) else {
            self.notice = super::localization::text_for(
                super::localization::locale_for_preference(self.preferences.display.language),
                "workspace.page_missing_recovery",
            );
            return;
        };
        self.workspace_dialog = Some(WorkspaceDialog {
            action: WorkspaceAction::EditPage(id),
            division: None,
            name: page.name.clone(),
            target_job: page.job_id,
            target_page: id,
            coordinates: MoveCoordinates::PreservePageLocal,
            page_size: page.size,
            use_job_page_defaults: false,
            notes: String::new(),
            auto_apply: false,
            revision: None,
            error: None,
            error_is_detail: false,
        });
    }

    /// Diagnostic: write the Job notes draft of the open Job settings window
    /// and, with `apply`, press Apply on the next frame.
    pub(super) fn show_job_settings_notes(&mut self, notes: Option<&str>, apply: bool) -> bool {
        let Some(dialog) = &mut self.workspace_dialog else {
            return false;
        };
        if !matches!(dialog.action, WorkspaceAction::JobPageDefaults(_)) {
            return false;
        }
        if let Some(notes) = notes {
            dialog.notes = notes.into();
        }
        dialog.auto_apply = apply;
        true
    }

    /// Diagnostic view of a refused name: the draft and its message only.
    pub(super) fn show_page_settings_invalid_name(&mut self, ctx: &egui::Context) -> bool {
        let Some(dialog) = &mut self.workspace_dialog else {
            return false;
        };
        dialog.name.clear();
        dialog.error = workspace_name_error(ctx, &dialog.action, &dialog.name);
        dialog.error_is_detail = false;
        dialog.error.is_some()
    }

    pub(super) fn workspace_modal(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.workspace_dialog else {
            return;
        };
        if dialog.division.is_some() {
            self.division_modal(ctx);
            return;
        }
        let workspace = self.machine_ui.page_workspace();
        let revision = *dialog.revision.get_or_insert(self.revision);
        if revision != self.revision {
            dialog.error = Some(super::localization::text(ctx, "workspace.stale"));
            dialog.error_is_detail = false;
        }
        let mut apply = std::mem::take(&mut dialog.auto_apply);
        let mut resize_existing = false;
        let mut cancel = false;
        let title = super::localization::text(ctx, workspace_title_key(&dialog.action));
        let destructive = matches!(
            dialog.action,
            WorkspaceAction::DeleteJob(_) | WorkspaceAction::DeletePage(_)
        );
        let response = super::form_controls::named_dialog(
            ctx,
            egui::Id::new("sparkline-workspace-modal"),
            &title,
            |ui| {
                // A form is as wide as its fields; only a review with running
                // text needs the wider measure.
                // Settings use two columns when the window has room for them.
                let room = (ctx.screen_rect().width() - 32.).max(260.);
                let column = match dialog.action {
                    WorkspaceAction::JobPageDefaults(_) => JOB_SETTINGS_COLUMN,
                    _ => PAGE_SETTINGS_COLUMN,
                };
                let two_columns = matches!(
                    dialog.action,
                    WorkspaceAction::JobPageDefaults(_) | WorkspaceAction::EditPage(_)
                ) && room >= 2. * column + COLUMN_GAP;
                let preferred = if two_columns {
                    2. * column + COLUMN_GAP
                } else if matches!(
                    dialog.action,
                    WorkspaceAction::JobPageDefaults(_)
                        | WorkspaceAction::CopyJob(_)
                        | WorkspaceAction::EditPage(_)
                        | WorkspaceAction::CopyPage(_)
                ) {
                    FORM_DIALOG_WIDTH
                } else {
                    REVIEW_DIALOG_WIDTH
                };
                ui.set_width(preferred.min(room));
                ui.heading(&title);
                ui.add_space(4.0);
                match &dialog.action {
                    WorkspaceAction::DividePage(_) => return,
                    WorkspaceAction::JobPageDefaults(id) => {
                        let id = *id;
                        // Left: what the Job is. Right: what to remember about it.
                        let mut identity = |ui: &mut egui::Ui| {
                            name_input(ui, &mut dialog.name);
                            ui.add_space(6.0);
                            super::form_controls::section(ui, "workspace.page_format");
                            let toggle = ui.checkbox(
                                &mut dialog.use_job_page_defaults,
                                super::localization::text(ctx, "workspace.use_job_page_defaults"),
                            );
                            if toggle.changed() && !dialog.use_job_page_defaults {
                                if let Some((reference, _)) = self.doc.job_page_format(id) {
                                    dialog.page_size = reference.size;
                                }
                            }
                            if page_size_fields(ui, ctx, &mut dialog.page_size) {
                                dialog.use_job_page_defaults = true;
                            }
                            resize_existing = ui
                                .button(super::localization::text(ctx, "workspace.apply_all_pages"))
                                .clicked();
                            ui.small(super::localization::text(
                                ctx,
                                "workspace.job_page_defaults_help",
                            ));
                        };
                        let notes = |ui: &mut egui::Ui, notes: &mut String, height: Option<f32>| {
                            let caption =
                                ui.label(super::localization::text(ctx, "workspace.job_notes"));
                            let field = egui::TextEdit::multiline(notes)
                                .desired_rows(5)
                                .desired_width(f32::INFINITY)
                                .char_limit(crate::document::MAX_JOB_NOTES_CHARS)
                                .hint_text(super::localization::text(
                                    ctx,
                                    "workspace.job_notes_hint",
                                ));
                            ui.scope(|ui| {
                                super::form_controls::outline_editable_controls(ui);
                                match height {
                                    // The field ends where the left column ends.
                                    Some(height) => ui.add_sized(
                                        [
                                            ui.available_width(),
                                            (height - caption.rect.height() - 4.).max(80.),
                                        ],
                                        field,
                                    ),
                                    None => ui.add(field),
                                }
                            })
                            .inner
                            .labelled_by(caption.id);
                        };
                        if two_columns {
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = COLUMN_GAP;
                                let left = ui
                                    .allocate_ui_with_layout(
                                        Vec2::new(column, 0.),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            ui.set_width(column);
                                            identity(ui);
                                        },
                                    )
                                    .response
                                    .rect
                                    .height();
                                ui.allocate_ui_with_layout(
                                    Vec2::new(column, left),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        ui.set_width(column);
                                        notes(ui, &mut dialog.notes, Some(left));
                                    },
                                );
                            });
                        } else {
                            identity(ui);
                            ui.add_space(6.0);
                            notes(ui, &mut dialog.notes, None);
                        }
                        ui.add_space(4.0);
                        ui.small(super::localization::text(ctx, "workspace.job_notes_help"));
                    }
                    WorkspaceAction::CopyJob(_) => {
                        name_input(ui, &mut dialog.name);
                    }
                    WorkspaceAction::EditPage(_) => {
                        if two_columns {
                            // Name on the left, measures on the right, on one row.
                            ui.horizontal_top(|ui| {
                                ui.spacing_mut().item_spacing.x = COLUMN_GAP;
                                for side in 0..2 {
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(column, 0.),
                                        egui::Layout::top_down(egui::Align::Min),
                                        |ui| {
                                            ui.set_width(column);
                                            if side == 0 {
                                                name_input(ui, &mut dialog.name);
                                            } else {
                                                page_size_fields(ui, ctx, &mut dialog.page_size);
                                            }
                                        },
                                    );
                                }
                            });
                        } else {
                            name_input(ui, &mut dialog.name);
                            // More air between groups than between a caption and its field.
                            ui.add_space(4.0);
                            page_size_fields(ui, ctx, &mut dialog.page_size);
                        }
                        ui.add_space(4.0);
                        if let Some([width, height]) = workspace {
                            let label = super::localization::text_with(
                                ctx,
                                "workspace.use_machine_size",
                                &[("width", width.to_string()), ("height", height.to_string())],
                            );
                            if ui.button(label).clicked() {
                                dialog.page_size = [width, height];
                            }
                        }
                        ui.small(super::localization::text(ctx, "workspace.resize_help"));
                    }
                    WorkspaceAction::CopyPage(_) => {
                        name_input(ui, &mut dialog.name);
                        let job =
                            ui.label(super::localization::text(ctx, "workspace.destination_job"));
                        job_selector(ui, &self.doc, &mut dialog.target_job, job.id);
                        if dialog.target_job != self.doc.active_job {
                            ui.small(super::localization::text(
                                ctx,
                                "workspace.recipe_transfer_help",
                            ));
                        }
                    }
                    WorkspaceAction::DeleteJob(_) => {
                        ui.label(super::localization::text_with(
                            ctx,
                            "workspace.delete_job_review",
                            &[("name", dialog.name.clone())],
                        ));
                        ui.small(super::localization::text(ctx, "workspace.undo_help"));
                    }
                    WorkspaceAction::DeletePage(_) => {
                        ui.label(super::localization::text_with(
                            ctx,
                            "workspace.delete_page_review",
                            &[("name", dialog.name.clone())],
                        ));
                        ui.small(super::localization::text(ctx, "workspace.undo_help"));
                    }
                    WorkspaceAction::DetachSelection(ids) => {
                        ui.label(super::localization::counted(
                            ctx,
                            "unplaced.detach_review",
                            ids.len(),
                        ));
                        ui.small(super::localization::text(ctx, "unplaced.processing_hint"));
                    }
                    WorkspaceAction::MoveSelection { ids, unplaced } => {
                        let destination = ui.label(super::localization::counted(
                            ctx,
                            "workspace.move_review",
                            ids.len(),
                        ));
                        page_selector(ui, &self.doc, &mut dialog.target_page, destination.id);
                        let target_job = self
                            .doc
                            .pages
                            .iter()
                            .find(|page| page.id == dialog.target_page)
                            .map(|page| page.job_id);
                        if target_job.is_some_and(|job| job != self.doc.active_job) {
                            ui.small(super::localization::text(
                                ctx,
                                "workspace.recipe_transfer_help",
                            ));
                        }
                        ui.separator();
                        ui.label(super::localization::text(ctx, "workspace.coordinates"));
                        ui.add_enabled_ui(!*unplaced, |ui| {
                            ui.radio_value(
                                &mut dialog.coordinates,
                                MoveCoordinates::PreservePageLocal,
                                super::localization::text(ctx, "workspace.keep_page_coordinates"),
                            )
                        })
                        .inner
                        .on_hover_text(super::localization::text(
                            ctx,
                            "workspace.keep_page_coordinates_help",
                        ));
                        ui.radio_value(
                            &mut dialog.coordinates,
                            MoveCoordinates::PreserveWorkspace,
                            super::localization::text(ctx, "workspace.keep_workspace_position"),
                        )
                        .on_hover_text(super::localization::text(
                            ctx,
                            "workspace.keep_workspace_position_help",
                        ));
                        ui.small(super::localization::text(ctx, "workspace.rigid_group_help"));
                    }
                    WorkspaceAction::ArrangeWorkspace => {
                        ui.label(super::localization::text(ctx, "workspace.arrange_review"));
                        ui.small(super::localization::text(ctx, "workspace.arrange_help"));
                    }
                }
                if let Some(error) = &dialog.error {
                    ui.separator();
                    show_workspace_error(ui, error, dialog.error_is_detail);
                }
                let label = super::localization::text(
                    ctx,
                    if destructive {
                        "workspace.confirm_delete"
                    } else {
                        "workspace.apply"
                    },
                );
                // The shared footer sits directly under the body at its natural
                // height, so a short confirmation keeps no empty band.
                let actions = super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                    footer.actions_with_text(
                        ui,
                        true,
                        &super::localization::text(ctx, "workspace.cancel"),
                        &label,
                    )
                });
                apply |= actions.apply;
                cancel = actions.cancel;
                #[cfg(test)]
                ctx.data_mut(|data| {
                    data.insert_temp(egui::Id::new("workspace-modal-body-test"), ui.min_rect())
                });
            },
        );
        cancel |= response.should_close();
        if cancel {
            self.workspace_dialog = None;
            self.notice = super::localization::text(ctx, "workspace.unchanged");
            return;
        }
        if !apply && !resize_existing {
            return;
        }

        if revision != self.revision {
            return;
        }
        if let Some(dialog) = &mut self.workspace_dialog {
            if let Some(error) = workspace_name_error(ctx, &dialog.action, &dialog.name) {
                dialog.error = Some(error);
                dialog.error_is_detail = false;
                return;
            }
        }
        self.finish_edit();
        self.cancel_drag();
        if revision != self.revision {
            if let Some(dialog) = &mut self.workspace_dialog {
                dialog.error = Some(super::localization::text(ctx, "workspace.stale"));
                dialog.error_is_detail = false;
            }
            return;
        }
        let before = self.doc.clone();
        let action = self
            .workspace_dialog
            .as_ref()
            .expect("workspace dialog remains open")
            .action
            .clone();
        let name = self.workspace_dialog.as_ref().unwrap().name.clone();
        let target_job = self.workspace_dialog.as_ref().unwrap().target_job;
        let target_page = self.workspace_dialog.as_ref().unwrap().target_page;
        let coordinates = self.workspace_dialog.as_ref().unwrap().coordinates;
        let page_size = self.workspace_dialog.as_ref().unwrap().page_size;
        let notes = self.workspace_dialog.as_ref().unwrap().notes.clone();
        let moving_selection = matches!(action, WorkspaceAction::MoveSelection { .. });
        let detaching = matches!(action, WorkspaceAction::DetachSelection(_));
        let transferred_ids = match &action {
            WorkspaceAction::MoveSelection { ids, .. } | WorkspaceAction::DetachSelection(ids) => {
                ids.clone()
            }
            _ => Vec::new(),
        };
        let use_job_page_defaults = self
            .workspace_dialog
            .as_ref()
            .unwrap()
            .use_job_page_defaults;
        let editing_defaults = matches!(action, WorkspaceAction::JobPageDefaults(_));
        let missing_page = super::localization::text_for(
            super::localization::locale_for_preference(self.preferences.display.language),
            "workspace.page_missing_recovery",
        );
        let result = match action {
            WorkspaceAction::DividePage(_) => return,
            WorkspaceAction::JobPageDefaults(id) => self.doc.apply_job_settings(
                id,
                &name,
                page_size,
                use_job_page_defaults,
                resize_existing,
                &notes,
            ),
            WorkspaceAction::CopyJob(id) => {
                let row_size = self
                    .doc
                    .pages
                    .iter()
                    .filter(|page| page.job_id == id)
                    .fold([0.0_f64, 0.0_f64], |size, page| {
                        [size[0].max(page.size[0]), size[1].max(page.size[1])]
                    });
                let origin = crate::workspace_canvas::suggest_job_origin(&self.doc, row_size);
                self.doc.copy_job(id, &name).and_then(|new_job| {
                    crate::workspace_canvas::move_job_row_origin(&mut self.doc, new_job, origin)
                })
            }
            WorkspaceAction::DeleteJob(id) => self.doc.delete_job(id),
            WorkspaceAction::EditPage(id) => self.doc.resize_page(id, page_size, Some(&name)),
            WorkspaceAction::CopyPage(id) => {
                let origin = crate::workspace_canvas::suggest_page_origin(&self.doc, target_job);
                self.doc
                    .copy_page(id, target_job, &name, LayerTransferPolicy::PreserveRecipes)
                    .and_then(|copy| {
                        let page = self
                            .doc
                            .pages
                            .iter_mut()
                            .find(|page| page.id == copy)
                            .ok_or_else(|| missing_page.clone())?;
                        page.origin = origin;
                        Ok(())
                    })
            }
            WorkspaceAction::DeletePage(id) => self.doc.delete_page_and_artwork(id),
            WorkspaceAction::DetachSelection(ids) => self.doc.move_objects_to_unplaced(&ids),
            WorkspaceAction::ArrangeWorkspace => {
                crate::workspace_canvas::arranged_origins(&self.doc).and_then(|origins| {
                    for (id, origin) in origins {
                        let page = self
                            .doc
                            .pages
                            .iter_mut()
                            .find(|page| page.id == id)
                            .ok_or_else(|| missing_page.clone())?;
                        page.origin = origin;
                    }
                    Ok(())
                })
            }
            WorkspaceAction::MoveSelection { ids, .. } => self.doc.move_objects_to_page(
                &ids,
                target_page,
                coordinates,
                LayerTransferPolicy::PreserveRecipes,
            ),
        };
        match self.finish_workspace_transaction(before, result) {
            Ok(changed) => {
                if !moving_selection && !editing_defaults {
                    self.select_single(None);
                }
                self.modifier = None;
                if detaching {
                    let _ = self.activate_unplaced(self.doc.active_job);
                } else if moving_selection {
                    let _ = self.activate_page_from_canvas(target_page);
                }
                if detaching || moving_selection {
                    self.selection = transferred_ids.iter().copied().collect();
                    self.selected = transferred_ids.first().copied();
                }
                if !editing_defaults {
                    self.fit = !(detaching || moving_selection);
                }
                self.notice = if changed {
                    super::localization::text_with(
                        ctx,
                        "workspace.complete",
                        &[("action", title.clone())],
                    )
                } else {
                    super::localization::text(ctx, "workspace.unchanged")
                };
                self.workspace_dialog = None;
            }
            Err(error) => {
                if let Some(dialog) = &mut self.workspace_dialog {
                    dialog.error = Some(error);
                    dialog.error_is_detail = true;
                }
            }
        }
    }

    pub(super) fn finish_workspace_transaction(
        &mut self,
        before: Document,
        result: Result<(), String>,
    ) -> Result<bool, String> {
        if let Err(error) = result.and_then(|()| self.doc.validate()) {
            self.doc = before;
            self.geometry_reads.borrow_mut().clear();
            return Err(error);
        }
        Ok(self.commit_change(before))
    }
}

// Presentation admission only; canonical document operations retain their checks.
fn workspace_name_error(
    ctx: &egui::Context,
    action: &WorkspaceAction,
    name: &str,
) -> Option<String> {
    let key = match action {
        WorkspaceAction::JobPageDefaults(_) | WorkspaceAction::CopyJob(_) => {
            "workspace.invalid_job_name"
        }
        WorkspaceAction::EditPage(_) | WorkspaceAction::CopyPage(_) => {
            "workspace.invalid_page_name"
        }
        _ => return None,
    };
    let name = name.trim();
    (name.is_empty() || name.chars().count() > 128).then(|| super::localization::text(ctx, key))
}

fn workspace_title_key(action: &WorkspaceAction) -> &'static str {
    match action {
        WorkspaceAction::JobPageDefaults(_) => "workspace.job_settings",
        WorkspaceAction::CopyJob(_) => "workspace.title.duplicate_job",
        WorkspaceAction::DeleteJob(_) => "workspace.title.delete_job",
        WorkspaceAction::EditPage(_) => "workspace.title.page_settings",
        WorkspaceAction::CopyPage(_) => "workspace.title.duplicate_page",
        WorkspaceAction::DividePage(_) => "division.title",
        WorkspaceAction::DeletePage(_) => "workspace.title.delete_page",
        WorkspaceAction::ArrangeWorkspace => "workspace.title.arrange",
        WorkspaceAction::MoveSelection { .. } => "workspace.title.move_selection",
        WorkspaceAction::DetachSelection(_) => "workspace.title.detach_selection",
    }
}

fn show_workspace_error(ui: &mut egui::Ui, error: &str, is_detail: bool) {
    if is_detail {
        super::form_controls::error_details(ui, "workspace.notice.transaction_failed", error);
    } else {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
}

const FORM_DIALOG_WIDTH: f32 = 360.;
const JOB_SETTINGS_COLUMN: f32 = 340.;
const PAGE_SETTINGS_COLUMN: f32 = 320.;
const COLUMN_GAP: f32 = 20.;
const REVIEW_DIALOG_WIDTH: f32 = 560.;

/// The name field spans the dialog, so its edges match the rows beneath it.
fn name_input(ui: &mut egui::Ui, value: &mut String) -> egui::Response {
    let label = ui.label(super::localization::text(ui.ctx(), "workspace.name"));
    ui.scope(|ui| {
        super::form_controls::outline_editable_controls(ui);
        super::form_controls::text_field(
            ui,
            egui::TextEdit::singleline(value).vertical_align(egui::Align::Center),
        )
    })
    .inner
    .labelled_by(label.id)
}

/// Width and height share the paired numeric cells, spanning the name field.
fn page_size_fields(ui: &mut egui::Ui, ctx: &egui::Context, size: &mut [f64; 2]) -> bool {
    let [width, height] = size;
    ui.scope(|ui| {
        super::form_controls::outline_editable_controls(ui);
        super::form_controls::numeric_pair(
            ui,
            [
                (
                    &super::localization::text(ctx, "workspace.width"),
                    page_dimension(width),
                ),
                (
                    &super::localization::text(ctx, "workspace.height"),
                    page_dimension(height),
                ),
            ],
        )
    })
    .inner
    .iter()
    .any(egui::Response::changed)
}

fn page_dimension(value: &mut f64) -> super::numeric_stepper::DragValue<'_> {
    super::numeric_stepper::DragValue::new(value)
        .range(0.001..=crate::document::MAX_PAGE_DIMENSION_MM)
        .clamp_existing_to_range(false)
        .suffix(" mm")
}

fn job_selector(ui: &mut egui::Ui, doc: &Document, selected: &mut JobId, caption: egui::Id) {
    let label = doc
        .jobs
        .iter()
        .find(|job| job.id == *selected)
        .map(|job| job.name.clone())
        .unwrap_or_else(|| super::localization::text(ui.ctx(), "workspace.choose_job"));
    let selector = egui::ComboBox::from_id_salt("workspace-target-job")
        .selected_text(&label)
        .show_ui(ui, |ui| {
            let mut chosen = false;
            for job in &doc.jobs {
                chosen |= ui.selectable_value(selected, job.id, &job.name).clicked();
            }
            chosen
        });
    super::form_controls::finish_combo_choice(selector, caption, &label);
}

fn page_selector(ui: &mut egui::Ui, doc: &Document, selected: &mut PageId, caption: egui::Id) {
    let label = doc
        .pages
        .iter()
        .find(|page| page.id == *selected)
        .map(|page| {
            let job = doc
                .jobs
                .iter()
                .find(|job| job.id == page.job_id)
                .map(|job| job.name.clone())
                .unwrap_or_else(|| super::localization::text(ui.ctx(), "workspace.unknown_job"));
            format!("{job} / {}", page.name)
        })
        .unwrap_or_else(|| super::localization::text(ui.ctx(), "workspace.choose_page"));
    let selector = egui::ComboBox::from_id_salt("workspace-target-page")
        .selected_text(&label)
        .show_ui(ui, |ui| {
            let mut chosen = false;
            for page in &doc.pages {
                if page.id == doc.active_page {
                    continue;
                }
                let job = doc
                    .jobs
                    .iter()
                    .find(|job| job.id == page.job_id)
                    .map(|job| job.name.clone())
                    .unwrap_or_else(|| {
                        super::localization::text(ui.ctx(), "workspace.unknown_job")
                    });
                chosen |= ui
                    .selectable_value(selected, page.id, format!("{job} / {}", page.name))
                    .clicked();
            }
            chosen
        });
    super::form_controls::finish_combo_choice(selector, caption, &label);
}

#[cfg(test)]
thread_local! {
    static UNPLACED_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn ids_are_unplaced(doc: &Document, ids: &[u64]) -> bool {
    #[cfg(test)]
    UNPLACED_SCANS.set(UNPLACED_SCANS.get() + 1);
    let mut pool = doc
        .objects
        .iter()
        .filter(|o| {
            matches!(
                o.location,
                crate::document::ArtworkLocation::Unplaced { .. }
            )
        })
        .peekable();
    if ids.is_empty() || pool.peek().is_none() {
        return false;
    }
    if ids.len() <= 4 {
        return pool.any(|o| ids.contains(&o.id));
    }
    let selected: std::collections::HashSet<_> = ids.iter().copied().collect();
    pool.any(|o| selected.contains(&o.id))
}

#[cfg(test)]
mod reorder_tests {
    use super::*;

    #[test]
    fn move_page_879_resolves_source_once_and_keeps_stale_dialog_blocked() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let first = app.doc.active_page;
        let second = app
            .doc
            .add_page(app.doc.active_job, "Other", [90., 90.], [450., 0.])
            .unwrap();
        let ids: Vec<_> = (0..256)
            .map(|i| {
                app.doc
                    .add("Part", Geometry::Rectangle, [i as f64, 1.], [1., 1.])
            })
            .collect();
        let pool = app
            .doc
            .add("Off page", Geometry::Rectangle, [10., 20.], [2., 2.]);
        app.doc.move_objects_to_unplaced(&[pool]).unwrap();
        let before = app.doc.clone();
        let off_page = WorkspaceDialog::move_selection(vec![pool], &app.doc);
        assert_eq!(off_page.target_page, first);
        assert_eq!(off_page.coordinates, MoveCoordinates::PreserveWorkspace);
        assert!(ids_are_unplaced(&app.doc, &[ids[0], pool]));
        assert!(!ids_are_unplaced(&app.doc, &[]));
        app.selected = ids.last().copied();
        app.selection = ids.iter().copied().collect();
        let selected = app.selected_ids();
        UNPLACED_SCANS.set(0);
        assert!(app.dispatch_workspace_menu(crate::native_menu::Action::MoveSelectionPage, None));
        for _ in 0..3 {
            let _ = ctx.run(Default::default(), |ctx| app.workspace_modal(ctx));
            let dialog = app.workspace_dialog.as_ref().unwrap();
            assert_eq!(dialog.target_page, second);
            assert_eq!(dialog.coordinates, MoveCoordinates::PreservePageLocal);
        }
        app.revision += 1;
        app.workspace_dialog.as_mut().unwrap().auto_apply = true;
        let _ = ctx.run(Default::default(), |ctx| app.workspace_modal(ctx));
        assert!(app.workspace_dialog.as_ref().unwrap().error.is_some());
        assert_eq!(app.doc, before);
        assert_eq!(app.selected_ids(), selected);
        assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
        assert_eq!(UNPLACED_SCANS.get(), 1);
    }

    #[test]
    fn page_reorder_dispatch_is_one_undoable_edit_and_failure_is_not_history() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        let second = app
            .doc
            .add_page(app.doc.active_job, "Second", [200., 100.], [400., 0.])
            .unwrap();
        let before = app.doc.clone();
        let selected = app.selected_ids();
        app.reorder_workspace_item(Some(second), -1);
        let after = app.doc.clone();
        assert_ne!(after, before);
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.selected_ids(), selected);
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc, before);
        app.history.redo(&mut app.doc);
        assert_eq!(app.doc, after);
        app.reorder_workspace_item(Some(second), -1);
        assert_eq!(app.doc, after);
        assert_eq!(app.history.undo.len(), 1);
    }
}

#[cfg(test)]
mod creation_default_tests {
    use super::*;

    #[test]
    fn deleting_page_and_artwork_preserves_other_owners_and_is_undoable() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let original = app.doc.active_page;
        let without_page = app
            .doc
            .add("Unplaced", Geometry::Rectangle, [10., 10.], [4., 5.]);
        app.doc.move_objects_to_unplaced(&[without_page]).unwrap();
        let keep = app
            .doc
            .add("Keep", Geometry::Rectangle, [20., 20.], [4., 5.]);
        let page = app
            .doc
            .add_page(app.doc.active_job, "Remove", [50., 60.], [320., 0.])
            .unwrap();
        app.doc.set_active_page(page).unwrap();
        app.doc
            .add("Remove visible", Geometry::Rectangle, [10., 10.], [4., 5.]);
        app.doc
            .add("Remove hidden", Geometry::Rectangle, [20., 20.], [4., 5.]);
        app.doc.objects.last_mut().unwrap().visible = false;
        let before = app.doc.clone();

        let result = app.doc.delete_page_and_artwork(page);
        assert_eq!(
            app.finish_workspace_transaction(before.clone(), result),
            Ok(true)
        );
        assert_eq!(app.doc.active_page, original);
        assert_eq!(
            app.doc
                .objects
                .iter()
                .map(|object| object.id)
                .collect::<Vec<_>>(),
            [without_page, keep]
        );
        assert!(app.doc.delete_page_and_artwork(original).is_err());
        let after = app.doc.clone();
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, after);
    }

    #[test]
    fn job_settings_window_saves_name_and_notes_as_one_undo_and_the_menu_has_no_rename() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let job = app.doc.active_job;
        let before = app.doc.clone();
        assert!(app.dispatch_workspace_menu(crate::native_menu::Action::JobPageDefaults, Some(job)));
        let dialog = app.workspace_dialog.as_mut().unwrap();
        assert_eq!(dialog.name, before.jobs[0].name);
        assert!(dialog.notes.is_empty());
        dialog.name = "Sign".into();
        dialog.notes = "3 mm birch\nfocus 4 mm".into();
        confirm_workspace_dialog(&mut app, &ctx, "workspace.apply");
        assert!(app.workspace_dialog.is_none());
        assert_eq!(app.doc.jobs[0].name, "Sign");
        assert_eq!(app.doc.jobs[0].notes, "3 mm birch\nfocus 4 mm");
        assert_eq!(app.doc.pages, before.pages);
        assert_eq!(app.history.undo.len(), 1);
        // Reopening shows what was saved: the note icon opens this same window.
        assert!(app.dispatch_workspace_menu(crate::native_menu::Action::JobPageDefaults, Some(job)));
        assert_eq!(
            app.workspace_dialog.as_ref().unwrap().notes,
            "3 mm birch\nfocus 4 mm"
        );
        app.workspace_dialog = None;
        app.undo_action();
        assert_eq!(app.doc, before);
        // The Job and Page menus keep settings first and no separate rename.
        let menu = app.menu_snapshot(&ctx);
        let titles: Vec<_> = menu
            .actions()
            .into_iter()
            .filter(|item| item.target == Some(job))
            .map(|item| item.action.unwrap())
            .collect();
        use crate::native_menu::Action as A;
        let order = [
            A::JobPageDefaults,
            A::CopyJob,
            A::ExportJob,
            A::JobUp,
            A::JobDown,
            A::DeleteJob,
        ];
        let found: Vec<_> = titles
            .iter()
            .copied()
            .filter(|a| order.contains(a))
            .collect();
        assert_eq!(found, order);
    }

    /// Two Job rows of three Pages each, with artwork on every Page of the copy.
    fn two_job_rows(app: &mut Studio) -> (JobId, Vec<PageId>) {
        let job = app.doc.active_job;
        let first = app.doc.active_page;
        for name in ["Second", "Third"] {
            let origin = crate::workspace_canvas::suggest_page_origin(&app.doc, job);
            let id = app.doc.add_page(job, name, [400., 400.], origin).unwrap();
            app.doc.set_active_page(id).unwrap();
            app.doc.add(name, Geometry::Rectangle, [10., 20.], [4., 5.]);
        }
        app.doc.set_active_page(first).unwrap();
        assert!(app.dispatch_workspace_menu(crate::native_menu::Action::CopyJob, Some(job)));
        let ctx = egui::Context::default();
        confirm_workspace_dialog(app, &ctx, "workspace.apply");
        let copy = app.doc.jobs.last().unwrap().id;
        (copy, job_pages(app, copy))
    }

    fn job_pages(app: &Studio, job: JobId) -> Vec<PageId> {
        app.doc
            .pages
            .iter()
            .filter(|page| page.job_id == job)
            .map(|page| page.id)
            .collect()
    }

    fn origin_of(doc: &Document, id: PageId) -> [f64; 2] {
        doc.pages.iter().find(|page| page.id == id).unwrap().origin
    }

    /// Press the dialog's confirming button through its accessible action.
    fn confirm_workspace_dialog(app: &mut Studio, ctx: &egui::Context, key: &str) {
        use egui::accesskit::{Action, ActionRequest, Role};
        ctx.enable_accesskit();
        let input = |events| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1000.))),
            events,
            ..Default::default()
        };
        let mut target = None;
        for _ in 0..3 {
            let output = ctx.run(input(vec![]), |ctx| app.workspace_modal(ctx));
            let label = super::super::localization::text(ctx, key);
            target = output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find(|(_, node)| node.role() == Role::Button && node.label() == Some(&label))
                .map(|(id, _)| id);
        }
        let target = target.expect("confirming button is exposed");
        let _ = ctx.run(
            input(vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target,
                data: None,
            })]),
            |ctx| app.workspace_modal(ctx),
        );
        assert!(app.workspace_dialog.is_none(), "dialog stayed open");
    }

    #[test]
    fn division814_only_confirming_the_review_adds_pages() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc
            .add("Panel", Geometry::Rectangle, [10., 10.], [240., 155.]);
        let original = app.doc.clone();
        let page = app.doc.active_page;
        let action = crate::native_menu::Action::DividePage;
        assert!(!app.dispatch_workspace_menu(action, Some(99)));
        assert!(app.dispatch_workspace_menu(action, Some(page)));
        confirm_workspace_dialog(&mut app, &ctx, "workspace.cancel");
        assert_eq!(app.doc, original);
        assert!(app.history.undo.is_empty());
        assert!(app.dispatch_workspace_menu(action, Some(page)));
        // A fixed delay can click Create before the background review is ready.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let label = super::super::localization::text(&ctx, "division.create");
        loop {
            let frame = ctx.run(egui::RawInput::default(), |ctx| app.workspace_modal(ctx));
            if frame
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .any(|(_, node)| {
                    node.role() == egui::accesskit::Role::Button
                        && node.label() == Some(&label)
                        && !node.is_disabled()
                })
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "division review never became ready"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(app.doc, original);
        confirm_workspace_dialog(&mut app, &ctx, "division.create");
        assert_eq!(app.doc.pages.len(), 5);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, original);
    }

    #[test]
    fn confirmed_deletion_of_a_first_page_keeps_job_rows_aligned_in_one_undo() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let original_job = app.doc.active_job;
        let (copy, pages) = two_job_rows(&mut app);
        let original = app.doc.clone();
        let column = origin_of(&app.doc, job_pages(&app, original_job)[0])[0];
        assert_eq!(origin_of(&app.doc, pages[0])[0], column);

        assert!(app.dispatch_workspace_menu(crate::native_menu::Action::DeletePage, Some(pages[0])));
        confirm_workspace_dialog(&mut app, &ctx, "workspace.confirm_delete");

        assert_eq!(job_pages(&app, copy), pages[1..]);
        assert_eq!(
            origin_of(&app.doc, pages[1]),
            origin_of(&original, pages[0])
        );
        // The first Page is narrower than the others: the third keeps its own gap.
        let [second, third] = [pages[1], pages[2]].map(|id| origin_of(&original, id));
        assert_eq!(
            origin_of(&app.doc, pages[2]),
            [column + (third[0] - second[0]), third[1]]
        );
        for page in app.doc.pages.iter().filter(|p| p.job_id == original_job) {
            assert_eq!(page.origin, origin_of(&original, page.id));
        }
        let kept: Vec<_> = original
            .objects
            .iter()
            .filter(|o| !o.location.is_page(pages[0]))
            .cloned()
            .collect();
        assert_eq!(app.doc.objects, kept, "local artwork is unchanged");
        let after = app.doc.clone();
        app.undo_action();
        assert_eq!(app.doc, original);
        app.redo_action();
        assert_eq!(app.doc, after);
    }

    #[test]
    fn saved_misaligned_rows_load_unchanged_and_arrange_realigns_them_in_one_undo() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let (_, pages) = two_job_rows(&mut app);
        let column = app.doc.pages[0].origin[0];
        // The shape older builds saved after deleting a first Page.
        app.doc.pages.retain(|page| page.id != pages[0]);
        app.doc
            .objects
            .retain(|object| !object.location.is_page(pages[0]));
        app.doc.active_job = app.doc.jobs[0].id;
        app.doc.active_page = app.doc.pages[0].id;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("misaligned.spark");
        app.doc.save(&path).unwrap();
        let loaded = Document::load(&path).unwrap();
        assert_eq!(loaded.pages, app.doc.pages);
        assert_ne!(origin_of(&loaded, pages[1])[0], column);

        app.doc = loaded.clone();
        assert!(app.dispatch_workspace_menu(crate::native_menu::Action::ArrangeWorkspace, None));
        confirm_workspace_dialog(&mut app, &ctx, "workspace.apply");
        assert_eq!(origin_of(&app.doc, pages[1])[0], column);
        app.undo_action();
        assert_eq!(app.doc, loaded);
    }

    #[test]
    fn resizing_middle_page_atomically_moves_only_following_pages_in_its_job() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let job = app.doc.active_job;
        let middle = app
            .doc
            .add_page(job, "Middle", [360., 100.], [320., 0.])
            .unwrap();
        let last = app
            .doc
            .add_page(job, "Last", [160., 100.], [700., 0.])
            .unwrap();
        app.doc.set_active_page(last).unwrap();
        app.doc
            .add("Local artwork", Geometry::Rectangle, [10., 20.], [4., 5.]);
        let other_job = app.doc.add_job("Other").unwrap();
        app.doc.set_active_page(middle).unwrap();
        let before = app.doc.clone();

        assert!(app.dispatch_workspace_menu(crate::native_menu::Action::PageSize400, None));
        assert_eq!(app.doc.active_page_record().unwrap().origin, [320., 0.]);
        assert_eq!(
            app.doc
                .pages
                .iter()
                .find(|page| page.id == last)
                .unwrap()
                .origin,
            [740., 0.]
        );
        assert_eq!(app.doc.objects, before.objects);
        assert_eq!(
            app.doc.pages.iter().find(|page| page.job_id == other_job),
            before.pages.iter().find(|page| page.job_id == other_job)
        );
        let after = app.doc.clone();
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, after);
        app.doc.resize_page(middle, [400., 80.], None).unwrap();
        assert_eq!(
            app.doc
                .pages
                .iter()
                .find(|page| page.id == last)
                .unwrap()
                .origin,
            [740., 0.]
        );
        app.doc
            .resize_page(middle, [310., 80.], Some("Narrow"))
            .unwrap();
        assert_eq!(
            app.doc
                .pages
                .iter()
                .find(|page| page.id == last)
                .unwrap()
                .origin,
            [650., 0.]
        );
    }

    #[test]
    fn apply_job_format_preserves_gaps_local_geometry_and_other_jobs_in_one_undo() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let job = app.doc.active_job;
        app.doc.pages[0].size = [100., 80.];
        let second = app
            .doc
            .add_page(job, "Second", [60., 70.], [121., 5.])
            .unwrap();
        app.doc
            .add_page(job, "Third", [130., 90.], [198., 7.])
            .unwrap();
        let other = app.doc.add_job("Other").unwrap();
        app.doc.set_active_page(second).unwrap();
        app.doc
            .add("Keep local XY", Geometry::Rectangle, [3., 5.], [8., 10.]);
        assert_eq!(app.doc.job_page_format(job).unwrap().1, [60., 70.]);
        app.doc
            .apply_job_page_size(job, [90.5, 42.], true, false)
            .unwrap();
        let before = app.doc.clone();
        assert_eq!(before.job_page_format(job).unwrap().1, [90.5, 42.]);
        assert_eq!(before.page_size(), [60., 70.]);
        let result = app.doc.apply_job_page_size(job, [90.5, 42.], true, true);
        assert_eq!(
            app.finish_workspace_transaction(before.clone(), result),
            Ok(true)
        );
        let pages: Vec<_> = app.doc.pages.iter().filter(|p| p.job_id == job).collect();
        assert!(pages.iter().all(|p| p.size == [90.5, 42.]));
        assert_eq!(pages[1].origin, [111.5, 5.]);
        assert_eq!(pages[2].origin, [219., 7.]);
        assert_eq!(app.doc.objects, before.objects);
        assert_eq!(
            app.doc.job_page_format(other),
            before.job_page_format(other)
        );
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn job_default_drives_creation_and_round_trips_independently_of_active_page() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let old = app.doc.clone();
        let job = old.active_job;
        app.doc
            .apply_job_page_size(job, [245.125, 130.], true, false)
            .unwrap();
        let other = app.doc.add_job("Other").unwrap();
        app.doc
            .apply_job_page_size(other, [100., 80.], true, false)
            .unwrap();
        app.create_page_from_defaults();
        assert_eq!(app.doc.page_size(), [100., 80.]);
        app.doc.set_active_page(old.active_page).unwrap();
        assert_eq!(app.doc.page_size(), old.page_size());
        app.create_page_from_defaults();
        assert_eq!(app.doc.page_size(), [245.125, 130.]);

        let copy = app.doc.copy_job(job, "Copied").unwrap();
        assert_eq!(
            app.doc
                .jobs
                .iter()
                .find(|j| j.id == copy)
                .unwrap()
                .default_page_size_mm,
            Some([245.125, 130.])
        );
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("defaults.spark");
        app.doc.save(&path).unwrap();
        assert_eq!(Document::load(&path).unwrap(), app.doc);

        let mut previous = serde_json::to_value(old).unwrap();
        previous["version"] = serde_json::json!(35);
        std::fs::write(&path, serde_json::to_vec(&previous).unwrap()).unwrap();
        app.doc = Document::load(&path).unwrap();
        assert_eq!(app.doc.jobs[0].default_page_size_mm, None);
        let inherited = app.doc.page_size();
        app.create_page_from_defaults();
        assert_eq!(app.doc.page_size(), inherited);
    }

    #[test]
    fn new_job_copies_its_own_default_and_undo_preserves_existing_pages() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        app.preferences.creation.new_project_page_size_mm = [900., 800.];
        app.preferences.creation.new_job_page_size_mm = [211.234567, 298.765432];
        let before = app.doc.clone();
        app.create_job_from_defaults();
        assert_eq!(app.doc.page_size(), [211.234567, 298.765432]);
        assert_eq!(app.doc.jobs.len(), before.jobs.len() + 1);
        let bottom = before
            .pages
            .iter()
            .map(|page| page.origin[1] + page.size[1])
            .fold(f64::NEG_INFINITY, f64::max);
        assert_eq!(
            app.doc.active_page_record().unwrap().origin[1],
            bottom + crate::workspace_canvas::PAGE_GAP_MM
        );
        assert_eq!(
            &app.doc.pages[..before.pages.len()],
            before.pages.as_slice()
        );
        assert_eq!(app.doc.objects, before.objects);
        assert_eq!(app.history.undo.len(), 1);
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc, before);
    }
}

#[cfg(test)]
mod name_presentation_tests {
    use super::*;
    use crate::app::localization::{set_locale, UiLocale};

    #[test]
    fn unicode_name_limits_match_canonical_admission_and_localize_before_publication() {
        let ctx = egui::Context::default();
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            for action in [WorkspaceAction::EditPage(0), WorkspaceAction::CopyPage(0)] {
                for value in ["".to_owned(), "  ".to_owned(), "é".repeat(129)] {
                    let error = workspace_name_error(&ctx, &action, &value).unwrap();
                    assert!(error.contains("128"));
                    assert_eq!(error.contains("pagina"), locale == UiLocale::Italian);
                    let mut doc = Document::demo();
                    let before = doc.clone();
                    assert!(doc.rename_page(doc.active_page, &value).is_err());
                    assert_eq!(doc, before);
                }
                assert!(workspace_name_error(&ctx, &action, &"é".repeat(128)).is_none());
                assert!(workspace_name_error(&ctx, &action, "  Valid  ").is_none());
            }
            assert!(workspace_name_error(&ctx, &WorkspaceAction::DeletePage(0), "").is_none());
        }
    }
}

#[cfg(test)]
mod modal_composition_tests {
    use super::*;
    use crate::app::localization::{set_locale, UiLocale};

    #[test]
    fn page_modal_stays_bounded_across_locale_changes_on_normal_large_desktop() {
        use egui::accesskit::Role;

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        for locale in [UiLocale::English, UiLocale::Italian, UiLocale::English] {
            set_locale(&ctx, locale);
            app.open_page_settings_from_canvas(app.doc.active_page);
            for frame in 0..3 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1000.))),
                        ..Default::default()
                    },
                    |ctx| app.workspace_modal(ctx),
                );
                let body = ctx
                    .data(|data| data.get_temp::<Rect>(egui::Id::new("workspace-modal-body-test")))
                    .unwrap();
                // Two columns of fields and their gap, not a review text.
                assert!(
                    body.width() <= 2. * PAGE_SETTINGS_COLUMN + COLUMN_GAP + 1.,
                    "{locale:?}: {body:?}"
                );
                if frame == 2 {
                    let nodes: std::collections::HashMap<_, _> = output
                        .platform_output
                        .accesskit_update
                        .unwrap()
                        .nodes
                        .into_iter()
                        .collect();
                    let dialog = nodes
                        .values()
                        .find(|node| node.role() == Role::Dialog)
                        .unwrap();
                    let title =
                        super::super::localization::text(&ctx, "workspace.title.page_settings");
                    assert_eq!(dialog.label(), Some(title.as_str()));
                    for key in ["workspace.name", "workspace.width", "workspace.height"] {
                        let caption = super::super::localization::text(&ctx, key);
                        assert!(
                            dialog.children().iter().any(|id| nodes[id]
                                .labelled_by()
                                .iter()
                                .any(|id| nodes[id].value() == Some(caption.as_str()))),
                            "{key}"
                        );
                    }
                }
            }
            app.workspace_dialog = None;
        }
    }

    #[test]
    fn page_fields_share_the_name_edges_and_one_height_in_both_languages() {
        use egui::accesskit::Role;

        for locale in [UiLocale::English, UiLocale::Italian] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            crate::app::typography::configure(&ctx);
            let mut app = Studio::initialize(&ctx, false, None);
            set_locale(&ctx, locale);
            let before = app.doc.clone();
            app.open_page_settings_from_canvas(app.doc.active_page);
            let mut output = None;
            for _ in 0..4 {
                output = Some(ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 985.))),
                        ..Default::default()
                    },
                    |ctx| app.workspace_modal(ctx),
                ));
            }
            let output = output.unwrap();
            // Field frames are the outlined rectangles of the shared height.
            let outline = ctx.style().visuals.widgets.noninteractive.bg_stroke.color;
            let mut fields: Vec<Rect> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Rect(rect)
                        if (rect.rect.height() - crate::app::form_controls::FIELD_HEIGHT).abs()
                            < 2.5
                            && rect.rect.width() > 100.
                            && rect.stroke.width > 0.
                            && rect.stroke.color != outline =>
                    {
                        Some(rect.rect)
                    }
                    _ => None,
                })
                .collect();
            fields.sort_by(|a, b| a.left().total_cmp(&b.left()));
            assert_eq!(fields.len(), 3, "{locale:?}: {fields:?}");
            // One row: the name on the left, the two measures on the right.
            let [name, width, height] = [fields[0], fields[1], fields[2]];
            assert!((name.top() - width.top()).abs() < 0.5, "{fields:?}");
            assert!((width.top() - height.top()).abs() < 0.5, "{fields:?}");
            assert!((width.height() - name.height()).abs() < 1.5, "{fields:?}");
            // The columns are equally wide and the right one is filled to its edge.
            assert!(
                (width.left() - name.right() - COLUMN_GAP).abs() < 1.5,
                "{fields:?}"
            );
            assert!(
                (height.right() - width.left() - name.width()).abs() < 1.5,
                "{fields:?}"
            );
            // A narrow window falls back to one column inside the screen.
            let narrow = Rect::from_min_size(Pos2::ZERO, Vec2::new(520., 600.));
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(narrow),
                        ..Default::default()
                    },
                    |ctx| app.workspace_modal(ctx),
                );
            }
            let body = ctx
                .data(|data| data.get_temp::<Rect>(egui::Id::new("workspace-modal-body-test")))
                .unwrap();
            assert!(body.width() <= FORM_DIALOG_WIDTH + 1., "{body:?}");
            assert!(narrow.contains_rect(body), "{body:?}");
            // Both numeric fields stay bound to their visible captions.
            let nodes = output.platform_output.accesskit_update.unwrap().nodes;
            assert_eq!(
                nodes
                    .iter()
                    .filter(|(_, node)| node.role() == Role::SpinButton
                        && !node.labelled_by().is_empty())
                    .count(),
                2
            );
            assert_eq!(app.doc, before);
        }
    }

    #[test]
    fn refused_name_uses_the_theme_error_colour() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            let mut visuals = if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            };
            visuals.error_fg_color = Color32::from_rgb(1, 2, 3);
            ctx.set_visuals(visuals);
            let mut colours = Vec::new();
            for _ in 0..2 {
                let output = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| show_workspace_error(ui, "refused", false));
                });
                colours = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) => Some(
                            text.galley
                                .rows
                                .iter()
                                .flat_map(|row| row.visuals.mesh.vertices.iter())
                                .map(|vertex| vertex.color)
                                .collect::<Vec<_>>(),
                        ),
                        _ => None,
                    })
                    .flatten()
                    .collect();
            }
            assert!(colours.contains(&Color32::from_rgb(1, 2, 3)), "{colours:?}");
        }
    }

    #[test]
    fn workspace_failure_is_bilingual_with_exact_details_and_rollback() {
        let detail = "Page Caffè belongs to another Job";
        for (locale, expected) in [
            (
                UiLocale::English,
                "The workspace change could not be applied",
            ),
            (
                UiLocale::Italian,
                "Impossibile applicare la modifica all’area di lavoro",
            ),
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            ctx.memory_mut(|memory| memory.set_everything_is_visible(true));
            let mut app = Studio::initialize(&ctx, false, None);
            set_locale(&ctx, locale);
            let before = app.doc.clone();
            app.doc
                .add("Transient", Geometry::Rectangle, [1., 1.], [2., 2.]);
            assert!(app
                .finish_workspace_transaction(before.clone(), Err(detail.into()))
                .is_err());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            let mut labels = Vec::new();
            for _ in 0..3 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .show(ctx, |ui| show_workspace_error(ui, detail, true));
                    },
                );
                labels = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
            }
            assert!(labels.iter().any(|label| label == expected), "{labels:?}");
            assert!(labels.iter().any(|label| label == detail), "{labels:?}");
        }
    }
}

#[cfg(test)]
mod batch116_navigation_tests {
    use super::*;
    #[test]
    fn before_first_canvas_menu_keeps_camera_and_invalid_target_keeps_editor() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let page = app
            .doc
            .add_page(app.doc.active_job, "Second", [300., 200.], [700., 30.])
            .unwrap();
        app.zoom = 1.75;
        app.offset = Vec2::new(-170., 45.);
        app.fit = false;
        let objects = app.doc.objects.clone();
        let camera = (app.zoom, app.offset);
        app.open_measure();
        app.switch_page(u64::MAX);
        assert!(app.measure_editor.is_some());
        app.switch_page(page);
        assert_eq!((app.zoom, app.offset), camera);
        assert!(!app.fit);
        assert_eq!(app.doc.active_page, page);
        assert_eq!(app.doc.objects, objects);
        assert!(app.measure_editor.is_none());
        assert!(app.history.undo.is_empty());
    }
}

#[cfg(test)]
mod composite_transaction_tests {
    use super::*;
    #[test]
    fn late_copy_job_failure_restores_all_ids_source_and_history() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        let before = app.doc.clone();
        let revision = app.revision;
        app.doc.copy_job(app.doc.active_job, "Candidate").unwrap();
        assert_ne!(app.doc, before);
        let later = crate::workspace_canvas::move_job_row_origin(&mut app.doc, u64::MAX, [0., 0.]);
        assert!(app
            .finish_workspace_transaction(before.clone(), later)
            .is_err());
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn late_validation_failure_and_success_are_one_whole_page_transaction() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        let before = app.doc.clone();
        app.doc.rename_page(app.doc.active_page, "Changed").unwrap();
        app.doc.pages[0].origin[0] = f64::NAN;
        assert!(app
            .finish_workspace_transaction(before.clone(), Ok(()))
            .is_err());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        app.doc.rename_page(app.doc.active_page, "Changed").unwrap();
        app.doc.pages[0].size = [321.125, 234.375];
        assert_eq!(
            app.finish_workspace_transaction(before.clone(), Ok(())),
            Ok(true)
        );
        assert_eq!(app.history.undo.len(), 1);
        let after = app.doc.clone();
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, after);
    }
}

#[cfg(test)]
mod view810 {
    use super::*;
    fn two() -> (Studio, PageId, PageId) {
        let ctx = egui::Context::default();
        let mut a = Studio::initialize(&ctx, false, None);
        let one = a.doc.active_page;
        let two = a
            .doc
            .add_page(a.doc.active_job, "Second", [250., 300.], [700., 30.])
            .unwrap();
        a.saved = a.doc.clone();
        a.view_zoom_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700., 500.)));
        a.zoom = 3.;
        a.fit = false;
        a.offset = Vec2::new(-100., -125.);
        (a, one, two)
    }
    #[test]
    fn menu_restores_page_relative_center_across_resizes_and_repositions() {
        let (mut a, one, two) = two();
        let history = a.history.undo.len();
        a.switch_page(two);
        assert!(a.fit);
        a.fit = false;
        a.zoom = 2.;
        a.offset = Vec2::new(-1300., -50.);
        a.view_zoom_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.)));
        a.doc.pages[0].origin = [10., 20.];
        a.switch_page(one);
        assert_eq!((a.zoom, a.offset), (3., Vec2::new(-80., -135.)));
        assert!(!a.fit);
        a.switch_page(two);
        assert_eq!((a.zoom, a.offset), (2., Vec2::new(-1300., -50.)));
        assert_eq!(a.history.undo.len(), history);
    }
    #[test]
    fn pointer_never_jumps_and_replacing_or_undoing_forgets_reused_ids() {
        let (mut a, one, two) = two();
        a.switch_page(two);
        a.fit = false;
        a.zoom = 4.;
        a.offset = Vec2::new(-2750., -100.);
        a.activate_page_from_canvas(one).unwrap();
        assert_eq!((a.zoom, a.offset), (4., Vec2::new(-2750., -100.)));
        a.switch_page(two);
        assert_eq!(a.zoom, 4.);
        a.switch_page(one);
        let before = a.doc.clone();
        a.doc.delete_page(two).unwrap();
        assert!(a.commit_change(before));
        a.undo_action();
        a.switch_page(two);
        assert!(a.fit);
        a.adopt_project(a.doc.clone(), None);
        a.switch_page(one);
        assert!(a.fit);
    }
}

#[cfg(test)]
mod division814;
