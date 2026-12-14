use super::*;
use kurbo::ParamCurve;
fn line(doc: &mut Document, a: (f64, f64), b: (f64, f64)) -> u64 {
    let id = doc.add(
        "Line",
        crate::document::Geometry::Rectangle,
        [0., 0.],
        [1., 1.],
    );
    let mut path = BezPath::new();
    path.move_to(a);
    path.line_to(b);
    crate::commands::replace_path(doc.objects.iter_mut().find(|o| o.id == id).unwrap(), path)
        .unwrap();
    id
}
fn fixture() -> Document {
    let mut doc = Document::default();
    line(&mut doc, (0., 20.), (60., 20.));
    line(&mut doc, (20., 0.), (20., 40.));
    line(&mut doc, (40., 0.), (40., 40.));
    doc
}
fn prepare_at(editor: &ScissorsEditor, p: Point) -> Prepared {
    prepare(&editor.capture, p, 1., None, &AtomicBool::new(false))
        .unwrap()
        .unwrap()
}
#[test]
fn scissors_prepares_only_hit_span_and_reuses_partition() {
    let doc = fixture();
    let editor = ScissorsEditor::new(&doc, 4).unwrap();
    let picked = prepare_at(&editor, Point::new(30., 20.));
    assert!(!picked.whole);
    assert_eq!(picked.proposal.replacements.len(), 2);
    assert_eq!(
        picked.proposal.removed[0].bounding_box(),
        kurbo::Rect::new(20., 20., 40., 20.)
    );
    let again = prepare(
        &editor.capture,
        Point::new(5., 20.),
        1.,
        Some((
            picked.target,
            picked.partition.target_subpath(),
            picked.partition.clone(),
        )),
        &AtomicBool::new(false),
    )
    .unwrap()
    .unwrap();
    assert!(Arc::ptr_eq(&picked.partition, &again.partition));
    assert!(prepare(
        &editor.capture,
        Point::new(80., 80.),
        1.,
        None,
        &AtomicBool::new(false)
    )
    .unwrap()
    .is_none());
}
#[test]
fn scissors_refuses_grouped_target_and_cancellation_without_proposal() {
    let mut doc = fixture();
    let ids = doc.objects.iter().take(2).map(|o| o.id).collect::<Vec<_>>();
    doc.create_group(doc.active_page, "Group", &ids).unwrap();
    let captured = capture(&doc).unwrap();
    assert!(prepare(
        &captured,
        Point::new(30., 20.),
        1.,
        None,
        &AtomicBool::new(false)
    )
    .unwrap_err()
    .contains("independent"));
    assert!(prepare(
        &captured,
        Point::new(30., 20.),
        1.,
        None,
        &AtomicBool::new(true)
    )
    .is_err());
}
#[test]
fn scissors_rejects_stale_worker_result_and_pointer_gone() {
    let doc = fixture();
    let mut editor = ScissorsEditor::new(&doc, 0).unwrap();
    let old = prepare_at(&editor, Point::new(30., 20.));
    let (tx, rx) = mpsc::channel();
    editor.work = Some(Work {
        rx,
        cancel: Arc::new(AtomicBool::new(false)),
    });
    editor.hover(Some(Point::new(5., 20.)), 1.);
    tx.send((0, Ok(Some(old)))).unwrap();
    editor.poll();
    assert!(editor.ready.is_none());
    editor.hover(None, 1.);
    assert!(editor.ready.is_none());
    assert!(editor.pending.is_none());
    assert!(editor.work.as_ref().unwrap().cancel.load(Ordering::Relaxed));
}
#[test]
fn continuous_scissors_click_is_one_undo_and_keeps_owner_style() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = fixture();
    app.saved = app.doc.clone();
    app.open_scissors();
    assert!(app.scissors_editor.is_some());
    assert!(!app.selection_transform_available());
    let point = Point::new(30., 20.);
    let editor = app.scissors_editor.as_mut().unwrap();
    editor.pointer = Some(point);
    editor.ready = Some(prepare_at(editor, point));
    let before = app.doc.clone();
    let style = before.objects[0].clone();
    app.scissors_click(point, false, false);
    assert_eq!(app.doc.objects.len(), 4);
    assert_eq!(app.history.undo.len(), 1);
    assert!(app.scissors_editor.is_some());
    for object in app
        .doc
        .objects
        .iter()
        .filter(|o| o.id == style.id || o.id >= before.next_id)
    {
        assert_eq!(object.color, style.color);
        assert_eq!(object.layer_id, style.layer_id);
        assert_eq!(object.location, style.location);
    }
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
}
#[test]
fn scissors_whole_delete_needs_explicit_ready_intent() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = Document::default();
    line(&mut app.doc, (0., 0.), (20., 0.));
    app.open_scissors();
    let point = Point::new(10., 0.);
    let before = app.doc.clone();
    app.scissors_click(point, false, false);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    let editor = app.scissors_editor.as_mut().unwrap();
    let proposal = prepare_at(editor, point);
    assert!(proposal.whole);
    editor.ready = Some(proposal);
    editor.clicked = None;
    app.scissors_click(point, false, false);
    assert!(app.doc.objects.is_empty());
    assert!(app.scissors_editor.is_some());
    assert_eq!(app.history.undo.len(), 1);
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
}
#[test]
fn pending_scissors_click_keeps_explicit_intent_but_focus_loss_cancels_it() {
    let doc = fixture();
    let mut editor = ScissorsEditor::new(&doc, 0).unwrap();
    let point = Point::new(30., 20.);
    editor.hover(Some(point), 1.);
    editor.clicked = Some(ClickIntent {
        point,
        no_join: true,
        preserve: false,
        destination: editor.destination,
    });
    let generation = editor.generation;
    editor.hover(Some(Point::new(50., 20.)), 1.);
    assert_eq!(editor.generation, generation);
    assert_eq!(editor.pointer, Some(point));
    editor.hover(None, 1.);
    assert!(editor.clicked.is_none());
    assert!(editor.pending.is_none());
    assert!(editor.ready.is_none());
}
fn compound_fixture() -> (Document, u64) {
    let mut doc = Document::default();
    let id = doc.add(
        "Compound",
        crate::document::Geometry::Rectangle,
        [0., 0.],
        [1., 1.],
    );
    let mut path = BezPath::new();
    for y in [0., 10., 20.] {
        path.move_to((0., y));
        path.line_to((10., y));
    }
    let object = doc.objects.iter_mut().find(|o| o.id == id).unwrap();
    crate::commands::replace_local_path(object, path).unwrap();
    object.placement = crate::placement::AffinePlacement::new([0., 1., -1., 0., 80., 25.]).unwrap();
    object.stroke_width_mm = 0.23;
    object.fill = Some([120, 60, 30]);
    line(&mut doc, (85., 27.), (55., 27.));
    line(&mut doc, (85., 33.), (55., 33.));
    (doc, id)
}
#[test]
fn compound_scissors_changes_only_picked_wire_and_preserves_pose_with_one_undo() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let (doc, id) = compound_fixture();
    app.doc = doc;
    app.saved = app.doc.clone();
    app.open_scissors();
    let before = app.doc.clone();
    let template = before.objects[0].clone();
    let point = Point::new(70., 30.);
    let editor = app.scissors_editor.as_mut().unwrap();
    editor.pointer = Some(point);
    editor.ready = Some(prepare_at(editor, point));
    assert_eq!(editor.ready.as_ref().unwrap().partition.target_subpath(), 1);
    app.scissors_click(point, false, false);
    assert_eq!(app.doc.objects.len(), before.objects.len());
    assert_eq!(app.history.undo.len(), 1);
    let result = app.doc.objects.iter().find(|o| o.id == id).unwrap();
    assert_eq!(result.placement, template.placement);
    assert_eq!(result.name, template.name);
    assert_eq!(result.location, template.location);
    assert_eq!(result.layer_id, template.layer_id);
    assert_eq!(result.color, template.color);
    assert_eq!(result.fill, template.fill);
    assert_eq!(result.stroke_width_mm, template.stroke_width_mm);
    assert_eq!(result.path().bounding_box(), template.path().bounding_box());
    assert_eq!(
        result
            .local_path()
            .elements()
            .iter()
            .filter(|e| matches!(e, PathEl::MoveTo(_)))
            .count(),
        4
    );
    assert_eq!(
        &result.local_path().elements()[..2],
        &template.local_path().elements()[..2]
    );
    assert_eq!(
        &result.local_path().elements()[6..],
        &template.local_path().elements()[4..]
    );
    assert_eq!(&app.doc.objects[1..], &before.objects[1..]);
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
}
#[test]
fn compound_cache_identity_includes_the_selected_wire() {
    let (doc, _) = compound_fixture();
    let captured = capture(&doc).unwrap();
    let first = prepare(
        &captured,
        Point::new(80., 30.),
        2.34,
        None,
        &AtomicBool::new(false),
    )
    .unwrap()
    .unwrap();
    let cached = Some((
        first.target,
        first.partition.target_subpath(),
        first.partition.clone(),
    ));
    let second = prepare(
        &captured,
        Point::new(70., 30.),
        2.34,
        cached,
        &AtomicBool::new(false),
    )
    .unwrap()
    .unwrap();
    assert_eq!(first.target, second.target);
    assert_eq!(first.partition.target_subpath(), 0);
    assert_eq!(second.partition.target_subpath(), 1);
    assert!(!Arc::ptr_eq(&first.partition, &second.partition));
}
#[test]
fn compound_scissors_fixture_storage_roundtrip() {
    let (mut doc, _) = compound_fixture();
    doc.pages[0].size = [100., 70.];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("compound.spark");
    let cancel = AtomicBool::new(false);
    crate::project_storage::save(&doc, &path, None, &cancel).unwrap();
    let loaded = crate::project_storage::load(&path, &cancel).unwrap();
    assert_eq!(loaded.document.objects, doc.objects);
    if let Ok(target) = std::env::var("SPARKLINE_COMPOUND_SCISSORS_FIXTURE") {
        std::fs::copy(path, target).unwrap();
    }
}
fn join_fixture() -> Document {
    let mut doc = fixture();
    let id = line(&mut doc, (0., 20.), (0., 50.));
    let mut peer = BezPath::new();
    peer.move_to((0., 20.));
    peer.line_to((0., 50.));
    peer.line_to((60., 50.));
    peer.line_to((60., 20.));
    crate::commands::replace_path(doc.objects.iter_mut().find(|o| o.id == id).unwrap(), peer)
        .unwrap();
    doc
}
#[test]
fn scissors_native_branch_fixture_refuses_ambiguous_endpoint_join() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = join_fixture();
    line(&mut app.doc, (0., 20.), (5., 10.));
    line(&mut app.doc, (60., 20.), (55., 10.));
    app.doc.pages[0].size = [100., 70.];
    let before = app.doc.clone();
    if let Ok(target) = std::env::var("SPARKLINE_SCISSORS_BRANCH_FIXTURE") {
        crate::project_storage::save(
            &before,
            std::path::Path::new(&target),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        let loaded =
            crate::project_storage::load(std::path::Path::new(&target), &AtomicBool::new(false))
                .unwrap();
        assert_eq!(loaded.document, before);
    }
    app.open_scissors();
    click_prepared(&mut app, Point::new(30., 20.), false);
    assert_eq!(app.doc.objects.len(), 7);
    assert_eq!(&app.doc.objects[1..6], &before.objects[1..]);
    assert_eq!(app.history.undo.len(), 1);
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
}
fn click_prepared(app: &mut Studio, point: Point, no_join: bool) {
    let editor = app.scissors_editor.as_mut().unwrap();
    editor.pointer = Some(point);
    editor.ready = Some(prepare_at(editor, point));
    app.scissors_click(point, no_join, false);
}
#[test]
fn scissors_autojoin_consumes_only_connected_compatible_peer_in_same_undo() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = join_fixture();
    let before = app.doc.clone();
    app.open_scissors();
    click_prepared(&mut app, Point::new(30., 20.), false);
    assert_eq!(app.doc.objects.len(), 3);
    assert_eq!(app.history.undo.len(), 1);
    assert!(!app.doc.objects.iter().any(|o| o.id == before.objects[3].id));
    assert_eq!(app.doc.objects[0].id, before.objects[0].id);
    let segments = app.doc.objects[0].path().segments().count();
    assert_eq!(segments, 5);
    assert_eq!(app.doc.objects[1..], before.objects[1..3]);
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
}
#[test]
fn ctrl_scissors_keeps_peer_and_separate_pieces_with_one_undo() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = join_fixture();
    let before = app.doc.clone();
    app.open_scissors();
    click_prepared(&mut app, Point::new(30., 20.), true);
    assert_eq!(app.doc.objects.len(), 5);
    assert_eq!(&app.doc.objects[1..4], &before.objects[1..]);
    assert_eq!(app.history.undo.len(), 1);
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
}
#[test]
fn autojoin_does_not_collapse_different_visual_style() {
    let cancel = AtomicBool::new(false);
    {
        let mut doc = join_fixture();
        doc.objects[3].stroke_width_mm += 0.5;
        let captured = capture(&doc).unwrap();
        let ready = prepare(&captured, Point::new(30., 20.), 1., None, &cancel)
            .unwrap()
            .unwrap();
        let joined = ready.joined.unwrap().proposal;
        assert_eq!(joined.source_ids, [doc.objects[0].id]);
        assert_eq!(joined.replacements.len(), 2);
    }
}
#[test]
fn autojoin_publication_rechecks_peer_compatibility_atomically() {
    let mut doc = join_fixture();
    let captured = capture(&doc).unwrap();
    let ready = prepare(
        &captured,
        Point::new(30., 20.),
        1.,
        None,
        &AtomicBool::new(false),
    )
    .unwrap()
    .unwrap();
    let joined = ready.joined.unwrap();
    assert_eq!(joined.proposal.source_ids.len(), 2);
    doc.objects[3].stroke_width_mm += 0.5;
    let before = doc.clone();
    assert!(adopt_scissors_paths(
        &mut doc,
        &joined.proposal,
        ready.target,
        &joined.contributors
    )
    .unwrap_err()
    .contains("compatible"));
    assert_eq!(doc, before);
}

fn policy_proposal(
    target: u64,
    peer: u64,
) -> (crate::path_editing::PathEditProposal, Vec<Vec<u64>>) {
    (
        crate::path_editing::PathEditProposal {
            source_ids: vec![target, peer],
            replacements: vec![
                BezPath::from_svg("M0,20 L15,20").unwrap(),
                BezPath::from_svg("M45,20 L60,20 L60,50 L0,50 L0,20").unwrap(),
            ],
            removed: Vec::new(),
            bridge_anchors: Vec::new(),
            tolerance_mm: 1e-6,
            diagnostics: Vec::new(),
        },
        vec![vec![target], vec![target, peer]],
    )
}

#[test]
fn scissors_derives_policy_per_actual_replacement_contributors() {
    use crate::document::ArtworkProcessingPolicy::{Any, FillOnly, LineOnly};
    for (target_policy, peer_policy, expected_target, expected_joined) in [
        (Any, LineOnly, Any, LineOnly),
        (LineOnly, Any, LineOnly, LineOnly),
        (Any, FillOnly, Any, FillOnly),
        (FillOnly, Any, FillOnly, FillOnly),
        (LineOnly, LineOnly, LineOnly, LineOnly),
        (FillOnly, FillOnly, FillOnly, FillOnly),
    ] {
        let mut doc = join_fixture();
        let target = doc.objects[0].id;
        let peer = doc.objects[3].id;
        doc.objects[0].processing_policy = target_policy;
        doc.objects[3].processing_policy = peer_policy;
        doc.objects[0].processing_assigned = false;
        doc.objects[3].processing_assigned = false;
        let (proposal, contributors) = policy_proposal(target, peer);
        let joined_id = doc.next_id;
        adopt_scissors_paths(&mut doc, &proposal, target, &contributors).unwrap();
        assert_eq!(
            doc.objects
                .iter()
                .find(|object| object.id == target)
                .unwrap()
                .processing_policy,
            expected_target
        );
        let joined = doc
            .objects
            .iter()
            .find(|object| object.id == joined_id)
            .unwrap();
        assert_eq!(joined.processing_policy, expected_joined);
    }
}

#[test]
fn scissors_policy_conflict_and_reference_contributor_are_atomic() {
    use crate::document::ArtworkProcessingPolicy::{FillOnly, LineOnly, ReferenceOnly};
    for (target_policy, peer_policy) in [
        (LineOnly, FillOnly),
        (FillOnly, LineOnly),
        (ReferenceOnly, LineOnly),
        (LineOnly, ReferenceOnly),
    ] {
        let mut doc = join_fixture();
        let target = doc.objects[0].id;
        let peer = doc.objects[3].id;
        doc.objects[0].processing_policy = target_policy;
        doc.objects[3].processing_policy = peer_policy;
        doc.objects[0].processing_assigned = false;
        doc.objects[3].processing_assigned = false;
        let (proposal, contributors) = policy_proposal(target, peer);
        let before = doc.clone();
        let error = adopt_scissors_paths(&mut doc, &proposal, target, &contributors).unwrap_err();
        assert!(error.contains("cannot") || error.contains("Reference-only"));
        assert_eq!(doc, before);
    }
}

#[test]
fn scissors_policy_conflict_creates_no_history_entry() {
    use crate::document::ArtworkProcessingPolicy::{FillOnly, LineOnly};
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = join_fixture();
    app.doc.objects[0].processing_policy = LineOnly;
    app.doc.objects[3].processing_policy = FillOnly;
    app.doc.objects[0].processing_assigned = false;
    app.doc.objects[3].processing_assigned = false;
    app.saved = app.doc.clone();
    let before = app.doc.clone();
    app.open_scissors();
    click_prepared(&mut app, Point::new(30.0, 20.0), false);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(app.has_notice_details());
    assert!(app.notice_detail().unwrap().contains("cannot be combined"));
}
#[test]
fn delayed_scissors_click_retains_no_join_intent() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = join_fixture();
    app.open_scissors();
    let point = Point::new(30., 20.);
    app.scissors_click(point, true, false);
    let editor = app.scissors_editor.as_mut().unwrap();
    assert!(editor
        .clicked
        .is_some_and(|intent| intent.point == point && intent.no_join));
    editor.hover(Some(Point::new(10., 20.)), 1.);
    assert!(editor
        .clicked
        .is_some_and(|intent| intent.point == point && intent.no_join));
    editor.pending = None;
    editor.ready = Some(prepare_at(editor, point));
    let intent = editor.clicked.take().unwrap();
    app.request_scissors_click(intent);
    assert_eq!(app.doc.objects.len(), 5);
    assert_eq!(app.history.undo.len(), 1);
}
#[test]
fn scissors_join_fixture_storage_roundtrip() {
    let mut doc = join_fixture();
    doc.pages[0].size = [100., 70.];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("autojoin.spark");
    let cancel = AtomicBool::new(false);
    crate::project_storage::save(&doc, &path, None, &cancel).unwrap();
    let loaded = crate::project_storage::load(&path, &cancel).unwrap();
    assert_eq!(loaded.document.objects, doc.objects);
    if let Ok(target) = std::env::var("SPARKLINE_SCISSORS_JOIN_FIXTURE") {
        std::fs::copy(path, target).unwrap();
    }
}

fn imported(name: &str) -> crate::document::ImportedSource {
    crate::document::ImportedSource {
        format: crate::document::ImportedFormat::Svg,
        source_sha256: "a".repeat(64),
        element_id: Some(name.into()),
        group_ids: vec!["imported-artwork".into()],
    }
}
fn preserve_app() -> (Studio, egui::Context, Document) {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = join_fixture();
    app.doc.objects[0].imported_source = Some(imported("target"));
    app.doc.objects[3].imported_source = Some(imported("peer"));
    app.saved = app.doc.clone();
    let before = app.doc.clone();
    app.open_scissors();
    (app, ctx, before)
}
fn prepare_click(app: &mut Studio, point: Point, no_join: bool, preserve: bool) {
    let editor = app.scissors_editor.as_mut().unwrap();
    editor.pointer = Some(point);
    editor.ready = Some(prepare_at(editor, point));
    app.scissors_click(point, no_join, preserve);
}
#[test]
fn scissors_palette_is_only_destination_draft_even_with_selected_artwork() {
    let (mut app, _ctx, before) = preserve_app();
    let id = app.doc.objects[0].id;
    app.select_single(Some(id));
    let selection = app.selection.clone();
    let revision = app.revision;
    app.activate_palette_entry(Some(crate::palette::PaletteKey::Red), None);
    assert_eq!(app.doc, before);
    assert_eq!(app.selection, selection);
    assert_eq!(app.selected, Some(id));
    assert_eq!(app.revision, revision);
    assert!(app.history.undo.is_empty());
    assert!(app.scissors_editor.is_some());
    assert_eq!(
        app.scissors_palette_active(Some(crate::palette::PaletteKey::Red), None),
        Some(true)
    );
}
#[test]
fn shift_preserve_and_optional_join_are_one_atomic_undo_with_target_only_span_provenance() {
    for no_join in [false, true] {
        let (mut app, _ctx, before) = preserve_app();
        app.activate_palette_entry(Some(crate::palette::PaletteKey::Red), None);
        prepare_click(&mut app, Point::new(30., 20.), no_join, true);
        assert!(!app.scissors_confirmation_open());
        assert_eq!(app.doc.objects.len(), if no_join { 6 } else { 4 });
        assert_eq!(app.doc.layers.len(), 2);
        assert_eq!(app.doc.active_layer_id(), before.active_layer_id());
        let layer = app
            .doc
            .layers
            .iter()
            .find(|layer| layer.palette_key == Some(crate::palette::PaletteKey::Red))
            .unwrap()
            .id;
        let kept = app
            .doc
            .objects
            .iter()
            .find(|object| object.layer_id == layer)
            .unwrap();
        assert_eq!(kept.path(), BezPath::from_svg("M20,20 L40,20").unwrap());
        assert_eq!(kept.effective_imported_sources(), [imported("target")]);
        assert_eq!(kept.placement, before.objects[0].placement);
        assert_eq!(kept.stroke_width_mm, before.objects[0].stroke_width_mm);
        assert!(kept.processing_assigned);
        assert_eq!(app.history.undo.len(), 1);
        let main = app
            .doc
            .objects
            .iter()
            .find(|o| o.id == before.objects[0].id)
            .unwrap();
        assert_eq!(
            main.effective_imported_sources(),
            if no_join {
                vec![imported("target")]
            } else {
                vec![imported("target"), imported("peer")]
            }
        );
        assert_eq!(
            app.scissors_editor.as_ref().unwrap().destination,
            Destination::Palette(crate::palette::PaletteKey::Red)
        );
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc, before);
    }
}

#[test]
fn scissors_policy_publication_and_preserved_span_share_one_undo() {
    use crate::document::ArtworkProcessingPolicy::{Any, LineOnly};
    let (mut app, _ctx, _) = preserve_app();
    app.doc.objects[0].processing_policy = LineOnly;
    app.doc.objects[3].processing_policy = Any;
    let before = app.doc.clone();
    app.activate_palette_entry(Some(crate::palette::PaletteKey::Red), None);
    prepare_click(&mut app, Point::new(30., 20.), false, true);
    assert_eq!(app.history.undo.len(), 1);
    let destination = app
        .doc
        .layers
        .iter()
        .find(|layer| layer.palette_key == Some(crate::palette::PaletteKey::Red))
        .unwrap()
        .id;
    let retained_span = app
        .doc
        .objects
        .iter()
        .find(|object| object.layer_id == destination)
        .unwrap();
    assert_eq!(retained_span.processing_policy, LineOnly);
    assert_eq!(
        app.doc
            .objects
            .iter()
            .find(|object| object.id == before.objects[0].id)
            .unwrap()
            .processing_policy,
        LineOnly
    );
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
}
#[test]
fn same_layer_preserve_requires_explicit_confirmation_and_cancel_is_noop() {
    let (mut app, _ctx, before) = preserve_app();
    let point = Point::new(30., 20.);
    prepare_click(&mut app, point, false, true);
    assert!(app.scissors_confirmation_open());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    // Palette and another canvas click cannot change a frozen review.
    app.activate_palette_entry(Some(crate::palette::PaletteKey::Red), None);
    app.scissors_click(Point::new(5., 20.), true, true);
    assert_eq!(
        app.scissors_editor.as_ref().unwrap().destination,
        Destination::Existing(before.active_layer_id())
    );
    app.resolve_scissors_confirmation(false);
    assert!(!app.scissors_confirmation_open());
    assert!(app.scissors_editor.is_some());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    prepare_click(&mut app, point, false, true);
    app.resolve_scissors_confirmation(true);
    assert_eq!(app.history.undo.len(), 1);
    assert_eq!(app.doc.objects.len(), 4);
    assert!(app
        .doc
        .objects
        .iter()
        .all(|o| o.layer_id == before.active_layer_id()));
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
}
fn modal_frame(app: &mut Studio, ctx: &egui::Context, events: Vec<egui::Event>) {
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000., 700.),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            app.shortcuts(ctx);
            app.scissors_confirmation_modal(ctx);
        },
    );
}
fn key_event(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}
#[test]
fn preserve_review_enter_never_auto_accepts_and_escape_keeps_scissors() {
    let (mut app, ctx, before) = preserve_app();
    prepare_click(&mut app, Point::new(30., 20.), false, true);
    modal_frame(&mut app, &ctx, vec![]);
    modal_frame(&mut app, &ctx, vec![key_event(egui::Key::Enter)]);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(!app.scissors_confirmation_open());
    assert!(app.scissors_editor.is_some());
    prepare_click(&mut app, Point::new(30., 20.), false, true);
    modal_frame(&mut app, &ctx, vec![]);
    modal_frame(&mut app, &ctx, vec![key_event(egui::Key::Escape)]);
    assert!(!app.scissors_confirmation_open());
    assert!(app.scissors_editor.is_some());
    assert_eq!(app.doc, before);
}
#[test]
fn delayed_preserve_click_uses_captured_destination_and_policy() {
    let (mut app, _ctx, _before) = preserve_app();
    app.activate_palette_entry(Some(crate::palette::PaletteKey::Red), None);
    let point = Point::new(30., 20.);
    app.scissors_click(point, true, true);
    let editor = app.scissors_editor.as_mut().unwrap();
    let intent = editor.clicked.unwrap();
    assert!(intent.no_join && intent.preserve);
    editor.pending = None;
    editor.ready = Some(prepare_at(editor, point));
    editor.clicked = None;
    app.activate_palette_entry(Some(crate::palette::PaletteKey::Blue), None);
    app.request_scissors_click(intent);
    assert_eq!(app.doc.objects.len(), 6);
    assert!(app
        .doc
        .layers
        .iter()
        .any(|l| l.palette_key == Some(crate::palette::PaletteKey::Red)));
    assert!(!app
        .doc
        .layers
        .iter()
        .any(|l| l.palette_key == Some(crate::palette::PaletteKey::Blue)));
    assert_eq!(
        app.scissors_editor.as_ref().unwrap().destination,
        Destination::Palette(crate::palette::PaletteKey::Blue)
    );
}
#[test]
fn stale_preserve_review_and_allocation_failure_publish_nothing() {
    let (mut app, ctx, before) = preserve_app();
    prepare_click(&mut app, Point::new(30., 20.), false, true);
    app.revision += 1;
    app.scissors_confirmation_modal(&ctx);
    assert!(app.scissors_editor.is_none());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    app.doc.next_id = u64::MAX;
    app.open_scissors();
    let before = app.doc.clone();
    app.activate_palette_entry(Some(crate::palette::PaletteKey::Red), None);
    prepare_click(&mut app, Point::new(30., 20.), false, true);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(app.has_notice_details());
    assert!(app.notice_detail().unwrap().contains("identity"));
}
#[test]
fn whole_isolated_preserve_retains_pose_and_source_in_one_undo() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let id = line(&mut app.doc, (0., 0.), (10., 0.));
    app.doc.objects[0].placement =
        crate::placement::AffinePlacement::new([0., 1., -1., 0., 50., 25.]).unwrap();
    app.doc.objects[0].imported_source = Some(imported("whole"));
    let before = app.doc.clone();
    app.open_scissors();
    app.activate_palette_entry(Some(crate::palette::PaletteKey::Red), None);
    prepare_click(&mut app, Point::new(50., 30.), false, true);
    assert_eq!(app.doc.objects.len(), 1);
    assert_ne!(app.doc.objects[0].id, id);
    assert_eq!(app.doc.objects[0].path(), before.objects[0].path());
    assert_eq!(app.doc.objects[0].placement, before.objects[0].placement);
    assert_eq!(
        app.doc.objects[0].imported_source,
        before.objects[0].imported_source
    );
    assert_eq!(app.history.undo.len(), 1);
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
}
#[test]
fn joined_result_attribution_is_per_output_and_repeated_merges_flatten_contributors() {
    let (mut app, _ctx, _before) = preserve_app();
    let peer = &mut app.doc.objects[3];
    crate::commands::replace_path(peer, BezPath::from_svg("M0,20 L0,50").unwrap()).unwrap();
    app.open_scissors();
    prepare_click(&mut app, Point::new(30., 20.), false, false);
    assert_eq!(app.doc.objects.len(), 4);
    assert_eq!(
        app.doc.objects[0].effective_imported_sources(),
        [imported("target"), imported("peer")]
    );
    let leftover = app.doc.objects.last().unwrap();
    assert_eq!(leftover.effective_imported_sources(), [imported("target")]);
    assert_eq!(leftover.path(), BezPath::from_svg("M40,20 L60,20").unwrap());
    let (mut app, _ctx, _before) = preserve_app();
    app.doc.objects[0]
        .set_imported_contributors([imported("A"), imported("B")])
        .unwrap();
    app.doc.objects[3]
        .set_imported_contributors([imported("B"), imported("C")])
        .unwrap();
    let before = app.doc.clone();
    app.open_scissors();
    prepare_click(&mut app, Point::new(30., 20.), false, false);
    assert_eq!(
        app.doc.objects[0].effective_imported_sources(),
        [imported("A"), imported("B"), imported("C")]
    );
    let duplicate = crate::commands::propose(
        &app.doc,
        &[app.doc.objects[0].id],
        crate::commands::ArtworkCommand::Duplicate { offset: [5., 5.] },
    )
    .unwrap();
    assert_eq!(
        duplicate
            .document
            .objects
            .last()
            .unwrap()
            .contributor_provenance,
        app.doc.objects[0].contributor_provenance
    );
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
}
#[test]
fn preserve_fixture_roundtrips_current_schema_and_native_result_can_be_reopened() {
    let (app, _ctx, _before) = preserve_app();
    let mut doc = app.doc.clone();
    doc.pages[0].size = [100., 70.];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preserve.spark");
    let cancel = AtomicBool::new(false);
    crate::project_storage::save(&doc, &path, None, &cancel).unwrap();
    let loaded = crate::project_storage::load(&path, &cancel).unwrap();
    assert_eq!(loaded.document.objects, doc.objects);
    if let Ok(target) = std::env::var("SPARKLINE_SCISSORS_PRESERVE_FIXTURE") {
        std::fs::copy(&path, target).unwrap();
    }
    if let Ok(path) = std::env::var("SPARKLINE_NATIVE_PRESERVE_RESULT") {
        let loaded = crate::project_storage::load(std::path::Path::new(&path), &cancel).unwrap();
        assert_eq!(loaded.document.version, crate::document::CURRENT_VERSION);
        let target = loaded.document.objects.iter().find(|o| o.id == 1).unwrap();
        assert_eq!(
            target.effective_imported_sources(),
            [imported("target"), imported("peer")]
        );
        assert_eq!(loaded.document.layers.len(), 2);
        let span = loaded
            .document
            .objects
            .iter()
            .find(|o| o.layer_id != target.layer_id)
            .unwrap();
        assert_eq!(span.effective_imported_sources(), [imported("target")]);
        assert_eq!(span.path(), BezPath::from_svg("M20,20 L40,20").unwrap());
    }
}

#[test]
fn curved_shift_span_keeps_native_beziers_and_original_affine_pose() {
    let (mut app, _ctx, _before) = preserve_app();
    crate::commands::replace_path(
        &mut app.doc.objects[0],
        BezPath::from_svg("M0,20 Q15,30 30,20 C40,10 50,30 60,20").unwrap(),
    )
    .unwrap();
    let pose = crate::placement::AffinePlacement::new([0., 1., -1., 0., 80., 25.]).unwrap();
    for object in &mut app.doc.objects {
        object.placement = pose;
    }
    app.doc.pages[0].size = [100., 100.];
    let before = app.doc.clone();
    if let Ok(target) = std::env::var("SPARKLINE_SCISSORS_CURVE_FIXTURE") {
        crate::project_storage::save(
            &before,
            std::path::Path::new(&target),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        let loaded =
            crate::project_storage::load(std::path::Path::new(&target), &AtomicBool::new(false))
                .unwrap();
        assert_eq!(loaded.document, before);
    }
    app.open_scissors();
    app.activate_palette_entry(Some(crate::palette::PaletteKey::Red), None);
    let point = Point::new(60., 55.);
    let editor = app.scissors_editor.as_mut().unwrap();
    let ready = prepare_at(editor, point);
    let expected = ready.proposal.removed[0].clone();
    editor.pointer = Some(point);
    editor.ready = Some(ready);
    app.scissors_click(point, false, true);
    let retained = app
        .doc
        .objects
        .iter()
        .find(|o| o.layer_id != before.active_layer_id())
        .unwrap();
    assert_eq!(retained.placement, pose);
    let path = retained.path();
    assert!(path
        .elements()
        .iter()
        .any(|el| matches!(el, PathEl::QuadTo(..))));
    assert!(path
        .elements()
        .iter()
        .any(|el| matches!(el, PathEl::CurveTo(..))));
    let actual_segments = path.segments().collect::<Vec<_>>();
    let expected_segments = expected.segments().collect::<Vec<_>>();
    assert_eq!(actual_segments.len(), expected_segments.len());
    for (actual, expected) in actual_segments.iter().zip(expected_segments) {
        use kurbo::ParamCurve;
        for t in [0., 0.25, 0.5, 0.75, 1.] {
            assert!(actual.eval(t).distance(expected.eval(t)) < 1e-10);
        }
    }
    app.history.undo(&mut app.doc);
    assert_eq!(app.doc, before);
}

#[test]
fn motion_keeps_bounded_work_and_caches_stale_partition_without_authorization() {
    let doc = fixture();
    let mut editor = ScissorsEditor::new(&doc, 0).unwrap();
    let prepared = prepare_at(&editor, Point::new(30., 20.));
    let token = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    editor.work = Some(Work {
        rx,
        cancel: token.clone(),
    });
    editor.hover(Some(Point::new(5., 20.)), 1.);
    assert!(!token.load(Ordering::Relaxed));
    tx.send((0, Ok(Some(prepared.clone())))).unwrap();
    editor.poll();
    assert!(editor.ready.is_none());
    assert!(Arc::ptr_eq(
        &editor.cache.as_ref().unwrap().2,
        &prepared.partition
    ));
    editor.hover(None, 1.);
    assert!(editor.clicked.is_none());
    assert!(editor.ready.is_none());
    assert!(editor.work.as_ref().unwrap().cancel.load(Ordering::Relaxed));
}

#[test]
fn scissors_feedback_distinguishes_busy_ready_whole_and_empty_click() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = fixture();
    app.open_scissors();
    let before = app.doc.clone();
    let p = Point::new(30., 20.);
    let editor = app.scissors_editor.as_mut().unwrap();
    editor.pointer = Some(p);
    editor.ready = Some(prepare_at(editor, p));
    assert_eq!(
        app.scissors_feedback(&ctx),
        super::super::localization::text(&ctx, "scissors.ready")
    );
    let editor = app.scissors_editor.as_mut().unwrap();
    editor.ready.as_mut().unwrap().whole = true;
    assert_eq!(
        app.scissors_feedback(&ctx),
        super::super::localization::text(&ctx, "scissors.whole_ready")
    );
    let editor = app.scissors_editor.as_mut().unwrap();
    editor.hover(Some(Point::new(80., 80.)), 1.);
    assert_eq!(
        app.scissors_feedback(&ctx),
        super::super::localization::text(&ctx, "scissors.busy")
    );
    let editor = app.scissors_editor.as_mut().unwrap();
    editor.pending = None;
    let intent = ClickIntent {
        point: Point::new(80., 80.),
        no_join: false,
        preserve: false,
        destination: editor.destination,
    };
    app.request_scissors_click(intent);
    assert_eq!(app.notice, app.scissors_text("scissors.click_unavailable"));
    assert_eq!(app.doc, before);
}

#[test]
fn scissors_canvas_cursor_is_owned_only_inside_canvas_and_restores_on_exit() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.open_scissors();
    let before = app.doc.clone();
    let input = |events| egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200., 800.),
        )),
        events,
        ..Default::default()
    };
    let _ = ctx.run(input(vec![]), |ctx| app.canvas(ctx));
    let output = ctx.run(
        input(vec![egui::Event::PointerMoved(egui::pos2(600., 400.))]),
        |ctx| app.canvas(ctx),
    );
    assert_eq!(output.platform_output.cursor_icon, egui::CursorIcon::None);
    app.scissors_editor = None;
    let output = ctx.run(input(vec![]), |ctx| app.canvas(ctx));
    assert_ne!(output.platform_output.cursor_icon, egui::CursorIcon::None);
    assert_eq!(app.doc, before);
}

#[test]
fn isolated_rectangle_scissors_removes_each_exact_side_and_undo_restores_original() {
    for (point, ends) in [
        (Point::new(30., 10.), [(10., 10.), (50., 10.)]),
        (Point::new(50., 25.), [(50., 10.), (50., 40.)]),
        (Point::new(30., 40.), [(50., 40.), (10., 40.)]),
        (Point::new(10., 25.), [(10., 40.), (10., 10.)]),
    ] {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc = Document::default();
        app.doc.add(
            "Rectangle",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [40., 30.],
        );
        let before = app.doc.clone();
        app.open_scissors();
        let editor = app.scissors_editor.as_mut().unwrap();
        let ready = prepare_at(editor, point);
        assert!(!ready.whole);
        let removed: Vec<_> = ready.proposal.removed[0].segments().collect();
        assert_eq!(removed.len(), 1);
        // Independent world-side endpoints, not the partition's own output as oracle.
        assert_eq!(removed[0].start(), Point::from(ends[0]));
        assert_eq!(removed[0].end(), Point::from(ends[1]));
        assert_eq!(ready.proposal.replacements[0].segments().count(), 3);
        assert!(!matches!(
            ready.proposal.replacements[0].elements().last(),
            Some(PathEl::ClosePath)
        ));
        editor.pointer = Some(point);
        editor.ready = Some(ready);
        app.scissors_click(point, true, false);
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.doc.objects[0].path().segments().count(), 3);
        assert_eq!(app.history.undo.len(), 1);
        app.scissors_editor = None;
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc, before);
    }
}

#[test]
fn straight_side_fallback_merges_collinear_seam_and_preserves_other_compound_contours() {
    let mut path = BezPath::new();
    path.move_to((5., 0.));
    path.line_to((10., 0.));
    path.line_to((10., 10.));
    path.line_to((0., 10.));
    path.line_to((0., 0.));
    path.close_path();
    let mut peer = BezPath::new();
    peer.move_to((20., 20.));
    peer.quad_to((25., 30.), (30., 20.));
    path.extend(peer.iter());
    let source = PathSource { object_id: 1, path };
    let cancel = AtomicBool::new(false);
    let partition = path_editing::prepare_scissors_subpath(&source, 0, &[], 0.001, &cancel)
        .unwrap()
        .with_source_sides(&cancel)
        .unwrap();
    assert!(!partition.removes_whole_target());
    let proposal = partition.proposal_at(Point::new(2., 0.), &cancel).unwrap();
    assert_eq!(proposal.removed[0].segments().count(), 2);
    assert_eq!(
        proposal.removed[0].bounding_box(),
        kurbo::Rect::new(0., 0., 10., 0.)
    );
    assert!(proposal.replacements[0]
        .elements()
        .ends_with(peer.elements()));
    let curved = PathSource {
        object_id: 2,
        path: peer,
    };
    assert!(path_editing::prepare_scissors(&curved, &[], 0.001, &cancel)
        .unwrap()
        .with_source_sides(&cancel)
        .unwrap()
        .removes_whole_target());
    assert!(path_editing::prepare_scissors(&curved, &[], 0.001, &cancel)
        .unwrap()
        .with_source_sides(&AtomicBool::new(true))
        .is_err());
}

#[test]
fn scissors_can_remove_another_side_from_open_rectangle_remainder() {
    let mut doc = Document::default();
    let mut path = BezPath::new();
    path.move_to((10., 0.));
    path.line_to((10., 10.));
    path.line_to((0., 10.));
    path.line_to((0., 0.));
    let id = line(&mut doc, (0., 0.), (1., 1.));
    crate::commands::replace_path(doc.objects.iter_mut().find(|o| o.id == id).unwrap(), path)
        .unwrap();
    let editor = ScissorsEditor::new(&doc, 0).unwrap();
    let ready = prepare_at(&editor, Point::new(5., 10.));
    assert_eq!(
        ready.proposal.removed[0].bounding_box(),
        kurbo::Rect::new(0., 10., 10., 10.)
    );
    assert_eq!(ready.proposal.replacements.len(), 2);
    assert_eq!(
        ready
            .proposal
            .replacements
            .iter()
            .map(|p| p.segments().count())
            .sum::<usize>(),
        2
    );
}

#[test]
fn certified_line_hover_keeps_ready_and_generation_without_scheduling_refresh() {
    let doc = fixture();
    let mut editor = ScissorsEditor::new(&doc, 4).unwrap();
    let point = Point::new(30., 20.);
    editor.ready = Some(prepare_at(&editor, point));
    editor.pointer = Some(point);
    let partition = editor.ready.as_ref().unwrap().partition.clone();
    let generation = editor.generation;
    for step in 0..100 {
        let point = Point::new(25. + f64::from(step) * 0.1, 20.01);
        editor.hover(Some(point), 1.);
        assert_eq!(editor.pointer, Some(point));
        assert!(Arc::ptr_eq(
            &editor.ready.as_ref().unwrap().partition,
            &partition
        ));
        assert_eq!(editor.generation, generation);
        assert!(editor.work.is_none());
        assert!(editor.pending.is_none());
    }
    editor.hover(Some(Point::new(45., 20.)), 1.);
    assert!(editor.ready.is_none());
    assert!(editor.pending.is_some());
    assert_eq!(editor.generation, generation + 1);
}

#[test]
fn certified_hover_rejects_nearby_peer_hit_radius_changes_and_focus_loss() {
    let mut doc = fixture();
    line(&mut doc, (25., 20.1), (35., 20.1));
    let mut editor = ScissorsEditor::new(&doc, 0).unwrap();
    let point = Point::new(30., 20.);
    let ready = prepare_at(&editor, point);
    let guard = ready.hover_guard.as_ref().unwrap();
    assert!(guard.contains(Point::new(30.01, 20.01), 1.));
    assert!(!guard.contains(Point::new(30., 20.09), 1.));
    assert!(!guard.contains(Point::new(30., 22.), 1.));
    assert!(!guard.contains(point, 0.5));
    assert!(!guard.contains(Point::new(f64::NAN, 20.), 1.));
    editor.ready = Some(ready);
    editor.pointer = Some(point);
    editor.hover(None, 1.);
    assert!(editor.ready.is_none());
    assert!(editor.pending.is_none());
}

#[test]
fn panel_free_inspector_still_polls_and_publishes_delayed_scissors_click() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = fixture();
    app.open_scissors();
    let point = Point::new(30., 20.);
    let editor = app.scissors_editor.as_mut().unwrap();
    let prepared = prepare_at(editor, point);
    let (tx, rx) = mpsc::channel();
    editor.pointer = Some(point);
    editor.clicked = Some(ClickIntent {
        point,
        no_join: true,
        preserve: false,
        destination: editor.destination,
    });
    editor.work = Some(Work {
        rx,
        cancel: Arc::new(AtomicBool::new(false)),
    });
    tx.send((editor.generation, Ok(Some(prepared)))).unwrap();
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200., 800.),
            )),
            ..Default::default()
        },
        |ctx| app.inspector(ctx),
    );
    assert_eq!(app.history.undo.len(), 1);
    assert!(app.scissors_editor.is_some());
    let instructions = super::super::localization::text(&ctx, "scissors.instructions");
    assert!(!output
        .shapes
        .iter()
        .any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == instructions)));
}

#[test]
fn enclosing_u_peer_does_not_force_refresh_inside_empty_peer_bounds() {
    let mut doc = fixture();
    let mut u = BezPath::new();
    u.move_to((0., 20.));
    u.line_to((0., 50.));
    u.line_to((60., 50.));
    u.line_to((60., 20.));
    let id = line(&mut doc, (0., 0.), (1., 1.));
    crate::commands::replace_path(doc.objects.iter_mut().find(|o| o.id == id).unwrap(), u).unwrap();
    let editor = ScissorsEditor::new(&doc, 0).unwrap();
    let ready = prepare_at(&editor, Point::new(30., 20.));
    assert!(ready
        .hover_guard
        .unwrap()
        .contains(Point::new(30.1, 20.01), 1.));
}
