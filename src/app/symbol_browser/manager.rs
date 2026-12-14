//! Legacy library table composition; catalog mutations remain owned by SymbolBrowser.
use super::*;

pub(super) fn action_button(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    enabled: bool,
    size: Vec2,
) -> egui::Response {
    super::super::icons::sized_labeled_action(
        ui,
        icon,
        label,
        enabled,
        Color32::from_rgb(0, 170, 215),
        size,
        false,
    )
}

/// Every row and header uses identical widths, independent of scrollbar visibility.
fn table_row(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    header: bool,
    mut cell: impl FnMut(&mut egui::Ui, usize),
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let widths = [
        width * 0.44,
        width * 0.06,
        width * 0.10,
        width * 0.10,
        width * 0.30,
    ];
    ui.painter().rect_filled(
        rect,
        0.0,
        if header {
            ui.visuals().widgets.inactive.bg_fill
        } else {
            ui.visuals().extreme_bg_color
        },
    );
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    let mut x = rect.left();
    for (index, width) in widths.into_iter().enumerate() {
        let bounds = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(width, height));
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(bounds.shrink2(Vec2::new(4.0, 3.0)))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
            |ui| {
                cell(ui, index);
            },
        );
        ui.painter().line_segment(
            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
            stroke,
        );
        x += width;
    }
    ui.painter()
        .rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Inside);
}

impl SymbolBrowser {
    pub(super) fn library_manager(&mut self, ctx: &egui::Context) {
        let mut close = false;
        let response = egui::Modal::new(egui::Id::new("symbol-library-manager"))
            .frame(crate::app::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                let available = ctx.screen_rect().size();
                let width = (available.x - 48.0).clamp(280.0, 900.0);
                let list_height = (available.y - 210.0).clamp(100.0, 520.0);
                ui.set_width(width);
                ui.heading(tr(ctx, "symbol_manager.title"));
                ui.add_sized(
                    Vec2::new(width, 28.0),
                    egui::TextEdit::singleline(&mut self.library_query)
                        .hint_text(tr(ctx, "symbol_manager.search")),
                );
                ui.add_space(4.0);
                let query = self.library_query.trim().to_lowercase();
                let installed: std::collections::BTreeSet<String> = self
                    .catalog
                    .installed_collection_names()
                    .map(|(prefix, _)| prefix.clone())
                    .collect();
                let mut operation = None;
                let table_width = width
                    - ui.spacing().scroll.bar_width
                    - ui.spacing().scroll.bar_inner_margin
                    - ui.spacing().scroll.bar_outer_margin;
                ui.spacing_mut().item_spacing.y = 0.0;
                table_row(ui, table_width, 28.0, true, |ui, index| {
                    ui.centered_and_justified(|ui| {
                        ui.strong(tr(
                            ctx,
                            [
                                "symbol_manager.library",
                                "symbol_manager.icons",
                                "symbol_manager.license",
                                "symbol_manager.size",
                                "symbol_manager.actions",
                            ][index],
                        ));
                    });
                });
                egui::ScrollArea::vertical()
                    .id_salt("symbol-library-table")
                    .max_height(list_height)
                    .min_scrolled_height(list_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for row in &crate::symbols::registry::registry().collections {
                            if !query.is_empty()
                                && !format!("{} {}", row.name, row.prefix)
                                    .to_lowercase()
                                    .contains(&query)
                            {
                                continue;
                            }
                            ui.push_id(&row.prefix, |ui| {
                                table_row(ui, table_width, 40.0, false, |ui, index| match index {
                                    0 => {
                                        ui.add(egui::Label::new(&row.name).truncate())
                                            .on_hover_text(format!(
                                                "{} · {}",
                                                row.prefix, row.author
                                            ));
                                    }
                                    1 => {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(row.icons.to_string());
                                            },
                                        );
                                    }
                                    2 => {
                                        if let Some(url) = &row.license_url {
                                            ui.hyperlink_to(&row.license, url);
                                        } else {
                                            ui.label(&row.license);
                                        }
                                    }
                                    3 => {
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                ui.label(format!(
                                                    "{:.1} MB",
                                                    row.bytes as f64 / 1_000_000.0
                                                ));
                                            },
                                        );
                                    }
                                    _ => {
                                        let enabled = self.catalog_job.is_none();
                                        let width = ui.available_width();
                                        if installed.contains(&row.prefix) {
                                            let button_width =
                                                (width - ui.spacing().item_spacing.x) / 2.0;
                                            if action_button(
                                                ui,
                                                "action-redo",
                                                &tr(ctx, "symbol_manager.update"),
                                                enabled,
                                                Vec2::new(button_width, 32.0),
                                            )
                                            .clicked()
                                            {
                                                operation = Some((row.prefix.clone(), false));
                                            }
                                            if action_button(
                                                ui,
                                                "delete",
                                                "",
                                                enabled,
                                                Vec2::new(button_width, 32.0),
                                            )
                                            .on_hover_text(tr(ctx, "symbol_manager.remove"))
                                            .clicked()
                                            {
                                                operation = Some((row.prefix.clone(), true));
                                            }
                                        } else if action_button(
                                            ui,
                                            "chat-add",
                                            &tr(ctx, "symbol_manager.add"),
                                            enabled,
                                            Vec2::new(width, 32.0),
                                        )
                                        .clicked()
                                        {
                                            operation = Some((row.prefix.clone(), false));
                                        }
                                    }
                                })
                            });
                        }
                    });
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.add_space(6.0);
                if let Some((prefix, remove)) = operation {
                    self.start_collection_operation(ctx, prefix, remove);
                }
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            self.catalog_job.is_none(),
                            egui::Button::new(tr(ui.ctx(), "symbol_browser.import_svg")),
                        )
                        .clicked()
                    {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter(tr(ui.ctx(), "symbol_browser.svg_filter"), &["svg"])
                            .pick_file()
                        {
                            self.start_local_import(ui.ctx(), path);
                        }
                    }
                    if self.catalog_job.is_some() {
                        ui.spinner();
                        if let Some(progress) = self
                            .catalog_job
                            .as_ref()
                            .and_then(|job| job.progress.as_ref())
                        {
                            if progress.phase.load(Ordering::Relaxed) == 0 && progress.total > 0 {
                                let received = progress.received.load(Ordering::Relaxed);
                                ui.label(format!(
                                    "{:.1} / {:.1} MiB",
                                    received as f64 / 1048576.,
                                    progress.total as f64 / 1048576.
                                ));
                            } else {
                                ui.label(tr(ctx, "symbol_manager.validating"));
                            }
                        }
                        if ui
                            .button(tr(ui.ctx(), "symbol_browser.cancel_library"))
                            .clicked()
                        {
                            self.cancel_catalog_job();
                            self.feedback = Some(tr(ui.ctx(), "symbol_manager.cancelling"));
                        }
                    }
                });
                if self.catalog_job.is_some() {
                    if let Some(feedback) = &self.feedback {
                        ui.label(feedback);
                    }
                }
                if let Some(error) = &self.error {
                    if let Some(details) = &error.details {
                        super::super::form_controls::error_details(ui, error.summary_key, details);
                    } else {
                        ui.label(tr(ctx, error.summary_key));
                    }
                }
                ui.horizontal(|ui| {
                    ui.hyperlink_to(
                        tr(ctx, "symbol_manager.browse"),
                        "https://icon-sets.iconify.design/",
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close = action_button(
                            ui,
                            "close",
                            &tr(ctx, "close"),
                            true,
                            Vec2::new(100.0, 32.0),
                        )
                        .clicked();
                    });
                });
            });
        if close || response.should_close() {
            if self.catalog_job.is_some() {
                self.cancel_catalog_job();
            } else {
                self.show_manager = false;
            }
        }
    }
}
