use super::*;
use egui::{Align, Button, Layout, ScrollArea, Ui};
use form_controls::{ACTION_HEIGHT, FIELD_HEIGHT, FOCUS_CLEARANCE, TOOLBAR_ROW_GAP};
const CODE_WIDTH: f32 = 42.;

fn key(ctx: &egui::Context, id: u32) -> String {
    if params::group(id) == 0 {
        tr(ctx, "grbl.unknown")
    } else {
        tr(ctx, &format!("grbl.p{id}"))
    }
}
fn button(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    ui.add_enabled(
        enabled,
        Button::new(tr(ui.ctx(), label)).min_size(Vec2::new(0., ACTION_HEIGHT)),
    )
    .clicked()
}
fn primary(ui: &mut Ui, label: &str, enabled: bool) -> bool {
    ui.add_enabled(
        enabled,
        Button::new(RichText::new(tr(ui.ctx(), label)).color(egui::Color32::WHITE))
            .fill(crate::app::BLUE)
            .min_size(Vec2::new(112., ACTION_HEIGHT)),
    )
    .clicked()
}
fn explain(ctx: &egui::Context, message: &str) -> String {
    if message.starts_with('$') {
        return format!("{} · {message}", tr(ctx, "grbl.invalid"));
    }
    let (code, tail) = message.split_once(' ').unwrap_or((message, ""));
    format!("{} {tail}", tr(ctx, code))
}
impl Editor {
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        app: &Studio,
        ctx: &egui::Context,
        title: &str,
    ) -> bool {
        let width = (ctx.screen_rect().width() - 60.).clamp(280., 930.);
        let top = ui.cursor().top();
        ui.spacing_mut().item_spacing.y = FOCUS_CLEARANCE;
        ui.set_width(width);
        let busy = self.busy();
        let online = self.current(app);
        let editable = online && self.snapshot.as_ref().is_some_and(|s| s.writable);
        let dirty = self.dirty();
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            ui.heading(title);
            if let Some(s) = &self.snapshot {
                ui.separator();
                ui.add(egui::Label::new(&s.profile.name).truncate())
                    .on_hover_text(&s.profile.name);
                ui.weak(&s.build);
                if s.profile.serial_port.starts_with("virtual://") {
                    ui.strong(tr(ctx, "grbl.simulation"));
                }
            }
        });
        let mut search_in_toolbar = false;
        if self.page == Page::Edit {
            ui.horizontal_wrapped(|ui| {
                if button(
                    ui,
                    "grbl.read",
                    !busy && !dirty && app.machine_ui.connected(),
                ) {
                    self.request(app, None)
                }
                if button(ui, "grbl.export", !busy && self.snapshot.is_some()) {
                    let values = self.snapshot.as_ref().unwrap().values.clone();
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("GRBL", &["grbl"])
                        .set_file_name("settings.grbl")
                        .save_file()
                    {
                        self.io(move || params::save(&values, &path).map(|_| FileResult::Saved));
                    }
                }
                for (id, restore) in [("grbl.import", false), ("grbl.restore", true)] {
                    if button(ui, id, editable && !busy && !dirty) {
                        let mut picker =
                            rfd::FileDialog::new().add_filter("GRBL", &["grbl", "txt"]);
                        if restore {
                            let dir = params::folder(
                                &Self::folder(app),
                                &self.snapshot.as_ref().unwrap().profile.id,
                            );
                            if !dir.is_dir() {
                                self.error = Some("grbl.no_backup".into());
                                continue;
                            }
                            picker = picker.set_directory(dir);
                        }
                        if let Some(file) = picker.pick_file() {
                            self.io(move || params::read(&file).map(FileResult::Imported));
                        }
                    }
                }
                if let Some(s) = &self.snapshot {
                    let differs = power(s).is_some_and(|v| v != s.profile.s_max)
                        || area(s).is_some_and(|v| v != s.profile.workspace_mm);
                    let mut label = tr(ctx, "grbl.compare");
                    if differs {
                        label.push_str("  •");
                    }
                    if ui
                        .add_enabled(
                            !busy && !dirty,
                            Button::new(label).min_size(Vec2::new(0., ACTION_HEIGHT)),
                        )
                        .clicked()
                    {
                        self.page = Page::Profile;
                        self.error = None;
                        self.notice = None;
                    }
                    let remaining = ui.available_size_before_wrap().x;
                    if remaining >= 260. {
                        ui.add_enabled_ui(!busy, |ui| search(ui, &mut self.filter, remaining));
                        search_in_toolbar = true;
                    }
                }
            });
        }
        ui.separator();
        let changes = self
            .snapshot
            .as_ref()
            .map(|s| s.changes(&self.draft))
            .unwrap_or(Ok(vec![]));
        let count = changes.as_ref().map_or(0, Vec::len);
        let err = self.error.as_ref().or(changes.as_ref().err());
        // Long feedback and backup paths always retain a full line.
        let inline = width >= 720.
            && err.is_none()
            && self.backup.is_none()
            && self.notice.is_none()
            && !busy
            && (editable || self.page == Page::Profile);
        let feedback = if inline {
            0.
        } else {
            FIELD_HEIGHT * (1. + f32::from(self.backup.is_some()))
        };
        let margins = 2. * f32::from(form_controls::DIALOG_GUTTER) + 5. * TOOLBAR_ROW_GAP;
        let height = (ctx.screen_rect().height()
            - (ui.cursor().top() - top)
            - margins
            - ACTION_HEIGHT
            - feedback)
            .clamp(125., 21. * FIELD_HEIGHT + FOCUS_CLEARANCE);
        if self.snapshot.is_some() {
            let limit = match self.page {
                Page::Edit => height,
                Page::Discard => height.min(3. * FIELD_HEIGHT),
                Page::Profile => height.min(10. * FIELD_HEIGHT),
                Page::Confirm => height.min(4. * FIELD_HEIGHT + count as f32 * 2. * FIELD_HEIGHT),
            };
            ui.allocate_ui_with_layout(
                Vec2::new(width, limit),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_min_height(limit);
                    ui.add_enabled_ui(!busy, |ui| match self.page {
                        Page::Edit => self.table(ui, ctx, limit, editable, search_in_toolbar),
                        Page::Confirm => {
                            self.review(ui, ctx, limit, changes.as_deref().unwrap_or(&[]))
                        }
                        Page::Profile => self.profile(ui, ctx, limit),
                        Page::Discard => {
                            ui.heading(tr(ctx, "grbl.discard_title"));
                            ui.label(tr(ctx, "grbl.discard_body"));
                        }
                    });
                },
            );
            ui.separator();
        }
        let disconnected = !app.machine_ui.connected();
        let status = |editor: &Self, ui: &mut Ui| {
            let err = editor.error.as_ref().or(changes.as_ref().err());
            if busy {
                ui.spinner();
                ui.label(tr(
                    ctx,
                    if editor.file.is_some() {
                        "grbl.file_busy"
                    } else if editor.syncing.is_some() {
                        "grbl.disconnect"
                    } else if editor.writing {
                        "grbl.writing"
                    } else {
                        "grbl.reading"
                    },
                ));
                if editor.writing && editor.pending.is_some() {
                    ui.label(format!("{} / {count}", editor.sent));
                }
            } else if err.is_some_and(|code| code == "grbl.offline") && disconnected {
                ui.label(tr(ctx, "grbl.require"));
            } else if let Some(err) = err {
                let mut msg = explain(ctx, err);
                if editor.writing && editor.backup.is_some() {
                    msg.push_str(&format!(" · {} {}", tr(ctx, "grbl.confirmed"), editor.sent));
                }
                ui.colored_label(ui.visuals().warn_fg_color, msg);
            } else if let Some(msg) = editor.notice {
                ui.label(tr(ctx, msg));
            } else if editor.page == Page::Profile {
                ui.label(tr(ctx, "grbl.local_only"));
            } else if editor.snapshot.is_none() {
                ui.label(tr(ctx, "grbl.offline"));
            } else if !online {
                ui.label(tr(ctx, "grbl.stale"));
            } else if !editable {
                ui.label(tr(ctx, "grbl.read_only"));
            } else if count > 0 {
                ui.strong(format!("{}  {count}", tr(ctx, "grbl.count")));
            } else {
                ui.weak(tr(ctx, "grbl.draft"));
            }
        };
        // Keep a single baseline for short status text and the action row.
        let action_width = if inline { 360. } else { width };
        if !inline {
            ui.horizontal(|ui| status(self, ui));
        }
        if let Some(path) = &self.backup {
            let text = format!(
                "{} · {}",
                tr(ctx, "grbl.backup"),
                path.file_name().unwrap_or_default().to_string_lossy()
            );
            ui.add(egui::Label::new(&text).truncate())
                .on_hover_text(path.display().to_string());
        }
        ui.horizontal_top(|ui| {
            if inline {
                let left = width - action_width - ui.spacing().item_spacing.x;
                ui.allocate_ui_with_layout(
                    Vec2::new(left, ACTION_HEIGHT),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_width(left);
                        status(self, ui);
                    },
                );
            }
            ui.allocate_ui_with_layout(
                Vec2::new(action_width, ACTION_HEIGHT),
                Layout::right_to_left(Align::Center),
                |ui| {
                    if busy {
                        if let Some(pending) = &self.pending {
                            if button(ui, "cancel", true) {
                                pending.cancel();
                            }
                        }
                        return;
                    }
                    match self.page {
                        Page::Edit => {
                            if primary(ui, "grbl.review", count > 0 && editable) {
                                self.page = Page::Confirm;
                                self.error = None;
                                self.notice = None;
                            }
                            if button(ui, "close", true) {
                                close = self.dismiss();
                            }
                            if dirty && button(ui, "grbl.reset", true) {
                                self.draft = self.snapshot.as_ref().unwrap().values.clone();
                                self.error = None;
                                self.notice = None;
                            }
                        }
                        Page::Confirm => {
                            if primary(ui, "grbl.write", count > 0 && editable) {
                                self.write(app);
                            }
                            if button(ui, "grbl.back", true) {
                                self.page = Page::Edit;
                                self.notice = None;
                            }
                        }
                        Page::Discard => {
                            if button(ui, "grbl.discard", true) {
                                close = true
                            }
                            if button(ui, "grbl.back", true) {
                                self.page = Page::Edit;
                            }
                        }
                        Page::Profile => {
                            if primary(
                                ui,
                                "grbl.sync",
                                (self.copy_area || self.copy_power) && (online || self.verified),
                            ) {
                                self.sync(app);
                            }
                            if button(ui, "grbl.back", true) {
                                self.page = Page::Edit;
                            }
                        }
                    }
                },
            );
        });
        close
    }
    fn table(
        &mut self,
        ui: &mut Ui,
        ctx: &egui::Context,
        height: f32,
        editable: bool,
        search_in_toolbar: bool,
    ) {
        let Some(s) = self.snapshot.as_ref() else {
            return;
        };
        let narrow = ui.available_width() < 720. || height < 315.;
        if narrow {
            egui::ComboBox::from_id_salt("grbl-group")
                .selected_text(tr(ctx, &format!("grbl.{}", params::GROUPS[self.group])))
                .show_ui(ui, |ui| {
                    Self::group_list(ui, ctx, &mut self.group, &mut self.filter)
                });
        }
        ui.horizontal_top(|ui| {
            if !narrow {
                ui.vertical(|ui| {
                    ui.set_width(148.);
                    Self::group_list(ui, ctx, &mut self.group, &mut self.filter);
                });
                ui.separator();
            }
            ui.vertical(|ui| {
                let width = ui.available_width();
                if !search_in_toolbar {
                    ui.horizontal(|ui| search(ui, &mut self.filter, width));
                }
                let q = self.filter.trim().to_lowercase();
                let ids: Vec<_> = s
                    .values
                    .keys()
                    .copied()
                    .filter(|&id| {
                        if q.is_empty() {
                            return self.group == 0 || self.group == params::group(id);
                        }
                        format!("${id} {}", key(ctx, id))
                            .to_lowercase()
                            .contains(&q)
                    })
                    .collect();
                let stacked = width < 480.;
                let left = (width - 365.).max(122.);
                if !stacked {
                    ui.horizontal(|ui| {
                        cell(ui, left, |ui| {
                            ui.strong(tr(ctx, "grbl.setting"));
                        });
                        cell(ui, 124., |ui| {
                            ui.strong(tr(ctx, "grbl.device"));
                        });
                        ui.strong(tr(ctx, "grbl.new"));
                    });
                }
                let space = ui.available_height().max(2. * FIELD_HEIGHT);
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                ScrollArea::vertical()
                    .id_salt(("grbl-list", self.group, &q))
                    .max_height(space)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if ids.is_empty() {
                            ui.label(tr(ctx, "grbl.no_results"));
                        }
                        ui.spacing_mut().item_spacing.y = FOCUS_CLEARANCE / 2.;
                        for id in ids {
                            ui.push_id(id, |ui| {
                                let value = self.draft.get_mut(&id).unwrap();
                                let original = &s.values[&id];
                                let name = key(ctx, id);
                                let mut code = RichText::new(format!("${id}")).monospace().strong();
                                if value != original {
                                    code = code.color(ui.visuals().warn_fg_color);
                                }
                                let name_cell = |ui: &mut Ui| {
                                    cell(ui, CODE_WIDTH, |ui| {
                                        ui.label(code.clone());
                                    });
                                    ui.add(egui::Label::new(&name).wrap());
                                };
                                if stacked {
                                    ui.horizontal(name_cell);
                                }
                                ui.horizontal(|ui| {
                                    if !stacked {
                                        cell(ui, left, name_cell);
                                    }
                                    let unit = params::unit(id);
                                    cell(ui, 124., |ui| {
                                        ui.label(format!("{original} {unit}"));
                                    });
                                    ui.add_enabled_ui(editable && params::group(id) != 0, |ui| {
                                        if field(ui, id, value, &name) {
                                            self.error = None;
                                            self.notice = None;
                                        }
                                    });
                                });
                                if params::group(id) != 0 {
                                    let help = tr(ctx, &format!("grbl.help{id}"));
                                    ui.horizontal_top(|ui| {
                                        ui.add_space(CODE_WIDTH + ui.spacing().item_spacing.x);
                                        ui.add(
                                            egui::Label::new(RichText::new(help).color(
                                                ui.visuals().text_color().gamma_multiply(0.82),
                                            ))
                                            .wrap(),
                                        );
                                    });
                                }
                                ui.separator();
                            });
                        }
                    });
            });
        });
    }
    fn group_list(ui: &mut Ui, ctx: &egui::Context, group: &mut usize, filter: &mut String) {
        for (i, k) in params::GROUPS.iter().enumerate() {
            if ui
                .selectable_label(*group == i, tr(ctx, &format!("grbl.{k}")))
                .clicked()
            {
                *group = i;
                filter.clear();
            }
        }
    }
    fn review(&self, ui: &mut Ui, ctx: &egui::Context, height: f32, ids: &[u32]) {
        let s = self.snapshot.as_ref().unwrap();
        ui.heading(tr(ctx, "grbl.confirm_title"));
        ui.label(tr(ctx, "grbl.confirm_body"));
        ui.colored_label(ui.visuals().warn_fg_color, tr(ctx, "grbl.warning"));
        ui.add_space(6.);
        ScrollArea::vertical()
            .id_salt("grbl-review")
            .max_height(ui.available_height().min(height))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = FOCUS_CLEARANCE / 2.;
                for id in ids {
                    ui.horizontal_wrapped(|ui| {
                        ui.monospace(format!("${id}"));
                        ui.strong(key(ctx, *id));
                        ui.label(format!(
                            "{}   →   {} {}",
                            s.values[id],
                            self.draft[id],
                            params::unit(*id)
                        ));
                    });
                    ui.weak(tr(ctx, &format!("grbl.help{id}")));
                    ui.separator();
                }
            });
    }
    fn profile(&mut self, ui: &mut Ui, ctx: &egui::Context, height: f32) {
        let s = self.snapshot.as_ref().unwrap();
        ScrollArea::vertical()
            .id_salt("grbl-profile")
            .max_height(height)
            .show(ui, |ui| {
                ui.heading(tr(ctx, "grbl.compare"));
                ui.label(tr(ctx, "grbl.compare_help"));
                ui.add_space(12.);
                if let Some(v) = power(s) {
                    ui.add_enabled(
                        v != s.profile.s_max,
                        egui::Checkbox::new(
                            &mut self.copy_power,
                            format!("$30   {}     {}   →   {v}", key(ctx, 30), s.profile.s_max),
                        ),
                    );
                }
                if let Some([x, y]) = area(s) {
                    let [a, b] = s.profile.workspace_mm;
                    ui.add_enabled(
                        [x, y] != [a, b],
                        egui::Checkbox::new(
                            &mut self.copy_area,
                            format!(
                                "$130 / $131   {}     {a} × {b}   →   {x} × {y} mm",
                                tr(ctx, "grbl.travel")
                            ),
                        ),
                    );
                    ui.weak(tr(ctx, "grbl.travel_warning"));
                }
                ui.separator();
                for id in [13, 22, 32] {
                    if let Some(v) = s.values.get(&id) {
                        ui.label(format!("${id}   {}    ·    {v}", key(ctx, id)));
                    }
                }
                ui.label(tr(ctx, "grbl.no_origin"));
            });
    }
}
fn search(ui: &mut Ui, filter: &mut String, width: f32) {
    let clear = tr(ui.ctx(), "grbl.clear");
    let reserve = if filter.is_empty() { 0. } else { 80. };
    ui.add_sized(
        Vec2::new((width - reserve - FOCUS_CLEARANCE).max(60.), FIELD_HEIGHT),
        egui::TextEdit::singleline(filter)
            .hint_text(tr(ui.ctx(), "grbl.search"))
            .char_limit(64),
    );
    if reserve > 0. && ui.small_button(clear).clicked() {
        filter.clear();
    }
}
fn cell(ui: &mut Ui, width: f32, contents: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        Vec2::new(width, FIELD_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_width(width);
            contents(ui);
        },
    );
}
fn field(ui: &mut Ui, id: u32, value: &mut String, name: &str) -> bool {
    let integer = value.parse::<f64>().unwrap_or_default() as u32;
    if params::mask(id) {
        let mut mask = integer;
        ui.horizontal(|ui| {
            for (i, axis) in ["X", "Y", "Z"].iter().enumerate() {
                let mut on = mask & (1 << i) != 0;
                let toggle = ui.checkbox(&mut on, *axis).on_hover_text(name);
                toggle.ctx.accesskit_node_builder(toggle.id, |node| {
                    node.set_label(format!("{name} · {axis}"))
                });
                if toggle.changed() {
                    mask ^= 1 << i;
                }
            }
            ui.monospace(mask.to_string());
        });
        if mask != integer {
            *value = mask.to_string();
            return true;
        }
    } else if params::boolean(id) {
        let mut on = integer == 1;
        if ui
            .checkbox(&mut on, tr(ui.ctx(), "grbl.enabled"))
            .on_hover_text(name)
            .changed()
        {
            *value = u8::from(on).to_string();
            return true;
        }
    } else {
        let response = ui.add(
            egui::TextEdit::singleline(value)
                .desired_width(104.)
                .char_limit(24),
        );
        response.ctx.accesskit_node_builder(response.id, |node| {
            node.set_label(format!("${id} · {name}"))
        });
        if response.changed() {
            *value = value.replace(',', ".");
            return true;
        }
    }
    false
}
