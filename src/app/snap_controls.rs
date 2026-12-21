//! Document snap controls and shared compact default configuration.
use super::*;
use crate::preferences::SnapPreferences;

#[derive(Clone, Copy, Debug)]
pub(super) enum SnapMode {
    Endpoint,
    Midpoint,
    Center,
    Intersection,
    Perpendicular,
    Tangent,
    Nearest,
    Grid,
    BboxCorners,
    BboxEdges,
    BboxMidpoints,
    BboxCenter,
    PageEdges,
    PageCenter,
    Alignment,
    EqualSpacing,
}
impl SnapMode {
    const ALL: [Self; 16] = [
        Self::Endpoint,
        Self::Midpoint,
        Self::Center,
        Self::Intersection,
        Self::Perpendicular,
        Self::Tangent,
        Self::Nearest,
        Self::BboxCorners,
        Self::BboxEdges,
        Self::BboxMidpoints,
        Self::BboxCenter,
        Self::Grid,
        Self::PageEdges,
        Self::PageCenter,
        Self::Alignment,
        Self::EqualSpacing,
    ];
    pub(super) fn value(self, preferences: &mut SnapPreferences) -> &mut bool {
        match self {
            Self::Endpoint => &mut preferences.endpoint,
            Self::Midpoint => &mut preferences.midpoint,
            Self::Center => &mut preferences.center,
            Self::Intersection => &mut preferences.intersections,
            Self::Perpendicular => &mut preferences.perpendicular,
            Self::Tangent => &mut preferences.tangent,
            Self::Nearest => &mut preferences.nearest,
            Self::Grid => &mut preferences.grid,
            Self::BboxCorners => &mut preferences.bbox_corners,
            Self::BboxEdges => &mut preferences.bbox_edges,
            Self::BboxMidpoints => &mut preferences.bbox_midpoints,
            Self::BboxCenter => &mut preferences.bbox_center,
            Self::PageEdges => &mut preferences.page_edges,
            Self::PageCenter => &mut preferences.page_center,
            Self::Alignment => &mut preferences.alignment,
            Self::EqualSpacing => &mut preferences.equal_spacing,
        }
    }
    fn presentation(self) -> (&'static str, &'static str) {
        match self {
            Self::Endpoint => ("snap-endpoint", "settings_endpoints"),
            Self::Midpoint => ("snap-midpoint", "settings_midpoints"),
            Self::Center => ("snap-center", "settings_centers"),
            Self::Intersection => ("snap-intersection", "settings_intersections"),
            Self::Perpendicular => ("snap-perpendicular", "settings_perpendicular"),
            Self::Tangent => ("snap-tangent", "settings_tangent"),
            Self::Nearest => ("snap-nearest", "settings_nearest"),
            Self::Grid => ("snap-grid", "settings_grid"),
            Self::BboxCorners => ("snap-bbox-corners", "snap.bbox_corners"),
            Self::BboxEdges => ("snap-bbox-edges", "snap.bbox_edges"),
            Self::BboxMidpoints => ("snap-bbox-midpoints", "snap.bbox_midpoints"),
            Self::BboxCenter => ("snap-bbox-center", "snap.bbox_center"),
            Self::PageEdges => ("snap-page-edges", "snap.page_edges"),
            Self::PageCenter => ("snap-page-center", "snap.page_center"),
            Self::Alignment => ("align", "snap.alignment"),
            Self::EqualSpacing => ("distribute", "snap.equal_spacing"),
        }
    }
}
pub(super) fn rotation_options(
    ui: &mut egui::Ui,
    preferences: &mut SnapPreferences,
    language: crate::preferences::LanguagePreference,
) -> bool {
    let before = preferences.clone();
    let tr = |key| super::preset_controls::tr(language, key);
    ui.separator();
    ui.strong(tr("snap.rotation"));
    ui.checkbox(&mut preferences.rotation_angles, tr("snap.rotation_angles"));
    ui.add_enabled_ui(preferences.rotation_angles, |ui| {
        ui.horizontal(|ui| {
            for step in [5, 10, 15, 30] {
                let response = ui.selectable_value(
                    &mut preferences.rotation_step_degrees,
                    step,
                    format!("{step}°"),
                );
                #[cfg(test)]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::new(("rotation-snap-step", step)), response.rect)
                });
                let _ = response;
            }
        });
    });
    ui.checkbox(
        &mut preferences.rotation_alignment,
        tr("snap.rotation_alignment"),
    );
    before != *preferences
}

impl Studio {
    pub(super) fn snap_toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, size: Vec2) {
        let key = if self.snap {
            "snap.enabled_hint"
        } else {
            "snap.disabled_hint"
        };
        if icons::button(
            ui,
            "snap",
            &super::localization::text(ctx, key),
            !self.chat_owns_project_input(),
            self.snap,
            super::ui::TOOL_BLUE,
            size,
        )
        .clicked()
        {
            ui.close_menu();
            self.finish_edit();
            if self.node_editor.is_none() {
                self.begin_editor(EditorKind::Snap);
            }
            self.snap_panel_open = true;
        }
    }
    pub(super) fn snap_sidebar(&mut self, ctx: &egui::Context) {
        let mut close = false;
        super::ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            super::ui::header(ui, &super::localization::text(ctx, "snap.options"));
            let footer = super::editor_footer::EditorFooter::reserve(ui);
            let mut body = footer.body(ui);
            egui::ScrollArea::vertical()
                .id_salt("snap-options-inspector")
                .show(&mut body, |ui| {
                    let key = if self.snap {
                        "snap.disable"
                    } else {
                        "snap.enable"
                    };
                    let response = ui.add_sized(
                        [ui.available_width(), 36.],
                        egui::Button::new(super::form_controls::selected_text(
                            ui,
                            super::localization::text(ctx, key),
                            self.snap,
                        ))
                        .selected(self.snap),
                    );
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(egui::Id::new("snap-master-test"), response.rect)
                    });
                    if response.clicked() {
                        self.change_view_preference(
                            ctx,
                            super::view_preferences::ViewPreference::Snap(!self.snap),
                        );
                    }
                    ui.add_space(8.);
                    self.snap_options_ui(ui, ctx);
                });
            close = footer.close(ui);
        });
        if close {
            self.snap_panel_open = false;
        }
    }
    fn snap_options_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.small(localization::text(ctx, "snap.file_help"));
        let before = self.doc.snapping.clone();
        let mut draft = before.clone();
        configuration_options(ui, &mut draft, self.preferences.display.language);
        if draft != before {
            self.change_view_preference(
                ctx,
                super::view_preferences::ViewPreference::SnapSettings(draft),
            );
        }
    }
}

pub(super) fn configuration_options(
    ui: &mut egui::Ui,
    preferences: &mut SnapPreferences,
    language: crate::preferences::LanguagePreference,
) {
    configuration_groups(ui, preferences, language, |_, _| {});
}

pub(super) fn configuration_groups(
    ui: &mut egui::Ui,
    preferences: &mut SnapPreferences,
    language: crate::preferences::LanguagePreference,
    mut before_group: impl FnMut(&egui::Ui, &'static str),
) {
    use super::preset_controls::tr;
    let wide = ui.available_width() >= 480.;
    for (section, modes) in [
        ("snap.geometry", &SnapMode::ALL[0..7]),
        ("snap.bounds", &SnapMode::ALL[7..11]),
        ("snap.references", &SnapMode::ALL[11..14]),
        ("snap.moving", &SnapMode::ALL[14..16]),
    ] {
        ui.separator();
        before_group(ui, section);
        ui.strong(tr(language, section));
        if wide {
            ui.columns(2, |columns| {
                for (index, mode) in modes.iter().enumerate() {
                    snap_option(&mut columns[index % 2], *mode, preferences, language);
                }
            });
        } else {
            for mode in modes {
                snap_option(ui, *mode, preferences, language);
            }
        }
        if section == "snap.references" {
            ui.horizontal(|ui| {
                ui.label(tr(language, "settings_grid_base_step"));
                super::form_controls::numeric_field(
                    ui,
                    super::numeric_stepper::DragValue::new(&mut preferences.grid_step_mm)
                        .range(0.001..=10_000.)
                        .speed(0.1)
                        .suffix(" mm"),
                    110.,
                );
            });
            ui.small(tr(language, "settings_grid_base_help"));
        }
    }
    before_group(ui, "snap.rotation");
    rotation_options(ui, preferences, language);
}

fn snap_option(
    ui: &mut egui::Ui,
    mode: SnapMode,
    preferences: &mut SnapPreferences,
    language: crate::preferences::LanguagePreference,
) {
    let (icon, key) = mode.presentation();
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(20.), egui::Sense::hover());
        icons::paint(ui, icon, rect, super::ui::TOOL_BLUE);
        let response = ui.checkbox(
            mode.value(preferences),
            super::preset_controls::tr(language, key),
        );
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.insert_temp(egui::Id::new(("snap-option-test", key)), response.rect)
        });
        #[cfg(not(test))]
        let _ = response;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    fn frame(app: &mut Studio, ctx: &egui::Context, events: Vec<egui::Event>) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600., 1000.))),
                events,
                ..Default::default()
            },
            |ctx| {
                if app.snap_panel_open {
                    app.snap_sidebar(ctx);
                }
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.horizontal(|ui| app.snap_toolbar(ui, ctx, Vec2::splat(32.)));
                });
            },
        );
    }
    fn click(position: Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(position),
            egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: position,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }
    #[test]
    fn rotation_step_controls_are_clickable_compact_and_localized_340() {
        for language in [
            crate::preferences::LanguagePreference::English,
            crate::preferences::LanguagePreference::Italian,
        ] {
            let ctx = egui::Context::default();
            let mut preferences = SnapPreferences {
                rotation_angles: true,
                ..Default::default()
            };
            let frame = |preferences: &mut SnapPreferences, events| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360., 240.))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            rotation_options(ui, preferences, language);
                        });
                    },
                );
            };
            frame(&mut preferences, vec![]);
            for step in [5u8, 10, 15, 30] {
                let rect = ctx
                    .data_mut(|data| {
                        data.get_temp::<Rect>(egui::Id::new(("rotation-snap-step", step)))
                    })
                    .unwrap();
                assert!(rect.left() >= 0. && rect.right() <= 360. && rect.bottom() <= 240.);
                frame(&mut preferences, click(rect.center()));
                assert_eq!(preferences.rotation_step_degrees, step);
            }
        }
    }

    #[test]
    fn snap_sidebar_commits_file_settings_and_preserves_defaults() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let directory = tempfile::tempdir().unwrap();
            app.preferences_path = directory.path().join("settings.json");
            app.doc.snapping.enabled = false;
            app.snap = false;
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            let document = app.doc.clone();
            let defaults = app.preferences.clone();
            let camera = (app.zoom, app.offset);
            frame(&mut app, &ctx, vec![]);
            let magnet = ctx
                .data_mut(|data| {
                    data.get_temp::<(Rect, Rect)>(egui::Id::new(("toolbar-icon-rect", "snap")))
                })
                .unwrap()
                .0;
            frame(&mut app, &ctx, click(magnet.center()));
            frame(&mut app, &ctx, vec![]);
            assert!(app.snap_panel_open);
            assert!(!app.snap, "Opening options must not change master state");
            for mode in SnapMode::ALL {
                let (_, key) = mode.presentation();
                let before = *mode.value(&mut app.doc.snapping.clone());
                let rect = ctx
                    .data_mut(|data| {
                        data.get_temp::<Rect>(egui::Id::new(("snap-option-test", key)))
                    })
                    .unwrap();
                frame(&mut app, &ctx, click(rect.center()));
                assert_eq!(*mode.value(&mut app.doc.snapping.clone()), !before, "{key}");
                assert!(app.snap_panel_open);
                assert!(!app.snap);
                assert_eq!(app.preferences, defaults);
                assert!(!app.preferences_path.exists());
            }
            let modes = app.doc.snapping.clone();
            for enabled in [true, false] {
                let rect = ctx
                    .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("snap-master-test")))
                    .unwrap();
                frame(&mut app, &ctx, click(rect.center()));
                assert_eq!(app.snap, enabled);
                let mut expected = modes.clone();
                expected.enabled = enabled;
                assert_eq!(app.doc.snapping, expected);
            }
            app.begin_editor(EditorKind::Measure);
            assert!(!app.snap_panel_open);
            app.snap_panel_open = true;
            app.set_tool(Tool::Select);
            assert!(!app.snap_panel_open);
            assert_eq!(app.doc.objects, document.objects);
            assert_eq!(app.doc.pages, document.pages);
            assert_eq!((app.zoom, app.offset), camera);
            assert_eq!(app.history.undo.len(), SnapMode::ALL.len() + 2);
        }
    }
    #[test]
    fn file_snap_change_does_not_depend_on_or_overwrite_defaults_store() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let directory = tempfile::tempdir().unwrap();
        app.preferences_path = directory.path().join("settings.json");
        std::fs::write(&app.preferences_path, b"damaged").unwrap();
        let before = app.preferences.clone();
        assert!(app.change_view_preference(
            &ctx,
            super::super::view_preferences::ViewPreference::SnapSettings(SnapPreferences {
                grid: !before.snapping.grid,
                ..app.doc.snapping.clone()
            })
        ));
        assert_eq!(app.preferences, before);
        assert_eq!(std::fs::read(&app.preferences_path).unwrap(), b"damaged");
        assert!(app.quick_view_error.is_none());
        assert_ne!(app.doc.snapping.grid, before.snapping.grid);
    }
}
