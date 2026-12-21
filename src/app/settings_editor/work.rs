use super::*;
use crate::{
    app::{
        form_controls::{field_row, note, numeric_field, section_title},
        numeric_stepper::DragValue,
    },
    document::ProcessingProgram,
};
pub(super) fn show(ui: &mut egui::Ui, preferences: &mut Preferences, target: Option<&str>) {
    let language = preferences.display.language;
    let defaults = &mut preferences.layer_defaults;
    let captions = [
        "defaults_global_passes",
        "speed",
        "power",
        "passes",
        "sample_interval",
    ]
    .map(|key| tr(language, key));
    let label_width =
        crate::app::form_controls::label_column_width(ui, &captions.each_ref().map(String::as_str));
    section_title(ui, tr(language, "ui_review.new_layers"));
    ui.horizontal(|ui| {
        ui.label(tr(language, "defaults_new_color_mode"));
        for (mode, key) in [
            (LayerMode::Line, "mode_line"),
            (LayerMode::Fill, "mode_fill"),
            (LayerMode::Image, "mode_image"),
        ] {
            ui.selectable_value(&mut defaults.starter_mode, mode, tr(language, key));
        }
    });

    ui.separator();
    search::anchor(ui, target, "prefs.parameters");
    section_title(ui, tr(language, "prefs.parameters"));
    matrix(
        ui,
        language,
        [
            &mut defaults.starters.line,
            &mut defaults.starters.fill,
            &mut defaults.starters.image,
        ],
        label_width,
        &captions,
    );
    note(ui, tr(language, "prefs.phases"));
    ui.separator();
    search::anchor(ui, target, "defaults_color_overrides");
    section_title(ui, tr(language, "defaults_color_overrides"));
    note(ui, tr(language, "defaults_draft_help"));
    let mut remove = None;
    for (key, program) in &defaults.colors {
        ui.horizontal(|ui| {
            ui.label(key.stable_name());
            ui.label(format!(
                "{} × {}",
                program.stages().len(),
                program.global_passes()
            ));
            if ui
                .button(tr(language, "defaults_remove_override"))
                .clicked()
            {
                remove = Some(*key);
            }
        });
    }
    if let Some(key) = remove {
        defaults.colors.remove(&key);
    }
    if ui.button(tr(language, "defaults_reset_all")).clicked() {
        *defaults = Default::default();
    }
    ui.separator();
    search::anchor(ui, target, "ui_review.manual_motion");
    section_title(ui, tr(language, "ui_review.manual_motion"));
    field_row(
        ui,
        190.,
        &tr(language, "settings_default_jog_feed"),
        |ui, caption| {
            numeric_field(
                ui,
                crate::app::numeric_stepper::DragValue::new(
                    &mut preferences.motion.jog_feed_mm_min,
                )
                .range(1.0..=10_000.0)
                .suffix(" mm/min"),
                FIELD_WIDTH,
            )
            .labelled_by(caption);
        },
    );
    note(ui, tr(language, "settings_default_jog_feed_help"));
}

fn matrix(
    ui: &mut egui::Ui,
    language: LanguagePreference,
    programs: [&mut ProcessingProgram; 3],
    label_width: f32,
    captions: &[String; 5],
) {
    let modes = ["mode_line", "mode_fill", "mode_image"].map(|key| tr(language, key));
    let mut columns = programs
        .each_ref()
        .map(|p| (p.global_passes(), p.stages().to_vec()));
    let rows = columns
        .iter()
        .map(|(_, stages)| stages.len())
        .max()
        .unwrap_or_default();
    let show_names = rows > 1
        || columns
            .iter()
            .zip(["Line", "Fill", "Image"])
            .any(|((_, stages), name)| stages.first().is_some_and(|s| s.name != name));
    let gap = ui.spacing().item_spacing.x;
    let width = ((ui.available_width() - label_width - 3. * gap) / 3.).floor();
    let header = |ui: &mut egui::Ui, label: &str, names: [&str; 3]| {
        field_row(ui, label_width, label, |ui, _| {
            ui.horizontal(|ui| {
                for name in names {
                    ui.add_sized(
                        [width, 20.],
                        egui::Label::new(crate::app::typography::emphasis(ui, name))
                            .truncate()
                            .halign(egui::Align::Min),
                    )
                    .on_hover_text(name);
                }
            });
        });
    };
    header(
        ui,
        &tr(language, "prefs.parameter"),
        modes.each_ref().map(String::as_str),
    );
    let mut changed = [false; 3];
    for row in 0..=rows * 4 {
        if row % 4 == 1 && show_names {
            let index = (row - 1) / 4;
            header(
                ui,
                &format!("{} {}", tr(language, "prefs.stage"), index + 1),
                columns
                    .each_ref()
                    .map(|(_, stages)| stages.get(index).map_or("", |s| s.name.as_str())),
            );
        }
        let parameter = if row == 0 { 0 } else { (row - 1) % 4 + 1 };
        let label = &captions[parameter];
        field_row(ui, label_width, label, |ui, caption| {
            ui.horizontal(|ui| {
                for (column, (global, stages)) in columns.iter_mut().enumerate() {
                    let control = if row == 0 {
                        DragValue::new(global).range(1..=1000)
                    } else {
                        let Some(stage) = stages.get_mut((row - 1) / 4) else {
                            ui.allocate_space(egui::vec2(
                                width,
                                crate::app::form_controls::FIELD_HEIGHT,
                            ));
                            continue;
                        };
                        let recipe = &mut stage.recipe;
                        match parameter {
                            1 => DragValue::new(&mut recipe.speed_mm_min)
                                .range(1.0..=1_000_000.0)
                                .suffix(" mm/min"),
                            2 => DragValue::new(&mut recipe.power_percent)
                                .range(0.0..=100.0)
                                .suffix(" %"),
                            3 => DragValue::new(&mut recipe.passes).range(1..=1000),
                            _ => DragValue::new(&mut recipe.sample_interval_mm)
                                .range(0.001..=100.0)
                                .suffix(" mm"),
                        }
                    };
                    let name = format!("{} · {}", modes[column], label);
                    let response =
                        numeric_field(ui, control.labelled_by(caption, name.clone()), width);
                    changed[column] |= response.on_hover_text(name).changed();
                }
            });
        });
    }
    for ((program, (passes, stages)), edited) in programs.into_iter().zip(columns).zip(changed) {
        if edited {
            if let Ok(updated) = ProcessingProgram::new(stages, passes) {
                *program = updated;
            }
        }
    }
}
