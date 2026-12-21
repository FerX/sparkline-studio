//! Application scale and grid appearance. Draft changes are reversible until Apply.
use super::*;
use crate::app::{canvas, form_controls, view_preferences::ViewPreference};
use crate::preferences::DisplayPreferences;

fn step_zoom(current: u8, direction: i16) -> u8 {
    let range = DisplayPreferences::ZOOM_RANGE;
    (i16::from(current) + 5 * direction).clamp(i16::from(*range.start()), i16::from(*range.end()))
        as u8
}

impl Studio {
    pub(in crate::app) fn display_preview(&self) -> &DisplayPreferences {
        self.settings_editor
            .as_ref()
            .map_or(&self.preferences.display, |editor| &editor.draft.display)
    }

    pub(in crate::app) fn interface_zoom(&mut self, ctx: &egui::Context) -> bool {
        use egui::gui_zoom::kb_shortcuts::*;
        let enabled = self.settings_editor.as_ref().map_or_else(
            || !self.menu_modal_open() && !self.machine_busy(),
            |editor| editor.save.is_none(),
        );
        let current = self.display_preview().interface_zoom_percent;
        let next = if enabled && !ctx.wants_keyboard_input() {
            ctx.input_mut(|input| {
                if input.consume_shortcut(&ZOOM_RESET) {
                    Some(100)
                } else if input.consume_shortcut(&ZOOM_IN)
                    || input.consume_shortcut(&ZOOM_IN_SECONDARY)
                {
                    Some(step_zoom(current, 1))
                } else if input.consume_shortcut(&ZOOM_OUT) {
                    Some(step_zoom(current, -1))
                } else {
                    None
                }
            })
        } else {
            None
        };
        if let Some(value) = next {
            if let Some(editor) = &mut self.settings_editor {
                editor.draft.display.interface_zoom_percent = value;
            } else {
                self.change_view_preference(ctx, ViewPreference::InterfaceZoom(value));
            }
        }
        let factor = f32::from(self.display_preview().interface_zoom_percent) / 100.;
        ctx.set_zoom_factor(factor);
        factor != ctx.zoom_factor()
    }
}

pub(super) fn zoom_controls(ui: &mut egui::Ui, display: &mut DisplayPreferences, width: f32) {
    let language = display.language;
    let before = (
        display.interface_zoom_percent,
        display.grid_contrast,
        display.grid_major_every,
    );
    form_controls::field_row(
        ui,
        width,
        &tr(language, "settings_interface_zoom"),
        |ui, caption| {
            ui.horizontal_wrapped(|ui| {
                let zoom = &mut display.interface_zoom_percent;
                if ui.button("−").clicked() {
                    *zoom = step_zoom(*zoom, -1);
                }
                ui.add(
                    egui::DragValue::new(zoom)
                        .range(DisplayPreferences::ZOOM_RANGE)
                        .update_while_editing(false)
                        .suffix(" %"),
                )
                .labelled_by(caption);
                if ui.button("+").clicked() {
                    *zoom = step_zoom(*zoom, 1);
                }
            });
        },
    );
    ui.horizontal_wrapped(|ui| {
        form_controls::note(ui, tr(language, "settings_interface_help"));
        if ui.button(tr(language, "settings_display_reset")).clicked() {
            let defaults = DisplayPreferences::default();
            display.interface_zoom_percent = defaults.interface_zoom_percent;
            display.grid_contrast = defaults.grid_contrast;
            display.grid_major_every = defaults.grid_major_every;
        }
    });
    if before
        != (
            display.interface_zoom_percent,
            display.grid_contrast,
            display.grid_major_every,
        )
    {
        ui.ctx().request_repaint();
    }
}

pub(super) fn grid_controls(ui: &mut egui::Ui, display: &mut DisplayPreferences, width: f32) {
    let language = display.language;
    form_controls::field_row(
        ui,
        width,
        &tr(language, "settings_grid_contrast"),
        |ui, caption| {
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Slider::new(&mut display.grid_contrast, 0..=100).suffix(" %"))
                    .labelled_by(caption);
                let bg = if display.white_page {
                    Color32::WHITE
                } else if ui.visuals().dark_mode {
                    ui.visuals().extreme_bg_color
                } else {
                    canvas::WORKSPACE_BACKGROUND
                };
                let lines = canvas::grid::GridLines::new(bg, display, ui.ctx().pixels_per_point());
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(FIELD_WIDTH, ui.spacing().interact_size.y),
                    egui::Sense::hover(),
                );
                ui.painter().rect_filled(rect, 2., bg);
                let step = rect.width() / 12.;
                for column in 1..(rect.width() / step).ceil() as usize {
                    ui.painter().vline(
                        rect.left() + column as f32 * step,
                        rect.y_range(),
                        lines.at(column),
                    );
                }
                ui.painter()
                    .hline(rect.x_range(), rect.center().y, lines.at(1));
            });
        },
    );
    form_controls::field_row(
        ui,
        width,
        &tr(language, "settings_major_grid"),
        |ui, caption| {
            ui.horizontal_wrapped(|ui| {
                for step in DisplayPreferences::GRID_INTERVALS {
                    let label = if step == 0 {
                        tr(language, "none")
                    } else {
                        step.to_string()
                    };
                    ui.selectable_value(&mut display.grid_major_every, step, label)
                        .labelled_by(caption);
                }
                ui.label(tr(language, "settings_grid_intervals"));
            });
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interface_zoom_fits_the_first_page_at_the_actual_viewport() {
        for percent in [75, 87, 100, 125, 150] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.preferences.display.interface_zoom_percent = percent;
            for _ in 0..4 {
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::ZERO,
                        Vec2::new(1280., 720.) / ctx.zoom_factor(),
                    )),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| app.workspace(ctx));
            }
            assert_eq!(ctx.zoom_factor(), f32::from(percent) / 100.);
            let view = app.view_zoom_rect.unwrap();
            let page = app.doc.page_size();
            let centre = app.screen([page[0] / 2., page[1] / 2.], view);
            assert!(view.contains(centre), "{percent}% {centre:?} {view:?}");
            assert!(page[1] as f32 * app.zoom <= view.height());
            assert!(page[0] as f32 * app.zoom <= view.width());
        }
    }

    #[test]
    fn interface_zoom_keeps_camera_and_cancel_restores_local_values() {
        let ctx = egui::Context::default();
        ctx.set_os(egui::os::OperatingSystem::Windows);
        let mut app = Studio::initialize(&ctx, false, None);
        let dir = tempfile::tempdir().unwrap();
        app.preferences_path = dir.path().join("appearance.json");
        let before = app.doc.clone();
        let frame = |app: &mut Studio, key: Option<egui::Key>| {
            let mut input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(1366., 696.) / ctx.zoom_factor(),
                )),
                ..Default::default()
            };
            if let Some(key) = key {
                let modifiers = egui::Modifiers {
                    command: true,
                    ctrl: true,
                    ..Default::default()
                };
                input.modifiers = modifiers;
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                });
            }
            let _ = ctx.run(input, |ctx| {
                app.workspace(ctx);
                app.settings_editor_modal(ctx);
            });
        };
        let settle = |app: &mut Studio| {
            for _ in 0..4 {
                frame(app, None);
            }
        };
        settle(&mut app);
        let camera = |app: &Studio| {
            (
                (app.view_zoom_rect.unwrap().size() * 0.5 - app.offset) / app.zoom,
                app.zoom * ctx.zoom_factor(),
            )
        };
        let (center, scale) = camera(&app);
        frame(&mut app, Some(egui::Key::Minus));
        settle(&mut app);
        assert_eq!(ctx.zoom_factor(), 0.95);
        let saved = preferences::load_preferences(&app.preferences_path).preferences;
        assert_eq!(saved.display.interface_zoom_percent, 95);
        app.open_settings_editor();
        app.select_settings_section("display");
        let draft = &mut app.settings_editor.as_mut().unwrap().draft.display;
        draft.interface_zoom_percent = 120;
        draft.grid_contrast = 82;
        settle(&mut app);
        assert_eq!(ctx.zoom_factor(), 1.2);
        assert_eq!(app.display_preview().grid_contrast, 82);
        let (after, visual) = camera(&app);
        assert!((center - after).length() < 0.001 && (scale - visual).abs() < 0.001);
        app.settings_editor = None;
        settle(&mut app);
        assert_eq!(ctx.zoom_factor(), 0.95);
        assert_eq!(app.display_preview().grid_contrast, 30);
        frame(&mut app, Some(egui::Key::Num0));
        settle(&mut app);
        assert_eq!(ctx.zoom_factor(), 1.);
        assert_eq!(app.doc, before);
    }

    #[test]
    fn interface_zoom_steps_preserve_custom_values_and_clamp() {
        assert_eq!(step_zoom(87, 1), 92);
        assert_eq!(step_zoom(87, -1), 82);
        assert_eq!(step_zoom(77, -1), 75);
        assert_eq!(step_zoom(149, 1), 150);
    }

    #[test]
    fn interface_zoom_preferences_round_trip_and_reject_invalid_values() {
        let mut prefs = Preferences::default();
        prefs.display.interface_zoom_percent = 87;
        prefs.display.grid_contrast = 72;
        prefs.display.grid_major_every = 10;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("view.json");
        preferences::save_preferences_atomic(&path, &prefs).unwrap();
        assert_eq!(preferences::load_preferences(&path).preferences, prefs);
        prefs.display.interface_zoom_percent = 0;
        assert!(prefs.validate().is_err());
        prefs.display.interface_zoom_percent = 100;
        prefs.display.grid_major_every = 3;
        assert!(prefs.validate().is_err());
        prefs.display.grid_major_every = 0;
        prefs.display.grid_contrast = 101;
        assert!(prefs.validate().is_err());
    }
}
