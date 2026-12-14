//! Color selection dialog for a pending SVG import.
use super::{
    svg_colors::{apply_colors, ColorMapping, Destination},
    *,
};
use crate::palette::PaletteKey;

impl Studio {
    pub(super) fn svg_import_review(&mut self, ctx: &egui::Context, mut review: ImportReview) {
        let mut decision = None;
        let title = localization::text(ctx, "svg_import.colors_title");
        let response = crate::app::form_controls::named_dialog(
            ctx,
            egui::Id::new("svg-color-review"),
            &title,
            |ui| {
                ui.set_width(420.0_f32.min((ctx.screen_rect().width() - 32.).max(300.)));
                ui.heading(&title);
                review.show_rejected_drop(ui);
                review.show_changes(ui);
                if review.prepared.raster_count > 0 {
                    ui.label(localization::text_with(
                        ctx,
                        "svg_import.omitted_images",
                        &[("count", review.prepared.raster_count.to_string())],
                    ));
                }
                let unassigned = localization::text(ctx, "svg_import.unassigned");
                let target_layer = localization::text(ctx, "svg_import.target_layer");
                let document = &review.prepared.document;
                egui::ScrollArea::vertical()
                    .max_height((ctx.screen_rect().height() * 0.55).min(350.))
                    .show(ui, |ui| {
                        egui::Grid::new("svg-color-mapping")
                            .striped(true)
                            .show(ui, |ui| {
                                ui.strong(localization::text(ctx, "svg_import.source_color"));
                                ui.strong(&target_layer);
                                ui.end_row();
                                for mapping in &mut review.prepared.svg_colors {
                                    color_mapping_row(
                                        ui,
                                        document,
                                        mapping,
                                        &unassigned,
                                        &target_layer,
                                    );
                                    ui.end_row();
                                }
                            });
                    });
                ui.horizontal(|ui| {
                    if ui.button(localization::text(ctx, "cancel")).clicked() {
                        decision = Some(false);
                    }
                    if ui
                        .button(localization::text(ctx, "svg_import.apply"))
                        .clicked()
                    {
                        decision = Some(true);
                    }
                });
            },
        );
        if response.should_close() {
            decision = Some(false);
        }
        match decision {
            Some(true) => {
                let defaults = self.preferences.layer_defaults.clone();
                self.confirm_import(review.prepared, move |prepared, cancel| {
                    apply_colors(prepared, cancel, &defaults)
                });
            }
            Some(false) => self.notice = self.notice_text("journey.import.review_cancelled"),
            None => self.import_review = Some(review),
        }
    }
}

fn color_mapping_row(
    ui: &mut egui::Ui,
    document: &Document,
    mapping: &mut ColorMapping,
    unassigned: &str,
    target_layer: &str,
) {
    let [r, g, b] = mapping.color;
    let color = format!("#{r:02X}{g:02X}{b:02X}");
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(16., 16.), egui::Sense::hover());
        ui.painter().rect(
            rect,
            2.,
            egui::Color32::from_rgb(r, g, b),
            ui.visuals().widgets.inactive.fg_stroke,
            egui::StrokeKind::Inside,
        );
        ui.label(format!("{color} ({})", mapping.objects.len()));
    });
    let selected = match mapping.destination {
        Some(Destination::Existing(id)) => document
            .layer(id)
            .map_or_else(String::new, |layer| layer.name.clone()),
        Some(Destination::Palette(key)) => new_palette_name(ui.ctx(), key),
        None => unassigned.to_owned(),
    };
    let selector = egui::ComboBox::from_id_salt(mapping.color)
        .width(195.)
        .height(230.)
        .truncate()
        .selected_text(&selected)
        .show_ui(ui, |ui| {
            let mut chosen = ui
                .selectable_value(&mut mapping.destination, None, unassigned)
                .clicked();
            for layer in document.active_job_layers() {
                chosen |= destination_option(
                    ui,
                    mapping,
                    Destination::Existing(layer.id),
                    layer.color,
                    &layer.name,
                );
            }
            ui.separator();
            ui.label(localization::text(ui.ctx(), "svg_import.new_palette_layer"));
            for key in PaletteKey::PROCESSING {
                if !document
                    .active_job_layers()
                    .any(|layer| layer.palette_key == Some(key))
                {
                    chosen |= destination_option(
                        ui,
                        mapping,
                        Destination::Palette(key),
                        key.display_rgb(),
                        &new_palette_name(ui.ctx(), key),
                    );
                }
            }
            chosen
        });
    crate::app::form_controls::finish_named_combo_choice(
        selector,
        &format!("{target_layer} · {color}"),
        &selected,
    );
}

fn new_palette_name(ctx: &egui::Context, key: PaletteKey) -> String {
    let index = key.processing_index().expect("processing palette key");
    localization::text_with(
        ctx,
        "svg_import.create_layer",
        &[("name", format!("C{index:02}"))],
    )
}

fn destination_option(
    ui: &mut egui::Ui,
    mapping: &mut ColorMapping,
    destination: Destination,
    [r, g, b]: [u8; 3],
    name: &str,
) -> bool {
    ui.horizontal(|ui| {
        ui.colored_label(egui::Color32::from_rgb(r, g, b), "●");
        ui.selectable_value(&mut mapping.destination, Some(destination), name)
            .clicked()
    })
    .inner
}

#[cfg(test)]
pub(super) fn confirm_test_mapping(studio: &mut Studio) {
    let mut prepared = studio.import_review.take().unwrap().prepared;
    assert_eq!(prepared.svg_colors.len(), 2);
    assert_eq!(prepared.svg_colors[0].color, [0, 0, 0]);
    assert_eq!(prepared.svg_colors[1].color, [255, 0, 0]);
    assert_eq!(prepared.svg_colors[0].objects.len(), 2);
    assert_eq!(prepared.svg_colors[1].objects.len(), 2);
    assert!(prepared
        .svg_colors
        .iter()
        .all(|row| row.destination.is_none()));
    prepared.svg_colors[1].destination = Some(Destination::Palette(PaletteKey::Red));
    let defaults = studio.preferences.layer_defaults.clone();
    studio.start_import_finalization(prepared, move |prepared, cancel| {
        apply_colors(prepared, cancel, &defaults)
    });
}
