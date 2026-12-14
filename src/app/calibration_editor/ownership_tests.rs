use super::*;
use crate::calibration::{ManualResult, ResultStatus, StoredCalibration};
use crate::document::ArtworkLocation;
use crate::job_layers::LayerTransferPolicy;

fn proposal(columns: usize) -> GeneratedCalibration {
    let config = CalibrationConfig {
        horizontal: Sweep::linear(AxisParameter::Power, 10., 100., columns).unwrap(),
        vertical: None,
        headers: false,
        grid_lines: false,
        ..CalibrationConfig::default()
    };
    calibration::generate(
        &config,
        [50., 60.],
        7.123456789,
        &AtomicBool::new(false),
        |_, _| {},
    )
    .unwrap()
}
fn source(doc: &Document, group: GroupId) -> StoredCalibration {
    let GeneratorSource::Calibration(stored) = doc
        .groups
        .iter()
        .find(|g| g.id == group)
        .unwrap()
        .source
        .as_ref()
        .unwrap();
    (**stored).clone()
}
fn result() -> ManualResult {
    ManualResult {
        cell_id: "R1C1".into(),
        status: ResultStatus::Accepted,
        notes: "Clean edge".into(),
        kerf: None,
    }
}

#[test]
fn new_test_owns_dedicated_job_pages_exact_layout_and_one_undo() {
    let ctx = egui::Context::default();
    let mut studio = Studio::initialize(&ctx, false, None);
    studio
        .doc
        .add("Untouched", Geometry::Rectangle, [5., 5.], [10., 10.]);
    let before = studio.doc.clone();
    let generated = proposal(7);
    assert!(generated.pages.len() > 1);
    studio.apply_calibration_proposal(generated.clone(), None);
    let publication = ownership::resolve(&studio.doc, studio.doc.groups[0].id).unwrap();
    assert_ne!(publication.job_id, before.active_job);
    assert_eq!(publication.pages.len(), generated.pages.len());
    assert_eq!(studio.doc.pages[0], before.pages[0]);
    assert_eq!(studio.doc.objects[0], before.objects[0]);
    assert_eq!(studio.doc.active_job, publication.job_id);
    assert_eq!(studio.doc.active_page, publication.pages[0]);
    let boundary = before
        .pages
        .iter()
        .map(|p| p.origin[1] + p.size[1])
        .fold(0.0_f64, f64::max);
    for (index, &id) in publication.groups.iter().enumerate() {
        let stored = source(&studio.doc, id);
        let layout = stored.publication.unwrap();
        assert_eq!(layout.page_index, index);
        assert_eq!(layout.page_count, generated.pages.len());
        assert_eq!(layout.page_size_mm, [50., 60.]);
        assert_eq!(layout.margin_mm, 7.123456789);
        let page = studio
            .doc
            .pages
            .iter()
            .find(|p| p.id == publication.pages[index])
            .unwrap();
        assert_eq!(page.size, layout.page_size_mm);
        assert!(page.origin[1] > boundary);
    }
    assert!(studio.selected.is_some());
    assert_eq!(studio.history.undo.len(), 1);
    let after = studio.doc.clone();
    studio.history.undo(&mut studio.doc);
    assert_eq!(studio.doc, before);
    studio.history.redo(&mut studio.doc);
    assert_eq!(studio.doc, after);
}

#[test]
fn replacement_reuses_owned_pages_preserves_unrelated_content_and_removes_empty_surplus() {
    let mut doc = Document::default();
    publish_proposal(&mut doc, &proposal(7), None).unwrap();
    let first = doc.groups[0].id;
    let old = ownership::resolve(&doc, first).unwrap();
    assert!(old.pages.len() >= 3);
    let old_ids: Vec<_> = doc.objects.iter().map(|o| o.id).collect();
    doc.set_active_page(*old.pages.last().unwrap()).unwrap();
    // Unrelated artwork belongs to an ordinary layer, never the sealed Samples layer.
    let ordinary_layer = doc
        .add_layer(
            "Operator artwork",
            [80, 80, 80],
            crate::document::LayerMode::Line,
            1000.,
            20.,
        )
        .unwrap();
    doc.set_active_layer(ordinary_layer).unwrap();
    let unrelated = doc.add(
        "Operator annotation",
        Geometry::Rectangle,
        [1., 1.],
        [2., 2.],
    );
    let annotation = doc
        .objects
        .iter()
        .find(|o| o.id == unrelated)
        .unwrap()
        .clone();
    publish_proposal(&mut doc, &proposal(2), Some(first)).unwrap();
    assert!(old_ids
        .iter()
        .all(|id| !doc.objects.iter().any(|o| o.id == *id)));
    assert_eq!(
        doc.objects.iter().find(|o| o.id == unrelated),
        Some(&annotation)
    );
    let current = ownership::resolve(&doc, doc.groups[0].id).unwrap();
    assert_eq!(current.pages, [old.pages[0]]);
    assert_eq!(current.job_id, old.job_id);
    assert_eq!(
        current.stored.publication.as_ref().unwrap().instance_id,
        old.stored.publication.as_ref().unwrap().instance_id
    );
    assert!(doc.pages.iter().any(|p| p.id == *old.pages.last().unwrap()));
    for &id in &old.pages[1..old.pages.len() - 1] {
        assert!(!doc.pages.iter().any(|p| p.id == id));
    }
    assert_eq!(doc.jobs.len(), 2);
    doc.validate().unwrap();
}

#[test]
fn observations_are_shared_on_every_page_without_artwork_changes_and_undo_together() {
    let ctx = egui::Context::default();
    let mut studio = Studio::initialize(&ctx, false, None);
    publish_proposal(&mut studio.doc, &proposal(7), None).unwrap();
    let selected = studio.doc.groups.last().unwrap().id;
    let stored = source(&studio.doc, selected);
    let before = studio.doc.clone();
    let mut editor = CalibrationEditor::from_stored([999., 999.], selected, &stored);
    editor.source_revision = studio.revision;
    let saved = studio.save_calibration_result(&editor, result()).unwrap();
    for group in &studio.doc.groups {
        assert_eq!(source(&studio.doc, group.id).results, [result()]);
    }
    assert_eq!(saved.publication, stored.publication);
    assert_eq!(studio.doc.objects, before.objects);
    assert_eq!(studio.doc.layers, before.layers);
    assert_eq!(studio.doc.pages, before.pages);
    assert_eq!(studio.history.undo.len(), 1);
    studio.history.undo(&mut studio.doc);
    assert_eq!(studio.doc, before);
}

#[test]
fn missing_duplicate_or_disagreeing_pages_reject_edit_result_and_recipe_scope_atomically() {
    let mut original = Document::default();
    publish_proposal(&mut original, &proposal(7), None).unwrap();
    let group = original.groups[0].id;
    for mode in 0..4 {
        let mut doc = original.clone();
        match mode {
            0 => {
                doc.groups.pop();
            }
            1 => {
                let page = doc.groups[0].location.page_id().unwrap();
                doc.copy_page(
                    page,
                    doc.active_job,
                    "Copied",
                    LayerTransferPolicy::PreserveRecipes,
                )
                .unwrap();
            }
            2 => {
                let page = doc.groups[1].location.page_id().unwrap();
                doc.pages.iter_mut().find(|p| p.id == page).unwrap().size[0] += 1.;
            }
            _ => {
                let Some(GeneratorSource::Calibration(s)) = &mut doc.groups[1].source else {
                    panic!()
                };
                s.results.push(result());
            }
        }
        let expected = source(&doc, group);
        let before = doc.clone();
        assert!(ownership::expected(&doc, group, &expected).is_err());
        assert!(results::record_result(&mut doc, group, &expected, result()).is_err());
        assert!(publish_proposal(&mut doc, &proposal(2), Some(group)).is_err());
        assert_eq!(doc, before);
    }
}

#[test]
fn identical_tests_and_whole_job_copy_have_independent_observations() {
    let mut doc = Document::default();
    publish_proposal(&mut doc, &proposal(7), None).unwrap();
    let original = ownership::resolve(&doc, doc.groups[0].id).unwrap();
    let copy_job = doc.copy_job(original.job_id, "Independent copy").unwrap();
    let copy_group = doc
        .groups
        .iter()
        .find(|g| {
            g.location
                .page_id()
                .is_some_and(|id| doc.pages.iter().any(|p| p.id == id && p.job_id == copy_job))
        })
        .unwrap()
        .id;
    let copied = ownership::resolve(&doc, copy_group).unwrap();
    assert_eq!(copied.groups.len(), original.groups.len());
    assert_eq!(
        copied.stored.publication.as_ref().unwrap().instance_id,
        original.stored.publication.as_ref().unwrap().instance_id
    );
    publish_proposal(&mut doc, &proposal(7), None).unwrap();
    let last = doc.groups.last().unwrap().id;
    let independent = ownership::resolve(&doc, last).unwrap();
    assert_ne!(
        independent.stored.publication.as_ref().unwrap().instance_id,
        original.stored.publication.as_ref().unwrap().instance_id
    );
    results::record_result(&mut doc, copy_group, &copied.stored, result()).unwrap();
    assert!(ownership::resolve(&doc, original.groups[0])
        .unwrap()
        .stored
        .results
        .is_empty());
    assert!(ownership::resolve(&doc, last)
        .unwrap()
        .stored
        .results
        .is_empty());
    assert_eq!(
        ownership::resolve(&doc, copy_group).unwrap().stored.results,
        [result()]
    );
}

#[test]
fn reopening_uses_selected_test_layout_not_active_artwork_page() {
    let ctx = egui::Context::default();
    let mut studio = Studio::initialize(&ctx, false, None);
    let original_page = studio.doc.active_page;
    let object = publish_proposal(&mut studio.doc, &proposal(7), None).unwrap();
    studio.doc.set_active_page(original_page).unwrap();
    studio.selected = Some(object);
    studio.open_calibration_editor();
    studio.wait_calibration_integrity_for_test(&ctx);
    let editor = studio.calibration_editor.as_ref().unwrap();
    assert_eq!(editor.page_size_mm, [50., 60.]);
    assert_eq!(editor.margin_mm, 7.123456789);
    assert_eq!(editor.config.horizontal.values.len(), 7);
}

#[test]
fn publication_metadata_roundtrips_and_legacy_records_remain_unbound() {
    let mut doc = Document::default();
    publish_proposal(&mut doc, &proposal(7), None).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("multipage19.spark");
    crate::project_storage::save(&doc, &path, None, &AtomicBool::new(false)).unwrap();
    let loaded = crate::project_storage::load(&path, &AtomicBool::new(false))
        .unwrap()
        .document;
    assert_eq!(loaded, doc);
    assert_eq!(
        ownership::resolve(&loaded, loaded.groups[0].id)
            .unwrap()
            .groups
            .len(),
        proposal(7).pages.len()
    );
    let mut old = doc.clone();
    old.version = 18;
    assert!(old.validate().unwrap_err().contains("version 19"));
    for group in &mut old.groups {
        let Some(GeneratorSource::Calibration(stored)) = &mut group.source else {
            panic!()
        };
        stored.schema_version = 1;
        stored.publication = None;
    }
    old.validate().unwrap();
    assert!(
        ownership::resolve(&old, old.groups[0].id).is_err(),
        "legacy equal configs are ambiguous"
    );
    let legacy_source = source(&old, old.groups[0].id);
    let encoded = serde_json::to_string(&legacy_source).unwrap();
    assert!(!encoded.contains("publication"));
    assert_eq!(
        serde_json::from_str::<StoredCalibration>(&encoded).unwrap(),
        legacy_source
    );
}

#[test]
fn late_failure_after_cell_creation_preserves_all_document_state() {
    let mut doc = Document::default();
    publish_proposal(&mut doc, &proposal(7), None).unwrap();
    let group = doc.groups[0].id;
    let before = doc.clone();
    let mut invalid = proposal(2);
    invalid.cells.last_mut().unwrap().artwork = CalibrationArtwork::Vector(vec![]);
    assert!(publish_proposal(&mut doc, &invalid, Some(group)).is_err());
    assert_eq!(doc, before);
    invalid = proposal(2);
    invalid.margin_mm = f64::NAN;
    assert!(publish_proposal(&mut doc, &invalid, None).is_err());
    assert_eq!(doc, before);
}

#[test]
fn new_test_from_unplaced_context_and_stale_apply_never_reuses_changed_document() {
    let ctx = egui::Context::default();
    let mut studio = Studio::initialize(&ctx, false, None);
    let id = studio
        .doc
        .add("Unplaced", Geometry::Rectangle, [0., 0.], [10., 10.]);
    studio
        .doc
        .objects
        .iter_mut()
        .find(|o| o.id == id)
        .unwrap()
        .location = ArtworkLocation::Unplaced {
        unplaced_job: studio.doc.active_job,
    };
    studio.selected = Some(id);
    studio.open_calibration_editor();
    let editor = studio.calibration_editor.take().unwrap();
    assert!(editor.replace_group.is_none());
    let before = studio.doc.clone();
    studio.revision += 1;
    studio.apply_reviewed_calibration(editor, proposal(2));
    assert_eq!(studio.doc, before);
    assert!(studio.history.undo.is_empty());
    assert!(studio
        .calibration_editor
        .as_ref()
        .unwrap()
        .publication_error
        .is_some());
    studio.open_calibration_editor();
    let editor = studio.calibration_editor.take().unwrap();
    studio.apply_reviewed_calibration(editor, proposal(2));
    assert_eq!(studio.doc.jobs.len(), 2);
    assert_eq!(studio.doc.objects[0], before.objects[0]);
}
