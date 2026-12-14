//! Render invariants and bounded timing for the dense node overlay.
use super::*;

fn fixture(path: &kurbo::BezPath) -> Studio {
    let mut app = Studio::initialize(&egui::Context::default(), false, None);
    let owner = app
        .doc
        .add("Overlay", Geometry::Rectangle, [0., 0.], [20., 20.]);
    app.select_single(Some(owner));
    app.open_node_editor();
    app.node_editor.as_mut().unwrap().model = NodeModel::from_path(path).unwrap();
    app.offset = Vec2::ZERO;
    app.zoom = 1.;
    app
}
fn paint(app: &Studio, ctx: &egui::Context, opacity: f32) -> egui::FullOutput {
    ctx.run(egui::RawInput::default(), |ctx| {
        let mut painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Middle,
            egui::Id::new("nodes"),
        ));
        painter.set_opacity(opacity);
        app.paint_node_overlay(&painter, Rect::from_min_size(Pos2::ZERO, Vec2::splat(500.)));
    })
}
#[test]
fn overlay_preserves_handle_reference_seam_kind_order_and_immutable_source() {
    let mut path = kurbo::BezPath::new();
    path.move_to((10., 10.));
    path.curve_to((20., 10.), (30., 20.), (40., 20.));
    path.line_to((40., 40.));
    path.close_path();
    let mut app = fixture(&path);
    let editor = app.node_editor.as_mut().unwrap();
    let first = NodeId {
        subpath: 0,
        index: 0,
    };
    editor.show_all_handles = false;
    editor.selected.insert(first);
    editor.arrangement_reference = Some(arrangement::Reference {
        owner: editor.object_id,
        id: first,
        point: Point::new(10., 10.),
    });
    editor
        .model
        .set_coupling(
            NodeId {
                subpath: 0,
                index: 1,
            },
            NodeKind::Smooth,
        )
        .unwrap();
    editor
        .model
        .set_coupling(
            NodeId {
                subpath: 0,
                index: 2,
            },
            NodeKind::Symmetric,
        )
        .unwrap();
    let before = app.doc.clone();
    let ctx = egui::Context::default();
    let out = paint(&app, &ctx, 1.);
    let shapes: Vec<_> = out.shapes.into_iter().map(|s| s.shape).collect();
    assert_eq!(
        shapes.len(),
        8,
        "path, selected outgoing handle/arm, reference, seam, three anchors"
    );
    assert!(matches!(shapes[0], egui::Shape::Path(_)));
    assert_eq!(
        shapes[1],
        egui::Shape::line_segment(
            [Pos2::new(10., 10.), Pos2::new(20., 10.)],
            Stroke::new(1., Color32::GRAY)
        )
    );
    assert_eq!(
        shapes[2],
        egui::Shape::circle_filled(Pos2::new(20., 10.), 3., ORANGE)
    );
    assert_eq!(
        shapes[3],
        egui::Shape::circle_stroke(Pos2::new(10., 10.), 8., Stroke::new(1.5, BLUE))
    );
    assert_eq!(
        shapes[4],
        egui::Shape::circle_stroke(Pos2::new(10., 10.), 6., Stroke::new(1.2, ORANGE))
    );
    assert_eq!(
        shapes[5],
        egui::Shape::rect_filled(
            Rect::from_min_max(Pos2::new(6., 6.), Pos2::new(14., 14.)),
            0.,
            ORANGE
        )
    );
    assert_eq!(
        shapes[6],
        egui::Shape::circle_filled(Pos2::new(40., 20.), 4., BLUE)
    );
    assert_eq!(
        shapes[7],
        egui::Shape::convex_polygon(
            vec![
                Pos2::new(40., 35.),
                Pos2::new(45., 40.),
                Pos2::new(40., 45.),
                Pos2::new(35., 40.)
            ],
            BLUE,
            Stroke::NONE
        )
    );
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    app.node_editor.as_mut().unwrap().show_all_handles = true;
    assert_eq!(
        paint(&app, &ctx, 1.).shapes.len(),
        10,
        "unselected incoming handle becomes visible without losing the selected handle"
    );
    let opaque = paint(&app, &ctx, 1.);
    let faded = paint(&app, &ctx, 0.5);
    assert_eq!(opaque.shapes.len(), faded.shapes.len());
    assert_ne!(
        opaque.shapes, faded.shapes,
        "painter opacity must apply to batched markers"
    );
    assert_eq!(app.doc, before);
}

#[test]
fn all_coincident_markers_remain_in_owner_order() {
    let mut path = kurbo::BezPath::new();
    path.move_to((10., 10.));
    path.line_to((10., 10.));
    let mut app = fixture(&path);
    app.node_editor.as_mut().unwrap().selected.insert(NodeId {
        subpath: 0,
        index: 0,
    });
    let shapes = paint(&app, &egui::Context::default(), 1.).shapes;
    let colors: Vec<_> = shapes
        .iter()
        .filter_map(|s| match &s.shape {
            egui::Shape::Rect(r) => Some(r.fill),
            _ => None,
        })
        .collect();
    assert_eq!(
        colors,
        [ORANGE, BLUE],
        "coincident markers are not silently thinned or reordered"
    );
}

#[test]
#[ignore = "bounded native-performance companion; run sequentially with --nocapture"]
fn dense_overlay_paint_and_tessellation_measurement() {
    let mut path = kurbo::BezPath::new();
    path.move_to((50., 60.));
    for i in 1..100_000 {
        let a = i as f64 * std::f64::consts::TAU / 99_999.;
        path.line_to((77.5 + 17.5 * a.cos(), 76.5 + 10.5 * a.sin()));
    }
    let app = fixture(&path);
    let ctx = egui::Context::default();
    for run in 0..6 {
        let start = std::time::Instant::now();
        let out = paint(&app, &ctx, 1.);
        let painted = start.elapsed();
        let shapes = out.shapes.len();
        let primitives = ctx.tessellate(out.shapes, out.pixels_per_point);
        let total = start.elapsed();
        println!(
            "overlay100k run={run} paint_us={} total_us={} shapes={shapes} primitives={}",
            painted.as_micros(),
            total.as_micros(),
            primitives.len()
        );
        assert_eq!(
            shapes, 100_001,
            "every anchor plus the source path must remain"
        );
    }
}
