//! Admission of one reviewed, Job-owned path-ordering policy.
use super::{
    optimization_editor::{OptimizationEditor, OptimizationEditorAction},
    *,
};
impl Studio {
    pub(super) fn open_optimization(&mut self) {
        if self.machine_busy() {
            self.notice = self.notice_text("optimization.notice.machine_busy");
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        self.begin_editor(EditorKind::Optimization);
        self.optimization_editor = Some(OptimizationEditor::new(self.doc.clone(), self.revision));
    }
    pub(super) fn optimization_modal(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.optimization_editor.take() else {
            return;
        };
        editor.poll(ctx);
        let title = localization::text(ctx, "optimization_editor.title");
        let modal =
            form_controls::named_dialog(ctx, egui::Id::new("optimization-dialog"), &title, |ui| {
                editor.dialog(ui, &title)
            });
        #[cfg(test)]
        ctx.data_mut(|d| {
            d.insert_temp(
                egui::Id::new("optimization-modal-test"),
                modal.response.rect,
            )
        });
        let action = if modal.should_close() {
            OptimizationEditorAction::Cancel
        } else {
            modal.inner
        };
        self.finish_optimization_action(editor, action);
    }

    fn finish_optimization_action(
        &mut self,
        mut editor: OptimizationEditor,
        action: OptimizationEditorAction,
    ) {
        if editor.source_revision != self.revision {
            editor.cancel_worker();
            self.notice = self.notice_text("optimization.notice.stale");
            return;
        }
        match action {
            OptimizationEditorAction::None => self.optimization_editor = Some(editor),
            OptimizationEditorAction::Cancel => {
                editor.cancel_worker();
                self.activate_tool(Tool::Select);
            }
            OptimizationEditorAction::Apply => {
                if editor.is_pending() || editor.proposal().is_none() {
                    self.notice = self.notice_text("optimization.notice.wait");
                    self.optimization_editor = Some(editor);
                    return;
                }
                let active_job = self.doc.active_job;
                let proposal = crate::commands::optimization::fingerprint(&self.doc, active_job)
                    .and_then(|key| {
                        crate::commands::optimization::adopt(
                            &self.doc,
                            active_job,
                            &key,
                            editor.settings().clone(),
                        )
                    });
                let proposal = match proposal {
                    Ok(proposal) => proposal,
                    Err(error) => {
                        self.fail_notice("optimization.notice.failed", error);
                        self.optimization_editor = Some(editor);
                        return;
                    }
                };
                let before = self.doc.clone();
                self.doc = proposal;
                if self.commit_change(before) {
                    self.notice = self.notice_text("optimization.notice.saved");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{thread, time::Duration};

    fn wait_for_proposal(editor: &mut OptimizationEditor) {
        let context = egui::Context::default();
        for _ in 0..200 {
            editor.poll(&context);
            if !editor.is_pending() && editor.proposal().is_some() {
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("optimization proposal timed out");
    }

    #[test]
    fn apply_is_one_undoable_job_profile_change() {
        let mut studio = Studio::initialize(&egui::Context::default(), false, None);
        studio
            .doc
            .add("Path", Geometry::Rectangle, [10.0, 10.0], [20.0, 20.0]);
        let before = studio.doc.clone();
        let mut editor = OptimizationEditor::new(studio.doc.clone(), studio.revision);
        wait_for_proposal(&mut editor);

        studio.finish_optimization_action(editor, OptimizationEditorAction::Apply);

        assert_eq!(studio.history.undo.len(), 1);
        assert!(studio
            .doc
            .jobs
            .iter()
            .find(|job| job.id == studio.doc.active_job)
            .unwrap()
            .optimization
            .is_some());
        studio.history.undo(&mut studio.doc);
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn cancel_stale_and_pending_never_adopt_a_profile() {
        let mut cancel_studio = Studio::initialize(&egui::Context::default(), false, None);
        let cancel_editor =
            OptimizationEditor::new(cancel_studio.doc.clone(), cancel_studio.revision);
        cancel_studio.finish_optimization_action(cancel_editor, OptimizationEditorAction::Cancel);
        assert!(cancel_studio.history.undo.is_empty());
        assert!(cancel_studio.doc.jobs[0].optimization.is_none());

        let mut stale_studio = Studio::initialize(&egui::Context::default(), false, None);
        let stale_editor = OptimizationEditor::new(stale_studio.doc.clone(), stale_studio.revision);
        stale_studio.revision += 1;
        stale_studio.finish_optimization_action(stale_editor, OptimizationEditorAction::Apply);
        assert!(stale_studio.history.undo.is_empty());
        assert!(stale_studio.doc.jobs[0].optimization.is_none());
        assert_eq!(
            stale_studio.notice,
            stale_studio.notice_text("optimization.notice.stale")
        );

        let mut pending_studio = Studio::initialize(&egui::Context::default(), false, None);
        let pending_editor =
            OptimizationEditor::new(pending_studio.doc.clone(), pending_studio.revision);
        pending_studio.finish_optimization_action(pending_editor, OptimizationEditorAction::Apply);
        assert!(pending_studio.history.undo.is_empty());
        assert!(pending_studio.doc.jobs[0].optimization.is_none());
        assert!(pending_studio.optimization_editor.is_some());
    }
}
