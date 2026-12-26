//! Native report surface; immutable opt-in content snapshots, no email transport.
use super::*;
use crate::diagnostics::{
    self,
    report::{ExportJob, Report},
    EventKind,
};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct FeedbackState {
    pub open: bool,
    show_check: bool,
    description: String,
    project: bool,
    conversation: bool,
    screenshot: bool,
    connection: bool,
    omit_machine_communication: bool,
    capture_started: Option<Instant>,
    capture_requested: bool,
    pending: Option<Report>,
    job: Option<ExportJob>,
    result: Option<Result<Option<PathBuf>, String>>,
    ai_signature: Option<[u64; 10]>,
    last_tool: Option<Tool>,
}
impl Studio {
    pub(super) fn open_feedback(&mut self) {
        if !self.feedback.open {
            self.finish_numeric_edit();
            self.feedback.open = true;
            self.feedback.result = None;
        }
    }
    /// The report dialog prepared by a connection test: outcome as the
    /// description, machine log and connection capture, nothing else.
    pub(super) fn open_connection_test_report(&mut self, description: String) {
        self.open_feedback();
        self.feedback.show_check = true;
        self.feedback.description = description;
        self.feedback.project = false;
        self.feedback.conversation = false;
        self.feedback.screenshot = false;
        self.feedback.connection = self.machine_ui.connection_capture.is_some();
        self.feedback.omit_machine_communication = false;
    }
    pub(super) fn observe_diagnostics(&mut self) {
        if !self.diagnostics.enabled() {
            self.feedback.ai_signature = None;
            self.feedback.last_tool = None;
            return;
        }
        if self.feedback.last_tool != Some(self.tool) {
            self.feedback.last_tool = Some(self.tool);
            let tool = match self.tool {
                Tool::Select => diagnostics::ToolName::Select,
                Tool::Pan => diagnostics::ToolName::Pan,
                Tool::Rectangle => diagnostics::ToolName::Rectangle,
                Tool::Circle => diagnostics::ToolName::Circle,
                Tool::Ellipse => diagnostics::ToolName::Ellipse,
                Tool::Cad | Tool::Drawing(_) => diagnostics::ToolName::Drawing,
            };
            self.diagnostics.record(EventKind::Tool { tool });
        }
        let conversation = &self.chat.conversations[self.chat.active];
        let (input, output, cached, reported) = conversation.usage.totals();
        let signature = [
            self.chat.epoch,
            self.chat.invocation,
            self.chat.active as u64,
            self.chat.job.is_some() as u64,
            self.chat.error.is_some() as u64,
            conversation.usage.requests.len() as u64,
            reported as u64,
            input,
            output,
            cached,
        ];
        if self.feedback.ai_signature != Some(signature) {
            self.feedback.ai_signature = Some(signature);
            self.diagnostics.record(EventKind::Ai {
                invocation: self.chat.invocation,
                busy: self.chat.job.is_some(),
                failed: self.chat.error.is_some(),
                calls: conversation.usage.requests.len(),
                reported_calls: reported,
                input,
                output,
                cached,
            });
        }
    }
    pub(super) fn feedback_report(&self, ctx: &egui::Context) -> Report {
        let conversation = &self.chat.conversations[self.chat.active];
        // Numeric projection only. Never serialize connection preferences or raw estimates.
        let turns: Vec<_> = conversation.stored_usage().iter().map(|(turn, usage)| {
            let calls: Vec<_> = usage.requests.iter().map(|request| serde_json::json!({
                "estimated_input_tokens":request.estimate.approximate_tokens,
                "system_bytes":request.estimate.system_bytes,"context_bytes":request.estimate.context_bytes,
                "history_bytes":request.estimate.history_bytes,"image_count":request.estimate.image_count,
                "image_bytes":request.estimate.image_bytes,"reported":request.reported,
                // Closed form only: the refused text is never part of a report.
                "reply_defect":request.rejected,
            })).collect();
            serde_json::json!({"turn_index":turn,"calls":calls})
        }).collect();
        Report {
            description: self.feedback.description.clone(),
            metadata: serde_json::json!({
                "schema":1,"report_id":format!("{}-{}",crate::BUILD_REVISION.trim(),diagnostics::unix_ms()),
                "captured_unix_ms":diagnostics::unix_ms(),"version":env!("CARGO_PKG_VERSION"),
                "build":crate::BUILD_REVISION.trim(),"os":std::env::consts::OS,"arch":std::env::consts::ARCH,
                "debug_mode":self.preferences.debug_mode,"debug_collector_running":self.diagnostics.enabled(),"renderer":"egui_glow",
                "display":{"locale":format!("{:?}",localization::locale(ctx)),"dark":ctx.style().visuals.dark_mode,"pixels_per_point":ctx.pixels_per_point(),"viewport_points":[ctx.screen_rect().width(),ctx.screen_rect().height()]},
                "document":{"schema":self.doc.version,"revision":self.revision,"objects":self.doc.objects.len(),"pages":self.doc.pages.len(),"jobs":self.doc.jobs.len(),"selected":self.selected_ids().len(),"dirty":self.dirty(),"undo":self.history.undo.len(),"redo":self.history.redo.len()},
                "ai_failures":self.chat.failures,
                "activity":{"ai_busy":self.chat.job.is_some(),"ai_error":self.chat.error.is_some(),"project_io_busy":self.project_io.is_busy(),"machine_busy":self.machine_busy()},
                "ai_usage":turns,
                "last_machine_diagnostic":self.machine_ui.last_diagnostic,
                // Same disclosure as the wire log: omitted together with it.
                "last_machine_incident":(!self.feedback.omit_machine_communication).then(||self.machine_ui.incident_report(ctx)).flatten(),
            }),
            capture: self.diagnostics.capture(),
            project: self.feedback.project.then(|| self.doc.clone()),
            conversation: self
                .feedback
                .conversation
                .then(|| conversation.messages.clone()),
            screenshot: None,
            machine_communication: if self.feedback.omit_machine_communication {
                None
            } else {
                self.machine_ui.wire_journal.snapshot()
            },
            connection: if self.feedback.connection {
                self.machine_ui
                    .connection_capture
                    .as_ref()
                    .and_then(|c| c.snapshot())
            } else {
                None
            },
        }
    }
    fn start_feedback_export(&mut self, ctx: &egui::Context, report: Report) {
        match ExportJob::start(report, ctx.clone()) {
            Ok(job) => self.feedback.job = Some(job),
            Err(error) => self.feedback.result = Some(Err(error)),
        }
    }
    pub(super) fn feedback_modal(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.feedback.job.as_ref().and_then(ExportJob::poll) {
            self.feedback.job = None;
            self.feedback.result = Some(result);
        }
        if !self.feedback.open {
            return;
        }
        let local_photo = self.bed_camera.private();
        if local_photo {
            self.feedback.screenshot = false;
            self.feedback.capture_started = None;
            self.feedback.pending = None;
        }
        if let Some(started) = self.feedback.capture_started {
            if !self.feedback.capture_requested {
                self.feedback.capture_requested = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::new(
                    "feedback455",
                )));
            }
            let image = ctx.input(|input| {
                input.events.iter().find_map(|event| {
                    if let egui::Event::Screenshot {
                        image, user_data, ..
                    } = event
                    {
                        if user_data
                            .data
                            .as_ref()
                            .and_then(|d| d.downcast_ref::<&str>())
                            == Some(&"feedback455")
                        {
                            return Some(image.clone());
                        }
                    }
                    None
                })
            });
            if let Some(image) = image {
                self.feedback.capture_started = None;
                if let Some(mut report) = self.feedback.pending.take() {
                    report.screenshot = Some(image);
                    self.start_feedback_export(ctx, report);
                }
            } else if started.elapsed() > Duration::from_secs(5)
                || ctx.input(|i| i.key_pressed(Key::Escape))
            {
                self.feedback.capture_started = None;
                self.feedback.pending = None;
                self.feedback.result =
                    Some(Err(localization::text(ctx, "feedback.capture_failed")));
            }
            ctx.request_repaint_after(Duration::from_millis(30));
            return;
        }
        if self.feedback.show_check {
            if let Some(report) = &self.machine_ui.last_check {
                let (close, feedback) = report.modal(ctx);
                if close || feedback {
                    self.feedback.show_check = false;
                    self.feedback.open = feedback;
                }
                return;
            }
        }
        let busy = self.feedback.job.is_some();
        if busy {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
        let mut export = false;
        let mut close = false;
        let response = egui::Modal::new(egui::Id::new("feedback-report"))
            .frame(form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(500.0_f32.min((ctx.screen_rect().width() - 48.).max(260.)));
                ui.heading(localization::text(ctx, "feedback.title"));
                ui.label(localization::text(ctx, "feedback.intro"));
                ui.add_space(8.);
                egui::ScrollArea::vertical()
                    .id_salt("feedback-scroll")
                    .max_height((ctx.screen_rect().height() - 230.).clamp(180., 540.))
                    .show(ui, |ui| {
                        ui.add_enabled_ui(!busy, |ui| {
                            ui.label(localization::text(ctx, "feedback.description"));
                            ui.add(
                                egui::TextEdit::multiline(&mut self.feedback.description)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(5)
                                    .char_limit(16 * 1024)
                                    .hint_text(localization::text(
                                        ctx,
                                        "feedback.description_hint",
                                    )),
                            );
                            ui.add_space(8.);
                            ui.strong(localization::text(ctx, "feedback.attachments"));
                            ui.checkbox(
                                &mut self.feedback.project,
                                localization::text(ctx, "feedback.project"),
                            );
                            ui.checkbox(
                                &mut self.feedback.conversation,
                                localization::text(ctx, "feedback.conversation"),
                            );
                            if local_photo {
                                ui.label(localization::text(ctx, "cam.private"));
                            } else {
                                ui.checkbox(
                                    &mut self.feedback.screenshot,
                                    localization::text(ctx, "feedback.screenshot"),
                                );
                            }
                            ui.add_enabled_ui(self.machine_ui.connection_capture.is_some(), |ui| {
                                ui.checkbox(
                                    &mut self.feedback.connection,
                                    localization::text(ctx, "feedback.connection"),
                                );
                            });
                            ui.small(localization::text(ctx, "feedback.connection_hint"));
                            if self.machine_ui.wire_journal.has_records() {
                                let mut include = !self.feedback.omit_machine_communication;
                                ui.checkbox(
                                    &mut include,
                                    localization::text(ctx, "feedback.machine_communication"),
                                );
                                self.feedback.omit_machine_communication = !include;
                                ui.small(localization::text(
                                    ctx,
                                    "feedback.machine_communication_hint",
                                ));
                            }
                            ui.small(localization::text(ctx, "feedback.content_warning"));
                        });
                        ui.add_space(8.);
                        ui.label(localization::text(
                            ctx,
                            if self.preferences.debug_mode {
                                "feedback.enabled"
                            } else {
                                "feedback.disabled"
                            },
                        ));
                        ui.collapsing(localization::text(ctx, "feedback.details"), |ui| {
                            ui.label(localization::text(ctx, "feedback.included"));
                            ui.small(format!(
                                "SparkLine {} · build {} · {} / {}",
                                env!("CARGO_PKG_VERSION"),
                                crate::BUILD_REVISION.trim(),
                                std::env::consts::OS,
                                std::env::consts::ARCH
                            ));
                        });
                        if let Some(result) = &self.feedback.result {
                            ui.separator();
                            match result {
                                Ok(Some(path)) => {
                                    ui.label(localization::text(ctx, "feedback.saved"));
                                    ui.add(egui::Label::new(path.to_string_lossy()).wrap());
                                }
                                Ok(None) => {
                                    ui.label(localization::text(ctx, "feedback.cancelled"));
                                }
                                Err(error) => {
                                    form_controls::error_details(ui, "feedback.failed", error);
                                }
                            }
                        }
                    });
                ui.separator();
                if busy {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(localization::text(ctx, "feedback.working"));
                    });
                }
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if busy {
                            if ui
                                .button(localization::text(ctx, "settings_cancel"))
                                .clicked()
                            {
                                if let Some(job) = &self.feedback.job {
                                    job.cancel();
                                }
                            }
                        } else {
                            export = ui
                                .add_enabled(
                                    !self.feedback.description.trim().is_empty()
                                        && self.feedback.description.len() <= 16 * 1024,
                                    egui::Button::new(localization::text(ctx, "feedback.save")),
                                )
                                .clicked();
                            close = ui.button(localization::text(ctx, "close")).clicked();
                        }
                    });
                });
            });
        if response.should_close() || close {
            if let Some(job) = &self.feedback.job {
                job.cancel();
            }
            self.feedback.open = false;
        }
        if export {
            self.feedback.result = None;
            let report = self.feedback_report(ctx);
            if self.feedback.screenshot {
                self.feedback.pending = Some(report);
                self.feedback.capture_started = Some(Instant::now());
                self.feedback.capture_requested = false;
                ctx.request_repaint();
            } else {
                self.start_feedback_export(ctx, report);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feedback_commits_the_focused_numeric_draft_before_opening() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |_| {});
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Sample", Geometry::Rectangle, [10., 20.], [30., 10.]);
        app.select_single(Some(id));
        let original = app.doc.clone();
        let x = app.doc.objects[0].bounds().x0;
        assert!(app.stage_test_translation(5.));
        assert_eq!(app.doc, original);

        assert!(app.dispatch_menu(&ctx, crate::native_menu::Action::Feedback));

        assert!(app.feedback.open);
        assert!(app.numeric_edit.is_none());
        assert_eq!(app.doc.objects[0].bounds().x0, x + 5.);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, original);
    }
    #[test]
    fn feedback_snapshot_preserves_document_and_excludes_unselected_content() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        app.doc.name = "PRIVATE PROJECT".into();
        app.chat.conversations[0].draft = "SECRET DRAFT".into();
        app.chat.conversations[0]
            .messages
            .push(crate::assistant::chat::ChatMessage {
                role: crate::assistant::chat::ChatRole::User,
                text: "PRIVATE CHAT".into(),
            });
        let before = app.doc.clone();
        let revision = app.revision;
        app.open_feedback();
        app.feedback.description = "A test problem".into();
        let report = app.feedback_report(&ctx);
        assert!(
            report.project.is_none()
                && report.conversation.is_none()
                && report.screenshot.is_none()
        );
        let json = report.metadata.to_string();
        for private in ["PRIVATE PROJECT", "SECRET DRAFT", "PRIVATE CHAT"] {
            assert!(!json.contains(private));
        }
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
        assert!(!app.artwork_clipboard_input_available(&ctx));
    }
    #[test]
    fn connection_snapshot_is_separately_opted_in_and_survives_runtime_drop() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        assert!(!app.machine_ui.capture_next_connection);
        assert!(!app.feedback.connection);
        app.machine_ui.connection_capture = Some(crate::machine::ConnectionCapture::new());
        assert!(app.feedback_report(&ctx).connection.is_none());
        app.feedback.connection = true;
        assert!(app.feedback_report(&ctx).connection.is_some());
        app.machine_ui.connection_capture = None;
        assert!(app.feedback_report(&ctx).connection.is_none());
        // No interruption: present as null, absent with the wire log.
        assert!(app.feedback_report(&ctx).metadata["last_machine_incident"].is_null());
        app.feedback.omit_machine_communication = true;
        assert!(app.feedback_report(&ctx).metadata["last_machine_incident"].is_null());
    }
    #[test]
    fn feedback_exports_wire_history_with_debug_off_and_respects_opt_out() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        assert!(!app.preferences.debug_mode);
        let profile = crate::machine::MachineProfile {
            id: "feedback-test".into(),
            name: "Test controller".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115_200,
            workspace_mm: [400., 400.],
            s_max: 1000,
            version_prefix: "1.1h".into(),
            coordinate_mode: crate::machine::CoordinateMode::ManualPositioning,
            origin: crate::machine::OriginCorner::LowerLeft,
            homing: crate::machine::HomingAssumption::Manual,
            control_lines: Default::default(),
        };
        for _ in 0..2 {
            let mut runtime = crate::machine::RuntimeHandle::connect_virtual_with_capture(
                profile.clone(),
                None,
                Some(&app.machine_ui.wire_journal),
            )
            .unwrap();
            let until = Instant::now() + Duration::from_secs(3);
            while runtime.poll().state != crate::machine::RuntimeState::Ready {
                assert!(Instant::now() < until, "{:?}", runtime.status().state);
                std::thread::sleep(Duration::from_millis(2));
            }
            runtime.disconnect().unwrap();
            while runtime.connection_alive() {
                assert!(Instant::now() < until);
                runtime.poll();
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        let temp = tempfile::tempdir().unwrap();
        let zip = temp.path().join("report.zip");
        let read = |include| {
            let report = app.feedback_report(&ctx);
            assert_eq!(report.machine_communication.is_some(), include);
            assert!(report.connection.is_none());
            crate::diagnostics::report::write_report(
                report,
                &zip,
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
            zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap()
        };
        let mut archive = read(true);
        let metadata: serde_json::Value =
            serde_json::from_reader(archive.by_name("report.json").unwrap()).unwrap();
        assert_eq!(metadata["debug_mode"], false);
        assert_eq!(metadata["attachments"]["machine_communication"], true);
        let trace: serde_json::Value =
            serde_json::from_reader(archive.by_name("machine-communication.json").unwrap())
                .unwrap();
        let records = trace["records"].as_array().unwrap();
        for session in [1, 2] {
            let records: Vec<_> = records.iter().filter(|r| r["session"] == session).collect();
            assert!(records.iter().all(|r| r["transport"] == "virtual"));
            assert_eq!(records[0]["event"], "opening");
            assert!(records
                .iter()
                .any(|r| r["event"] == "tx" && r["bytes_hex"] == "24490a"));
            assert!(records.iter().any(|r| r["event"] == "rx"));
            assert_eq!(records.last().unwrap()["event"], "closed");
        }
        assert!(archive.by_name("connection.json").is_err());
        drop(archive);
        app.feedback.omit_machine_communication = true;
        let report = app.feedback_report(&ctx);
        assert!(report.machine_communication.is_none());
        let omitted = temp.path().join("without-machine.zip");
        crate::diagnostics::report::write_report(
            report,
            &omitted,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        let mut archive = zip::ZipArchive::new(std::fs::File::open(omitted).unwrap()).unwrap();
        assert!(archive.by_name("machine-communication.json").is_err());
    }

    #[test]
    fn feedback_renders_both_locales_themes_without_document_changes() {
        for language in [
            crate::preferences::LanguagePreference::English,
            crate::preferences::LanguagePreference::Italian,
        ] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                super::super::typography::configure(&ctx);
                let mut app = Studio::initialize(&ctx, true, None);
                app.preferences.display.language = language;
                super::super::ui::apply_ui_preferences(&ctx, &app.preferences);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                app.open_feedback();
                let before = app.doc.clone();
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1000., 750.),
                        )),
                        ..Default::default()
                    },
                    |ctx| app.feedback_modal(ctx),
                );
                assert_eq!(app.doc, before);
                assert!(app.feedback.open);
            }
        }
    }
}
