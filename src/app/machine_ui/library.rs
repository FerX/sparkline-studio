//! Saved macro library. Only the explicit play action dispatches a saved command.
use super::*;
use localization::text as tr;

#[derive(Default)]
pub(super) struct LibraryUi {
    pub(super) reviewing: bool,
    pub(super) editing: bool,
    log_open: bool,
    pub(super) active: Option<String>,
    editing_id: Option<String>,
    search: String,
    preview: Option<String>,
    error: Option<String>,
}

enum Action {
    Run,
    Edit,
    Duplicate,
    Delete,
    Preview,
    Move(String),
}

fn filtered(p: &MachinePreferences, query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    p.macros
        .iter()
        .enumerate()
        .filter(|(_, m)| m.name.to_lowercase().contains(&query))
        .map(|(i, _)| i)
        .collect()
}

impl Studio {
    fn persist_library(&mut self, next: MachinePreferences) -> bool {
        let m = &mut self.machine_ui;
        if m.preferences_error.is_some() {
            return false;
        }
        match m.preferences_store.save(&next) {
            Ok(()) => {
                m.preferences = next;
                m.library.error = None;
                true
            }
            Err(error) => {
                m.status = error.clone();
                m.library.error = Some(error);
                false
            }
        }
    }

    fn save_macro_edit(&mut self, ctx: &egui::Context) {
        let m = &mut self.machine_ui;
        if m.library.editing_id.is_none() && m.preferences.macros.len() >= 50 {
            m.library.error = Some(tr(ctx, "library.limit"));
            return;
        }
        let mut next = m.preferences.clone();
        let id = m.library.editing_id.clone().unwrap_or_else(|| {
            format!(
                "macro-{}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            )
        });
        let entry = CommandMacro {
            id: id.clone(),
            name: m.macro_name.trim().to_owned(),
            source: m.macro_source.clone(),
        };
        if let Err(error) = entry.validate() {
            m.status = error.clone();
            m.library.error =
                Some(super::super::machine_status::presentation(ctx, &error, None, None).summary);
            return;
        }
        if next
            .macros
            .iter()
            .any(|e| e.id != id && e.name.to_lowercase() == entry.name.to_lowercase())
        {
            m.library.error = Some(tr(ctx, "library.taken"));
            return;
        }
        if m.library.editing_id.is_some() {
            let Some(old) = next.macros.iter_mut().find(|e| e.id == id) else {
                return;
            };
            *old = entry;
        } else {
            next.macros.push(entry);
        }
        if self.persist_library(next) {
            let m = &mut self.machine_ui;
            m.library = LibraryUi {
                log_open: m.library.log_open,
                ..Default::default()
            };
            m.macro_name.clear();
            m.macro_source.clear();
            m.set_semantic_status(ctx, "machine.macro_saved", &[]);
        }
    }

    fn macro_editor(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, height: f32) {
        let m = &mut self.machine_ui;
        let top = ui.next_widget_position().y;
        let updating = m.library.editing_id.is_some();
        ui.strong(tr(
            ctx,
            if updating {
                "library.edit"
            } else {
                "library.new"
            },
        ));
        ui.horizontal_wrapped(|ui| {
            let label = ui.label(tr(ctx, "machine.macro_name"));
            let width = ui.available_width();
            ui.add_sized([width, 30.], egui::TextEdit::singleline(&mut m.macro_name))
                .labelled_by(label.id);
        });
        let label = ui.label(tr(ctx, "machine.reviewed_commands"));
        // Measure the actual header and wrapped hint before sizing the code viewport.
        let help =
            egui::WidgetText::from(egui::RichText::new(tr(ctx, "machine.macros_help")).weak())
                .into_galley(
                    ui,
                    Some(egui::TextWrapMode::Wrap),
                    ui.available_width(),
                    egui::TextStyle::Body,
                );
        let used = ui.next_widget_position().y - top;
        let margin = 6.;
        let reserve = 2. * margin
            + help.size().y
            + ui.spacing().interact_size.y
            + 3. * ui.spacing().item_spacing.y;
        let h = (height - used - reserve).max(75.);
        egui::Frame::new()
            .fill(ui.visuals().extreme_bg_color)
            .inner_margin(margin)
            .corner_radius(4.)
            .show(ui, |ui| {
                egui::ScrollArea::both()
                    .id_salt(("macro-code", &m.library.editing_id))
                    .max_height(h)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.set_min_height(h);
                        let lines = m.macro_source.split('\n').count();
                        let width = (ui.available_width() - 47.).max(120.);
                        ui.horizontal_top(|ui| {
                            let nums = (1..=lines)
                                .map(|i| i.to_string())
                                .collect::<Vec<_>>()
                                .join("\n");
                            ui.add_sized(
                                [38., 1.],
                                egui::Label::new(egui::RichText::new(nums).monospace().weak())
                                    .halign(egui::Align::RIGHT),
                            );
                            ui.add(
                                egui::TextEdit::multiline(&mut m.macro_source)
                                    .font(egui::TextStyle::Monospace)
                                    .margin(0.)
                                    .frame(false)
                                    .desired_width(f32::INFINITY)
                                    .char_limit(16385)
                                    .min_size(Vec2::new(width, h))
                                    .desired_rows(1),
                            )
                            .labelled_by(label.id);
                        });
                    });
            });
        ui.label(help);
        let mut save = false;
        ui.horizontal_wrapped(|ui| {
            ui.add_space((ui.available_width() - 255.).max(0.));
            if ui.button(tr(ctx, "settings_cancel")).clicked() {
                m.library.editing = false;
                m.library.editing_id = None;
                m.library.error = None;
                m.macro_name.clear();
                m.macro_source.clear();
            }
            save = ui
                .add(
                    egui::Button::new(tr(
                        ctx,
                        if updating {
                            "library.save"
                        } else {
                            "machine.save_macro"
                        },
                    ))
                    .selected(true),
                )
                .clicked();
        });
        if save {
            self.save_macro_edit(ctx);
        }
    }

    fn macro_action(&mut self, ctx: &egui::Context, index: usize, action: Action) {
        let m = &mut self.machine_ui;

        let mut next = m.preferences.clone();
        let entry = next.macros[index].clone();
        let id = entry.id.clone();
        match action {
            Action::Run => {
                if !m.busy() && m.connected() {
                    m.library.active = Some(id);
                    self.run_saved_macro(ctx, entry);
                }
                return;
            }
            Action::Preview => {
                m.library.preview = if m.library.preview.as_ref() == Some(&id) {
                    None
                } else {
                    Some(id)
                };
                return;
            }
            Action::Edit | Action::Duplicate => {
                m.library.editing = true;
                m.library.editing_id = matches!(action, Action::Edit).then_some(id);
                m.macro_name = if m.library.editing_id.is_some() {
                    entry.name
                } else {
                    format!("{} ({})", entry.name, tr(ctx, "library.copy"))
                };
                m.macro_source = entry.source;
                m.library.error = None;
                return;
            }
            Action::Delete => {
                m.macro_remove_pending = Some(id);
                return;
            }
            Action::Move(from) => {
                let Some(i) = next.macros.iter().position(|e| e.id == from) else {
                    return;
                };
                let item = next.macros.remove(i);
                next.macros.insert(index, item);
            }
        }
        self.persist_library(next);
    }

    fn remove_macro_prompt(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, id: String) {
        let mut next = self.machine_ui.preferences.clone();
        if let Some(entry) = next.macros.iter().find(|e| e.id == id) {
            ui.strong(tr(ctx, "machine.confirm_remove_macro"));
            ui.label(&entry.name);
            ui.horizontal(|ui| {
                if ui.button(tr(ctx, "settings_cancel")).clicked() {
                    self.machine_ui.macro_remove_pending = None;
                }
                if ui
                    .button(tr(ctx, "machine.remove_macro_confirmed"))
                    .clicked()
                {
                    next.macros.retain(|e| e.id != id);
                    if self.persist_library(next) {
                        self.machine_ui.macro_remove_pending = None;
                        self.machine_ui.library.preview = None;
                    }
                }
            });
        }
    }

    pub(super) fn macro_library(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, height: f32) {
        let busy = self.machine_busy();
        if !busy && !self.machine_ui.library.reviewing {
            self.machine_ui.library.active = None;
        }
        let m = &self.machine_ui;
        // Reserve actual wrapped feedback height so a rejected edit cannot
        // push Cancel and Save below the viewport.
        let start = ui.next_widget_position().y;
        if let Some(error) = &m.library.error {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let height = height - (ui.next_widget_position().y - start);
        if let Some(id) = m.macro_remove_pending.clone() {
            self.remove_macro_prompt(ui, ctx, id);
            return;
        }
        if m.library.editing {
            self.macro_editor(ui, ctx, height);
            return;
        }
        let can_run = self.console_session().is_some() && !busy;
        let top = ui.next_widget_position().y;
        let m = &mut self.machine_ui;
        let state = &mut m.library;
        let p = &m.preferences;
        let ids = ui
            .horizontal_wrapped(|ui| {
                let width = (ui.available_width() - 198.).max(95.);
                if ui
                    .add_sized(
                        [width, 32.],
                        egui::TextEdit::singleline(&mut state.search)
                            .hint_text(tr(ctx, "library.find")),
                    )
                    .changed()
                {
                    state.preview = None;
                }
                let ids = filtered(p, &state.search);
                ui.add_sized(
                    [46., 32.],
                    egui::Label::new(
                        egui::RichText::new(format!("{}/{}", ids.len(), p.macros.len())).weak(),
                    ),
                );
                if ui
                    .add_enabled(
                        !busy,
                        egui::Button::new(tr(ctx, "library.new")).min_size(Vec2::new(128., 32.)),
                    )
                    .clicked()
                {
                    state.editing = true;
                    state.editing_id = None;
                    state.error = None;
                    m.macro_source.clear();
                    m.macro_name.clear();
                }
                ids
            })
            .inner;
        let cols = if ui.available_width() >= 575. {
            3
        } else if ui.available_width() >= 376. {
            2
        } else {
            1
        };
        let row = 33.;
        let remaining = height
            - (ui.next_widget_position().y - top)
            - if state.preview.is_some() { 98. } else { 0. };
        let limit = (remaining - if state.log_open { 156. } else { 53. }).max(row + 1.);
        let limit = ((limit + 4.) / (row + 4.)).floor().max(1.) * (row + 4.) - 4.;
        let rows = ids.len().div_ceil(cols).max(1);
        let list_h = if state.log_open {
            limit.min(rows as f32 * (row + 4.))
        } else {
            limit
        };
        let mut action = None;

        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6., 4.);
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            egui::ScrollArea::vertical()
                .id_salt("macro-cards")
                .max_height(list_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_min_height(list_h);
                    if ids.is_empty() {
                        ui.weak(tr(
                            ctx,
                            if p.macros.is_empty() {
                                "machine.macros_empty"
                            } else {
                                "library.no_results"
                            },
                        ));
                    }
                    for chunk in ids.chunks(cols) {
                        ui.horizontal(|ui| {
                            let width = ((ui.available_width() + 6.) / cols as f32 - 6.).floor();
                            for &index in chunk {
                                let e = &p.macros[index];
                                let active = busy && state.active.as_ref() == Some(&e.id);
                                let result = ui
                                    .push_id(&e.id, |ui| {
                                        if busy {
                                            ui.disable();
                                        }
                                        card(ui, ctx, e, Vec2::new(width, row), can_run, active)
                                    })
                                    .inner;
                                if let Some(a) = result {
                                    action = Some((index, a));
                                }
                            }
                        });
                    }
                });
        });
        if let Some((i, a)) = action {
            self.macro_action(ctx, i, a);
            return;
        }
        if let Some(entry) = p
            .macros
            .iter()
            .find(|e| Some(&e.id) == state.preview.as_ref())
        {
            egui::ScrollArea::vertical()
                .id_salt("macro-preview")
                .max_height(90.)
                .show(ui, |ui| {
                    ui.monospace(&entry.source);
                });
        }
        ui.separator();
        if !state.log_open {
            ui.horizontal(|ui| {
                if ui
                    .button(format!("+  {}", tr(ctx, "console.log")))
                    .clicked()
                {
                    state.log_open = !state.log_open;
                }
                if !state.log_open {
                    ui.weak(tr(ctx, "library.log_hint"));
                }
            });
        }
        if state.log_open && self.console_log(ui, ctx, height, top) {
            self.machine_ui.library.log_open = false;
        }
    }
}

fn card(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    e: &CommandMacro,
    size: Vec2,
    can_run: bool,
    active: bool,
) -> Option<Action> {
    let mut result = None;
    let v = ui.visuals();
    let fill = if active {
        v.selection.bg_fill
    } else {
        v.widgets.inactive.weak_bg_fill
    };
    let stroke = v.widgets.inactive.bg_stroke;
    let rect = ui
        .allocate_ui_with_layout(
            size,
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_size(size);
                let rect = Rect::from_min_size(ui.min_rect().min, size);
                ui.painter().rect_filled(rect, 4., fill);
                ui.painter()
                    .rect_stroke(rect, 4., stroke, egui::StrokeKind::Inside);
                ui.spacing_mut().item_spacing.x = 1.;
                let run = icons::canvas_button(
                    ui,
                    "play",
                    &tr(ctx, "machine.run_macro"),
                    can_run,
                    false,
                    BLUE,
                    Vec2::splat(30.),
                );
                if run
                    .on_disabled_hover_text(tr(ctx, "machine.console_unavailable"))
                    .clicked()
                {
                    result = Some(Action::Run);
                }
                let width = (size.x - 69.).max(25.);
                let title = ui
                    .allocate_ui_with_layout(
                        Vec2::new(width, size.y),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_min_width(width);
                            ui.spacing_mut().item_spacing.y = 1.;
                            ui.add_space(
                                (size.y - ui.text_style_height(&egui::TextStyle::Body)) / 2.,
                            );
                            ui.add(
                                egui::Label::new(egui::RichText::new(&e.name).strong())
                                    .truncate()
                                    .selectable(false),
                            );
                        },
                    )
                    .response;
                let name = ui
                    .interact(
                        title.rect,
                        ui.id().with("preview"),
                        egui::Sense::click_and_drag(),
                    )
                    .on_hover_text(format!("{}\n{}", e.name, tr(ctx, "machine.macro_details")));
                name.dnd_set_drag_payload(e.id.clone());
                if name.clicked() {
                    result = Some(Action::Preview);
                }
                ui.add_space(6.);
                ui.visuals_mut().button_frame = false;
                ui.spacing_mut().button_padding.x = 9.;
                ui.menu_button("…", |ui| {
                    for (key, action) in [
                        ("library.edit", Action::Edit),
                        ("library.duplicate", Action::Duplicate),
                        ("machine.remove_saved_macro", Action::Delete),
                    ] {
                        if ui.button(tr(ctx, key)).clicked() {
                            result = Some(action);
                            ui.close_menu();
                        }
                    }
                })
                .response
                .on_hover_text(tr(ctx, "library.actions"));
            },
        )
        .response;
    if rect.dnd_hover_payload::<String>().is_some() {
        ui.painter().rect_stroke(
            rect.rect,
            4.,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
    }
    if let Some(source) = rect.dnd_release_payload::<String>() {
        result = Some(Action::Move((*source).clone()));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::super::frame_tests::fixture;
    use super::*;

    #[test]
    fn editing_duplication_reordering_and_reload_do_not_execute() {
        let (mut app, ctx) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let m = &mut app.machine_ui;
        m.preferences_store = MachinePreferencesStore::new(dir.path().join("prefs.json"));
        m.preferences = MachinePreferences::default();
        m.macro_name = "Query".into();
        m.macro_source = "?".into();
        app.save_macro_edit(&ctx);
        let id = app.machine_ui.preferences.macros[0].id.clone();
        app.macro_action(&ctx, 0, Action::Edit);
        app.machine_ui.macro_name = "Status".into();
        app.save_macro_edit(&ctx);
        assert_eq!(app.machine_ui.preferences.macros[0].id, id);
        app.macro_action(&ctx, 0, Action::Duplicate);
        app.save_macro_edit(&ctx);
        app.macro_action(&ctx, 1, Action::Move(id.clone()));
        let m = &mut app.machine_ui;
        let prefs = m.preferences_store.load().unwrap();
        assert_eq!(prefs, m.preferences);
        assert_eq!(prefs.macros.len(), 2);
        assert_eq!(prefs.macros[1].id, id);
        assert_ne!(prefs.macros[0].id, id);
        assert_eq!(filtered(&prefs, "STATUS"), [0, 1]);
        assert!(filtered(&prefs, "missing").is_empty());
        assert!(m.operation_review.is_none());
        assert_eq!(
            m.runtime.as_mut().unwrap().poll().state,
            RuntimeState::Ready
        );
        app.macro_action(&ctx, 1, Action::Edit);
        app.machine_ui.macro_source = "M3 S100".into();
        app.save_macro_edit(&ctx);
        assert_eq!(app.machine_ui.preferences_store.load().unwrap(), prefs);
        assert!(app.machine_ui.library.editing);
    }
}
