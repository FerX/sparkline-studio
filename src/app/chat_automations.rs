//! Explicit local automation library. No provider call or script execution on load.
use super::{localization::text, Studio};
use crate::assistant::{
    automation_library::{self as library, Change, Snapshot},
    chat::{ChatMessage, ChatRole},
    python::{parameters::ParameterValue, ScriptSource},
};
use eframe::egui;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Duration,
};

#[derive(Default)]
pub(super) struct Automations {
    pub open: bool,
    loaded: bool,
    snapshot: Snapshot,
    selected: Option<String>,
    draft: Option<ScriptSource>,
    job: Option<Job>,
    notice: Option<String>,
}
struct Job {
    cancel: Arc<AtomicBool>,
    context: Option<RunContext>,
    rx: mpsc::Receiver<Result<Output, String>>,
}
struct RunContext {
    epoch: u64,
    revision: u64,
    selection: Vec<u64>,
    conversation: usize,
}
enum Output {
    Stored(Snapshot),
    Prepared(
        Box<crate::assistant::application::ApplicationProposal>,
        ScriptSource,
    ),
}
enum Action {
    Reload,
    Latest,
    Select(String),
    Save,
    Remove,
    Run,
    Cancel,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl Automations {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }
    pub fn cancel_run(&mut self) {
        if let Some(job) = &self.job {
            if job.context.is_some() {
                job.cancel.store(true, Ordering::Release);
            }
        }
        self.draft = None;
        self.selected = None;
    }
}
impl Studio {
    pub(super) fn poll_chat_automations(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.chat.automations.job else {
            return;
        };
        let result = match job.rx.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(50));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => Err("Automation worker stopped".into()),
        };
        let job = self.chat.automations.job.take().unwrap();
        let result = result.and_then(|output| match output {
            Output::Stored(snapshot) => {
                self.chat.automations.selected = self
                    .chat
                    .automations
                    .draft
                    .as_ref()
                    .and_then(|script| library::identity(script).ok())
                    .filter(|id| snapshot.entries.contains_key(id));
                self.chat.automations.snapshot = snapshot;
                self.chat.automations.loaded = true;
                self.chat.automations.notice = None;
                Ok(())
            }
            Output::Prepared(proposal, script) => {
                let context = job
                    .context
                    .as_ref()
                    .ok_or("Missing automation run context")?;
                let mut selection = self.selected_ids();
                selection.sort_unstable();
                if job.cancel.load(Ordering::Acquire) {
                    return Err(text(ctx, "chat.cancelled"));
                }
                if context.epoch != self.chat.epoch
                    || context.revision != self.revision
                    || context.selection != selection
                    || context.conversation != self.chat.active
                    || self.chat.job.is_some()
                    || self.chat_edit_busy()
                {
                    return Err(text(ctx, "chat.stale"));
                }
                let changed = proposal.document != self.doc;
                self.publish_assistant_document(proposal.document, proposal.selection)?;
                let conversation = &mut self.chat.conversations[self.chat.active];
                if changed {
                    conversation.undo_receipt = Some((conversation.messages.len(), self.revision));
                }
                conversation.messages.push(ChatMessage {
                    role: ChatRole::Result,
                    text: format!(
                        "{} · {}\n{}",
                        text(ctx, "chat.automations.title"),
                        script.title,
                        text(
                            ctx,
                            if changed {
                                "chat.applied"
                            } else {
                                "chat.no_change"
                            }
                        )
                    ),
                });
                conversation.last_script = Some(script);
                self.chat.history.changed();
                self.chat.automations.notice = Some(text(ctx, "chat.automations.completed"));
                Ok(())
            }
        });
        if let Err(error) = result {
            self.chat.automations.notice = Some(error);
        }
        ctx.request_repaint();
    }
    fn automation_action(&mut self, action: Action, ctx: &egui::Context) -> Result<(), String> {
        if matches!(action, Action::Cancel) {
            if let Some(job) = &self.chat.automations.job {
                job.cancel.store(true, Ordering::Release);
            }
            return Ok(());
        }
        if self.chat.automations.busy()
            || self.chat.job.is_some()
            || self.chat.pending_deletion.is_some()
            || self.chat.recovery_job.is_some()
        {
            return Err(text(ctx, "chat.finish_edit"));
        }
        match &action {
            Action::Latest => {
                self.chat.automations.draft = self.chat.conversations[self.chat.active]
                    .last_script
                    .clone();
                self.chat.automations.selected = None;
                return Ok(());
            }
            Action::Select(id) => {
                self.chat.automations.draft =
                    self.chat.automations.snapshot.entries.get(id).cloned();
                self.chat.automations.selected = Some(id.clone());
                return Ok(());
            }
            _ => {}
        }
        if matches!(action, Action::Run) && self.chat_edit_busy() {
            return Err(text(ctx, "chat.finish_edit"));
        }
        if !matches!(action, Action::Reload | Action::Run) && !self.chat.automations.loaded {
            return Err("Load the automation library first".into());
        }
        let path = self.preferences_path.with_file_name("automations.json");
        let expected = self.chat.automations.snapshot.revision.clone();
        let selected = self.chat.automations.selected.clone();
        let draft = self.chat.automations.draft.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let run = matches!(action, Action::Run);
        let mut selection = self.selected_ids();
        selection.sort_unstable();
        let context = run.then(|| RunContext {
            epoch: self.chat.epoch,
            revision: self.revision,
            selection: selection.clone(),
            conversation: self.chat.active,
        });
        let document = run.then(|| self.doc.clone());
        let revision = self.revision;
        let catalog_path = self.preferences_path.parent().map(|p| p.join("symbols"));
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("sparkline-automations".into())
            .spawn(move || {
                let result = (|| match action {
                    Action::Reload => library::load(&path, &worker_cancel).map(Output::Stored),
                    Action::Save => library::change(
                        &path,
                        &expected,
                        Change::Put {
                            previous_id: selected,
                            script: draft.ok_or("No automation selected")?,
                        },
                        &worker_cancel,
                    )
                    .map(Output::Stored),
                    Action::Remove => library::change(
                        &path,
                        &expected,
                        Change::Remove {
                            id: selected.ok_or("No saved automation selected")?,
                        },
                        &worker_cancel,
                    )
                    .map(Output::Stored),
                    Action::Run => {
                        let script = draft.ok_or("No automation selected")?;
                        let source = script.executable_source()?;
                        let worker = crate::assistant::python::chat_worker(&worker_cancel)?;
                        let mut catalog = crate::symbols::SymbolCatalog::builtins();
                        if let Some(path) = catalog_path {
                            catalog = crate::symbols::load_installed_catalog(
                                &catalog,
                                &path,
                                &worker_cancel,
                            )
                            .map_err(|e| e.to_string())?;
                        }
                        let proposal = crate::assistant::python::prepare(
                            &worker,
                            &source,
                            &document.unwrap(),
                            revision,
                            &selection,
                            &worker_cancel,
                            Some(&catalog),
                        )?;
                        Ok(Output::Prepared(Box::new(proposal), script))
                    }
                    _ => unreachable!(),
                })();
                let _ = tx.send(result);
            })
            .map_err(|_| "Could not start automation worker")?;
        self.chat.automations.job = Some(Job {
            cancel,
            context,
            rx,
        });
        self.chat.automations.notice = None;
        ctx.request_repaint();
        Ok(())
    }
    pub(super) fn automation_window(&mut self, ctx: &egui::Context) {
        if !self.chat.automations.open {
            return;
        }
        let mut action = None;
        let busy = self.chat.automations.busy()
            || self.chat.job.is_some()
            || self.chat.recovery_job.is_some();
        if !self.chat.automations.loaded && !busy && self.chat.automations.notice.is_none() {
            action = Some(Action::Reload);
        }
        let latest = self.chat.conversations[self.chat.active]
            .last_script
            .is_some();
        let mut open = true;
        egui::Window::new(text(ctx, "chat.automations.title"))
            .id(egui::Id::new("chat-automations"))
            .open(&mut open)
            .default_width(470.)
            .resizable(true)
            .show(ctx, |ui| {
                ui.label(text(ctx, "chat.automations.description"));
                ui.add_space(6.);
                ui.add_enabled_ui(!busy, |ui| {
                    ui.horizontal(|ui| {
                        if ui.button(text(ctx, "chat.automations.reload")).clicked() {
                            action = Some(Action::Reload);
                        }
                        if ui
                            .add_enabled(
                                latest,
                                egui::Button::new(text(ctx, "chat.automations.latest")),
                            )
                            .clicked()
                        {
                            action = Some(Action::Latest);
                        }
                    });
                    egui::ScrollArea::vertical()
                        .id_salt("automation-list")
                        .max_height(160.)
                        .show(ui, |ui| {
                            for (id, script) in &self.chat.automations.snapshot.entries {
                                if ui
                                    .selectable_label(
                                        self.chat.automations.selected.as_ref() == Some(id),
                                        &script.title,
                                    )
                                    .clicked()
                                {
                                    action = Some(Action::Select(id.clone()));
                                }
                            }
                            if self.chat.automations.loaded
                                && self.chat.automations.snapshot.entries.is_empty()
                            {
                                ui.weak(text(ctx, "chat.automations.empty"));
                            }
                        });
                    if let Some(script) = &mut self.chat.automations.draft {
                        ui.separator();
                        ui.label(text(ctx, "chat.automations.name"));
                        ui.text_edit_singleline(&mut script.title);
                        egui::ScrollArea::vertical()
                            .id_salt("automation-parameters")
                            .max_height(260.)
                            .show(ui, |ui| {
                                for parameter in script.parameters.values_mut() {
                                    ui.horizontal(|ui| {
                                        ui.label(&parameter.label);
                                        match &mut parameter.value {
                                            ParameterValue::Number(value) => {
                                                ui.add(egui::DragValue::new(value).speed(0.1));
                                            }
                                            ParameterValue::Boolean(value) => {
                                                ui.checkbox(value, "");
                                            }
                                            ParameterValue::Text(value) => {
                                                ui.text_edit_singleline(value);
                                            }
                                        }
                                    });
                                }
                            });
                        ui.horizontal(|ui| {
                            if ui.button(text(ctx, "chat.automations.save")).clicked() {
                                action = Some(Action::Save);
                            }
                            if ui
                                .add_enabled(
                                    self.chat.automations.selected.is_some(),
                                    egui::Button::new(text(ctx, "chat.automations.remove")),
                                )
                                .clicked()
                            {
                                action = Some(Action::Remove);
                            }
                            if ui.button(text(ctx, "chat.automations.run")).clicked() {
                                action = Some(Action::Run);
                            }
                        });
                    }
                });
                if busy {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(text(ctx, "chat.automations.working"));
                        if ui.button(text(ctx, "chat.cancel")).clicked() {
                            action = Some(Action::Cancel);
                        }
                    });
                }
                if let Some(notice) = &self.chat.automations.notice {
                    ui.label(notice);
                }
            });
        self.chat.automations.open = open;
        if !open {
            if let Some(job) = &self.chat.automations.job {
                job.cancel.store(true, Ordering::Release);
            }
        }
        if let Some(action) = action {
            if let Err(error) = self.automation_action(action, ctx) {
                self.chat.automations.notice = Some(error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn script() -> ScriptSource {
        serde_json::from_value(serde_json::json!({"sdk_version":1,"title":"Rectangle","source":"app.rectangle(params['name'],10,20,params['width'],7)","parameters":{
            "width":{"label":"Width (mm)","value":12.},
            "name":{"label":"Name","value":"'); raise ValueError('not code') # 雪"}}})).unwrap()
    }
    fn settle(app: &mut Studio, ctx: &egui::Context) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while app.chat.automations.busy() && std::time::Instant::now() < deadline {
            app.poll_chat_automations(ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !app.chat.automations.busy(),
            "Automation worker did not finish"
        );
    }
    fn fixture_app(ctx: &egui::Context, dir: &std::path::Path) -> Studio {
        let mut app = Studio::initialize(ctx, false, None);
        app.preferences_path = dir.join("settings.json");
        app
    }
    #[test]
    fn native_storage_actions_never_execute_or_save_the_project() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let mut app = fixture_app(&ctx, dir.path());
        let before = app.doc.clone();
        let mut artifact = script();
        artifact.source = "raise ValueError('must stay inert')".into();
        app.chat.conversations[0].last_script = Some(artifact.clone());
        app.automation_action(Action::Latest, &ctx).unwrap();
        app.automation_action(Action::Reload, &ctx).unwrap();
        settle(&mut app, &ctx);
        app.automation_action(Action::Save, &ctx).unwrap();
        settle(&mut app, &ctx);
        assert!(app.chat.automations.notice.is_none());
        assert_eq!(app.chat.automations.snapshot.entries.len(), 1);
        assert!(app.chat.automations.selected.is_some());
        app.chat.automations.draft.as_mut().unwrap().title = "Renamed".into();
        app.automation_action(Action::Save, &ctx).unwrap();
        settle(&mut app, &ctx);
        assert_eq!(app.chat.automations.snapshot.entries.len(), 1);
        let selected = app.chat.automations.selected.clone().unwrap();
        assert_eq!(
            app.chat.automations.snapshot.entries[&selected].title,
            "Renamed"
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        let mut reopened = fixture_app(&ctx, dir.path());
        reopened.automation_action(Action::Reload, &ctx).unwrap();
        settle(&mut reopened, &ctx);
        assert_eq!(reopened.doc, before);
        assert_eq!(reopened.chat.automations.snapshot.entries.len(), 1);
        reopened
            .automation_action(Action::Select(selected), &ctx)
            .unwrap();
        reopened.automation_action(Action::Remove, &ctx).unwrap();
        settle(&mut reopened, &ctx);
        assert!(reopened.chat.automations.snapshot.entries.is_empty());
        let mut after_remove = fixture_app(&ctx, dir.path());
        after_remove
            .automation_action(Action::Reload, &ctx)
            .unwrap();
        settle(&mut after_remove, &ctx);
        assert!(after_remove.chat.automations.snapshot.entries.is_empty());
        assert_eq!(after_remove.doc, before);
        assert!(after_remove.history.undo.is_empty());
        assert!(after_remove.chat.job.is_none());
        assert_eq!(app.doc, before);
        assert!(!dir.path().join("settings.json").exists());
    }
    #[test]
    fn late_cancelled_or_selection_changed_run_never_publishes() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        for mode in 0..4 {
            let mut app = fixture_app(&ctx, dir.path());
            let peer = app.doc.add(
                "Peer",
                crate::document::Geometry::Rectangle,
                [60., 60.],
                [10., 10.],
            );
            let before = app.doc.clone();
            let mut proposal = before.clone();
            proposal.add(
                "Unpublished",
                crate::document::Geometry::Rectangle,
                [1., 2.],
                [3., 4.],
            );
            let context = RunContext {
                epoch: app.chat.epoch,
                revision: app.revision,
                selection: vec![],
                conversation: 0,
            };
            let (tx, rx) = mpsc::sync_channel(1);
            let cancel = Arc::new(AtomicBool::new(mode == 0));
            tx.send(Ok(Output::Prepared(
                Box::new(crate::assistant::application::ApplicationProposal {
                    document: proposal,
                    selection: None,
                    notices: vec![],
                }),
                script(),
            )))
            .unwrap();
            app.chat.automations.job = Some(Job {
                cancel,
                context: Some(context),
                rx,
            });
            match mode {
                1 => app.revision += 1,
                2 => app.chat.epoch += 1,
                3 => app.select_single(Some(peer)),
                _ => {}
            }
            app.poll_chat_automations(&ctx);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert!(app.chat.automations.notice.is_some());
        }
    }
    #[test]
    #[ignore = "Requires pinned real Python worker"]
    fn real_saved_automation_parameters_run_offline_with_exact_history_and_no_injection() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let mut app = fixture_app(&ctx, dir.path());
        // No configured provider: Run uses the local worker, not another model call.
        app.preferences.assistant.chat.connections.clear();
        app.chat.conversations[0].last_script = Some(script());
        app.automation_action(Action::Latest, &ctx).unwrap();
        app.automation_action(Action::Reload, &ctx).unwrap();
        settle(&mut app, &ctx);
        app.automation_action(Action::Save, &ctx).unwrap();
        settle(&mut app, &ctx);
        let before = app.doc.clone();
        app.automation_action(Action::Run, &ctx).unwrap();
        settle(&mut app, &ctx);
        let first = app.doc.clone();
        assert_eq!(
            first.objects.len(),
            before.objects.len() + 1,
            "{:?}",
            app.chat.automations.notice
        );
        let object = first.objects.last().unwrap();
        assert_eq!(object.bounds().width(), 12.);
        assert!(object.name.contains("raise ValueError"));
        assert!(object.name.ends_with('雪'));
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, first);
        app.undo_action();
        app.chat
            .automations
            .draft
            .as_mut()
            .unwrap()
            .parameters
            .get_mut("width")
            .unwrap()
            .value = ParameterValue::Number(22.);
        app.automation_action(Action::Run, &ctx).unwrap();
        settle(&mut app, &ctx);
        assert_eq!(app.doc.objects.last().unwrap().bounds().width(), 22.);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.chat
            .automations
            .draft
            .as_mut()
            .unwrap()
            .source
            .push_str("\nraise ValueError('rollback')");
        app.automation_action(Action::Run, &ctx).unwrap();
        settle(&mut app, &ctx);
        assert_eq!(app.doc, before);
        assert!(app
            .chat
            .automations
            .notice
            .as_ref()
            .unwrap()
            .contains("rollback"));
    }
}
