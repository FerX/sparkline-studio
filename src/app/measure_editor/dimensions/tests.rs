use super::*;
use crate::{artwork_clipboard, processing, project_storage};
use std::sync::atomic::AtomicBool;

fn setup() -> (Studio, u64, Dimensions) {
    let mut a = Studio::initialize(&egui::Context::default(), false, None);
    let id = a
        .doc
        .add("Panel", Geometry::Rectangle, [15., 25.], [30., 20.]);
    let dims = Dimensions {
        width: true,
        height: true,
        ..Default::default()
    };
    (a, id, dims)
}

fn labels(a: &Studio) -> Vec<String> {
    let ctx = egui::Context::default();
    let output = ctx.run(egui::RawInput::default(), |ctx| {
        let painter = ctx.layer_painter(egui::LayerId::background());
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(900.));
        for o in a.doc.objects.iter().filter(|o| a.doc.artwork_visible(o)) {
            a.paint_object_dimensions(&painter, rect, o, o.bounds(), [0., 0.]);
        }
    });
    output
        .shapes
        .into_iter()
        .filter_map(|s| match s.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        })
        .collect()
}

#[test]
fn preview_does_not_mutate_and_only_dimensions_follow_a_resize() {
    let (mut a, id, dims) = setup();
    a.zoom = 6.;
    a.select_single(Some(id));
    let before = a.doc.clone();
    a.open_measure();
    assert!(labels(&a).is_empty());
    a.measure_editor
        .as_mut()
        .unwrap()
        .dimensions
        .as_mut()
        .unwrap()
        .draft = dims;
    let initial = labels(&a);
    assert_eq!(initial.len(), 2);
    assert!(initial[0].starts_with("30") && initial[1].starts_with("20"));
    assert_eq!(a.doc, before);
    a.measure_editor = None;
    a.commit_dimensions(id, Some(dims));
    assert_eq!(initial, labels(&a));
    let saved = a.doc.clone();
    a.doc.objects[0].size[0] = 41.;
    assert!(a.commit_change(saved.clone()));
    let updated = labels(&a);
    assert!(updated[0].starts_with("41"));
    assert_eq!(initial[1], updated[1]);
    a.undo_action();
    assert_eq!(a.doc, saved);
    a.undo_action();
    assert_eq!(a.doc, before);
    a.redo_action();
    assert_eq!(a.doc, saved);
    a.commit_dimensions(id, None);
    assert_eq!(a.doc, before);
    a.undo_action();
    assert_eq!(a.doc, saved);
    let layer = a.doc.objects[0].layer_id;
    a.doc.set_layer_visibility(layer, false).unwrap();
    assert!(labels(&a).is_empty());
    assert!(Edit::new(&a.doc, id).is_none());
}

#[test]
fn dimensions_survive_native_container_and_clipboard_without_changing_machine_plan() {
    let (mut a, id, dims) = setup();
    let cancel = AtomicBool::new(false);
    let plan = |doc: &Document| processing::prepare(doc, &cancel, |_, _| {}).unwrap().data;
    let before = plan(&a.doc);
    assert!(!before.is_empty());
    a.commit_dimensions(id, Some(dims));
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("dimensions.spark");
    project_storage::save(&a.doc, &path, None, &cancel).unwrap();
    let loaded = project_storage::load(&path, &cancel).unwrap().document;
    assert_eq!(loaded, a.doc);
    assert_eq!(plan(&loaded), before);
    let clipboard = artwork_clipboard::capture(&loaded, &[id], &cancel).unwrap();
    let copy = artwork_clipboard::paste(
        &loaded,
        &clipboard,
        loaded.active_page.into(),
        [35., 0.],
        &cancel,
    )
    .unwrap();
    let other = copy.selection[0];
    assert_ne!(other, id);
    let mut doc = copy.document;
    assert_eq!(doc.objects[1].drafting.dimensions, Some(dims));
    cad::set_dimensions(&mut doc, other, None).unwrap();
    assert_eq!(doc.objects[0].drafting.dimensions, Some(dims));
    assert!(doc.objects[1].drafting.dimensions.is_none());
}

#[test]
fn only_compatible_dimensions_are_shown_after_a_shape_change() {
    let (mut a, id, _) = setup();
    a.zoom = 6.;
    a.doc.objects[0].geometry = Geometry::Ellipse;
    a.doc.objects[0].size = [20., 20.];
    let d = Dimensions {
        diameter: true,
        ..Default::default()
    };
    cad::set_dimensions(&mut a.doc, id, Some(d)).unwrap();
    assert!(labels(&a)[0].starts_with("Ø 20"));
    let radius = Dimensions {
        radius: true,
        ..Default::default()
    };
    cad::set_dimensions(&mut a.doc, id, Some(radius)).unwrap();
    assert!(labels(&a)[0].starts_with("R 10"));
    a.doc.objects[0].size[0] = 24.;
    assert!(labels(&a).is_empty());
    assert!(Edit::new(&a.doc, id).unwrap().outdated);
    assert!(cad::set_dimensions(&mut a.doc, id, Some(d)).is_err());
    cad::set_dimensions(&mut a.doc, id, None).unwrap();
    let segment = crate::cad::Primitive::Line(kurbo::Line::new((20., 30.), (50., -10.)));
    a.doc = cad::create(&a.doc, &[segment], false, crate::cad::Mode::Segment)
        .unwrap()
        .document;
    let id = a.doc.objects[1].id;
    let linear = Dimensions {
        length: true,
        angle: true,
        ..Default::default()
    };
    cad::set_dimensions(&mut a.doc, id, Some(linear)).unwrap();
    let label = &labels(&a)[0];
    assert!(label.starts_with("50") && label.contains("53") && label.contains("°"));
}

#[test]
fn malformed_or_unsupported_annotations_do_not_modify_the_source() {
    let (mut a, id, dims) = setup();
    for invalid in [
        Dimensions::default(),
        Dimensions {
            offset_mm: f64::NAN,
            ..dims
        },
        Dimensions {
            radius: true,
            diameter: true,
            ..dims
        },
    ] {
        let before = a.doc.clone();
        assert!(cad::set_dimensions(&mut a.doc, id, Some(invalid)).is_err());
        assert_eq!(a.doc, before);
        let mut bad = before;
        bad.objects[0].drafting.dimensions = Some(invalid);
        assert!(bad.validate().is_err());
    }
    a.doc.version = 38;
    assert!(Edit::new(&a.doc, id).unwrap().needs_save);
    assert!(cad::set_dimensions(&mut a.doc, id, Some(dims)).is_err());
    assert!(a.doc.objects[0].drafting.is_empty());
    a.doc.objects[0].drafting.dimensions = Some(dims);
    assert!(a.doc.validate().is_err());
}

#[test]
fn axial_measurements_have_no_empty_or_duplicate_projection() {
    for (end, horizontal) in [((55., 25.), true), ((15., 65.), false)] {
        let mut a = Studio::initialize(&egui::Context::default(), false, None);
        let line = crate::cad::Primitive::Line(kurbo::Line::new((15., 25.), end));
        a.doc = cad::create(&a.doc, &[line], false, crate::cad::Mode::Segment)
            .unwrap()
            .document;
        let id = a.doc.objects[0].id;
        let available = Edit::new(&a.doc, id).unwrap().available;
        assert_eq!(
            (available.width, available.height),
            (horizontal, !horizontal)
        );
        let dim = Dimensions {
            width: horizontal,
            height: !horizontal,
            length: true,
            angle: true,
            ..Default::default()
        };
        cad::set_dimensions(&mut a.doc, id, Some(dim)).unwrap();
        let text = labels(&a);
        assert_eq!(text.len(), 1);
        assert!(text[0].starts_with("40") && text[0].ends_with('°'));
        assert!(cad::set_dimensions(
            &mut a.doc,
            id,
            Some(Dimensions {
                width: true,
                height: true,
                ..dim
            })
        )
        .is_err());
    }
}

#[test]
fn radial_labels_near_page_edges_keep_a_real_contact_and_fit_the_sheet() {
    let paper = Rect::from_min_size(Pos2::ZERO, Vec2::new(700., 500.));
    let size = Vec2::new(80., 23.);
    for c in [egui::pos2(635., 65.), egui::pos2(65., 435.), paper.center()] {
        for reverse in [true, false] {
            let circle = |t: f64| c + Vec2::angled((t * std::f64::consts::TAU) as f32) * 60.;
            let (on, end) = radial_leader(paper, size, c, circle, true, reverse, 54.);
            assert!(paper.contains_rect(Rect::from_center_size(end, size)));
            assert!((on.distance(c) - 60.).abs() < 1e-4);
            if c == paper.center() {
                assert_eq!(on.x < c.x, reverse);
            }
        }
    }
}
