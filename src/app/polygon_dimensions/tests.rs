use super::*;
use crate::drawing::{DrawingEvent, DrawingSource};
use kurbo::PathEl;

fn session(sides: u16) -> DrawingSession {
    DrawingSession::from_source(
        &DrawingSource {
            kind: DrawingKind::RegularPolygon { sides },
            points: vec![[20., 30.], [28., 36.]],
            handles: vec![],
            closed: true,
        },
        17,
    )
    .unwrap()
}

fn physical_edges(s: &DrawingSession, pose: AffinePlacement) -> Vec<f64> {
    let path = pose.map_path(s.preview().unwrap().unwrap().path);
    let points = path
        .elements()
        .iter()
        .filter_map(|e| match e {
            PathEl::MoveTo(p) | PathEl::LineTo(p) => Some(*p),
            _ => None,
        })
        .collect::<Vec<_>>();
    points
        .iter()
        .enumerate()
        .map(|(i, p)| p.distance(points[(i + 1) % points.len()]))
        .collect()
}

#[test]
fn polygon_dimensions_every_preset_and_custom_count_has_physical_five_mm_sides() {
    for matrix in [
        [1., 0., 0., 1., 0., 0.],
        [0., 2., -2., 0., 100., 40.],
        [-1.2, 1.6, 1.6, 1.2, -20., 15.],
    ] {
        let pose = AffinePlacement::new(matrix).unwrap();
        let mut s = session(5);
        let center = s.source_point(0);
        for sides in [3, 5, 6, 8, 17, 1024] {
            update(&mut s, sides, 5., Some(pose)).unwrap();
            assert_eq!(s.source_point(0), center);
            assert_eq!(s.replace_object_id(), Some(17));
            let p = s.source_point(1).unwrap();
            assert!(((p[0] - 20.) * 6. - (p[1] - 30.) * 8.).abs() < 1e-9);
            for edge in physical_edges(&s, pose) {
                assert!((edge - 5.).abs() < 1e-9, "sides={sides} length={edge}");
            }
            assert!((length(&s, Some(pose)).unwrap() - 5.).abs() < 1e-12);
        }
    }
}

#[test]
fn polygon_dimensions_invalid_or_distorted_requests_preserve_exact_draft() {
    let mut s = session(8);
    let original = s.source_points();
    for (sides, edge) in [
        (2, 5.),
        (1025, 5.),
        (8, 0.),
        (8, -5.),
        (8, f64::INFINITY),
        (8, f64::NAN),
        (8, 1e-20),
    ] {
        assert!(update(&mut s, sides, edge, None).is_err());
        assert_eq!(s.source_points(), original);
        assert_eq!(s.kind(), DrawingKind::RegularPolygon { sides: 8 });
    }
    for matrix in [[2., 0., 0., 1., 0., 0.], [1., 0., 0.3, 1., 0., 0.]] {
        let pose = AffinePlacement::new(matrix).unwrap();
        assert_eq!(length(&s, Some(pose)), None);
        assert!(update(&mut s, 8, 5., Some(pose)).is_err());
        assert_eq!(s.source_points(), original);
    }
    let edge = length(&s, None).unwrap();
    update(&mut s, 8, edge, None).unwrap();
    assert_eq!(
        s.source_points(),
        original,
        "Viewing or accepting unchanged dimensions must not drift source controls"
    );
}

#[test]
fn polygon_dimensions_numeric_enter_keeps_the_retained_editor_open_until_apply() {
    use crate::app::Studio;
    use crate::drawing::DrawingModifiers;
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.start_drawing(DrawingKind::RegularPolygon { sides: 5 });
    app.drawing_event(DrawingEvent::PointerDown {
        world: Point::new(20., 20.),
        modifiers: DrawingModifiers::default(),
    });
    app.drawing_event(DrawingEvent::PointerUp {
        world: Point::new(30., 20.),
        modifiers: DrawingModifiers::default(),
    });
    assert!(app.edit_selected_drawing());
    let before = app.doc.clone();
    let undo = app.history.undo.len();
    fn frame(app: &mut Studio, ctx: &egui::Context, events: Vec<egui::Event>) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1100., 800.),
                )),
                focused: true,
                events,
                ..Default::default()
            },
            |ctx| {
                app.drawing_options_sidebar(ctx);
                app.canvas(ctx);
            },
        );
    }
    let key = |key, modifiers| egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    };
    frame(&mut app, &ctx, vec![]);
    for (name, text) in [("sides", "8"), ("length", "5")] {
        let id = ctx
            .data(|d| d.get_temp::<egui::Id>(egui::Id::new(("polygon-dimension-field", name))))
            .unwrap();
        ctx.memory_mut(|m| m.request_focus(id));
        frame(
            &mut app,
            &ctx,
            vec![
                key(egui::Key::A, egui::Modifiers::COMMAND),
                egui::Event::Text(text.into()),
            ],
        );
        frame(
            &mut app,
            &ctx,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
        );
        assert_eq!(app.doc, before);
        assert_eq!(app.history.undo.len(), undo);
        assert_eq!(
            app.drawing_session.as_ref().unwrap().source_point_count(),
            2
        );
    }
    let draft = app.drawing_session.as_ref().unwrap();
    assert_eq!(draft.kind(), DrawingKind::RegularPolygon { sides: 8 });
    assert!((length(draft, None).unwrap() - 5.).abs() < 1e-12);
    app.drawing_event(DrawingEvent::Finish);
    assert_eq!(app.history.undo.len(), undo + 1);
    assert_ne!(app.doc, before);
}

#[test]
fn polygon_dimensions_retained_editor_cancel_apply_and_history_preserve_peer_and_placement() {
    use crate::app::{Studio, Tool};
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let fixture = session(5).preview().unwrap().unwrap();
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let proposed = crate::commands::drawing::propose_generated(
        &app.doc,
        DrawingKind::RegularPolygon { sides: 5 },
        &fixture,
        &crate::commands::drawing::DrawingTarget::Create {
            name: "Technical polygon".into(),
            location: app.doc.active_page.into(),
            layer_id: app.doc.active_layer_id(),
        },
        crate::commands::drawing::SourceFrame::Owner,
        &cancel,
    )
    .unwrap();
    app.doc = proposed.document;
    let id = app.doc.objects[0].id;
    app.doc.add(
        "Untouched",
        crate::document::Geometry::Ellipse,
        [100., 100.],
        [10., 10.],
    );
    let pose = AffinePlacement::new([0., 2., 2., 0., 30., 80.]).unwrap();
    app.doc.objects[0].placement = pose;
    app.select_single(Some(id));
    let before = app.doc.clone();
    assert!(app.edit_selected_drawing());
    update(app.drawing_session.as_mut().unwrap(), 8, 5., Some(pose)).unwrap();
    app.drawing_event(DrawingEvent::Escape);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(app.edit_selected_drawing());
    update(app.drawing_session.as_mut().unwrap(), 8, 5., Some(pose)).unwrap();
    app.tool = Tool::Drawing(DrawingKind::RegularPolygon { sides: 8 });
    app.drawing_event(DrawingEvent::Finish);
    let after = app.doc.clone();
    assert_eq!(after.objects[0].id, id);
    assert_eq!(after.objects[0].placement, pose);
    assert_eq!(after.objects[1], before.objects[1]);
    assert_eq!(app.history.undo.len(), 1);
    let path = after.objects[0].path();
    for seg in path.segments() {
        use kurbo::ParamCurve;
        assert!((seg.eval(1.).distance(seg.eval(0.)) - 5.).abs() < 1e-10);
    }
    app.undo_action();
    assert_eq!(app.doc, before);
    app.redo_action();
    assert_eq!(app.doc, after);
}
