use super::*;
use crate::{
    document::{Geometry, LayerMode, Op},
    page_division::{build, Spec},
};
use kurbo::{PathEl, Shape};
use std::sync::atomic::AtomicBool;

const SHEET: Spec = Spec {
    size: [110., 110.],
    margin: 5.,
};

fn panel() -> Document {
    let mut doc = Document::default();
    doc.set_page_size([200., 200.]).unwrap();
    doc.add("Panel", Geometry::Rectangle, [20., 20.], [160., 160.]);
    doc
}

#[test]
fn no_extra_cut_across_join_and_original_undo_redo_and_reopen_are_exact() {
    let mut a = Studio::initialize(&egui::Context::default(), false, None);
    a.doc = panel();
    let original = a.doc.clone();
    let cancel = AtomicBool::new(false);
    let ready = build(original.clone(), SHEET, &cancel).unwrap();
    let key = division::Key::new(&a, SHEET);
    a.accept_division(key, ready).unwrap();
    assert_eq!(a.history.undo.len(), 1);
    assert_eq!(a.doc.pages.len(), 5);
    assert_eq!(a.doc.active_page, a.doc.pages[1].id);
    assert_eq!(a.doc.layers, original.layers);
    assert_eq!(a.doc.objects[0], original.objects[0]);
    assert_eq!(a.doc.pages[0], original.pages[0]);
    assert_eq!(a.doc.objects.len(), 5);
    for o in &a.doc.objects[1..] {
        let b = o.bounds();
        assert!(
            b.x0 >= 5. - 1e-8 && b.y0 >= 5. - 1e-8 && b.x1 <= 105. + 1e-8 && b.y1 <= 105. + 1e-8
        );
        assert!((o.path().perimeter(1e-7) - 160.).abs() < 1e-8);
        assert_eq!(o.layer_id, original.objects[0].layer_id);
    }
    let after = a.doc.clone();
    let mut output = after.clone();
    for sheet in &after.pages[1..] {
        output.set_active_page(sheet.id).unwrap();
        let plan = crate::processing::prepare(&output, &cancel, |_, _| {}).unwrap();
        assert!((plan.powered_length_mm - 160.).abs() < 1e-8);
        assert!(!plan.export(&cancel).unwrap().is_empty());
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("split.spark");
    crate::project_storage::save(&after, &path, None, &cancel).unwrap();
    assert_eq!(
        crate::project_storage::load(&path, &cancel)
            .unwrap()
            .document,
        after
    );
    a.undo_action();
    assert_eq!(a.doc, original);
    a.redo_action();
    assert_eq!(a.doc, after);
}

#[test]
fn transformed_cubic_and_seam_are_each_retained_once_in_projected_groups() {
    let mut doc = panel();
    let a = doc.add(
        "Seam",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::L([0., 1.])],
        },
        [100., 5.],
        [1., 190.],
    );
    let b = doc.add(
        "Curve",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::C([0.3, 1.], [0.7, 0.], [1., 1.])],
        },
        [0., 10.],
        [170., 175.],
    );
    doc.objects[2].placement = doc.objects[2].placement.translate_world([10., 0.]).unwrap();
    doc.create_group(doc.active_page, "Pair", &[a, b]).unwrap();
    let expected = doc.objects[2].path().perimeter(1e-8);
    let result = build(doc, SHEET, &AtomicBool::new(false)).unwrap().document;
    result.validate().unwrap();
    let parts = &result.objects[3..];
    let total = |name: &str| {
        parts
            .iter()
            .filter(|o| o.name == name)
            .map(|o| o.path().perimeter(1e-8))
            .sum::<f64>()
    };
    assert!((total("Seam") - 190.).abs() < 1e-7);
    assert!((total("Curve") - expected).abs() < 1e-6);
    for o in parts.iter().filter(|o| o.name == "Curve") {
        assert!(o
            .path()
            .elements()
            .iter()
            .any(|el| matches!(el, PathEl::CurveTo(..))));
        assert_eq!(result.root_group_for(o.id).unwrap().name, "Pair");
    }
}

#[test]
fn crossing_fill_and_bridges_are_rejected_whole_fill_and_empty_cells_are_safe() {
    let mut doc = panel();
    doc.objects[0].manual_bridge_anchors.push([20., 40.]);
    assert!(build(doc.clone(), SHEET, &AtomicBool::new(false)).is_err());
    doc.objects[0].manual_bridge_anchors.clear();
    let layer = &mut doc.layers[0];
    let mut stage = layer.program.stages()[0].clone();
    stage.recipe.set_mode(LayerMode::Fill).unwrap();
    layer.program = layer.program.replace_stage(stage.id, stage).unwrap();
    let Err(crate::page_division::Issue::Whole { name, grid, bounds }) =
        build(doc.clone(), SHEET, &AtomicBool::new(false))
    else {
        panic!("The operator must be able to locate the conflicting shape")
    };
    assert_eq!(name, "Panel");
    assert_eq!(grid, [2, 2]);
    assert_eq!(bounds, kurbo::Rect::new(20., 20., 180., 180.));
    doc.objects[0].size = [12., 14.];
    doc.add("B", Geometry::Ellipse, [125., 45.], [30., 22.]);
    let result = build(doc.clone(), SHEET, &AtomicBool::new(false))
        .unwrap()
        .document;
    assert_eq!(result.pages.len(), 3);
    assert_eq!(result.objects[3].geometry, doc.objects[1].geometry);
    assert_eq!(result.layers, doc.layers);
}

#[test]
fn cancellation_limits_margins_and_stale_review_never_publish() {
    for spec in [
        Spec {
            margin: 55.,
            ..SHEET
        },
        Spec {
            size: [11., 11.],
            ..SHEET
        },
        Spec {
            margin: f64::NAN,
            ..SHEET
        },
    ] {
        assert!(build(panel(), spec, &AtomicBool::new(false)).is_err());
    }
    assert!(build(panel(), SHEET, &AtomicBool::new(true)).is_err());
    let mut a = Studio::initialize(&egui::Context::default(), false, None);
    a.doc = panel();
    let key = division::Key::new(&a, SHEET);
    let ready = build(a.doc.clone(), SHEET, &AtomicBool::new(false)).unwrap();
    a.project_epoch += 1;
    assert!(a.accept_division(key, ready).is_err());
    assert_eq!(a.doc, panel());
    assert!(a.history.undo.is_empty());
}

#[test]
fn overhangs_tangent_and_corner_crossings_do_not_add_cuts_or_change_another_job() {
    let mut doc = panel();
    let original = doc.active_page;
    doc.add_job("Keep").unwrap();
    doc.add("No copy", Geometry::Rectangle, [1., 1.], [15., 10.]);
    doc.set_active_page(original).unwrap();
    doc.add(
        "Diagonal",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::L([1., 1.])],
        },
        [-10., -10.],
        [220., 220.],
    );
    doc.add(
        "Tangent",
        Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::Q([1., 0.5], [0., 1.])],
        },
        [10., 0.],
        [160., 190.],
    );
    let originals = doc.objects.len();
    let result = build(doc.clone(), SHEET, &AtomicBool::new(false))
        .unwrap()
        .document;
    assert_eq!(result.jobs, doc.jobs);
    assert_eq!(&result.pages[..2], &doc.pages);
    assert_eq!(&result.objects[..originals], &doc.objects);
    let fragments = &result.objects[originals..];
    assert!(!fragments.iter().any(|o| o.name == "No copy"));
    for i in [2, 3] {
        let source = &doc.objects[i];
        let length = fragments
            .iter()
            .filter(|o| o.name == source.name)
            .map(|o| o.path().perimeter(1e-8))
            .sum::<f64>();
        assert!((source.path().perimeter(1e-8) - length).abs() < 1e-6);
    }
    assert_eq!(fragments.iter().filter(|o| o.name == "Diagonal").count(), 3);
    assert_eq!(fragments.iter().filter(|o| o.name == "Tangent").count(), 2);
}
