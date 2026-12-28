//! Optional local test bridge. Observations never authorize document or machine work.
use super::*;
mod capture;
mod wake;
pub(super) use capture::State as CaptureState;
use std::{collections::VecDeque, io::Read};
pub(super) use wake::State as WakeState;

const MAX_COMMAND_BYTES: u64 = 16 * 1024;

#[derive(Clone, Copy, serde::Serialize)]
pub(super) struct FrameObservation {
    pub cpu_ms: f32,
    pub transform_drag_active: bool,
}

#[derive(serde::Serialize)]
struct MotionFrame {
    app_pass: u64,
    cpu_ms: f32,
}

#[derive(Default)]
pub(super) struct MotionFrames {
    saw_movement: bool,
    recent: VecDeque<MotionFrame>,
}

impl MotionFrames {
    pub(super) fn mark_movement(&mut self) {
        self.saw_movement = true;
    }

    pub(super) fn record_previous_frame(&mut self, app_pass: u64, seconds: Option<f32>) {
        const LIMIT: usize = 64;
        if !std::mem::take(&mut self.saw_movement) {
            return;
        }
        let Some(seconds) = seconds.filter(|seconds| seconds.is_finite() && *seconds >= 0.) else {
            return;
        };
        if self.recent.len() == LIMIT {
            self.recent.pop_front();
        }
        self.recent.push_back(MotionFrame {
            app_pass,
            cpu_ms: seconds * 1000.,
        });
    }
}

#[derive(Default)]
pub(super) struct CameraMotionFrames {
    pan: MotionFrames,
    zoom: MotionFrames,
}

impl CameraMotionFrames {
    pub(super) fn observe_change(&mut self, before: (f32, Vec2), after: (f32, Vec2)) {
        if before.0 != after.0 {
            self.zoom.mark_movement();
            self.pan.saw_movement = false;
        } else if before.1 != after.1 && !self.zoom.saw_movement {
            self.pan.mark_movement();
        }
    }

    pub(super) fn record_previous_frame(&mut self, app_pass: u64, seconds: Option<f32>) {
        self.pan.record_previous_frame(app_pass, seconds);
        self.zoom.record_previous_frame(app_pass, seconds);
    }
}

fn read_request(path: &std::path::Path) -> Result<Option<serde_json::Value>, String> {
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("Could not read diagnostic request: {error}")),
    };
    let mut bytes = Vec::new();
    file.take(MAX_COMMAND_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read diagnostic request: {error}"))?;
    if bytes.len() as u64 > MAX_COMMAND_BYTES {
        return Err("Diagnostic request exceeds 16 KiB".into());
    }
    let request: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| "Diagnostic request is incomplete or invalid JSON".to_owned())?;
    if !request.is_object()
        || !request["command"].is_string()
        || request
            .get("request_id")
            .is_some_and(|id| !id.is_null() && id.as_str().is_none_or(|s| s.len() > 128))
    {
        return Err("Invalid diagnostic request fields".into());
    }
    Ok(Some(request))
}

fn readonly_command(command: &str) -> bool {
    matches!(command, "status" | "document" | "capture")
}
fn known_command(command: &str) -> bool {
    readonly_command(command)
        || matches!(
            command,
            "resize"
                | "preview"
                | "verify"
                | "verify_show"
                | "objects"
                | "page_view"
                | "close_preview"
                | "fit"
                | "cancel_capture"
                | "open_dialog"
                | "close_dialog"
                | "preview_view"
                | "nesting_continue"
                | "nesting_calculate"
        )
}

fn write_status(directory: &std::path::Path, status: &serde_json::Value) {
    let pending = directory.join("status.pending.json");
    if let Ok(bytes) = serde_json::to_vec_pretty(status) {
        if std::fs::write(&pending, bytes).is_ok() {
            let _ = std::fs::rename(&pending, directory.join("status.json"));
        }
    }
}

impl Studio {
    pub(super) fn automation(
        &mut self,
        ctx: &egui::Context,
        previous_frame: Option<FrameObservation>,
    ) {
        self.automation_wake
            .maintain(ctx, self.automation.as_deref());
        self.service_automation(ctx, false, previous_frame);
        self.capture_frames(ctx);
    }

    pub(super) fn observe_preview_automation(&mut self, ctx: &egui::Context) {
        self.automation_wake
            .maintain(ctx, self.automation.as_deref());
        if self.automation.is_some() {
            self.service_automation(ctx, true, None);
            self.capture_frames(ctx);
        }
    }

    fn service_automation(
        &mut self,
        ctx: &egui::Context,
        child: bool,
        previous_frame: Option<FrameObservation>,
    ) {
        let Some(dir) = self.automation.clone() else {
            return;
        };
        let file = dir.join("command.json");
        let request = match read_request(&file) {
            Ok(Some(request)) => request,
            Ok(None) => return,
            Err(error) => {
                // Do not consume a partially written request. Producers should publish
                // an atomic rename and keep one outstanding correlated request.
                write_status(
                    &dir,
                    &serde_json::json!({"request_id":null,"diagnostic_error":error}),
                );
                return;
            }
        };
        let command = request["command"].as_str().unwrap();
        if child && !readonly_command(command) {
            ctx.request_repaint_of(egui::ViewportId::ROOT);
            return;
        }
        let error = if command == "capture" && self.bed_camera.private() {
            Some("Remove the camera photo before capturing a screenshot")
        } else if command == "capture"
            && request
                .get("when")
                .is_some_and(|v| !v.is_null() && v != "node_alignment")
        {
            Some("Unknown native capture condition")
        } else if !known_command(command) {
            Some("Unknown diagnostic command")
        } else if command == "page_view" {
            use crate::native_menu::{Action, Intent};
            let snapshot = self.menu_snapshot(ctx);
            let target = request["page"].as_u64();
            let action = if target.is_some() {
                Action::SelectPage
            } else {
                Action::ZoomIn
            };
            let item = snapshot
                .actions()
                .into_iter()
                .find(|i| i.action == Some(action) && i.enabled && i.target == target);
            if item.is_some_and(|i| {
                self.dispatch_menu_intent(
                    ctx,
                    Intent {
                        action,
                        target,
                        revision: i.revision,
                    },
                )
            }) {
                None
            } else {
                Some("Page navigation unavailable")
            }
        } else if command == "open_dialog" {
            self.open_diagnostic_dialog(ctx, &request).err()
        } else if command == "preview_view" {
            self.set_preview_view(ctx, &request).err()
        } else if command == "nesting_calculate" {
            // The Calculate button's own method; a result is never applied.
            (!self.start_nesting_search()).then_some("Nesting is not ready to calculate")
        } else if command == "nesting_continue" {
            // The report's own continue command; it never applies a layout.
            (!self.continue_nesting_without_outline_less(ctx))
                .then_some("Nesting shows no report it can continue from")
        } else {
            match command {
                "capture" => {
                    let viewport = if request["when"] == "node_alignment" {
                        egui::ViewportId::ROOT
                    } else if self.preview_open {
                        egui::ViewportId::from_hash_of("sparkline-native-preview")
                    } else {
                        egui::ViewportId::ROOT
                    };
                    match self.capture_state.begin(
                        &dir,
                        request["request_id"].as_str().map(str::to_owned),
                        viewport,
                    ) {
                        Ok(ticket) => {
                            if request["when"] == "node_alignment" {
                                self.capture_state.arm_alignment();
                            } else {
                                ctx.send_viewport_cmd_to(
                                    viewport,
                                    egui::ViewportCommand::Screenshot(ticket),
                                );
                            }
                        }
                        Err(error) => {
                            let _ = std::fs::remove_file(&file);
                            write_status(
                                &dir,
                                &self.automation_status(
                                    ctx,
                                    &request,
                                    Some(&error),
                                    previous_frame,
                                ),
                            );
                            return;
                        }
                    }
                }
                "cancel_capture" => self.capture_state.cancel(),
                "resize" => {
                    let id = if self.preview_open {
                        egui::ViewportId::from_hash_of("sparkline-native-preview")
                    } else {
                        egui::ViewportId::ROOT
                    };
                    if let (Some(w), Some(h)) =
                        (request["width"].as_f64(), request["height"].as_f64())
                    {
                        if w.is_finite()
                            && h.is_finite()
                            && (440. ..=3000.).contains(&w)
                            && (420. ..=2000.).contains(&h)
                        {
                            ctx.send_viewport_cmd_to(
                                id,
                                egui::ViewportCommand::InnerSize(Vec2::new(w as f32, h as f32)),
                            );
                        }
                    }
                }
                "status" | "document" => {}
                "verify" => self
                    .prepare_daily_action(ctx, super::daily_processing::PreparationAction::Verify),
                "objects" => self.reveal_tree(ctx, request["query"].as_str().unwrap_or_default()),
                "verify_show" => self.inspect_first_finding(ctx),
                "preview" => self.start_preview(ctx),
                "close_preview" => self.close_preview(ctx),
                "fit" => self.fit = true,
                // Same as Cancel: the draft is dropped, the document untouched.
                "close_dialog" => self.layer_editor = None,
                _ => unreachable!(),
            }
            None
        };
        let _ = std::fs::remove_file(&file);
        write_status(
            &dir,
            &self.automation_status(ctx, &request, error, previous_frame),
        );
    }

    /// Open a dialog through the entry point its button uses, so a capture
    /// can show it. Only the dialog's draft is ever changed here.
    fn open_diagnostic_dialog(
        &mut self,
        ctx: &egui::Context,
        request: &serde_json::Value,
    ) -> Result<(), &'static str> {
        use crate::document::LayerMode;
        use crate::native_menu::Action;

        // A visual preview only: never advance the profile's reminder date.
        if request["dialog"] == "welcome" {
            return self.preview_welcome(ctx);
        }
        if request["dialog"] == "support" {
            return self.preview_support();
        }

        // The parking window of the active device; it needs a configured device.
        if request["dialog"] == "parking" {
            return self
                .open_parking()
                .then_some(())
                .ok_or("Configure a device first");
        }

        // The Live window on a sample of the current document's plan.
        if request["dialog"] == "live" {
            let fraction = match request.get("fraction").filter(|value| !value.is_null()) {
                None => 0.4,
                Some(value) => value
                    .as_f64()
                    .filter(|value| (0. ..=1.).contains(value))
                    .ok_or("Invalid diagnostic Live fraction")?,
            };
            return self.show_live_sample(fraction);
        }

        // A sample file report for the preset list that `section: "presets"`
        // opens. It reads and writes nothing.
        if let Some(sample) = request.get("preset_file") {
            if request["section"] != "presets" {
                return Err("preset_file needs section presets");
            }
            if !sample
                .as_str()
                .is_some_and(|sample| super::preset_controls::review_file_outcome(ctx, sample))
            {
                return Err("Unknown diagnostic preset file sample");
            }
        }

        // Dialogs that the menu opens go through the menu dispatcher, with its
        // own admission rules. Only actions that open something are listed.
        // Dialogs without a menu entry open through the method their own
        // button calls.
        match request["dialog"].as_str() {
            Some("open_recent") => {
                return self.diagnostic_open_recent(ctx, request["section"].as_str());
            }
            // The built-in simulator only: this never opens a serial port.
            Some("machine_connection") => {
                return match request.get("section").and_then(|section| section.as_str()) {
                    #[cfg(debug_assertions)]
                    Some("air_off_timeout") => self.diagnostic_air_timeout(ctx),
                    Some("simulator") => self
                        .connect_simulator(ctx)
                        .map_err(|_| "The simulator could not be connected"),
                    Some("test") => {
                        self.start_connection_test(ctx);
                        Ok(())
                    }
                    Some("recheck") => self
                        .machine_ui
                        .recheck_connection()
                        .map_err(|_| "Recheck is available only while not ready"),
                    Some("disconnect") => self
                        .machine_ui
                        .request_disconnect()
                        .map_err(|_| "The connection could not be closed"),
                    _ => Err("Unknown diagnostic machine connection section"),
                };
            }
            Some("saved_positions") => {
                let opened = match request.get("section").and_then(|section| section.as_str()) {
                    None => self.open_position_manager(),
                    Some("device_changed") => self.open_position_manager_for_other_device(),
                    Some(_) => return Err("Unknown diagnostic saved positions section"),
                };
                return opened
                    .then_some(())
                    .ok_or("No active device owns saved positions");
            }
            #[cfg(debug_assertions)]
            Some("device_automation") => {
                if !self.can_edit_actions() {
                    return Err("No idle device available for automation settings");
                }
                self.edit_actions();
                return Ok(());
            }
            Some("saved_macros") => {
                if !self.open_macro_manager() {
                    return Err("The machine is busy; macros are unavailable");
                }
                return match request.get("section").and_then(|section| section.as_str()) {
                    None => Ok(()),
                    Some("confirm_remove") => self
                        .ask_first_macro_removal()
                        .then_some(())
                        .ok_or("There is no saved macro to remove"),
                    Some("confirm_run") => self
                        .ask_first_program_macro_run(ctx)
                        .then_some(())
                        .ok_or("No saved program macro and active device can ask to run"),
                    Some("save_refused") => self
                        .show_macro_save_refusal()
                        .then_some(())
                        .ok_or("The diagnostic macro was not refused"),
                    Some(_) => Err("Unknown diagnostic macro section"),
                };
            }
            // The menu entry opens the system file chooser, so this dialog
            // only shows the states that follow it.
            Some("export_svg") => {
                return request["section"]
                    .as_str()
                    .is_some_and(|section| self.show_source_svg_export_state(section))
                    .then_some(())
                    .ok_or("Unknown diagnostic SVG export section");
            }
            Some("import_artwork") => {
                return request["section"]
                    .as_str()
                    .is_some_and(|section| {
                        self.show_artwork_import_state(section, request["path"].as_str())
                    })
                    .then_some(())
                    .ok_or("Unknown diagnostic import section");
            }
            // The assistant panel. `send` writes the draft and presses Send: a real
            // request to the configured connection with the open document as its
            // context, so it belongs to the development copy and synthetic documents.
            Some("chat") => {
                self.chat.visible = true;
                return match request.get("section").and_then(|section| section.as_str()) {
                    None => Ok(()),
                    Some("new") => self
                        .new_chat_conversation()
                        .then_some(())
                        .ok_or("The chat cannot start a conversation now"),
                    Some("send") => {
                        let text = request["text"]
                            .as_str()
                            .filter(|text| !text.trim().is_empty())
                            .ok_or("chat send needs text")?;
                        self.diagnostic_send_chat(ctx, text, request["disclose"] == true)
                    }
                    Some("retry") => {
                        if !self.can_retry_chat() {
                            return Err("The chat shows no turn it can retry");
                        }
                        self.retry_chat(ctx);
                        Ok(())
                    }
                    Some("received") => self
                        .reveal_chat_rejected_reply()
                        .then_some(())
                        .ok_or("The chat shows no refused reply"),
                    Some(_) => Err("Unknown diagnostic chat section"),
                };
            }
            Some("text_editor") => {
                let section = request.get("section").and_then(|section| section.as_str());
                // The browser opens over a draft already showing, whose fonts
                // have had time to load.
                if section != Some("font_browser") || self.text_editor.is_none() {
                    self.open_text_editor_at(false, [20.0, 20.0]);
                    if let Some(text) = request["text"].as_str() {
                        self.set_text_draft(text.to_owned());
                    }
                }
                return match section {
                    None => Ok(()),
                    Some("font_browser") => self
                        .show_text_font_browser()
                        .then_some(())
                        .ok_or("The text editor did not open"),
                    Some("presets") => self
                        .reveal_text_presets()
                        .then_some(())
                        .ok_or("The text editor did not open"),
                    Some(_) => Err("Unknown diagnostic text editor section"),
                };
            }
            Some("live_shape") => {
                // The panel of a just-drawn shape, shown for an existing native
                // rectangle, circle or regular polygon. `capsule` and `ring`
                // change the document through the panel's own proposal.
                let id = request
                    .get("select")
                    .and_then(|ids| ids.as_array())
                    .and_then(|ids| ids.first())
                    .and_then(|id| id.as_u64())
                    .ok_or("Invalid diagnostic selection")?;
                let section = match request.get("section").and_then(|section| section.as_str()) {
                    Some(
                        "round" | "capsule" | "ring" | "sector" | "spiral" | "rosette" | "gear"
                        | "star_step",
                    )
                    | None => request.get("section").and_then(|section| section.as_str()),
                    Some(_) => return Err("Unknown diagnostic live shape section"),
                };
                return self
                    .reveal_live_shape(id, section)
                    .then_some(())
                    .ok_or("The shape does not offer this live shape panel");
            }
            Some("node_refine") => {
                // Node mode on one object, all nodes selected, selection menu
                // open. `section` runs one refinement through its own request; the two
                // reductions open their preview and `apply` presses its Apply.
                // `nodes` narrows the selection to those indices of the first contour.
                let id = request
                    .get("select")
                    .and_then(|ids| ids.as_array())
                    .and_then(|ids| ids.first())
                    .and_then(|id| id.as_u64())
                    .ok_or("Invalid diagnostic selection")?;
                let section = request.get("section").and_then(|section| section.as_str());
                let nodes: Option<Vec<usize>> = request
                    .get("nodes")
                    .and_then(|nodes| nodes.as_array())
                    .map(|nodes| {
                        nodes
                            .iter()
                            .filter_map(|index| index.as_u64())
                            .map(|index| index as usize)
                            .collect()
                    });
                return self
                    .reveal_node_refine(ctx, id, section, nodes.as_deref())
                    .then_some(())
                    .ok_or("Node mode did not open or the refinement is unknown");
            }
            Some("separate_contours") => {
                // The Paths menu action on one selected object.
                let id = request
                    .get("select")
                    .and_then(|ids| ids.as_array())
                    .and_then(|ids| ids.first())
                    .and_then(|id| id.as_u64())
                    .ok_or("Invalid diagnostic selection")?;
                self.select_single(Some(id));
                return self
                    .dispatch_menu(ctx, Action::SeparateContours)
                    .then_some(())
                    .ok_or("The menu did not accept Separate contours");
            }
            Some("arrangement") => {
                // The Align and distribute panel on every selectable object.
                // `section` presses an exact-spacing button: it changes the
                // document through the button's own command.
                self.dispatch_menu(ctx, Action::SelectAll);
                self.open_arrangement_panel();
                if !self.arrangement_panel_open {
                    return Err("The arrangement panel did not open");
                }
                let axis = match request.get("section").and_then(|section| section.as_str()) {
                    None => return Ok(()),
                    Some("gap_x") => crate::commands::Axis::Horizontal,
                    Some("gap_y") => crate::commands::Axis::Vertical,
                    Some(_) => return Err("Unknown diagnostic arrangement section"),
                };
                let gap = request
                    .get("gap")
                    .and_then(|gap| gap.as_f64())
                    .filter(|gap| gap.is_finite() && *gap >= 0.0)
                    .ok_or("Invalid diagnostic gap")?;
                let single_line = request["single_line"] == true;
                self.press_exact_gap(axis, gap, single_line);
                return Ok(());
            }
            Some("code_editor") => {
                let kind = match request.get("kind").and_then(|kind| kind.as_str()) {
                    None | Some("qr") => crate::generators::CodeKind::Qr,
                    Some("barcode") => crate::generators::CodeKind::Code128,
                    Some(_) => return Err("Unknown diagnostic code kind"),
                };
                // The same entry the placement click uses; nothing is applied.
                self.open_code_editor_at(kind, Some([20.0, 20.0]));
                return match request.get("section").and_then(|section| section.as_str()) {
                    None => self
                        .code_editor_open()
                        .then_some(())
                        .ok_or("The code editor did not open"),
                    Some("presets") => self
                        .reveal_code_presets()
                        .then_some(())
                        .ok_or("The code editor did not open"),
                    Some(_) => Err("Unknown diagnostic code editor section"),
                };
            }
            _ => {}
        }
        let action = match request["dialog"].as_str() {
            Some("layer_editor") => None,
            Some("settings") => Some(Action::Settings),
            Some("advanced_duplicate") => Some(Action::AdvancedDuplicate),
            Some("devices") => Some(Action::Devices),
            Some("optimization") => Some(Action::Optimization),
            // Needs a selection of vector objects, like its menu entry.
            Some("effects") => Some(Action::Effects),
            // Needs one selected image, like its menu entry.
            Some("image_editor") => Some(Action::EditImage),
            // Needs a selection of vector objects, like its menu entry.
            Some("offset") => Some(Action::Offset),
            // Needs a selection of vector objects; `section` picks a corner style.
            Some("corners") => Some(Action::Corners),
            // Both need exactly two selected shapes.
            Some("blend") => Some(Action::Blend),
            Some("pattern") => Some(Action::PatternAlongPath),
            // Needs two or more selected shapes, like its menu entry.
            Some("boolean") => Some(Action::BooleanUnion),
            Some("calibration") => Some(Action::Calibration),
            Some("code_generator") => Some(Action::CodeGenerator),
            Some("box_designer") => Some(Action::BoxDesigner),
            Some("nesting") => Some(Action::Nesting),
            Some("reference_sheets") => Some(Action::ReferenceSheets),
            Some("symbols") => Some(Action::Symbols),
            Some("measurement") => Some(Action::Measurement),
            Some("page_settings") => Some(Action::PageSettings),
            Some("divide_page") => Some(Action::DividePage),
            Some("job_page_defaults") => Some(Action::JobPageDefaults),
            Some("export_pdf") => Some(Action::ExportPdf),
            Some("about") => Some(Action::About),
            Some("updates") => Some(Action::SoftwareUpdates),
            _ => return Err("Unknown diagnostic dialog"),
        };
        // An open Job settings window takes its notes draft or its Apply here:
        // the menu that opened it is disabled while the window is up.
        if action == Some(Action::JobPageDefaults) {
            let notes = request.get("notes").and_then(|notes| notes.as_str());
            let apply = request["section"] == "apply";
            if (notes.is_some() || apply) && self.show_job_settings_notes(notes, apply) {
                return Ok(());
            }
        }
        // Measure already open: a probe point reads a side without reopening it.
        if action == Some(Action::Measurement) && self.measure_editor.is_some() {
            if let Some(ends) = request.get("side").filter(|value| !value.is_null()) {
                let ends: [[f64; 2]; 2] = serde_json::from_value(ends.clone())
                    .ok()
                    .filter(|ends: &[[f64; 2]; 2]| {
                        ends.iter().flatten().all(|value| value.is_finite())
                    })
                    .ok_or("Invalid diagnostic Measure side")?;
                return self
                    .show_measure_sample_side(ends)
                    .then_some(())
                    .ok_or("The diagnostic Measure side has no length");
            }
            if let Some(at) = request.get("hover").filter(|value| !value.is_null()) {
                let at: [f64; 2] = serde_json::from_value(at.clone())
                    .ok()
                    .filter(|at: &[f64; 2]| at.iter().all(|value| value.is_finite()))
                    .ok_or("Invalid diagnostic Measure point")?;
                return self
                    .show_measure_side(
                        at,
                        request["pin"] == true,
                        request.get("mode").and_then(|mode| mode.as_str()),
                    )
                    .then_some(())
                    .ok_or("Unknown diagnostic Measure mode");
            }
        }
        if let Some(action) = action {
            // Some dialogs act on the selection; selecting is not a document change.
            if request["select_all"] == true {
                self.dispatch_menu(ctx, Action::SelectAll);
            }
            // Or exactly the listed objects, kept to what Select all could select.
            if let Some(ids) = request.get("select").and_then(|ids| ids.as_array()) {
                let wanted: Vec<u64> = ids.iter().filter_map(|id| id.as_u64()).collect();
                if wanted.len() != ids.len() {
                    return Err("Invalid diagnostic selection");
                }
                let wanted: std::collections::HashSet<_> = wanted.into_iter().collect();
                self.selection = self
                    .select_all_objects()
                    .filter(|object| wanted.contains(&object.id))
                    .map(|object| object.id)
                    .collect();
                self.selected = self.selection.iter().next().copied();
            }
            // Send what a click on the current menu would send, so an item
            // bound to a target or revision is admitted the same way.
            let snapshot = self.menu_snapshot(ctx);
            let items = snapshot.actions();
            // An action can appear in several menus; any enabled entry admits it.
            let mut entries = items.iter().filter(|item| item.action == Some(action));
            let first = entries
                .next()
                .ok_or("The current menu has no entry for the dialog")?;
            let item = std::iter::once(first)
                .chain(entries)
                .find(|item| item.enabled)
                .ok_or("The dialog is disabled in the current state")?;
            let intent = crate::native_menu::Intent {
                action,
                target: item.target,
                revision: item.revision,
            };
            if !self.dispatch_menu_intent(ctx, intent) {
                return Err("The menu dispatcher refused the dialog");
            }
            if action == Action::Nesting {
                let present = |key: &str| request.get(key).filter(|value| !value.is_null());
                let quantity = present("quantity")
                    .map(|value| {
                        value
                            .as_u64()
                            .and_then(|quantity| u32::try_from(quantity).ok())
                            .filter(|quantity| (1..=10_000).contains(quantity))
                            .ok_or("Invalid diagnostic nesting quantity")
                    })
                    .transpose()?;
                let keep_internal = present("keep_internal")
                    .map(|value| value.as_bool().ok_or("Invalid diagnostic nesting option"))
                    .transpose()?;
                let rotation = present("rotation")
                    .map(|value| {
                        serde_json::from_value(value.clone())
                            .map_err(|_| "Invalid diagnostic nesting rotation")
                    })
                    .transpose()?;
                let fill = present("fill")
                    .map(|value| value.as_bool().ok_or("Invalid diagnostic nesting option"))
                    .transpose()?;
                if (quantity.is_some()
                    || keep_internal.is_some()
                    || rotation.is_some()
                    || fill.is_some())
                    && !self.set_nesting_draft(quantity, keep_internal, rotation, fill)
                {
                    return Err("The Nesting editor did not open");
                }
            }
            if action == Action::BoxDesigner {
                if let Some(value) = request.get("polyhedron").filter(|v| !v.is_null()) {
                    if self.box_editor.is_none() && self.poly_editor.is_none() {
                        return Err("The Box Designer did not open");
                    }
                    let design = serde_json::from_value(value.clone())
                        .map_err(|_| "Invalid diagnostic polyhedron")?;
                    let progress = request
                        .get("progress")
                        .and_then(|p| p.as_f64())
                        .unwrap_or(1.);
                    if !(0.0..=1.0).contains(&progress) {
                        return Err("Invalid fold progress");
                    }
                    self.cancel_box_editor();
                    self.open_poly_editor(ctx, Some((design, progress)));
                    return Ok(());
                }
                // `carton`: true shows the folding-carton type; a definition
                // also loads it as the draft.
                if let Some(carton) = request
                    .get("carton")
                    .filter(|v| !v.is_null() && v.as_bool() != Some(false))
                {
                    self.cancel_box_editor();
                    self.open_carton_editor(ctx);
                    if request.get("carton_models").and_then(|v| v.as_bool()) == Some(true) {
                        self.carton_editor
                            .as_mut()
                            .ok_or("The Box Designer did not open")?
                            .open_model_choices = true;
                    }
                    if !carton.is_boolean() {
                        let definition = serde_json::from_value(carton.clone())
                            .map_err(|_| "Invalid diagnostic carton definition")?;
                        if !self.set_carton_draft(definition) {
                            return Err("The Box Designer did not open");
                        }
                    }
                    if let Some(fold) = request.get("carton_fold").filter(|v| !v.is_null()) {
                        let fold = fold
                            .as_f64()
                            .filter(|fold| (0.0..=1.0).contains(fold))
                            .ok_or("Invalid diagnostic carton fold")?;
                        if !self.set_carton_fold(fold as f32) {
                            return Err("The Box Designer did not open");
                        }
                    }
                }
            }
            if action == Action::BoxDesigner {
                if let Some(front) = request.get("front_height").filter(|v| !v.is_null()) {
                    let front = front
                        .as_f64()
                        .filter(|front| front.is_finite() && *front > 0.0)
                        .ok_or("Invalid diagnostic front height")?;
                    if !self.set_box_draft_slope(front) {
                        return Err("The Box Designer did not open");
                    }
                }
                if let Some(rise) = request.get("floor_rise").filter(|v| !v.is_null()) {
                    let rise = rise
                        .as_f64()
                        .filter(|rise| rise.is_finite() && *rise > 0.0)
                        .ok_or("Invalid diagnostic floor rise")?;
                    if !self.set_box_draft_tilt(rise) {
                        return Err("The Box Designer did not open");
                    }
                }
            }
            if action == Action::BoxDesigner {
                if let Some(on) = request.get("fullscreen").and_then(|v| v.as_bool()) {
                    self.set_box_fullscreen(ctx, on);
                }
                if let Some(layout) = request.get("wall_layout").filter(|v| !v.is_null()) {
                    let layout = serde_json::from_value(layout.clone())
                        .map_err(|_| "Invalid diagnostic wall layout")?;
                    if !self.set_box_draft_layout(layout) {
                        return Err("The Box Designer did not open");
                    }
                }
                if let Some(openings) = request.get("lid_openings").filter(|v| !v.is_null()) {
                    let openings = serde_json::from_value(openings.clone())
                        .map_err(|_| "Invalid diagnostic lid openings")?;
                    let placement = match request.get("slot_placement") {
                        Some(value) => serde_json::from_value(value.clone())
                            .map_err(|_| "Invalid diagnostic slot placement")?,
                        None => Default::default(),
                    };
                    if !self.set_box_draft_openings(openings, placement) {
                        return Err("The Box Designer did not open");
                    }
                }
                if let Some(size) = request.get("box_size").filter(|v| !v.is_null()) {
                    let size: [f64; 2] = serde_json::from_value(size.clone())
                        .map_err(|_| "Invalid diagnostic box size")?;
                    if !self.set_box_draft_size(size) {
                        return Err("The Box Designer did not open");
                    }
                }
                if request.get("from_compartments").and_then(|v| v.as_bool()) == Some(true)
                    && !self.set_box_draft_from_compartments()
                {
                    return Err("The Box Designer refused sizing from compartments");
                }
                if let Some(usable) = request.get("split").filter(|v| !v.is_null()) {
                    let usable = usable
                        .as_f64()
                        .filter(|usable| usable.is_finite() && *usable >= 20.0)
                        .ok_or("Invalid diagnostic split size")?;
                    if !self.set_box_draft_split(usable) {
                        return Err("The Box Designer did not open");
                    }
                }
            }
            if action == Action::JobPageDefaults {
                let notes = request.get("notes").and_then(|notes| notes.as_str());
                let apply = request["section"] == "apply";
                if notes.is_some() || apply {
                    return self
                        .show_job_settings_notes(notes, apply)
                        .then_some(())
                        .ok_or("Job settings did not open");
                }
            }
            if action == Action::Measurement {
                if let Some(at) = request.get("hover").filter(|value| !value.is_null()) {
                    let at: [f64; 2] = serde_json::from_value(at.clone())
                        .ok()
                        .filter(|at: &[f64; 2]| at.iter().all(|value| value.is_finite()))
                        .ok_or("Invalid diagnostic Measure point")?;
                    return self
                        .show_measure_side(
                            at,
                            request["pin"] == true,
                            request.get("mode").and_then(|mode| mode.as_str()),
                        )
                        .then_some(())
                        .ok_or("Measure did not open");
                }
            }
            if action == Action::Settings {
                if let Some(section) = request.get("section").and_then(|section| section.as_str()) {
                    if !self.select_settings_section(section) {
                        return Err("Unknown diagnostic settings section");
                    }
                }
                if let Some(query) = request.get("query").and_then(|q| q.as_str()) {
                    self.filter_settings_draft(query);
                }
                return Ok(());
            }
            return match request.get("section").and_then(|section| section.as_str()) {
                None => Ok(()),
                Some("presets") if action == Action::Effects => self
                    .reveal_effect_presets()
                    .then_some(())
                    .ok_or("The Effects editor did not open"),
                Some("gallery") if action == Action::Effects => self
                    .reveal_effect_gallery()
                    .then_some(())
                    .ok_or("The Effects editor did not open"),
                Some(kind) if action == Action::Effects => self
                    .reveal_effect_example(kind)
                    .then_some(())
                    .ok_or("Unknown diagnostic effect, or the Effects editor did not open"),
                Some(style) if action == Action::Corners => self
                    .reveal_corner_style(style)
                    .then_some(())
                    .ok_or("Unknown diagnostic corner style"),
                Some("presets") if action == Action::EditImage => self
                    .reveal_image_presets()
                    .then_some(())
                    .ok_or("The Image editor did not open"),
                Some("presets") if action == Action::BoxDesigner => self
                    .reveal_box_presets()
                    .then_some(())
                    .ok_or("The Box Designer did not open"),
                Some(tab @ ("design" | "assembly" | "pieces" | "joints"))
                    if action == Action::BoxDesigner =>
                {
                    self.show_box_review(tab)
                        .then_some(())
                        .ok_or("The Box Designer did not open")
                }
                Some("presets") if action == Action::Calibration => self
                    .reveal_calibration_presets()
                    .then_some(())
                    .ok_or("The test editor did not open"),
                Some(page @ ("processing" | "sample")) if action == Action::Calibration => self
                    .show_calibration_page(page)
                    .then_some(())
                    .ok_or("The test editor did not open"),
                Some("invalid_range") if action == Action::Calibration => self
                    .show_calibration_invalid_range()
                    .then_some(())
                    .ok_or("The test editor did not open"),
                Some("first_side") if action == Action::Offset => self
                    .show_offset_first_side()
                    .then_some(())
                    .ok_or("The Offset panel did not open"),
                Some("presets") if action == Action::Offset => self
                    .reveal_offset_presets()
                    .then_some(())
                    .ok_or("The Offset panel did not open"),
                Some("lid") if action == Action::BoxDesigner => self
                    .show_box_lid_settings()
                    .then_some(())
                    .ok_or("The Box Designer did not open"),
                Some("lid_choices") if action == Action::BoxDesigner => self
                    .reveal_box_lid_choices()
                    .then_some(())
                    .ok_or("The Box Designer did not open"),
                Some("history") if action == Action::BoxDesigner => self
                    .reveal_box_history()
                    .then_some(())
                    .ok_or("The Box Designer did not open"),
                Some(section) if action == Action::Devices => self
                    .show_device_draft_step(ctx, section)
                    .then_some(())
                    .ok_or("Unknown diagnostic device step"),
                Some(section) if action == Action::ExportPdf => self
                    .show_pdf_export_state(section)
                    .then_some(())
                    .ok_or("Unknown diagnostic PDF export section"),
                Some("invalid_name") if action == Action::PageSettings => self
                    .show_page_settings_invalid_name(ctx)
                    .then_some(())
                    .ok_or("Page settings did not open"),
                Some(_) => Err("The dialog has no diagnostic sections"),
            };
        }
        let index = match request.get("layer") {
            None | Some(serde_json::Value::Null) => 0,
            Some(index) => index.as_u64().ok_or("Invalid diagnostic layer index")?,
        };
        let layer = self
            .doc
            .active_job_layers()
            .nth(usize::try_from(index).map_err(|_| "Invalid diagnostic layer index")?)
            .map(|layer| layer.id)
            .ok_or("Diagnostic layer index is out of range")?;
        let mode = match request.get("mode") {
            None | Some(serde_json::Value::Null) => None,
            Some(mode) => Some(match mode.as_str() {
                Some("line") => LayerMode::Line,
                Some("fill") => LayerMode::Fill,
                Some("image") => LayerMode::Image,
                _ => return Err("Unknown diagnostic layer mode"),
            }),
        };
        let tone = match request.get("tone") {
            None | Some(serde_json::Value::Null) => false,
            Some(tone) => tone.as_bool().ok_or("Invalid diagnostic tone flag")?,
        };
        self.open_layer_editor(layer);
        let editor = self
            .layer_editor
            .as_mut()
            .ok_or("The layer editor did not open")?;
        if let Some(mode) = mode {
            if !editor.set_draft_mode(mode, tone) {
                self.layer_editor = None;
                return Err("The draft rejected the diagnostic layer mode");
            }
        }
        if request["section"] == "presets" {
            editor.reveal_presets();
        } else if (request["section"] == "motifs" && !editor.open_motifs())
            || (request["section"] == "pattern_preview" && !editor.open_pattern_preview())
        {
            self.layer_editor = None;
            return Err("The draft has no pattern fill");
        }
        Ok(())
    }

    fn automation_status(
        &self,
        ctx: &egui::Context,
        request: &serde_json::Value,
        error: Option<&str>,
        previous_frame: Option<FrameObservation>,
    ) -> serde_json::Value {
        let preview_preparation = self.job.as_ref().and_then(|_| self.preview_progress.map(|progress| {
            serde_json::json!({"phase":format!("{:?}",progress.phase),"completed":progress.completed,"total":progress.total})
        }));
        serde_json::json!({
            "request_id":request.get("request_id"),
            "capture":self.capture_state.snapshot(),
            "node_input":self.node_input_observation(ctx),
            "diagnostic_error":error,
            "observer_error":self.automation_wake.error(),
            "observed_viewport":format!("{:?}",ctx.viewport_id()),
            "observed_unix_ms":std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok().map(|duration|duration.as_millis()),
            "frames":self.frames,"previous_frame":previous_frame,"preview_open":self.preview_open,
            "transform_motion_frames":self.transform_motion_frames.recent,
            "canvas_artwork_observation":self.canvas_artwork_observation,
            "camera_motion_frames":{
                "pan":self.camera_motion_frames.pan.recent,
                "zoom":self.camera_motion_frames.zoom.recent,
            },
            "preview_lifecycle":self.preview_lifecycle.snapshot(),
            "verification_open":self.verification.open,
            "verification_rows":self.current_report().map(|r|r.rows.len()),
            "daily_preview_key":self.daily.accepted.as_ref().map(|context|context.key.fingerprint()),
            "camera_view":[self.doc.active_page as f64,self.zoom as f64,self.offset.x as f64,self.offset.y as f64],
            "objects":self.doc.objects.len(),"selected":self.selected,"selection":self.selected_ids(),"tool":format!("{:?}",self.tool),
            "dirty":self.dirty(),"undo":self.history.undo.len(),"redo":self.history.redo.len(),"revision":self.revision,
            "preview_preparation":preview_preparation,"effects":self.effect_observation_snapshot(),
            "preview_last_observation":self.preview_observation.as_ref().map(|observation|observation.snapshot("adopted")).or_else(||self.preview_last_observation.clone()),
            "preview":self.preview.as_ref().map(|p|serde_json::json!({"moves":p.moves,"elapsed":p.elapsed,"plan_id":p.plan.id,"position":self.preview_time,"playing":self.preview_playing})),
            "engraving_areas": self.preferences.display.engraving_areas,
            "notice":self.notice,
            "preparation_error":self.daily_error_detail(),
            "chat":self.chat_observation(),
            "document":if request["command"].as_str()==Some("document"){Some(&self.doc)}else{None}
        })
    }
}

impl Studio {
    pub(super) fn capture_frames(&mut self, ctx: &egui::Context) {
        if self.bed_camera.private() {
            self.capture_state.cancel();
        }
        self.capture_state.poll();
        if let Some(delay) = self.capture_state.next_poll_delay() {
            ctx.request_repaint_after(delay);
        }
        let aligned = self.node_drag_active()
            && self
                .snap_feedback
                .is_some_and(|s| s.kind == crate::measurement::SnapKind::Alignment);
        if let Some((viewport, ticket)) = self.capture_state.trigger_alignment(aligned) {
            ctx.send_viewport_cmd_to(viewport, egui::ViewportCommand::Screenshot(ticket));
        }
        if self.automation.is_none() {
            return;
        }
        for event in ctx.input(|i| i.events.clone()) {
            if let egui::Event::Screenshot {
                viewport_id,
                user_data,
                image,
            } = event
            {
                self.capture_state
                    .frame(viewport_id, &user_data, image, ctx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn publish(dir: &std::path::Path, value: serde_json::Value) {
        let pending = dir.join("command.pending.json");
        std::fs::write(&pending, serde_json::to_vec(&value).unwrap()).unwrap();
        std::fs::rename(pending, dir.join("command.json")).unwrap();
    }

    #[test]
    fn completed_motion_frames_are_bounded_and_require_observed_movement() {
        let mut frames = MotionFrames::default();
        frames.record_previous_frame(0, Some(0.005));
        frames.mark_movement();
        frames.record_previous_frame(1, None);
        frames.record_previous_frame(2, Some(0.005));
        assert!(frames.recent.is_empty());
        for pass in 3..=70 {
            frames.mark_movement();
            frames.mark_movement();
            frames.record_previous_frame(pass, Some(0.008));
        }
        frames.record_previous_frame(71, Some(0.005));
        assert_eq!(frames.recent.len(), 64);
        assert_eq!(frames.recent.front().unwrap().app_pass, 7);
        assert_eq!(frames.recent.back().unwrap().app_pass, 70);
        assert_eq!(frames.recent.back().unwrap().cpu_ms, 8.);
    }
    #[test]
    fn camera_motion_records_zoom_only_when_the_frame_also_pans() {
        let mut frames = CameraMotionFrames::default();
        let origin = (1., Vec2::ZERO);
        let moved = (1., Vec2::new(5., 0.));
        let zoomed = (2., Vec2::new(12., 0.));
        frames.observe_change(origin, moved);
        frames.observe_change(moved, zoomed);
        frames.observe_change(zoomed, (2., Vec2::new(10., 0.)));
        frames.record_previous_frame(1, Some(0.005));
        assert!(frames.pan.recent.is_empty());
        assert_eq!(frames.zoom.recent.back().unwrap().cpu_ms, 5.);
        frames.observe_change(origin, moved);
        frames.record_previous_frame(2, None);
        frames.record_previous_frame(3, Some(0.005));
        assert!(frames.pan.recent.is_empty());
        frames.observe_change(origin, moved);
        frames.record_previous_frame(4, Some(0.004));
        assert_eq!(frames.pan.recent.back().unwrap().app_pass, 4);
    }

    #[test]
    fn motif815_library_is_draft_only_and_apply_is_one_undo_without_preferences_or_placement() {
        use crate::{
            document::LayerMode,
            fill::{pattern::Motif, FillMethod},
        };
        use egui::accesskit::{Action, ActionRequest, TreeUpdate};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, true, None);
        let temp = tempfile::tempdir().unwrap();
        app.preferences_path = temp.path().join("preferences.json");
        app.preferences.symbol_collection = "local".into();
        crate::preferences::save_preferences_atomic(&app.preferences_path, &app.preferences)
            .unwrap();
        let preferences = app.preferences.clone();
        app.doc = crate::document::Document::default();
        let _ = ctx.run(Default::default(), |_| {});
        let request = serde_json::json!({"dialog":"layer_editor","layer":0,"section":"motifs"});
        assert!(app.open_diagnostic_dialog(&ctx, &request).is_err());
        assert!(app.layer_editor.is_none());
        app.doc.layers[0]
            .update_primary_stage(|s| {
                s.mode = LayerMode::Fill;
                s.fill.method = FillMethod::Pattern;
                s.fill.angle_degrees = 28.;
                s.fill.pattern.size_mm = 17.;
                s.fill.pattern.gap_mm = 1.5;
            })
            .unwrap();
        let before = app.doc.clone();
        let frame = |app: &mut Studio, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1366., 768.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| app.layer_editor_modal(ctx),
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let click = |app: &mut Studio, key: &str| {
            let name = if matches!(key, "Local symbols" | "Local wedge") {
                key.to_string()
            } else {
                crate::app::localization::text(&ctx, key)
            };
            let mut last = Vec::new();
            for _ in 0..180 {
                let tree: TreeUpdate = frame(app, vec![]);
                if let Some((id, _)) = tree
                    .nodes
                    .iter()
                    .find(|(_, n)| n.label() == Some(&name) && !n.is_disabled())
                {
                    frame(
                        app,
                        vec![egui::Event::AccessKitActionRequest(ActionRequest {
                            action: Action::Click,
                            target: *id,
                            data: None,
                        })],
                    );
                    return;
                }
                last = tree
                    .nodes
                    .iter()
                    .filter_map(|(_, n)| n.label().map(str::to_owned))
                    .collect();
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("No active control for {key} in {last:?}");
        };
        let data=br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 20"><path d="M0 0 L10 0 L10 20 Z"/></svg>"#;
        crate::symbols::install_local_svg(
            &crate::symbols::SymbolCatalog::builtins(),
            &temp.path().join("symbols"),
            "Local wedge",
            data,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        app.open_diagnostic_dialog(&ctx, &request).unwrap();
        for _ in 0..3 {
            frame(&mut app, vec![]);
        }
        click(&mut app, "settings_cancel");
        click(&mut app, "motif.diamonds");
        click(&mut app, "Local symbols");
        click(&mut app, "Local wedge");
        click(&mut app, "motif.use");
        click(&mut app, "Local wedge");
        click(&mut app, "settings_cancel");
        click(&mut app, "settings_cancel");
        assert!(app.layer_editor.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        app.open_layer_editor(app.doc.active_layer_id());
        click(&mut app, "motif.diamonds");
        click(&mut app, "motif.arches");
        click(&mut app, "motif.use");
        for _ in 0..3 {
            frame(&mut app, vec![]);
        }
        assert_eq!(app.doc, before);
        assert_eq!(app.preferences, preferences);
        assert!(
            app.history.undo.is_empty()
                && app.symbol_placement.is_none()
                && app.symbol_browser.is_none()
        );
        click(&mut app, "layer_editor.apply");
        assert!(app.layer_editor.is_none(), "{}", app.notice);
        assert_eq!(app.history.undo.len(), 1);
        let result = app.doc.clone();
        let fill = &result.layers[0].program.stages()[0].recipe.fill;
        assert_eq!(fill.pattern.motif, Motif::Arches);
        assert_eq!(fill.pattern.size_mm, 17.);
        assert_eq!(fill.pattern.gap_mm, 1.5);
        assert_eq!(fill.angle_degrees, 28.);
        assert!(fill.pattern.svg.is_none() && fill.pattern.symbol.is_none());
        assert_eq!(result.objects, before.objects);
        assert_eq!(app.preferences, preferences);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, result);
    }

    #[test]
    fn short_windows_keep_dialogs_and_layer_preset_commands_inside_the_viewport() {
        for name in ["box", "carton", "feedback", "presets"] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, true, None);
            let _ = ctx.run(Default::default(), |_| {});
            match name {
                "box" => app.begin_box_editor(&ctx),
                "carton" => app.open_carton_editor(&ctx),
                "feedback" => app.open_feedback(),
                _ => app
                    .open_diagnostic_dialog(
                        &ctx,
                        &serde_json::json!({"dialog":"layer_editor","layer":0,"section":"presets"}),
                    )
                    .unwrap(),
            }
            for size in [egui::vec2(1366., 688.), egui::vec2(900., 450.)] {
                let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                for _ in 0..3 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ctx| match name {
                            "feedback" => app.feedback_modal(ctx),
                            "presets" => app.layer_editor_modal(ctx),
                            _ => app.box_window(ctx),
                        },
                    );
                }
                ctx.memory(|memory| {
                    let mut count = 0;
                    for layer in memory.areas().visible_layer_ids() {
                        if let Some(rect) = memory.area_rect(layer.id) {
                            if rect != screen && rect.width() > 150. && rect.height() > 65. {
                                assert!(screen.expand(1.).contains_rect(rect), "{name} {rect:?}");
                                count += 1;
                            }
                        }
                    }
                    assert!(count >= if name == "presets" { 2 } else { 1 }, "{name}");
                });
            }
        }
    }

    #[test]
    fn quality884_diagnostic_selection_respects_the_entered_group() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |_| {});
        let mut app = Studio::initialize(&ctx, false, None);
        for x in [10., 30., 50.] {
            app.doc.add(
                "Leaf",
                crate::document::Geometry::Rectangle,
                [x, 10.],
                [10., 10.],
            );
        }
        let parent = app
            .doc
            .create_group(app.doc.active_page, "Group", &[1, 2])
            .unwrap();
        app.group_scope = Some(parent);
        let before = app.doc.clone();
        let request = serde_json::json!({"dialog":"settings","select":[1,2,3,2]});
        app.open_diagnostic_dialog(&ctx, &request).unwrap();
        assert_eq!(app.selected_ids(), vec![1, 2]);
        assert_eq!(app.doc, before);
    }

    #[test]
    fn dialog_commands_open_a_draft_and_never_change_the_document_684() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, Some(dir.path().into()));
        // Menus stay disabled until the first frame has run.
        let _ = ctx.run(Default::default(), |_| {});
        let before = app.doc.clone();
        let send = |app: &mut Studio, request: serde_json::Value| {
            publish(dir.path(), request);
            app.automation(&ctx, None);
            let receipt: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.path().join("status.json")).unwrap())
                    .unwrap();
            receipt["diagnostic_error"].clone()
        };
        for (request, error) in [
            (
                serde_json::json!({"command":"open_dialog","dialog":"missing"}),
                "Unknown diagnostic dialog",
            ),
            (
                serde_json::json!({"command":"open_dialog","dialog":"layer_editor","layer":99}),
                "Diagnostic layer index is out of range",
            ),
            (
                serde_json::json!({"command":"open_dialog","dialog":"layer_editor","mode":"x"}),
                "Unknown diagnostic layer mode",
            ),
        ] {
            assert_eq!(send(&mut app, request), error);
            assert!(app.layer_editor.is_none());
        }
        for mode in ["line", "fill", "image"] {
            let request = serde_json::json!({
                "command":"open_dialog","dialog":"layer_editor","layer":0,"mode":mode,"tone":true
            });
            assert!(send(&mut app, request).is_null(), "{mode}");
            assert!(app.layer_editor.is_some());
            assert!(send(&mut app, serde_json::json!({"command":"close_dialog"})).is_null());
            assert!(app.layer_editor.is_none());
        }
        assert_eq!(
            send(&mut app, serde_json::json!({"command":"nesting_continue"})),
            "Nesting shows no report it can continue from"
        );
        assert_eq!(
            send(&mut app, serde_json::json!({"command":"nesting_calculate"})),
            "Nesting is not ready to calculate"
        );
        let text = serde_json::json!({
            "command":"open_dialog","dialog":"text_editor","section":"font_browser"
        });
        assert!(send(&mut app, text).is_null());
        assert!(app.text_editor.is_some());
        app.text_editor = None;
        let presets = serde_json::json!({
            "command":"open_dialog","dialog":"text_editor","section":"presets"
        });
        assert!(send(&mut app, presets).is_null());
        assert!(app.text_editor.is_some());
        app.text_editor = None;
        // Menu-opened dialogs take the menu's own intent; a section only
        // chooses what an open dialog shows.
        let settings = serde_json::json!({
            "command":"open_dialog","dialog":"settings","section":"layer_defaults"
        });
        assert_eq!(send(&mut app, settings), serde_json::Value::Null);
        assert!(app.settings_editor.is_some());
        app.settings_editor = None;
        let unknown = serde_json::json!({
            "command":"open_dialog","dialog":"settings","section":"missing"
        });
        assert_eq!(
            send(&mut app, unknown),
            "Unknown diagnostic settings section"
        );
        app.settings_editor = None;
        let about = serde_json::json!({
            "command":"open_dialog","dialog":"about","section":"x"
        });
        assert_eq!(
            send(&mut app, about),
            "The dialog has no diagnostic sections"
        );
        app.about_open = false;
        // The device step starts a draft only; the catalog is not saved.
        let device = serde_json::json!({
            "command":"open_dialog","dialog":"devices","section":"machine"
        });
        assert_eq!(send(&mut app, device), serde_json::Value::Null);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn export_and_page_sections_change_only_the_open_window() {
        // One fresh application per view: an open window disables the menus.
        for (dialog, section, expected) in [
            ("export_pdf", "selection", None),
            ("export_pdf", "progress", None),
            ("export_pdf", "error", None),
            ("export_pdf", "publishing", None),
            ("export_pdf", "cancelling", None),
            ("export_pdf", "done", None),
            ("export_pdf", "done_many", None),
            ("export_svg", "progress", None),
            ("export_svg", "publishing", None),
            ("export_svg", "cancelling", None),
            ("export_svg", "error", None),
            ("export_svg", "done", None),
            ("export_svg", "done_many", None),
            (
                "export_svg",
                "unknown",
                Some("Unknown diagnostic SVG export section"),
            ),
            ("page_settings", "invalid_name", None),
            (
                "export_pdf",
                "unknown",
                Some("Unknown diagnostic PDF export section"),
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, Some(dir.path().into()));
            // Document menus need one frame that reports a focused window.
            let _ = ctx.run(egui::RawInput::default(), |_| {});
            let before = app.doc.clone();
            publish(
                dir.path(),
                serde_json::json!({"command":"open_dialog","dialog":dialog,"section":section}),
            );
            app.automation(&ctx, None);
            let receipt: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.path().join("status.json")).unwrap())
                    .unwrap();
            assert_eq!(
                receipt["diagnostic_error"].as_str(),
                expected,
                "{dialog} {section}"
            );
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty() && app.job.is_none());
        }
    }

    #[test]
    fn preset_sections_open_the_test_and_offset_lists_without_changing_the_document() {
        // One fresh application per view: an open window disables the menus.
        for (dialog, section, select, expected) in [
            ("calibration", "presets", false, None),
            ("calibration", "invalid_range", false, None),
            ("calibration", "processing", false, None),
            ("calibration", "sample", false, None),
            ("offset", "presets", true, None),
            (
                "calibration",
                "unknown",
                false,
                Some("The dialog has no diagnostic sections"),
            ),
            (
                "offset",
                "unknown",
                true,
                Some("The dialog has no diagnostic sections"),
            ),
            (
                "offset",
                "presets",
                false,
                Some("The dialog is disabled in the current state"),
            ),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, Some(dir.path().into()));
            let id = app.doc.add(
                "Source",
                crate::document::Geometry::Rectangle,
                [10., 20.],
                [40., 25.],
            );
            // Document menus need one frame that reports a focused window.
            let _ = ctx.run(egui::RawInput::default(), |_| {});
            let before = app.doc.clone();
            let mut request =
                serde_json::json!({"command":"open_dialog","dialog":dialog,"section":section});
            if select {
                request["select"] = serde_json::json!([id]);
            }
            publish(dir.path(), request);
            app.automation(&ctx, None);
            let receipt: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.path().join("status.json")).unwrap())
                    .unwrap();
            assert_eq!(
                receipt["diagnostic_error"].as_str(),
                expected,
                "{dialog} {section} {select}"
            );
            if expected.is_none() {
                assert_eq!(app.calibration_editor.is_some(), dialog == "calibration");
                assert_eq!(app.offset_editor_open(), dialog == "offset");
            }
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty() && app.job.is_none());
        }
    }

    #[test]
    #[cfg(unix)]
    fn chat_sections_use_the_panel_entries_and_report_closed_facts_only() {
        let _guard = crate::assistant::chat_transport::test_request_guard();
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, Some(dir.path().into()));
        // A custom program that never answers in the reply format.
        let mut connection = crate::assistant::chat::ChatConnection::codex();
        connection.kind = crate::assistant::chat::ConnectionKind::CustomCli;
        connection.executable = "/bin/sh".into();
        connection.arguments = vec![
            "-c".into(),
            "input=$(cat); n=$(printf '%s' \"$input\" | grep -c '^Host reply rejection'); printf 'private prose %s' \"$n\"".into(),
        ];
        app.preferences.assistant.chat.connections = vec![connection.clone()];
        app.preferences.assistant.chat.default_connection_id = connection.id.clone();
        app.chat.connection_id = connection.id;
        let before = app.doc.clone();
        let send = |app: &mut Studio, request: serde_json::Value| {
            publish(dir.path(), request);
            app.automation(&ctx, None);
            let receipt: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.path().join("status.json")).unwrap())
                    .unwrap();
            assert!(!receipt.to_string().contains("private"), "{receipt}");
            receipt
        };
        let chat = |section: serde_json::Value| {
            let mut request = serde_json::json!({"command":"open_dialog","dialog":"chat"});
            if let Some(fields) = section.as_object() {
                request.as_object_mut().unwrap().extend(fields.clone());
            }
            request
        };
        let finish = |app: &mut Studio| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while app.chat.job.is_some() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "chat turn did not end"
                );
                app.poll_chat(&ctx);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        let opened = send(&mut app, chat(serde_json::Value::Null));
        assert!(opened["diagnostic_error"].is_null());
        assert_eq!(opened["chat"]["visible"], true);
        assert_eq!(opened["chat"]["messages"], 0);
        for (request, error) in [
            (
                serde_json::json!({"section":"missing"}),
                "Unknown diagnostic chat section",
            ),
            (
                serde_json::json!({"section":"send"}),
                "chat send needs text",
            ),
            (
                serde_json::json!({"section":"send","text":" "}),
                "chat send needs text",
            ),
            // Without consent the panel refuses, exactly as its Send button does.
            (
                serde_json::json!({"section":"send","text":"private request"}),
                "The chat did not send the message",
            ),
            (
                serde_json::json!({"section":"retry"}),
                "The chat shows no turn it can retry",
            ),
            (
                serde_json::json!({"section":"received"}),
                "The chat shows no refused reply",
            ),
        ] {
            assert_eq!(send(&mut app, chat(request))["diagnostic_error"], error);
        }
        assert!(app.chat.job.is_none());
        // Two corrections are not enough for this program: the error keeps its text.
        let sent = send(
            &mut app,
            chat(serde_json::json!({"section":"send","text":"private request","disclose":true})),
        );
        assert!(sent["diagnostic_error"].is_null(), "{sent}");
        assert_eq!(sent["chat"]["busy"], true);
        finish(&mut app);
        let failed = send(&mut app, chat(serde_json::json!({"section":"received"})));
        assert!(failed["diagnostic_error"].is_null(), "{failed}");
        assert_eq!(failed["chat"]["error"], true);
        assert_eq!(failed["chat"]["retry"], true);
        assert_eq!(failed["chat"]["received_reply"], true);
        assert_eq!(failed["chat"]["requests"], 3);
        assert_eq!(failed["chat"]["rejected_replies"], 3);
        assert_eq!(failed["chat"]["last_failure"], "invalid_reply");
        assert!(app.chat.rejected.as_ref().unwrap().reveal.get());
        // The repeated turn starts from the same request, without the corrections.
        assert!(
            send(&mut app, chat(serde_json::json!({"section":"retry"})))["diagnostic_error"]
                .is_null()
        );
        finish(&mut app);
        assert!(app.chat.error.is_some());
        assert_eq!(
            app.chat.conversations[app.chat.active].usage.requests.len(),
            6
        );
        let fresh = send(&mut app, chat(serde_json::json!({"section":"new"})));
        assert!(fresh["diagnostic_error"].is_null());
        assert_eq!(fresh["chat"]["messages"], 0);
        assert_eq!(fresh["chat"]["error"], false);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn saved_macros_command_opens_the_window_and_never_changes_the_document() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, Some(dir.path().into()));
        let before = app.doc.clone();
        assert!(!app.machine_ui.modal_open());
        publish(
            dir.path(),
            serde_json::json!({"command":"open_dialog","dialog":"saved_macros"}),
        );
        app.automation(&ctx, None);
        let receipt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("status.json")).unwrap())
                .unwrap();
        assert!(receipt["diagnostic_error"].is_null());
        assert!(app.machine_ui.modal_open());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty() && app.job.is_none());
        // A refusal can be shown; a run question needs a device and a macro.
        for (section, refused) in [
            ("save_refused", false),
            ("confirm_run", true),
            ("no_such_section", true),
        ] {
            let mut app = Studio::initialize(&ctx, true, Some(dir.path().into()));
            // A menu-opened state needs one frame before the next command.
            let _ = ctx.run(Default::default(), |_| {});
            publish(
                dir.path(),
                serde_json::json!({"command":"open_dialog","dialog":"saved_macros","section":section}),
            );
            app.automation(&ctx, None);
            let receipt: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.path().join("status.json")).unwrap())
                    .unwrap();
            assert_eq!(!receipt["diagnostic_error"].is_null(), refused, "{section}");
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty() && app.job.is_none());
        }
    }

    #[test]
    fn child_observations_reply_without_document_history_or_preview_commands_248() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, Some(dir.path().into()));
        let before = app.doc.clone();
        for command in ["status", "document", "capture"] {
            publish(
                dir.path(),
                serde_json::json!({"command":command,"request_id":command}),
            );
            app.observe_preview_automation(&ctx);
            let receipt: serde_json::Value =
                serde_json::from_slice(&std::fs::read(dir.path().join("status.json")).unwrap())
                    .unwrap();
            assert_eq!(receipt["request_id"], command);
            assert!(receipt["diagnostic_error"].is_null());
            assert_eq!(
                receipt["engraving_areas"],
                app.preferences.display.engraving_areas
            );
            if command == "document" {
                assert_eq!(
                    serde_json::from_value::<Document>(receipt["document"].clone()).unwrap(),
                    before
                );
            }
            assert!(!dir.path().join("command.json").exists());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty() && app.job.is_none() && !app.preview_open);
        }
        publish(
            dir.path(),
            serde_json::json!({"command":"fit","request_id":"root-owned"}),
        );
        app.fit = false;
        app.observe_preview_automation(&ctx);
        assert!(dir.path().join("command.json").exists());
        assert!(!app.fit);
        app.automation(&ctx, None);
        assert!(app.fit && !dir.path().join("command.json").exists());
        assert_eq!(app.doc, before);
    }
    #[test]
    fn incomplete_oversized_and_unknown_commands_never_execute_248() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("command.json");
        std::fs::write(&path, b"{\"command\":").unwrap();
        assert!(read_request(&path).is_err());
        assert!(path.exists());
        std::fs::write(&path, vec![b' '; MAX_COMMAND_BYTES as usize + 1]).unwrap();
        assert!(read_request(&path).unwrap_err().contains("16 KiB"));
        publish(
            dir.path(),
            serde_json::json!({"command":"status","request_id":true}),
        );
        assert!(read_request(&path).is_err());
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, Some(dir.path().into()));
        let before = app.doc.clone();
        publish(
            dir.path(),
            serde_json::json!({"command":"unrecognized","request_id":"unknown"}),
        );
        app.automation(&ctx, None);
        let receipt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("status.json")).unwrap())
                .unwrap();
        assert_eq!(receipt["request_id"], "unknown");
        assert_eq!(receipt["diagnostic_error"], "Unknown diagnostic command");
        assert_eq!(app.doc, before);
        assert!(app.job.is_none());
    }
    #[test]
    fn native_capture_receipt_is_correlated_and_does_not_mutate_document_or_history() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, Some(dir.path().into()));
        let before = app.doc.clone();
        publish(
            dir.path(),
            serde_json::json!({"command":"capture","request_id":"native-roundtrip"}),
        );
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            app.automation(
                ctx,
                Some(FrameObservation {
                    cpu_ms: 4.5,
                    transform_drag_active: true,
                }),
            );
        });
        let receipt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("status.json")).unwrap())
                .unwrap();
        assert_eq!(
            receipt["previous_frame"],
            serde_json::json!({"cpu_ms": 4.5, "transform_drag_active": true})
        );
        let ticket = output
            .viewport_output
            .values()
            .flat_map(|v| v.commands.iter())
            .find_map(|c| {
                if let egui::ViewportCommand::Screenshot(ticket) = c {
                    Some(ticket.clone())
                } else {
                    None
                }
            })
            .expect("capture must carry the correlation ticket through the viewport command");
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Screenshot {
                    viewport_id: egui::ViewportId::ROOT,
                    user_data: ticket,
                    image: std::sync::Arc::new(egui::ColorImage::new([4, 3], egui::Color32::WHITE)),
                }],
                ..Default::default()
            },
            |ctx| app.automation(ctx, None),
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.capture_state.snapshot()["phase"] == "encoding" {
            app.capture_state.poll();
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(app.capture_state.snapshot()["phase"], "complete");
        assert_eq!(
            app.capture_state.snapshot()["request_id"],
            "native-roundtrip"
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty() && app.job.is_none());
    }
    #[test]
    fn conditional_capture_waits_for_an_actual_node_alignment_drag() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, Some(dir.path().into()));
        let owner = app
            .doc
            .add("Edit", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.select_single(Some(owner));
        app.open_node_editor();
        app.snap = true;
        app.doc.snapping.alignment = true;
        app.doc.snapping.grid = false;
        let before = app.doc.clone();
        publish(
            dir.path(),
            serde_json::json!({"command":"capture","request_id":"node-condition","when":"node_alignment"}),
        );
        let first = ctx.run(egui::RawInput::default(), |ctx| app.automation(ctx, None));
        assert!(!first
            .viewport_output
            .values()
            .flat_map(|v| v.commands.iter())
            .any(|c| matches!(c, egui::ViewportCommand::Screenshot(_))));
        assert_eq!(app.capture_state.snapshot()["phase"], "armed");
        app.node_pointer(
            (0., 0.).into(),
            super::super::node_editor::NodePointerPhase::Down,
            false,
            false,
            0.1,
        );
        app.node_pointer(
            (19.8, 8.).into(),
            super::super::node_editor::NodePointerPhase::Move,
            false,
            false,
            0.1,
        );
        let ready = ctx.run(egui::RawInput::default(), |ctx| app.automation(ctx, None));
        assert!(ready
            .viewport_output
            .values()
            .flat_map(|v| v.commands.iter())
            .any(|c| matches!(c, egui::ViewportCommand::Screenshot(_))));
        assert_eq!(app.capture_state.snapshot()["phase"], "waiting");
        app.cancel_node_drag();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
