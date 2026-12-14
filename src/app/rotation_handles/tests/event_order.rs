use super::*;

fn render(
    app: &mut Studio,
    ctx: &egui::Context,
    screen: Rect,
    time: f64,
    events: Vec<egui::Event>,
) {
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(time),
            events,
            ..Default::default()
        },
        |ctx| {
            app.shortcuts(ctx);
            app.canvas(ctx);
        },
    );
}

fn escape(pressed: bool) -> egui::Event {
    egui::Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

#[derive(Clone, Copy, Debug)]
enum Handle {
    Scale,
    Rotation,
    Shear,
}

fn handle_positions(app: &mut Studio, rect: Rect, handle: Handle) -> (Pos2, Pos2) {
    let bounds = app.rotation_context().unwrap().bounds;
    let corner = app.rotation_corner_handles(bounds, rect)[0];
    match handle {
        Handle::Scale => (corner, corner - Vec2::new(36., 14.)),
        Handle::Rotation => (corner, corner + Vec2::new(24., -20.)),
        Handle::Shear => {
            let side = app.shear_handles(bounds, rect).next().unwrap().0;
            (side, side + Vec2::new(30., 0.))
        }
    }
}

#[test]
fn handle_press_supersedes_pending_body_click() {
    let (mut app, screen, _, _) = setup();
    app.fit = false;
    app.rotation_handles.enabled = false;
    let ctx = egui::Context::default();
    render(&mut app, &ctx, screen, 0.5, vec![]);
    let rect = app.view_zoom_rect.unwrap();
    let (start, end) = handle_positions(&mut app, rect, Handle::Scale);
    let body = app.screen([70., 65.], rect);
    render(
        &mut app,
        &ctx,
        screen,
        1.,
        vec![
            egui::Event::PointerMoved(body),
            button(body, true),
            button(body, false),
        ],
    );
    let deadline = app.rotation_handles.pending_mode.as_ref().unwrap().0;
    render(&mut app, &ctx, screen, 1.05, vec![button(start, true)]);
    assert!(app.scale_handles.drag.is_some());
    render(
        &mut app,
        &ctx,
        screen,
        deadline + 0.1,
        vec![egui::Event::PointerMoved(end)],
    );
    assert!(
        !app.rotation_handles.enabled,
        "body click changed mode during scale"
    );
    assert!(app.rotation_handles.pending_mode.is_none() && app.scale_handles.drag.is_some());
    render(
        &mut app,
        &ctx,
        screen,
        deadline + 0.2,
        vec![button(end, false)],
    );
    assert_eq!(app.history.undo.len(), 1);
    assert!(!app.rotation_handles.enabled);
}

#[test]
fn handle_escape_and_release_follow_workspace_event_order() {
    for handle in [Handle::Scale, Handle::Rotation, Handle::Shear] {
        for held_before_frame in [true, false] {
            for escape_before_release in [false, true] {
                let (mut app, screen, _, _) = setup();
                app.fit = false;
                app.rotation_handles.enabled = !matches!(handle, Handle::Scale);
                app.preview_open = true;
                let ctx = egui::Context::default();
                render(&mut app, &ctx, screen, 0.5, vec![]);
                let before = app.doc.clone();
                let rect = app.view_zoom_rect.unwrap();
                let (start, end) = handle_positions(&mut app, rect, handle);
                let mut events = vec![button(start, true), egui::Event::PointerMoved(end)];
                if held_before_frame {
                    render(&mut app, &ctx, screen, 1., std::mem::take(&mut events));
                    assert!(
                        app.scale_handles.drag.is_some() || app.rotation_handles.drag.is_some()
                    );
                }
                if escape_before_release {
                    events.extend([escape(true), button(end, false)]);
                } else {
                    events.extend([button(end, false), escape(true)]);
                }
                render(&mut app, &ctx, screen, 2., events);

                assert!(app.scale_handles.drag.is_none() && app.rotation_handles.drag.is_none());
                assert_eq!(
                    app.history.undo.len(),
                    usize::from(!escape_before_release),
                    "{handle:?}, held before frame: {held_before_frame}"
                );
                if escape_before_release {
                    assert_eq!(app.doc, before);
                    assert!(app.preview_open);
                    render(&mut app, &ctx, screen, 3., vec![escape(true)]);
                    assert!(
                        app.preview_open,
                        "key repeat escaped the transform's cancellation"
                    );
                    render(
                        &mut app,
                        &ctx,
                        screen,
                        4.,
                        vec![escape(false), escape(true)],
                    );
                    assert!(
                        !app.preview_open,
                        "a new Escape press should reach the idle workspace"
                    );
                } else {
                    let [a, b, c, d, _, _] = app.doc.objects[0].placement.matrix;
                    match handle {
                        Handle::Scale => assert!(a == d && a > 1. && b == 0. && c == 0.),
                        Handle::Rotation => assert!(a == d && b.abs() > 0.02 && b == -c),
                        Handle::Shear => assert!(a == 1. && d == 1. && b == 0. && c != 0.),
                    }
                    app.undo_action();
                    assert_eq!(app.doc, before);
                }
            }
        }
    }
}

#[test]
fn handle_escape_also_cancels_preparation_without_reordering_the_gesture() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    };

    for escape_before_release in [true, false] {
        let (mut app, screen, _, _) = setup();
        app.fit = false;
        let ctx = egui::Context::default();
        render(&mut app, &ctx, screen, 0.5, vec![]);
        let before = app.doc.clone();
        let rect = app.view_zoom_rect.unwrap();
        let (start, end) = handle_positions(&mut app, rect, Handle::Rotation);
        render(
            &mut app,
            &ctx,
            screen,
            1.,
            vec![button(start, true), egui::Event::PointerMoved(end)],
        );
        assert!(app.rotation_handles.drag.is_some());

        let (_sender, rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        app.job = Some(super::super::super::Job {
            rx,
            observation: Arc::new(Default::default()),
            progress: Arc::new(Mutex::new(None)),
            cancel: Arc::clone(&cancelled),
            revision: app.revision,
        });
        app.daily.action = Some(super::super::super::daily_processing::PreparationAction::Preview);
        let release = button(end, false);
        let events = if escape_before_release {
            vec![escape(true), release]
        } else {
            vec![release, escape(true)]
        };
        render(&mut app, &ctx, screen, 2., events);
        assert!(cancelled.load(Ordering::Acquire) && app.daily.action.is_none());
        assert_eq!(app.history.undo.len(), usize::from(!escape_before_release));
        if !escape_before_release {
            app.undo_action();
        }
        assert_eq!(app.doc, before);
    }
}
