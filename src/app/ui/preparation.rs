//! Preparation layout, layer controls, and the handoff to document transactions.
use super::{layer_table, static_panel_header, TOOL_BLUE};
use crate::app::{icons, localization::text, panel_tabs, typography, Studio};
use crate::document::LayerMode;
use eframe::egui::{self, Color32, Rect, Stroke, Vec2};

#[cfg(test)]
mod tests;

impl Studio {
    pub(super) fn daily_panels(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, short: bool) {
        let visible_layer_rows = 5;
        let control_height = ui.spacing().interact_size.y.max(22.0);
        // The fixed table header occupies 32 points including its gap.
        let header_space = if short { 32. } else { control_height + 19. };
        let complete_rows_height =
            header_space + visible_layer_rows as f32 * (control_height + 6.0);
        let recipe_height = control_height * 2.0
            + 18.0
            + if self
                .doc
                .layers
                .iter()
                .find(|layer| layer.id == self.doc.active_layer_id())
                .is_some_and(|layer| layer.program.stages().len() > 1)
            {
                control_height
            } else {
                0.0
            };
        let minimum_preparation = complete_rows_height + recipe_height + 6.0;
        // On short windows give the optional bottom gutter to the job origin
        // grid. The five rows and the full recipe retain their own allocations.
        let bottom_gutter = if short { 0. } else { 12. };
        let chrome_height =
            bottom_gutter + panel_tabs::HEIGHT + 8. + 24. + 3. * ui.spacing().item_spacing.y;
        // Keep five rows, both headers, the divider, fixed actions and two
        // scrollable rows. Below that budget give each section the full column.
        let machine_budget = 240.;
        let header = 24. + ui.spacing().item_spacing.y;
        // The extra manual row otherwise ends halfway under the footer on
        // short windows. Keep the saved splitter range on larger desktops.
        let stacked_budget = if self.air_mode() != Default::default() {
            if short {
                310.
            } else {
                295.
            }
        } else {
            machine_budget
        };
        let separate =
            ui.available_height() < header + minimum_preparation + chrome_height + stacked_budget;
        if separate {
            let id = egui::Id::new("compact-inspector-machine");
            let mut machine = ctx.data_mut(|d| d.get_temp::<bool>(id)).unwrap_or(true);
            let header = ui
                .allocate_exact_size(
                    Vec2::new(ui.available_width(), panel_tabs::HEIGHT),
                    egui::Sense::hover(),
                )
                .0;
            let tabs = Rect::from_min_max(
                header.min,
                egui::pos2(header.right() - 132., header.bottom()),
            );
            let mut tabs_ui = ui.new_child(egui::UiBuilder::new().max_rect(tabs));
            if panel_tabs::on_surface(
                &mut tabs_ui,
                "compact-inspector",
                &mut machine,
                &[
                    (false, text(ctx, "preparation")),
                    (true, text(ctx, "machine")),
                ],
                panel_tabs::Placement::Top,
                super::panel_fill(ctx),
            ) {
                self.finish_edit();
                ctx.data_mut(|d| d.insert_temp(id, machine));
            }
            let mut slot = header;
            slot.max.x -= 99.;
            self.camera_button(ui, slot, true);
            self.verify_button(ui, header);
            if machine {
                self.show_machine_panel(ui, ctx);
                return;
            }
        } else {
            let header = static_panel_header(ui, &text(ctx, "preparation"));
            if self.machine_ui.simulating() {
                let mut slot = header;
                slot.max.x -= 99.;
                self.camera_button(ui, slot, true);
            }
            self.verify_button(ui, header);
        }
        let bottom_gutter = if separate { 0. } else { bottom_gutter };
        let remaining = ui.available_height();
        let maximum_preparation = (remaining - chrome_height - machine_budget)
            .min(540. + recipe_height + 6.)
            .max(minimum_preparation);
        let preparation_height = if separate {
            (remaining - panel_tabs::HEIGHT - 2. * ui.spacing().item_spacing.y).max(0.)
        } else {
            let automatic = (remaining * 0.30)
                .min((remaining - 420.0).max(150.0))
                .clamp(150.0, 280.0);
            self.preparation_height(ctx, automatic, minimum_preparation, maximum_preparation)
        };
        let layer_table_height =
            (preparation_height - recipe_height - 6.0).clamp(complete_rows_height, 540.0);
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("layer-table-row-test-rects"),
                Vec::<(u64, Rect, Rect)>::new(),
            )
        });
        let (preparation_rect, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), preparation_height + bottom_gutter),
            egui::Sense::hover(),
        );
        let mut preparation_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("preparation-body")
                .max_rect(preparation_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        preparation_ui.set_clip_rect(ui.clip_rect().intersect(preparation_rect));
        // A modal backdrop blocks the pointer, but AccessKit can still target a widget by ID.
        let preparation_blocked = self.menu_modal_open() || self.import_job.is_some();
        preparation_ui.scope(|ui| {
            if preparation_blocked || self.node_editor.is_some() {
                ui.disable();
            }
            ui.spacing_mut().item_spacing = Vec2::new(6., 6.);
            ui.add_space(0.);
            if self.preparation_tab == 2 {
                self.object_panel(ui, preparation_height);
            } else if self.preparation_tab == 1 {
                egui::ScrollArea::vertical()
                    .id_salt("materials-scroll")
                    .max_height(preparation_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.materials_contents(ctx, ui));
            } else if preparation_height < minimum_preparation {
                egui::ScrollArea::vertical()
                    .id_salt("short-preparation")
                    .max_height(preparation_height)
                    .min_scrolled_height(0.)
                    .show(ui, |ui| {
                        self.show_preparation_layers(
                            ui,
                            ctx,
                            layer_table_height,
                            preparation_blocked,
                        )
                    });
            } else {
                self.show_preparation_layers(ui, ctx, layer_table_height, preparation_blocked);
            }
        });
        let mut section = self.preparation_section();
        if panel_tabs::bottom_icons(
            ui,
            "preparation-sections",
            &mut section,
            &[
                (0, text(ctx, "layers_tab")),
                (2, text(ctx, "objects")),
                (1, text(ctx, "materials")),
            ],
            &["tab-layers", "group", "tab-materials"],
        ) {
            self.set_preparation_section(section);
        }
        if !separate {
            self.preparation_resize_handle(
                ui,
                ctx,
                preparation_height,
                minimum_preparation,
                maximum_preparation,
            );
            if !self.machine_ui.simulating() {
                let header = static_panel_header(ui, &text(ctx, "machine"));
                self.camera_button(ui, header, false);
            }
            self.show_machine_panel(ui, ctx);
        }
    }

    fn show_preparation_layers(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        layer_table_height: f32,
        preparation_blocked: bool,
    ) {
        let mut layers: Vec<_> = self
            .doc
            .active_job_layers()
            .map(|layer| layer_table::Row::new(ctx, layer, self.displayed_layer_recipe(layer)))
            .collect();
        let issues = self.current_report().is_some_and(|r| !r.rows.is_empty());
        if issues {
            for row in &mut layers {
                row.findings = Some(self.layer_findings(row.id));
            }
        }
        let mut inspect = None;
        let mut activate_layer = None;
        let mut edit_layer = None;
        let active_index = self
            .doc
            .layers
            .iter()
            .position(|layer| layer.id == self.doc.active_layer_id());
        let previous = active_index.and_then(|index| {
            self.doc.layers[..index]
                .iter()
                .rposition(|layer| layer.job_id == self.doc.active_job)
        });
        let next = active_index.and_then(|index| {
            self.doc
                .layers
                .iter()
                .enumerate()
                .skip(index + 1)
                .find(|(_, layer)| layer.job_id == self.doc.active_job)
                .map(|(index, _)| index)
        });
        let active = self.doc.active_layer_id();
        let last_layer = previous.is_none() && next.is_none();
        let can_remove = !last_layer && self.document_operations_idle();
        let mut move_up = false;
        let mut move_down = false;
        let mut delete_layer = false;
        let mut change_mode = None;
        let mut change_output = None;
        let mut change_air = None;
        let available = self.air_mode() != Default::default();
        let whole_job_air = self.air_plan().whole_job;
        let air = available || self.doc.layers.iter().any(|l| l.air_assist);
        let mut change_visibility = None;
        ui.horizontal_top(|ui| {
            let table_width = (ui.available_width() - 38.0).max(180.0);
            ui.allocate_ui_with_layout(
                egui::Vec2::new(table_width, layer_table_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_min_width(table_width);
                    let table_rect = Rect::from_min_size(
                        ui.next_widget_position(),
                        Vec2::new(table_width, layer_table_height),
                    );
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(egui::Id::new("layer-table-five-473"), table_rect)
                    });
                    let dark = ui.visuals().dark_mode;
                    let table_fill = if dark {
                        Color32::from_rgb(37, 39, 41)
                    } else {
                        Color32::WHITE
                    };
                    let table_edge = if dark {
                        Color32::from_rgb(72, 76, 80)
                    } else {
                        Color32::from_rgb(196, 203, 208)
                    };
                    ui.painter().rect(
                        table_rect,
                        3.,
                        table_fill,
                        Stroke::new(1., table_edge),
                        egui::epaint::StrokeKind::Inside,
                    );
                    let headings =
                        Rect::from_min_size(table_rect.min, Vec2::new(table_rect.width(), 27.));
                    ui.painter().rect_filled(
                        headings,
                        3.,
                        if dark {
                            Color32::from_rgb(52, 55, 58)
                        } else {
                            Color32::from_rgb(228, 233, 237)
                        },
                    );
                    let content_width = table_width - 12.0;
                    let layer_heading = typography::emphasis(ui, text(ctx, "layer"));
                    let column_width = |text: egui::WidgetText, style| {
                        text.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, style)
                            .size()
                            .x
                            .ceil()
                    };
                    let palette_width =
                        column_width(layer_heading.clone().into(), egui::TextStyle::Button)
                            .max(36.);
                    let speed_width = 44.0;
                    // Reserve the same two-decimal readout for every row and zoom.
                    let power_width = column_width("99.99%".into(), egui::TextStyle::Body).max(40.);
                    let output_width = ui.spacing().interact_size.y.max(22.0);
                    let gap = if issues { 2. } else { 5. };
                    let extra = if issues { 23. + gap } else { 0. };
                    ui.spacing_mut().item_spacing.x = gap;
                    let gap_width = 5. * gap + if air { gap + output_width } else { 0. };
                    let mode_width = (content_width
                        - extra
                        - palette_width
                        - speed_width
                        - power_width
                        - output_width * 2.0
                        - gap_width)
                        .max(50.0);
                    let header = ui.horizontal(|ui| {
                        ui.add_sized(
                            [palette_width + extra, 26.],
                            egui::Label::new(layer_heading).truncate(),
                        );
                        ui.add_sized(
                            [mode_width, 26.],
                            egui::Label::new(typography::emphasis(ui, text(ctx, "mode")))
                                .truncate(),
                        );
                        icons::heading_symbol(
                            ui,
                            "layer-speed",
                            &text(ctx, "layer_speed_header"),
                            TOOL_BLUE,
                            speed_width,
                        );
                        icons::heading_symbol(
                            ui,
                            "layer-power",
                            &text(ctx, "layer_power_header"),
                            TOOL_BLUE,
                            power_width,
                        );
                        icons::heading_symbol(
                            ui,
                            "layer-output",
                            &text(ctx, "layer_output"),
                            Color32::from_rgb(210, 65, 55),
                            output_width,
                        );
                        if air {
                            icons::heading_symbol(
                                ui,
                                "air-assist",
                                &text(
                                    ctx,
                                    if whole_job_air {
                                        "auto.whole_hint"
                                    } else if available {
                                        "daily.air_assist"
                                    } else {
                                        "daily.air_unavailable"
                                    },
                                ),
                                TOOL_BLUE,
                                output_width,
                            );
                        }
                        icons::heading_symbol(
                            ui,
                            "layer-show",
                            &text(ctx, "layer_show"),
                            TOOL_BLUE,
                            output_width,
                        );
                    });
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(
                            egui::Id::new("layer-header-test-rect"),
                            header.response.rect,
                        )
                    });
                    #[cfg(not(test))]
                    let _ = header;
                    egui::ScrollArea::vertical()
                        .id_salt("layer-order-scroll")
                        .max_height((layer_table_height - 32.).max(1.))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let columns = layer_table::Columns {
                                badge: palette_width,
                                mode: mode_width,
                                speed: speed_width,
                                power: power_width,
                                checkbox: output_width,
                                air,
                                available,
                                whole_job_air,
                            };
                            for layer in layers {
                                let id = layer.id;
                                let row = layer.show(ui, columns, active == id);
                                if row.inner.inspect {
                                    inspect = Some(id);
                                }
                                if let Some(value) = row.inner.mode {
                                    change_mode = Some((id, value));
                                }
                                if let Some(value) = row.inner.air {
                                    change_air = Some((id, value));
                                }
                                if let Some(value) = row.inner.output {
                                    change_output = Some((id, value));
                                }
                                if let Some(value) = row.inner.visibility {
                                    change_visibility = Some((id, value));
                                }
                                let interaction = row.inner.interaction;
                                if interaction.clicked() {
                                    activate_layer = Some(id);
                                }
                                if row.inner.edit || interaction.double_clicked() {
                                    edit_layer = Some(id);
                                }
                                if !preparation_blocked {
                                    interaction.context_menu(|ui| self.layer_context_menu(ui, id));
                                }
                                #[cfg(test)]
                                ctx.data_mut(|data| {
                                    let key = egui::Id::new("layer-table-row-test-rects");
                                    let mut rows = data
                                        .get_temp::<Vec<(u64, Rect, Rect)>>(key)
                                        .unwrap_or_default();
                                    rows.push((id, row.response.rect, ui.clip_rect()));
                                    data.insert_temp(key, rows);
                                });
                            }
                        });
                },
            );
            ui.vertical(|ui| {
                move_up = icons::button(
                    ui,
                    "layer-up",
                    &text(ctx, "move_up"),
                    previous.is_some(),
                    false,
                    TOOL_BLUE,
                    Vec2::splat(30.),
                )
                .clicked();
                move_down = icons::button(
                    ui,
                    "layer-down",
                    &text(ctx, "move_down"),
                    next.is_some(),
                    false,
                    TOOL_BLUE,
                    Vec2::splat(30.),
                )
                .clicked();
                delete_layer = icons::button(
                    ui,
                    "delete",
                    &text(ctx, "remove_layer.title"),
                    can_remove,
                    false,
                    super::DELETE_RED,
                    Vec2::splat(30.),
                )
                .on_disabled_hover_text(text(
                    ctx,
                    if last_layer {
                        "remove_layer.last"
                    } else {
                        "remove_layer.busy"
                    },
                ))
                .clicked();
            });
        });
        if let Some((id, mode)) = change_mode {
            self.edit_layer_table(id, Some(mode), None);
        }
        if let Some((id, value)) = change_air {
            self.edit_layer_air(id, value);
        }
        if let Some((id, enabled)) = change_output {
            self.edit_layer_table(id, None, Some(enabled));
        }
        if let Some((id, shown)) = change_visibility {
            self.edit_layer_visibility(id, shown);
        }
        if let (Some(_), true) = (active_index, move_up) {
            self.finish_edit();
            let before = self.doc.clone();
            let result = self.doc.reorder_layer(active, -1);
            self.finish_document_action(before, result);
        }
        if let (Some(_), true) = (active_index, move_down) {
            self.finish_edit();
            let before = self.doc.clone();
            let result = self.doc.reorder_layer(active, 1);
            self.finish_document_action(before, result);
        }
        if delete_layer {
            self.request_layer_removal(ctx);
        }
        if let Some(id) = inspect {
            self.review_layer(id);
            return;
        }
        if let Some(id) = activate_layer {
            self.finish_edit();
            let before = self.doc.clone();
            let result = self.doc.set_active_layer(id);
            self.finish_document_action(before, result);
        }
        if let Some(id) = edit_layer {
            self.open_layer_editor(id);
        }
        self.quick_recipe_fields(ui);
    }

    pub(in crate::app) fn edit_layer_table(
        &mut self,
        id: u64,
        mode: Option<LayerMode>,
        enabled: Option<bool>,
    ) {
        self.finish_edit();
        let before = self.doc.clone();
        let result = (|| -> Result<(), String> {
            let layer = self
                .doc
                .layers
                .iter_mut()
                .find(|layer| layer.id == id)
                .ok_or("The processing layer no longer exists")?;
            if layer
                .palette_key
                .is_some_and(crate::palette::PaletteKey::is_tool)
            {
                return Err("Reference layers do not produce processing output".into());
            }
            if let Some(mode) = mode {
                if layer.program.stages().len() != 1 {
                    return Err("Open the layer editor to change a multi-stage program".into());
                }
                let mut stage = layer.program.stages()[0].clone();
                stage.recipe.set_mode(mode)?;
                layer.replace_stage(stage)?;
            }
            if let Some(enabled) = enabled {
                self.doc.set_layer_processing_enabled(id, enabled)?;
            }
            Ok(())
        })();
        self.finish_document_action(before, result);
    }
}

impl Studio {
    pub(in crate::app) fn edit_layer_air(&mut self, id: u64, value: bool) {
        self.finish_edit();
        let before = self.doc.clone();
        let result = self
            .doc
            .layers
            .iter_mut()
            .find(|l| {
                l.id == id
                    && !l
                        .palette_key
                        .is_some_and(crate::palette::PaletteKey::is_tool)
            })
            .ok_or_else(|| "Processing layer missing".to_owned())
            .map(|layer| layer.air_assist = value);
        self.finish_document_action(before, result);
    }
}
