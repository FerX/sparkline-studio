use super::*;
use crate::native_menu::Action;
use egui::Modifiers;

fn fixture() -> (tempfile::TempDir, egui::Context, Studio) {
    let dir = tempfile::tempdir().unwrap();
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.preferences_path = dir.path().join("preferences.json");
    app.machine_ui = machine_ui::MachineUi::load(dir.path().join("machines.json"));
    app.preferences.duplication = DuplicatePreferences::default();
    app.doc
        .add("A", Geometry::Rectangle, [10., 20.], [20., 10.]);
    app.doc
        .add("B", Geometry::Rectangle, [40., 20.], [20., 10.]);
    let blue = app.doc.resolve_palette_layer(PaletteKey::Blue).unwrap();
    app.doc.assign_layer(&[2], blue).unwrap();
    app.saved = app.doc.clone();
    app.select_single(Some(1));
    let _ = ctx.run(Default::default(), |_| {});
    (dir, ctx, app)
}

fn press(ctx: &egui::Context, app: &mut Studio, key: Key, modifiers: Modifiers) {
    let _ = ctx.run(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
            ..Default::default()
        },
        |ctx| {
            app.shortcuts(ctx);
            app.advanced_duplicate_modal(ctx);
        },
    );
}

fn confirm(ctx: &egui::Context, app: &mut Studio) {
    let editor = app.advanced_duplicate.take().unwrap();
    app.apply_advanced_duplicate(ctx, editor);
}

#[test]
fn shortcuts_distinguish_immediate_modal_and_plain_shift_and_respect_text_focus() {
    let (_dir, ctx, mut app) = fixture();
    let before = app.doc.clone();
    let shifted = Modifiers::COMMAND | Modifiers::SHIFT;
    let snapshot = app.menu_snapshot(&ctx);
    let entries = snapshot.actions();
    let item = entries
        .iter()
        .find(|i| i.action == Some(Action::AdvancedDuplicate))
        .unwrap();
    assert!(item.enabled && item.shift && item.key == "d");
    press(&ctx, &mut app, Key::D, Modifiers::SHIFT);
    assert!(app.advanced_duplicate.is_none());
    press(&ctx, &mut app, Key::D, shifted);
    assert_eq!(
        app.advanced_duplicate.as_ref().unwrap().choice,
        DuplicateChoice::default()
    );
    assert!(!app.dispatch_menu(&ctx, Action::Duplicate));
    press(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(app.advanced_duplicate.is_none());
    assert_eq!(app.doc, before);
    assert!(!app.preferences_path.exists());
    press(&ctx, &mut app, Key::D, Modifiers::COMMAND);
    assert_eq!(app.doc.objects.len(), 3);
    assert_eq!(app.doc.objects[2].bounds().x0, 15.);
    assert_eq!(app.history.undo.len(), 1);
    let field = egui::Id::new("duplicate-text");
    egui::text_edit::TextEditState::default().store(&ctx, field);
    ctx.memory_mut(|m| m.request_focus(field));
    assert!(!app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
    press(&ctx, &mut app, Key::D, shifted);
    assert!(app.advanced_duplicate.is_none());
    assert_eq!(app.history.undo.len(), 1);
}

#[test]
fn new_layer_and_group_are_one_undo_and_only_the_copies_change_layer() {
    let (_dir, ctx, mut app) = fixture();
    app.doc
        .create_group(app.doc.active_page, "Pair", &[1, 2])
        .unwrap();
    assert!(app.dispatch_menu(&ctx, Action::SelectAll));
    let before = app.doc.clone();
    let layer = before.active_layer_id();
    assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
    app.advanced_duplicate.as_mut().unwrap().choice.layer =
        Some(DuplicateLayer::Palette(PaletteKey::Green));
    assert_eq!(app.move_preview().unwrap().delta, [0.; 2]);
    assert_eq!(before, app.doc);
    press(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert!(app.advanced_duplicate.is_none());
    assert_eq!(app.doc.layers.len(), before.layers.len() + 1);
    assert_eq!(app.doc.active_layer_id(), layer);
    assert_eq!(app.doc.groups.len(), 2);
    assert_eq!(&app.doc.objects[..2], &before.objects);
    for (original, copy) in before.objects.iter().zip(&app.doc.objects[2..]) {
        assert!(app.is_selected(copy.id) && !app.is_selected(original.id));
        assert_eq!(copy.bounds(), original.bounds());
        assert_eq!(
            app.doc.layer(copy.layer_id).unwrap().palette_key,
            Some(PaletteKey::Green)
        );
    }
    assert_eq!(app.history.undo.len(), 1);
    let after = app.doc.clone();
    assert!(app.dispatch_menu(&ctx, Action::Undo));
    assert_eq!(app.doc, before);
    assert!(app.dispatch_menu(&ctx, Action::Redo));
    assert_eq!(app.doc, after);
    let saved = crate::preferences::load_preferences(&app.preferences_path);
    assert!(saved.warning.is_none());
    assert_eq!(
        saved.preferences.duplication.recent[0].layer,
        Some(DuplicateLayer::Palette(PaletteKey::Green))
    );
}

#[test]
fn relative_and_absolute_preview_match_commit_for_multi_layer_selection() {
    for mode in [Position::Relative, Position::Absolute] {
        let (_dir, ctx, mut app) = fixture();
        app.selection_reference = 8;
        app.doc.pages[0].origin = [123., -50.];
        assert!(app.dispatch_menu(&ctx, Action::SelectAll));
        let before = app.doc.clone();
        assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
        let choice = DuplicateChoice {
            position: mode,
            point_mm: [78.125, 17.5],
            layer: None,
        };
        app.advanced_duplicate.as_mut().unwrap().choice = choice;
        let expected = if mode == Position::Relative {
            choice.point_mm
        } else {
            [18.125, -12.5]
        };
        let preview = app.move_preview().unwrap();
        assert!(preview.copy && preview.selected.len() == 2);
        assert_eq!(preview.delta, expected);
        assert_eq!(app.doc, before);
        confirm(&ctx, &mut app);
        for (original, copy) in before.objects.iter().zip(&app.doc.objects[2..]) {
            assert_eq!(copy.layer_id, original.layer_id);
            assert_eq!(
                copy.bounds(),
                original.bounds() + kurbo::Vec2::new(expected[0], expected[1])
            );
        }
        assert_eq!(app.history.undo.len(), 1);
        assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
        assert_eq!(app.advanced_duplicate.as_ref().unwrap().choice, choice);
    }
}

#[test]
fn recent_choices_are_bounded_persisted_unique_and_separate_from_quick_settings() {
    let (_dir, ctx, mut app) = fixture();
    app.preferences.duplication.offset_mm = [-7.25, 3.125];
    for x in [1., 2., 3., 4., 5., 6., 3.] {
        assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
        app.advanced_duplicate.as_mut().unwrap().choice = DuplicateChoice {
            position: Position::Relative,
            point_mm: [x, 0.],
            layer: Some(DuplicateLayer::Palette(PaletteKey::Blue)),
        };
        confirm(&ctx, &mut app);
    }
    let settings = crate::preferences::load_preferences(&app.preferences_path)
        .preferences
        .duplication;
    assert_eq!(
        settings
            .recent
            .iter()
            .map(|e| e.point_mm[0])
            .collect::<Vec<_>>(),
        [3., 6., 5.]
    );
    assert_eq!(settings.offset_mm, [-7.25, 3.125]);
    for in_place in [true, false] {
        app.preferences.duplication.in_place = in_place;
        app.select_single(Some(1));
        assert!(app.dispatch_menu(&ctx, Action::Duplicate));
        let copy = app.doc.objects.last().unwrap();
        let delta = if in_place {
            [0.; 2]
        } else {
            settings.offset_mm
        };
        assert_eq!(
            copy.bounds(),
            app.doc.objects[0].bounds() + kurbo::Vec2::new(delta[0], delta[1])
        );
        assert_eq!(copy.layer_id, app.doc.objects[0].layer_id);
        assert_eq!(app.preferences.duplication.recent, settings.recent);
    }
}

#[test]
fn stale_and_failed_choices_publish_neither_artwork_nor_preferences() {
    let (_dir, ctx, mut app) = fixture();
    assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
    app.select_single(Some(2));
    assert!(app.move_preview().is_none());
    confirm(&ctx, &mut app);
    assert_eq!(app.doc, app.saved);
    app.doc.next_layer_id = u64::MAX;
    let before = app.doc.clone();
    before.validate().unwrap();
    assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
    app.advanced_duplicate.as_mut().unwrap().choice.layer =
        Some(DuplicateLayer::Palette(PaletteKey::Green));
    confirm(&ctx, &mut app);
    assert!(app.advanced_duplicate.as_ref().unwrap().error.is_some());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(!app.preferences_path.exists());
    assert!(app.preferences.duplication.recent.is_empty());
}

#[test]
fn custom_layers_are_recalled_only_in_their_own_project_and_job() {
    let (dir, ctx, mut app) = fixture();
    app.path = Some(dir.path().join("first.spark"));
    app.select_single(Some(2));
    // A noncanonical layer may have exactly the RGB of a standard swatch.
    app.doc.layers[0].palette_key = None;
    let custom = app.doc.layers[0].id;
    let target = DuplicateLayer::Custom {
        id: custom,
        scope: app.duplicate_scope(),
    };
    assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
    app.advanced_duplicate.as_mut().unwrap().choice.layer = Some(target);
    confirm(&ctx, &mut app);
    assert_eq!(app.doc.objects.len(), 3);
    assert_eq!(app.doc.objects[2].layer_id, custom);
    assert_eq!(app.doc.layers.len(), 2);
    app.preferences = crate::preferences::load_preferences(&app.preferences_path).preferences;
    assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
    assert_eq!(
        app.advanced_duplicate.take().unwrap().choice.layer,
        Some(target)
    );
    let saved_scope = app.duplicate_scope();
    let first = app.doc.clone();
    app.doc.add_job("Other Job").unwrap();
    assert_ne!(saved_scope, app.duplicate_scope());
    app.doc = first;
    app.path = Some(dir.path().join("other.spark"));
    assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
    let editor = app.advanced_duplicate.take().unwrap();
    assert!(editor.recent.is_empty());
    assert_eq!(editor.choice, DuplicateChoice::default());
}

#[test]
fn display_axes_match_the_toolbar_for_every_page_origin() {
    use crate::machine::*;
    for origin in [
        OriginCorner::LowerLeft,
        OriginCorner::LowerRight,
        OriginCorner::UpperLeft,
        OriginCorner::UpperRight,
    ] {
        let (dir, ctx, mut app) = fixture();
        let path = dir.path().join("machines.json");
        let catalog = ProfileCatalog {
            profiles: vec![MachineProfile {
                id: "display".into(),
                name: "Virtual".into(),
                serial_port: "virtual://grbl".into(),
                baud: 115200,
                workspace_mm: [400., 300.],
                s_max: 1000,
                version_prefix: "1.1h".into(),
                coordinate_mode: CoordinateMode::DeclaredBounds,
                origin,
                homing: HomingAssumption::Manual,
                control_lines: Default::default(),
            }],
            active_profile: Some("display".into()),
            ..Default::default()
        };
        CatalogStore::new(path.clone()).save(&catalog).unwrap();
        app.machine_ui = machine_ui::MachineUi::load(path);
        assert_eq!(app.active_machine_profile().unwrap().origin, origin);
        app.selection_reference = 0;
        app.preferences.duplication.offset_mm = [-1.125, 7.25];
        let quick = app.quick_duplicate_offset();
        assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
        let editor = app.advanced_duplicate.as_mut().unwrap();
        editor.choice.position = Position::Relative;
        editor.choice.point_mm = app.preferences.duplication.offset_mm;
        assert_eq!(app.move_preview().unwrap().delta, quick);
        let point = [81.125, 70.75];
        let editor = app.advanced_duplicate.as_mut().unwrap();
        editor.choice.position = Position::Absolute;
        editor.choice.point_mm = point;
        confirm(&ctx, &mut app);
        let bounds = app.doc.objects[2].bounds();
        assert_eq!(
            app.page_device_point(app.doc.active_page, [bounds.x0, bounds.y0], false),
            point
        );
    }
}

#[test]
fn incompatible_destination_and_damaged_settings_cannot_leak_partial_updates() {
    let (_dir, ctx, mut app) = fixture();
    let source = &mut app.doc.objects[0];
    source.processing_policy = crate::document::ArtworkProcessingPolicy::FillOnly;
    source.processing_assigned = false;
    let before = app.doc.clone();
    before.validate().unwrap();
    assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
    app.advanced_duplicate.as_mut().unwrap().choice.layer =
        Some(DuplicateLayer::Palette(PaletteKey::Blue));
    confirm(&ctx, &mut app);
    assert_eq!(app.doc, before);
    assert!(!app.preferences_path.exists());
    assert!(app.advanced_duplicate.as_ref().unwrap().error.is_some());
    app.advanced_duplicate.as_mut().unwrap().choice.layer = None;
    std::fs::write(&app.preferences_path, b"preserve").unwrap();
    confirm(&ctx, &mut app);
    assert_eq!(app.doc.objects.len(), 3);
    assert_eq!(app.history.undo.len(), 1);
    assert_eq!(std::fs::read(&app.preferences_path).unwrap(), b"preserve");
    assert_eq!(app.notice, text(&ctx, "duplicate.unsaved"));
}

#[test]
fn enter_after_layer_choice_confirms_once_without_reopening_the_popup() {
    let (_dir, ctx, mut app) = fixture();
    assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
    for _ in 0..3 {
        let _ = ctx.run(Default::default(), |ctx| app.advanced_duplicate_modal(ctx));
    }
    let combo = app
        .advanced_duplicate
        .as_ref()
        .unwrap()
        .layer_selector
        .unwrap();
    ctx.memory_mut(|m| m.request_focus(combo));
    press(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert_eq!(app.doc.objects.len(), 3);
    assert_eq!(app.history.undo.len(), 1);
    assert!(!ctx.memory(|m| m.any_popup_open()));
    assert!(app.dispatch_menu(&ctx, Action::AdvancedDuplicate));
    let _ = ctx.run(Default::default(), |ctx| app.advanced_duplicate_modal(ctx));
    assert!(!ctx.memory(|m| m.any_popup_open()));
    ctx.memory_mut(|m| m.request_focus(combo));
    press(&ctx, &mut app, Key::Space, Modifiers::NONE);
    assert!(ctx.memory(|m| m.any_popup_open()));
    press(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(!ctx.memory(|m| m.any_popup_open()));
    assert!(app.advanced_duplicate.is_some());
    assert_eq!(app.history.undo.len(), 1);
}

fn draw_modal(ctx: &egui::Context, app: &mut Studio, events: Vec<egui::Event>) {
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100., 720.))),
            events,
            ..Default::default()
        },
        |ctx| app.advanced_duplicate_modal(ctx),
    );
}

fn open_modal(ctx: &egui::Context, app: &mut Studio) {
    use super::super::localization::{set_locale, UiLocale};
    set_locale(ctx, UiLocale::Italian);
    app.preferences.display.decimal_places = 2;
    assert!(app.dispatch_menu(ctx, Action::AdvancedDuplicate));
    for _ in 0..3 {
        draw_modal(ctx, app, vec![]);
    }
}

fn control(ctx: &egui::Context, kind: &str, label: &str) -> Option<Rect> {
    ctx.data(|d| d.get_temp(egui::Id::new((kind, label))))
}

fn click(ctx: &egui::Context, app: &mut Studio, kind: &str, label: &str) {
    let pos = control(ctx, kind, label)
        .unwrap_or_else(|| panic!("Missing {label}"))
        .center();
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    draw_modal(
        ctx,
        app,
        vec![egui::Event::PointerMoved(pos), button(true), button(false)],
    );
    for _ in 0..3 {
        draw_modal(ctx, app, vec![]);
    }
}

#[test]
fn three_position_tiles_and_three_recent_buttons_change_only_the_preview() {
    let (_dir, ctx, mut app) = fixture();
    let choices = [
        DuplicateChoice::default(),
        DuplicateChoice {
            position: Position::Relative,
            point_mm: [5., 1.],
            layer: Some(DuplicateLayer::Palette(PaletteKey::Blue)),
        },
        DuplicateChoice {
            position: Position::Absolute,
            point_mm: [75., 25.],
            layer: None,
        },
    ];
    for choice in choices.into_iter().rev() {
        app.preferences.duplication.remember(choice);
    }
    open_modal(&ctx, &mut app);
    let anchor = app.advanced_duplicate.as_ref().unwrap().displayed;
    for (label, mode, point) in [
        ("Relativa", Position::Relative, [5., 5.]),
        ("Assoluta", Position::Absolute, anchor),
        ("Sovrapposta", Position::Same, [0., 0.]),
    ] {
        click(&ctx, &mut app, "choice-tile", label);
        let draft = app.advanced_duplicate.as_ref().unwrap().choice;
        assert_eq!((draft.position, draft.point_mm), (mode, point));
    }
    let labels = [
        "Sovrapposta\nLivelli originali",
        "Relativa\n5.00, 1.00 mm\nLivello 01",
        "Assoluta\n75.00, 25.00 mm\nLivelli originali",
    ];
    let rects = labels.map(|label| control(&ctx, "duplicate-control", label).unwrap());
    for pair in rects.windows(2) {
        assert_eq!(pair[0].top(), pair[1].top());
        assert!(pair[0].right() < pair[1].left());
        assert!((pair[0].width() - pair[1].width()).abs() < 1.);
    }
    for i in [1, 2, 0] {
        click(&ctx, &mut app, "duplicate-control", labels[i]);
        assert_eq!(app.advanced_duplicate.as_ref().unwrap().choice, choices[i]);
        assert!(app.move_preview().is_some());
        assert_eq!(app.doc, app.saved);
        assert_eq!(app.preferences.duplication.recent, choices);
    }
    press(&ctx, &mut app, Key::Escape, Modifiers::NONE);
    assert!(app.history.undo.is_empty());
    assert!(!app.preferences_path.exists());
}

#[test]
fn active_layers_are_direct_and_other_layers_remain_in_the_popup() {
    let (_dir, ctx, mut app) = fixture();
    let blue = app.doc.resolve_palette_layer(PaletteKey::Blue).unwrap();
    app.doc.set_layer_processing_enabled(blue, false).unwrap();
    let before = app.doc.clone();
    open_modal(&ctx, &mut app);
    let kind = "duplicate-control";
    for code in ["01", "02", "T1"] {
        assert!(control(&ctx, kind, code).is_none());
    }
    click(&ctx, &mut app, kind, "00");
    assert_eq!(
        app.advanced_duplicate.as_ref().unwrap().choice.layer,
        Some(DuplicateLayer::Palette(PaletteKey::Gray))
    );
    click(&ctx, &mut app, kind, "Altri livelli");
    assert!(ctx.memory(|m| m.any_popup_open()));
    for code in ["01", "02", "T1"] {
        assert!(control(&ctx, kind, code).is_some(), "{code}");
    }
    click(&ctx, &mut app, kind, "02");
    assert!(!ctx.memory(|m| m.any_popup_open()));
    assert_eq!(
        app.advanced_duplicate.as_ref().unwrap().choice.layer,
        Some(DuplicateLayer::Palette(PaletteKey::Red))
    );
    click(&ctx, &mut app, kind, "Altri livelli");
    click(&ctx, &mut app, kind, "01");
    assert_eq!(app.doc, before);
    press(&ctx, &mut app, Key::Enter, Modifiers::NONE);
    assert_eq!(app.doc.objects.len(), 3);
    assert_eq!(app.doc.objects.last().unwrap().layer_id, blue);
    assert_eq!(app.doc.layers, before.layers);
    assert_eq!(app.history.undo.len(), 1);
}

#[test]
fn loading_five_recent_choices_keeps_the_first_three_and_other_preferences() {
    let (_dir, _ctx, mut app) = fixture();
    app.preferences.duplication.offset_mm = [17., -3.];
    app.preferences.duplication.recent = (1..=5)
        .map(|x| DuplicateChoice {
            position: Position::Relative,
            point_mm: [x as f64, 0.],
            layer: None,
        })
        .collect();
    std::fs::write(
        &app.preferences_path,
        serde_json::to_vec(&app.preferences).unwrap(),
    )
    .unwrap();
    let loaded = crate::preferences::load_preferences(&app.preferences_path);
    assert!(loaded.warning.is_none());
    app.preferences.duplication.recent.truncate(3);
    assert_eq!(loaded.preferences.duplication, app.preferences.duplication);
}
