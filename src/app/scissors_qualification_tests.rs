//! Opt-in qualification corpus for continuous scissors.
//!
//! The fixture contains only synthetic vector artwork and never configures or
//! operates a machine. Set `SPARKLINE_SCISSORS_QUALIFICATION_FIXTURE` to copy
//! the validated project to a persistent path for native operator review.

use super::*;
use crate::linked_artwork::{self, LinkKind};
use kurbo::{BezPath, ParamCurve, Point, Rect, Shape};
use std::sync::atomic::AtomicBool;

struct QualificationFixture {
    document: Document,
    grouped_pick: Point,
    linked_source_pick: Point,
    linked_output_pick: Point,
}

fn add_path(document: &mut Document, name: &str, path: BezPath) -> u64 {
    let id = document.add(
        name,
        crate::document::Geometry::Rectangle,
        [0., 0.],
        [1., 1.],
    );
    let object = document
        .objects
        .iter_mut()
        .find(|object| object.id == id)
        .unwrap();
    crate::commands::replace_path(object, path).unwrap();
    id
}

fn line(a: (f64, f64), b: (f64, f64)) -> BezPath {
    let mut path = BezPath::new();
    path.move_to(a);
    path.line_to(b);
    path
}

fn qualification_fixture() -> QualificationFixture {
    let mut document = Document::default();
    document.pages[0].size = [240., 160.];

    let seam_id = document.add(
        "Closed seam · affine target",
        crate::document::Geometry::Rectangle,
        [0., 0.],
        [1., 1.],
    );
    let seam = Rect::new(0., 0., 40., 30.).to_path(1e-6);
    let seam_object = document
        .objects
        .iter_mut()
        .find(|object| object.id == seam_id)
        .unwrap();
    crate::commands::replace_local_path(seam_object, seam).unwrap();
    seam_object.placement =
        crate::placement::AffinePlacement::new([0., 1., -1., 0., 60., 15.]).unwrap();
    add_path(
        &mut document,
        "Closed seam · cutter A",
        line((35., 17.), (35., 53.)),
    );
    add_path(
        &mut document,
        "Closed seam · cutter B",
        line((55., 17.), (55., 53.)),
    );

    let grouped_a = add_path(
        &mut document,
        "Grouped refusal · upper",
        line((95., 25.), (130., 25.)),
    );
    let grouped_b = add_path(
        &mut document,
        "Grouped refusal · lower",
        line((95., 35.), (130., 35.)),
    );
    document
        .create_group(
            document.active_page,
            "Grouped scissors qualification",
            &[grouped_a, grouped_b],
        )
        .unwrap();

    let linked_source = add_path(
        &mut document,
        "Linked refusal · source",
        line((155., 25.), (180., 35.)),
    );
    let linked = linked_artwork::create_in_document(
        &document,
        linked_source,
        LinkKind::Clone,
        [0., 20.],
        &AtomicBool::new(false),
    )
    .unwrap();
    let linked_output = linked.selection[0];
    document = linked.document;
    document
        .objects
        .iter_mut()
        .find(|object| object.id == linked_output)
        .unwrap()
        .name = "Linked refusal · output clone".into();

    add_path(
        &mut document,
        "Degree-three branch · west",
        line((25., 115.), (45., 115.)),
    );
    add_path(
        &mut document,
        "Degree-three branch · east",
        line((45., 115.), (65., 115.)),
    );
    add_path(
        &mut document,
        "Degree-three branch · north",
        line((45., 115.), (45., 135.)),
    );
    document.validate().unwrap();

    QualificationFixture {
        document,
        grouped_pick: Point::new(110., 25.),
        linked_source_pick: Point::new(167.5, 30.),
        linked_output_pick: Point::new(167.5, 50.),
    }
}

#[test]
fn qualification_fixture_roundtrips_through_real_project_storage() {
    let fixture = qualification_fixture();
    let directory = tempfile::tempdir().unwrap();
    let temporary = directory.path().join("scissors-qualification.spark");
    let cancel = AtomicBool::new(false);
    crate::project_storage::save(&fixture.document, &temporary, None, &cancel).unwrap();
    let loaded = crate::project_storage::load(&temporary, &cancel).unwrap();
    assert_eq!(loaded.document, fixture.document);
    for name in [
        "Closed seam · affine target",
        "Grouped refusal · upper",
        "Linked refusal · source",
        "Linked refusal · output clone",
        "Degree-three branch · west",
    ] {
        assert!(loaded
            .document
            .objects
            .iter()
            .any(|object| object.name == name));
    }
    if let Ok(destination) = std::env::var("SPARKLINE_SCISSORS_QUALIFICATION_FIXTURE") {
        std::fs::copy(&temporary, destination).unwrap();
    }
}

#[test]
fn grouped_and_linked_targets_refuse_without_document_mutation() {
    let fixture = qualification_fixture();
    let before = fixture.document.clone();
    let captured = capture(&fixture.document).unwrap();
    for point in [
        fixture.grouped_pick,
        fixture.linked_source_pick,
        fixture.linked_output_pick,
    ] {
        assert!(
            prepare(&captured, point, 1., None, &AtomicBool::new(false),)
                .unwrap_err()
                .contains("independent")
        );
        assert_eq!(fixture.document, before);
    }
    linked_artwork::require_document_fresh(&fixture.document).unwrap();
}

#[test]
fn closed_seam_wrap_proposal_retains_exact_native_segments() {
    let target_path = Rect::new(0., 0., 40., 30.).to_path(1e-6);
    let target = crate::path_editing::PathSource {
        object_id: 1,
        path: target_path.clone(),
    };
    let cutters = [
        crate::path_editing::PathSource {
            object_id: 2,
            path: line((8., -5.), (8., 35.)),
        },
        crate::path_editing::PathSource {
            object_id: 3,
            path: line((32., -5.), (32., 35.)),
        },
    ];
    let partition =
        crate::path_editing::prepare_scissors(&target, &cutters, 1e-5, &AtomicBool::new(false))
            .unwrap();
    let proposal = partition
        .proposal_at(Point::new(0., 15.), &AtomicBool::new(false))
        .unwrap();
    assert_eq!(proposal.removed.len(), 1);
    assert_eq!(proposal.replacements.len(), 1);
    assert_eq!(proposal.removed[0].segments().count(), 3);
    assert!((proposal.removed[0].bounding_box().width() - 8.).abs() < 1e-3);
    assert!((proposal.removed[0].bounding_box().height() - 30.).abs() < 1e-3);
    let retained = proposal.replacements[0].segments().collect::<Vec<_>>();
    let removed = proposal.removed[0].segments().collect::<Vec<_>>();
    assert!(retained
        .iter()
        .chain(&removed)
        .all(|segment| matches!(segment, kurbo::PathSeg::Line(_))));
    for segment in retained.iter().chain(&removed) {
        for t in [0., 0.5, 1.] {
            let point = segment.eval(t);
            assert!(point.x.is_finite() && point.y.is_finite());
        }
    }
    assert_eq!(target.path, target_path);
}

#[test]
fn tangent_worker_refusal_is_persistent_and_cannot_publish_a_deletion() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    app.doc.pages[0].size = [200., 140.];
    app.doc
        .add("Tangent target", Geometry::Ellipse, [20., 20.], [40., 40.]);
    add_path(&mut app.doc, "Tangent cutter", line((10., 60.), (70., 60.)));
    app.saved = app.doc.clone();
    let before = app.doc.clone();
    if let Ok(destination) = std::env::var("SPARKLINE_SCISSORS_TANGENCY_FIXTURE") {
        crate::project_storage::save(
            &before,
            std::path::Path::new(&destination),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
    }
    app.open_scissors();
    let point = Point::new(20., 40.);
    let editor = app.scissors_editor.as_mut().unwrap();
    let refusal = prepare(&editor.capture, point, 1., None, &AtomicBool::new(false)).unwrap_err();
    assert!(refusal.contains("touch") || refusal.contains("ambiguous"));
    editor.pointer = Some(point);
    let (tx, rx) = mpsc::channel();
    editor.work = Some(Work {
        rx,
        cancel: Arc::new(AtomicBool::new(false)),
    });
    tx.send((editor.generation, Err(refusal.clone()))).unwrap();
    editor.poll();
    assert!(editor.ready.is_none());
    assert_eq!(editor.error.as_deref(), Some(refusal.as_str()));
    editor.poll();
    assert_eq!(editor.error.as_deref(), Some(refusal.as_str()));
    app.scissors_click(point, false, false);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}
