use super::super::numeric_stepper::DragValue;
use super::*;
use crate::palette::PaletteKey;

pub(in crate::app) fn field(ui: &mut egui::Ui, key: &str, value: &mut f64, unit: &str) {
    let width = (ui.available_width() * 0.44).min(112.);
    ui.horizontal(|ui| {
        let name = text(ui.ctx(), key);
        let caption = ui.label(&name);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            form_controls::numeric_field(
                ui,
                DragValue::new(value)
                    .labelled_by(caption.id, name)
                    .speed(0.1)
                    .suffix(unit)
                    .preserve_unedited_value()
                    .update_while_editing(false),
                width,
            );
        });
    });
}

fn parameters(ui: &mut egui::Ui, state: &mut State) -> bool {
    let v = &mut state.values;
    let ctx = ui.ctx().clone();
    match state.mode {
        Angle | Segment => {
            field(ui, "cad.degrees", &mut v.angle, "°");
            if state.mode == Segment {
                field(ui, "cad.length", &mut v.length, " mm")
            }
        }
        Horizontal | Vertical => {
            ui.checkbox(&mut v.exact, text(&ctx, "cad.exact"));
            if v.exact {
                if state.mode == Horizontal {
                    field(ui, "cad.y", &mut v.y, " mm")
                } else {
                    field(ui, "cad.x", &mut v.x, " mm")
                }
                return ui.button(text(&ctx, "cad.place")).clicked();
            }
        }
        Radius => field(ui, "cad.radius", &mut v.radius, " mm"),
        Diameter => field(ui, "cad.diameter", &mut v.diameter, " mm"),
        TangentPoint | TangentPair => field(ui, "cad.diameter", &mut v.tangent_diameter, " mm"),
        Concentric => field(ui, "cad.offset", &mut v.delta, " mm"),
        Half => {
            ui.checkbox(&mut v.reverse, text(&ctx, "cad.reverse"));
        }
        Parallel => field(ui, "cad.offset", &mut v.offset, " mm"),
        _ => {}
    }
    false
}

fn quick_row(ui: &mut egui::Ui, modes: &[Mode], selected: &mut Option<Mode>) {
    for row in modes.chunks(3) {
        ui.horizontal(|ui| {
            for &mode in row {
                let (name, key) = info(mode);
                let label = format!("{}  {}", key.name(), text(ui.ctx(), name));
                if ui
                    .add_sized([122., 23.], egui::Button::new(&label).truncate())
                    .on_hover_text(label)
                    .clicked()
                {
                    *selected = Some(mode);
                }
            }
        });
    }
}
impl Studio {
    pub(super) fn toggle_cad_snap(&mut self, ctx: &egui::Context) {
        self.change_view_preference(ctx, view_preferences::ViewPreference::Snap(!self.snap));
    }

    fn cad_snap_toggle(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let key = snap_modifier::label(&ctx);
        let temporary =
            self.cad.snap_hint_active() && ctx.input(|i| snap_modifier::held(i.modifiers));
        let mut effective = self.snap ^ temporary;
        let label = format!(
            "{} · {}",
            text(&ctx, "snap"),
            if temporary { key } else { "F3" }
        );
        let help = text(&ctx, "cad.snap_help").replace("{key}", key);
        let locked = self.cad.snap_locked();
        let response = ui
            .add_enabled(!locked, egui::Checkbox::new(&mut effective, label))
            .on_hover_text(help)
            .on_disabled_hover_text(text(&ctx, "cad.snap_locked"));
        if response.changed() {
            self.toggle_cad_snap(&ctx);
        }
    }

    pub(in crate::app) fn cad_quick_menu(&mut self, ctx: &egui::Context) {
        let Some(pos) = self.cad.quick else { return };
        let mut selected = None;
        let bounds = ctx.screen_rect().shrink(6.);
        let pos = Pos2::new(
            pos.x.min(bounds.max.x - 418.).max(bounds.min.x),
            pos.y.min(bounds.max.y - 655.).max(bounds.min.y),
        );
        let area = egui::Area::new(egui::Id::new("cad-quick"))
            .order(egui::Order::Foreground)
            .default_size(Vec2::new(394., 620.))
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::popup(&ctx.style()).show(ui, |ui| {
                    ui.set_width(395.);
                    ui.spacing_mut().item_spacing = Vec2::new(5., 4.);
                    ui.strong(text(ctx, "cad.quick_title"));
                    egui::ScrollArea::vertical()
                        .min_scrolled_height(190.)
                        .max_height((ctx.screen_rect().height() - 90.).clamp(100., 600.))
                        .show(ui, |ui| {
                            for &(key, modes) in [
                                ("cad.favorites", self.cad.favorites.as_slice()),
                                ("cad.recent", self.cad.recent.as_slice()),
                            ]
                            .iter()
                            .chain(GROUPS)
                            {
                                if !modes.is_empty() {
                                    ui.weak(text(ctx, key));
                                    quick_row(ui, modes, &mut selected);
                                }
                            }
                        });
                });
            });
        if let Some(mode) = selected {
            self.choose_cad_mode(mode)
        } else if area.response.clicked_elsewhere() {
            self.cad.quick = None
        }
    }
    fn cad_layers(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let current = self.doc.active_layer_id();
        let mut target = current;
        let layer_name = self
            .doc
            .layer(current)
            .map(|l| l.palette_label())
            .unwrap_or_default();
        let guides = self
            .doc
            .active_job_layers()
            .find(|l| l.palette_key == Some(PaletteKey::Tool1))
            .map(|l| (l.id, l.view_enabled));
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = form_controls::FIELD_HEIGHT;
            ui.spacing_mut().button_padding.y = 3.;
            ui.label(text(&ctx, "cad.draw_on"));
            egui::ComboBox::from_id_salt("cad-destination")
                .width(66.)
                .selected_text(layer_name)
                .show_ui(ui, |ui| {
                    for layer in self
                        .doc
                        .active_job_layers()
                        .filter(|l| !l.palette_key.is_some_and(PaletteKey::is_tool))
                    {
                        ui.selectable_value(
                            &mut target,
                            layer.id,
                            format!("{}  {}", layer.palette_label(), layer.name),
                        );
                    }
                });
            let mut shown = guides.is_none_or(|(_, view)| view);
            if ui
                .add_enabled(
                    guides.is_some(),
                    egui::Checkbox::new(&mut shown, text(&ctx, "cad.guides")),
                )
                .on_disabled_hover_text(text(&ctx, "cad.guides_absent"))
                .changed()
            {
                if let Some((id, _)) = guides {
                    self.edit_layer_visibility(id, shown);
                }
            }
            self.cad_snap_toggle(ui);
        });
        if target != current {
            self.finish_edit();
            let before = self.doc.clone();
            let result = self.doc.set_active_layer(target);
            self.finish_document_action(before, result);
        }
    }

    fn clear_line_button(&mut self, ui: &mut egui::Ui) {
        // Changes cancel CAD state. Switching pages need not change the document.
        let page = self.doc.active_page;
        let count = match self.cad.line_count {
            Some((owner, count)) if owner == page => count,
            _ => {
                let count = commands::construction_line_ids(&self.doc).count();
                self.cad.line_count = Some((page, count));
                count
            }
        };
        let ctx = ui.ctx().clone();
        let enabled =
            count > 0 && self.editing_pool.is_none() && self.document_commands_available(&ctx);
        let label = format!("{} ({count})", text(&ctx, "cad.clear_lines"));
        let disabled = if count == 0 {
            "cad.no_lines"
        } else {
            "toolbar.finish_operation"
        };
        if icons::labeled_action(
            ui,
            "delete",
            &label,
            enabled,
            ui.visuals().error_fg_color,
            ui.available_width(),
        )
        .on_hover_text(text(&ctx, "cad.clear_lines_help"))
        .on_disabled_hover_text(text(&ctx, disabled))
        .clicked()
        {
            self.clear_cad_lines();
        }
    }

    pub(super) fn clear_cad_lines(&mut self) {
        let ids: Vec<_> = commands::construction_line_ids(&self.doc).collect();
        if ids.is_empty() {
            return;
        }
        match crate::commands::propose(&self.doc, &ids, crate::commands::ArtworkCommand::Delete) {
            Ok(mut proposal) => {
                let removed: std::collections::HashSet<_> = ids.into_iter().collect();
                proposal.selection = self
                    .selected_ids()
                    .into_iter()
                    .filter(|id| !removed.contains(id))
                    .collect();
                self.adopt_artwork_proposal(proposal);
            }
            Err(error) => self.fail_notice("command.notice.failed", error),
        }
    }

    pub(in crate::app) fn cad_sidebar(&mut self, ctx: &egui::Context) {
        ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            let narrow = ui.available_width() < 10. * form_controls::FIELD_HEIGHT;
            if narrow {
                ui.spacing_mut().item_spacing.x = form_controls::FOCUS_CLEARANCE;
            }
            let title = if self.cad.mode.joint() {
                "cad.joinery"
            } else if narrow {
                "cad.title"
            } else {
                "cad.open"
            };
            ui::header(ui, &text(ctx, title));
            self.cad_layers(ui);
            if !self.cad.mode.joint() {
                self.clear_line_button(ui);
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt(("cad-parameters", info(self.cad.mode).0))
                .min_scrolled_height(form_controls::FIELD_HEIGHT)
                .auto_shrink([false, true])
                .show(ui, |ui| self.cad_options(ui, ctx));
        });
    }

    pub(super) fn accept_cad_coordinates(&mut self) {
        let [x, y] = self.page_device_point(self.doc.active_page, self.cad.point_input, true);
        let point = Point::new(x, y);
        self.snap_feedback = None;
        self.cad.preview.clear();
        let result = if self.cad.mode.joint() {
            self.joinery_step(point, true)
        } else {
            self.cad_step(Pick::at(point), true)
        };
        self.cad.error = result.err();
        self.notice = self.notice_text(
            self.cad
                .error
                .map(explanation)
                .unwrap_or_else(|| self.cad.hint()),
        );
    }

    fn cad_options(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.spacing_mut().item_spacing.y = form_controls::FOCUS_CLEARANCE;
        let mode = self.cad.mode;
        let (name, key) = info(mode);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = form_controls::FIELD_HEIGHT;
            ui.spacing_mut().button_padding.y = 3.;
            ui.label(typography::emphasis(ui, text(ctx, name)));
            ui.weak(format!("G {}", key.name()));
            let pinned = self.cad.favorites.contains(&mode);
            if ui
                .selectable_label(pinned, text(ctx, "cad.favorite"))
                .clicked()
            {
                if pinned {
                    self.cad.favorites.retain(|m| *m != mode)
                } else {
                    self.cad.favorites.push(mode)
                }
            }
        });
        if mode.round() {
            ui.checkbox(&mut self.cad.values.as_guide, text(ctx, "cad.as_guide"));
        }
        let destination = if matches!(mode, Fingers | ResizeSlots | ResizeTabs) {
            text(ctx, "cad.keep_layers")
        } else if mode.guide(self.cad.values) {
            text(ctx, "cad.to_guide")
        } else {
            format!(
                "{} {}",
                text(ctx, "cad.draw_on"),
                self.doc
                    .layer(self.doc.active_layer_id())
                    .map(|l| l.palette_label())
                    .unwrap_or_default()
            )
        };
        ui.label(format!("{destination}  ·  {}", text(ctx, self.cad.hint())));
        if let Some(e) = self.cad.error {
            ui.colored_label(ui.visuals().error_fg_color, text(ctx, explanation(e)));
        }
        self.cad_profile_panel(ui);
        self.joinery_panel(ui);
        ui.push_id(info(mode).0, |ui| {
            if parameters(ui, &mut self.cad) {
                self.cad.error = self.cad_step(Pick::at(Point::ORIGIN), true).err();
            }
        });
        if self.cad.snaps_point() && !matches!(mode, Horizontal | Vertical) {
            ui.collapsing(text(ctx, "cad.coordinates"), |ui| {
                field(ui, "cad.x", &mut self.cad.point_input[0], " mm");
                field(ui, "cad.y", &mut self.cad.point_input[1], " mm");
                if ui.button(text(ctx, "cad.accept_point")).clicked() {
                    self.accept_cad_coordinates();
                    ctx.request_repaint();
                }
            });
        }
        if !self.cad.snap_locked() {
            ui.weak(text(ctx, "cad.tips"));
        }
    }
}
