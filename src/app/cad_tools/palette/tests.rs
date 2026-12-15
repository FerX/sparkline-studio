use super::*;
use egui::accesskit::{Action, ActionRequest, Role, Toggled, TreeUpdate};
use localization::{set_locale, UiLocale};

fn frame(
    ctx: &egui::Context,
    app: &mut Studio,
    screen: Vec2,
    time: f64,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
            events,
            time: Some(time),
            ..Default::default()
        },
        |ctx| app.workspace(ctx),
    )
}

fn choices(
    ctx: &egui::Context,
    tree: &TreeUpdate,
    screen: Vec2,
    active: Mode,
) -> Vec<(Mode, Rect)> {
    let mut result = Vec::new();
    let rail =
        egui::containers::panel::PanelState::load(ctx, egui::Id::new("sparkline-contextual-tools"))
            .unwrap()
            .rect;
    assert!(rail.right() < screen.x * 0.15);
    for &mode in GROUPS.iter().flat_map(|(_, modes)| *modes) {
        let (key, shortcut) = info(mode);
        let name = text(ctx, key);
        let node = tree
            .nodes
            .iter()
            .map(|(_, n)| n)
            .find(|n| n.role() == Role::RadioButton && n.label() == Some(&name));
        if mode.joint() != active.joint() {
            assert!(node.is_none(), "Unexpected {name}");
            continue;
        }
        let node = node.unwrap_or_else(|| panic!("Missing {name}"));
        let b = node.bounds().unwrap();
        let rect = Rect::from_min_max(
            Pos2::new(b.x0 as f32, b.y0 as f32),
            Pos2::new(b.x1 as f32, b.y1 as f32),
        );
        assert!(
            Rect::from_min_size(Pos2::ZERO, screen).contains_rect(rect),
            "{name} {rect:?}"
        );
        assert!(rail.contains_rect(rect), "{name} {rect:?} outside {rail:?}");
        assert_eq!(rect.width(), rect.height());
        assert!((32. ..=44.).contains(&rect.width()));
        assert!(!node.is_hidden() && !node.is_disabled());
        assert_eq!(
            node.toggled(),
            Some(if mode == active {
                Toggled::True
            } else {
                Toggled::False
            }),
            "{name}"
        );
        let hint = text(ctx, description(mode));
        assert!(!hint.starts_with("[missing:"));
        assert_eq!(
            node.description(),
            Some(format!("G {} · {hint}", shortcut.name()).as_str())
        );
        assert!(result.iter().all(|&(_, other)| !rect.intersects(other)));
        result.push((mode, rect));
    }
    let (count, columns, rows) = if active.joint() {
        (4, 1, 4)
    } else {
        (21, 2, 11)
    };
    assert_eq!(result.len(), count);
    for (position, expected) in [(Rect::left as fn(&Rect) -> f32, columns), (Rect::top, rows)] {
        assert_eq!(
            result
                .iter()
                .map(|(_, rect)| position(rect) as i32)
                .collect::<BTreeSet<_>>()
                .len(),
            expected
        );
    }
    result
}

#[test]
fn the_same_twenty_five_targets_work_without_scrolling_or_mutating_the_document() {
    for (locale, width, screen) in [
        (UiLocale::Italian, 370., Vec2::new(1000., 700.)),
        (UiLocale::English, 220., Vec2::new(1100., 720.)),
    ] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut a = Studio::initialize(&ctx, false, None);
        set_locale(&ctx, locale);
        a.preferences.panels.right_panel_width = width;
        let original = a.doc.clone();
        let mut time = 0.;
        let mut render = |app: &mut Studio, events| {
            time += 0.12;
            frame(&ctx, app, screen, time, events)
                .platform_output
                .accesskit_update
                .unwrap()
        };
        for first in [Axes, Fingers] {
            a.activate_cad(first);
            render(&mut a, vec![]);
            let initial = choices(&ctx, &render(&mut a, vec![]), screen, first);
            for &(mode, r) in initial.iter().cycle().skip(1).take(initial.len()) {
                let at = r.center();
                let button = |pressed| egui::Event::PointerButton {
                    pos: at,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                };
                render(&mut a, vec![egui::Event::PointerMoved(at), button(true)]);
                render(&mut a, vec![button(false)]);
                assert_eq!(a.cad.mode, mode);
                assert_eq!(
                    choices(&ctx, &render(&mut a, vec![]), screen, mode),
                    initial,
                    "{locale:?} — {mode:?}"
                );
            }
        }
        assert_eq!(a.doc, original);
        assert!(a.history.undo.is_empty());
    }
}

#[test]
fn hovering_and_accessibility_use_the_same_localized_command() {
    for locale in [UiLocale::English, UiLocale::Italian] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        set_locale(&ctx, locale);
        app.activate_cad(CurvedSlot);
        let screen = Vec2::new(1240., 820.);
        frame(&ctx, &mut app, screen, 0., vec![]);
        let tree = frame(&ctx, &mut app, screen, 0.2, vec![])
            .platform_output
            .accesskit_update
            .unwrap();
        let name = text(&ctx, info(Fingers).0);
        let help = text(&ctx, description(Fingers));
        let target = tree
            .nodes
            .iter()
            .find(|(_, n)| n.role() == Role::RadioButton && n.label() == Some(&name))
            .unwrap()
            .0;
        let pos = choices(&ctx, &tree, screen, CurvedSlot)
            .iter()
            .find(|(m, _)| *m == Fingers)
            .unwrap()
            .1
            .center();
        frame(
            &ctx,
            &mut app,
            screen,
            0.3,
            vec![egui::Event::PointerMoved(pos)],
        );
        let mut visible = String::new();
        for i in 0..15 {
            let out = frame(&ctx, &mut app, screen, 0.4 + i as f64 / 10., vec![]);
            visible.clear();
            for s in &out.shapes {
                if let egui::Shape::Text(t) = &s.shape {
                    visible.push_str(&t.galley.job.text);
                    visible.push('\n');
                }
            }
        }
        assert!(
            visible.contains(&name) && visible.contains("G F") && visible.contains(&help),
            "{visible}"
        );
        assert_eq!(app.cad.mode, CurvedSlot);
        frame(
            &ctx,
            &mut app,
            screen,
            2.,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                target,
                action: Action::Click,
                data: None,
            })],
        );
        assert_eq!(app.cad.mode, Fingers);
    }
}

#[test]
fn reselecting_a_group_or_its_current_tool_preserves_the_first_point() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = Studio::initialize(&ctx, false, None);
    let screen = Vec2::new(1000., 700.);
    let original = app.doc.clone();
    app.activate_cad(Through);
    let mut time = 0.;
    let mut render = |app: &mut Studio, events| {
        time += 0.1;
        frame(&ctx, app, screen, time, events)
            .platform_output
            .accesskit_update
            .unwrap()
    };
    render(&mut app, vec![]);
    let targets = choices(&ctx, &render(&mut app, vec![]), screen, Through);
    let icon = |key| {
        let (r, clip) = ctx
            .data(|d| d.get_temp::<(Rect, Rect)>(egui::Id::new(("toolbar-icon-rect", key))))
            .unwrap();
        assert!(clip.contains_rect(r), "{key} {r:?} outside {clip:?}");
        r.center()
    };
    let zoom = app.zoom;
    let point = Point::new(20., 25.);
    app.cad_step(Pick::at(point), true).unwrap();
    let mut click = |app: &mut Studio, pos| {
        for pressed in [true, false] {
            render(
                app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        render(app, vec![]);
    };
    let last = targets.iter().find(|(m, _)| *m == Segment).unwrap().1;
    let empty = Pos2::new(targets[1].1.center().x, last.center().y);
    for pos in [icon("cad"), targets[1].1.center(), empty] {
        click(&mut app, pos);
        assert_eq!(app.cad.reference(), Some(point));
        assert_eq!(app.cad.mode, Through);
    }
    click(&mut app, icon("joinery"));
    assert_eq!(app.cad.mode, Fingers);
    assert!(app.cad.picks.is_empty());
    assert_eq!(app.zoom, zoom);
    assert_eq!(app.doc, original);
    assert!(app.history.undo.is_empty());
    icon("test");
}

#[test]
fn clear_lines_button_tracks_page_edits_and_a_click_is_one_undo() {
    for locale in [UiLocale::Italian, UiLocale::English] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut a = Studio::initialize(&ctx, false, None);
        set_locale(&ctx, locale);
        a.activate_cad(Axes);
        let mut time = 0.;
        let mut render = |app: &mut Studio, events| {
            time += 0.1;
            frame(&ctx, app, Vec2::new(1000., 700.), time, events)
                .platform_output
                .accesskit_update
                .unwrap()
        };
        let check = |tree: TreeUpdate, count| {
            let name = format!("{} ({count})", text(&ctx, "cad.clear_lines"));
            let node = tree
                .nodes
                .iter()
                .find(|(_, n)| n.role() == Role::Button && n.label() == Some(&name))
                .unwrap();
            assert_eq!(node.1.is_disabled(), count == 0);
        };
        render(&mut a, vec![]);
        check(render(&mut a, vec![]), 0);
        a.cad_step(Pick::at(Point::new(30., 40.)), true).unwrap();
        let original = a.doc.clone();
        check(render(&mut a, vec![]), 2);
        let rect = ctx
            .data(|d| d.get_temp::<Rect>(egui::Id::new(("daily-action-test-rect", "delete"))))
            .unwrap();
        let pos = rect.center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        render(&mut a, vec![egui::Event::PointerMoved(pos), button(true)]);
        render(&mut a, vec![button(false)]);
        assert!(a.doc.objects.is_empty());
        check(render(&mut a, vec![]), 0);
        a.undo_action();
        assert_eq!(a.doc, original);
        check(render(&mut a, vec![]), 2);
    }
}
