//! Exercise the real modal, including pointer hit areas and accessibility actions.
use super::*;
use egui::accesskit::{Action, ActionRequest, Role, TreeUpdate};

fn frame(
    ctx: &egui::Context,
    app: &mut Studio,
    size: Vec2,
    events: Vec<egui::Event>,
) -> TreeUpdate {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            events,
            ..Default::default()
        },
        |ctx| app.settings_editor_modal(ctx),
    )
    .platform_output
    .accesskit_update
    .unwrap()
}

fn press(tree: &TreeUpdate, label: &str) -> Vec<egui::Event> {
    let (_, node) = tree
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some(label))
        .unwrap_or_else(|| panic!("missing {label}"));
    let bounds = node.bounds().unwrap();
    let pos = egui::pos2(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    );
    let mut events = vec![egui::Event::PointerMoved(pos)];
    for pressed in [true, false] {
        events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    events
}

#[test]
fn short_window_menu_switches_with_pointer_and_keyboard_then_applies_only_the_draft() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    crate::app::typography::configure(&ctx);
    let mut app = Studio::initialize(&ctx, false, None);
    let folder = tempfile::tempdir().unwrap();
    app.preferences_path = folder.path().join("settings.json");
    app.preferences.display.language = LanguagePreference::English;
    app.preferences.display.single_page = false;
    app.preferences.display.page_bar_bottom = false;
    let before = app.preferences.clone();
    app.open_settings_editor();
    let draw = |app: &mut Studio, events| frame(&ctx, app, egui::vec2(900., 450.), events);
    for _ in 0..3 {
        draw(&mut app, vec![]);
    }
    let tree = draw(&mut app, vec![]);
    let tabs: Vec<_> = tree
        .nodes
        .iter()
        .filter(|(_, n)| n.role() == Role::Tab)
        .map(|(_, n)| n.bounds().unwrap())
        .collect();
    assert_eq!(tabs.len(), 8);
    assert!(tabs
        .iter()
        .all(|b| b.y0 >= 0. && b.y1 <= 450. && b.height() >= 24.));
    draw(&mut app, press(&tree, "Drawing"));
    assert_eq!(
        app.settings_editor.as_ref().unwrap().tab,
        SettingsTab::Drawing
    );
    draw(
        &mut app,
        vec![egui::Event::Key {
            key: Key::ArrowDown,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_eq!(
        app.settings_editor.as_ref().unwrap().tab,
        SettingsTab::Navigation
    );
    for label in ["Single page", "Bottom", "General", "Navigation"] {
        let view = draw(&mut app, vec![]);
        draw(&mut app, press(&view, label));
    }
    let mut expected = before.clone();
    expected.display.single_page = true;
    expected.display.page_bar_bottom = true;
    assert_eq!(app.preferences, before);
    assert_eq!(app.settings_editor.as_ref().unwrap().draft, expected);
    assert!(!app.preferences_path.exists());
    let view = draw(&mut app, vec![]);
    draw(&mut app, press(&view, "Apply"));
    for _ in 0..120 {
        if app.settings_editor.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        draw(&mut app, vec![]);
    }
    assert!(app.settings_editor.is_none());
    assert_eq!(app.preferences, expected);
    assert_eq!(
        preferences::load_preferences(&app.preferences_path).preferences,
        expected
    );
}

#[test]
fn uneven_programs_edit_only_the_second_fill_stage_and_cancel_is_lossless() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    crate::app::typography::configure(&ctx);
    let mut app = Studio::initialize(&ctx, false, None);
    let folder = tempfile::tempdir().unwrap();
    app.preferences_path = folder.path().join("settings.json");
    app.preferences.display.language = LanguagePreference::English;
    let fill = &mut app.preferences.layer_defaults.starters.fill;
    let mut second = fill.stages()[0].clone();
    second.id += 1;
    second.name = "Second fill pass".into();
    *fill =
        crate::document::ProcessingProgram::new(vec![fill.stages()[0].clone(), second], 3).unwrap();
    let before = app.preferences.clone();
    app.open_settings_editor();
    assert!(app.select_settings_section("layer_defaults"));
    let draw = |app: &mut Studio, events| frame(&ctx, app, egui::vec2(1366., 850.), events);
    for _ in 0..3 {
        draw(&mut app, vec![]);
    }
    let view = draw(&mut app, vec![]);
    let mut targets: Vec<_> = view
        .nodes
        .iter()
        .filter(|(_, n)| {
            n.role() == Role::Button && n.label().is_some_and(|s| s.contains("Fill · Passes"))
        })
        .collect();
    targets.sort_by(|a, b| {
        a.1.bounds()
            .unwrap()
            .y0
            .total_cmp(&b.1.bounds().unwrap().y0)
    });
    assert_eq!(targets.len(), 4);
    draw(
        &mut app,
        vec![egui::Event::AccessKitActionRequest(ActionRequest {
            action: Action::Click,
            target: targets[2].0,
            data: None,
        })],
    );
    let mut expected = before.clone();
    let fill = &mut expected.layer_defaults.starters.fill;
    let mut stages = fill.stages().to_vec();
    stages[1].recipe.passes += 1;
    *fill = crate::document::ProcessingProgram::new(stages, 3).unwrap();
    assert_eq!(app.settings_editor.as_ref().unwrap().draft, expected);
    let tree = draw(&mut app, vec![]);
    draw(&mut app, press(&tree, "Cancel"));
    assert!(app.settings_editor.is_none());
    assert_eq!(app.preferences, before);
    assert!(!app.preferences_path.exists());
}

#[test]
fn ai_selector_returns_focus_and_keeps_default_unchanged_until_chosen() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    crate::app::typography::configure(&ctx);
    let mut app = Studio::initialize(&ctx, false, None);
    let folder = tempfile::tempdir().unwrap();
    app.preferences_path = folder.path().join("settings.json");
    app.preferences.display.language = LanguagePreference::English;
    let before = app.preferences.clone();
    app.open_ai_settings();
    let draw = |app: &mut Studio, events| frame(&ctx, app, egui::vec2(1100., 610.), events);
    for _ in 0..3 {
        draw(&mut app, vec![]);
    }
    let tree = draw(&mut app, vec![]);
    let selector = tree
        .nodes
        .iter()
        .find(|(_, n)| {
            n.role() == Role::ComboBox
                && n.label() == Some("AI connections")
                && n.value() == Some("Codex CLI")
        })
        .unwrap()
        .0;
    draw(&mut app, press(&tree, "AI connections"));
    let popup = draw(&mut app, vec![]);
    draw(&mut app, press(&popup, "Claude CLI"));
    let changed = draw(&mut app, vec![]);
    assert_eq!(changed.focus, selector);
    assert!(changed
        .nodes
        .iter()
        .any(|(id, n)| *id == selector && n.value() == Some("Claude CLI")));
    assert_eq!(app.settings_editor.as_ref().unwrap().draft, before);
    draw(&mut app, press(&changed, "Default connection"));
    assert_eq!(
        app.settings_editor
            .as_ref()
            .unwrap()
            .draft
            .assistant
            .chat
            .default_connection_id,
        "chat-claude"
    );
    let tree = draw(&mut app, vec![]);
    draw(&mut app, press(&tree, "Cancel"));
    assert!(app.settings_editor.is_none());
    assert_eq!(app.preferences, before);
    assert!(!app.preferences_path.exists());
}

#[test]
fn appearance_reset_reverts_zoom_and_grid_in_draft_only() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    crate::app::typography::configure(&ctx);
    let mut app = Studio::initialize(&ctx, false, None);
    let folder = tempfile::tempdir().unwrap();
    app.preferences_path = folder.path().join("settings.json");
    app.preferences.display.language = LanguagePreference::English;
    let before = app.preferences.clone();
    app.open_settings_editor();
    assert!(app.select_settings_section("appearance"));
    let display = &mut app.settings_editor.as_mut().unwrap().draft.display;
    display.interface_zoom_percent = 123;
    display.grid_contrast = 75;
    display.grid_major_every = 10;
    let draw = |app: &mut Studio, events| frame(&ctx, app, egui::vec2(900., 450.), events);
    for _ in 0..3 {
        draw(&mut app, vec![]);
    }
    let tree = draw(&mut app, vec![]);
    draw(&mut app, press(&tree, "Reset zoom and grid"));
    assert_eq!(app.settings_editor.as_ref().unwrap().draft, before);
    assert_eq!(app.preferences, before);
    assert!(!app.preferences_path.exists());
}
