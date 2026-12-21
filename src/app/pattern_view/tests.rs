use super::*;
use crate::{
    document::{Document, Geometry, Op},
    fill::pattern::{Motif, SvgTile},
};

pub(super) fn panel() -> Document {
    let mut doc = Document::default();
    doc.layers[0]
        .update_primary_stage(|recipe| {
            recipe.mode = LayerMode::Fill;
            recipe.fill.method = FillMethod::Pattern;
            recipe.fill.angle_degrees = 30.;
            recipe.fill.pattern.motif = Motif::Stars;
            recipe.fill.pattern.size_mm = 15.;
            recipe.fill.pattern.gap_mm = 2.;
        })
        .unwrap();
    doc.add("Panel", Geometry::Rectangle, [10., 10.], [88., 60.]);
    doc.add("Hole", Geometry::Rectangle, [35., 25.], [20., 18.]);
    doc
}

#[test]
fn motif816_no_bridges_or_travel_and_same_endpoints_as_process_fill() {
    let doc = panel();
    let paths = doc.active_objects().map(|o| o.path()).collect::<Vec<_>>();
    let mut spec = doc.layers[0].primary_stage().fill.clone();
    spec.order = FillOrder::Individual;
    let cancel = AtomicBool::new(false);
    for svg in [None,Some(SvgTile::parse(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="-10 0 20 10"><path d="M-10 5C-3 0 2 10 10 5 M0 1V9"/></svg>"#,&cancel).unwrap())] {
        spec.pattern.svg = svg;
        let mut budget = 250_000;
        let drawing = Lines::generate(&paths,&spec,&mut budget,&cancel).unwrap();
        let actual: Vec<_> = drawing.0.iter().flat_map(|(_,p)| p.windows(2)).map(|p| (p[0],p[1])).collect();
        let expected = fill::generate(&paths,&spec,0.01,&cancel).unwrap().regions.into_iter()
            .flat_map(|r| r.sweeps).flat_map(|s| s.rows).flat_map(|r| r.spans).map(|s| (s.start,s.end)).collect::<Vec<_>>();
        assert_eq!(actual,expected);
        assert!(actual.len()>10);
        assert_eq!(budget,250_000-actual.len());
        assert!(actual.iter().all(|(a,b)| !Rect::new(35.001,25.001,54.999,42.999).contains(a.midpoint(*b))));
        let mut tiny = 2;
        assert!(matches!(Lines::generate(&paths,&spec,&mut tiny,&cancel),Err(LIMIT)));
        assert!(Lines::generate(&paths,&spec,&mut budget,&AtomicBool::new(true)).is_err());
    }
}

#[test]
fn motif816_does_not_close_or_repair_invalid_input() {
    let mut doc = panel();
    let cancel = AtomicBool::new(false);
    let mut limit = 10_000;
    doc.objects[1].geometry = Geometry::Path {
        ops: vec![Op::M([0., 0.]), Op::L([9., 0.]), Op::L([5., 8.])],
    };
    let spec = &doc.layers[0].primary_stage().fill;
    let open = doc.objects[1].path();
    assert!(matches!(
        Lines::generate(&[open], spec, &mut limit, &cancel),
        Err("motif.view_open")
    ));
    let outer = doc.objects[0].path();
    assert!(matches!(
        Lines::generate(&[outer.clone(), outer], spec, &mut limit, &cancel),
        Err("motif.view_cross")
    ));
}

#[test]
fn motif816_layer_ink_stays_visible_on_dark_and_light_paper() {
    use egui::Color32;
    assert_eq!(ink([0, 0, 0], Color32::WHITE), Color32::BLACK);
    assert_eq!(ink([255; 3], Color32::BLACK), Color32::WHITE);
    assert_ne!(ink([255; 3], Color32::WHITE), Color32::WHITE);
    assert_ne!(ink([0; 3], Color32::BLACK), Color32::BLACK);
}

#[test]
fn motif816_commit_undo_redo_and_visibility_never_reuse_the_previous_geometry() {
    use crate::{app::Studio, workspace_canvas::WorkspaceLayout};
    use std::time::{Duration, Instant};
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = panel();
    app.preferences.display.engraving_areas = false;
    app.zoom = 2.;
    app.offset = egui::Vec2::ZERO;
    let frame = |app: &mut Studio| {
        let layout = WorkspaceLayout::from_document(&app.doc);
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            app.paint_sheet_patterns(
                ctx,
                &painter,
                ctx.screen_rect(),
                &layout,
                egui::Color32::WHITE,
            );
        });
        output
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::LineSegment { points, .. } => Some(points.to_vec()),
                egui::Shape::Path(p) => Some(p.points),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let ready = |app: &mut Studio| {
        let start = Instant::now();
        loop {
            let paths = frame(app);
            if !paths.is_empty() {
                return paths;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let baseline = ready(&mut app);
    let before = app.doc.clone();
    app.doc.layers[0]
        .update_primary_stage(|recipe| recipe.fill.pattern.gap_mm = 5.)
        .unwrap();
    assert!(app.commit_change(before));
    assert!(frame(&mut app).is_empty());
    let changed = ready(&mut app);
    assert_ne!(baseline, changed);
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(baseline, ready(&mut app));
    app.redo_action();
    assert_eq!(changed, ready(&mut app));
    let before = app.doc.clone();
    app.doc.layers[0].view_enabled = false;
    assert!(app.commit_change(before));
    assert!(frame(&mut app).is_empty());
    app.undo_action();
    assert_eq!(changed, ready(&mut app));
}
