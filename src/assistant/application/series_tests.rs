use super::*;
use crate::{
    commands::series::{self, ConflictDecision},
    document::{ContentSource, Geometry},
    variable_text::*,
};
use std::collections::HashMap;
fn fixture() -> (Document, Dataset, Vec<VariableBinding>, SeriesLayout) {
    let mut doc = Document::default();
    let id = doc.add("Serial code", Geometry::Rectangle, [10., 20.], [20., 20.]);
    doc.objects[0].content_source = Some(ContentSource::Code(Box::new(
        crate::generators::StoredCode::qr("template"),
    )));
    let data = Dataset {
        fields: vec![Field {
            id: "code".into(),
            label: "Code".into(),
        }],
        rows: vec![
            Row {
                id: "row-a".into(),
                values: vec!["001".into()],
                included: true,
                quantity: "2".into(),
            },
            Row {
                id: "row-b".into(),
                values: vec!["002".into()],
                included: false,
                quantity: "1".into(),
            },
        ],
        quantities: true,
    };
    let bindings = vec![VariableBinding {
        source_object_id: id,
        field_id: "code".into(),
        required: true,
        prefix: "S-".into(),
        suffix: String::new(),
        policy: FitPolicy::KeepSize,
        width_mm: 50.,
        height_mm: 50.,
        minimum_height_mm: 1.,
        maximum_lines: 1,
        kind: VariableKind::Code,
    }];
    let layout = SeriesLayout {
        mode: DestinationMode::Matrix,
        page_size_mm: [120., 100.],
        columns: 2,
        rows: 1,
        gap_mm: [5., 5.],
        margin_mm: 2.,
        order: FillOrder::Rows,
    };
    (doc, data, bindings, layout)
}
fn create(
    doc: &Document,
    data: &Dataset,
    bindings: &[VariableBinding],
    layout: SeriesLayout,
    generate: bool,
) -> ApplicationStep {
    ApplicationStep::CreateSeries {
        inputs: Vec::new(),
        source_ids: doc.objects.iter().map(|o| o.id).collect(),
        dataset: data.clone(),
        bindings: bindings.to_vec(),
        layout,
        generate,
    }
}
fn update(
    id: &str,
    data: &Dataset,
    bindings: &[VariableBinding],
    layout: SeriesLayout,
    generate: bool,
) -> ApplicationStep {
    ApplicationStep::UpdateSeries {
        series_id: id.into(),
        dataset: data.clone(),
        bindings: bindings.to_vec(),
        layout,
        generate,
        relayout: false,
        decisions: vec![],
    }
}
#[test]
fn saved_model_generation_and_save_only_preserve_literal_rows_sources_and_output_baselines() {
    let (doc, data, fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let model = prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, false)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert_eq!(model.objects, doc.objects);
    assert_eq!(model.pages, doc.pages);
    let id = model.variable_templates[0].id.clone();
    assert_eq!(*model.variable_templates[0].dataset, data);
    let generated = prepare(
        &model,
        &[update(&id, &data, &fields, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert_eq!(generated.objects[0], doc.objects[0]);
    assert_eq!(generated.objects.len(), 3);
    let record = &generated.variable_templates[0];
    assert_eq!(record.id, id);
    assert_eq!(record.generated.len(), 2);
    assert!(generated
        .objects
        .iter()
        .skip(1)
        .all(|o| matches!(&o.content_source,Some(ContentSource::Code(s)) if s.content=="S-001")));
    let mut next = data.clone();
    next.rows[0].values[0] = "007".into();
    let saved = prepare(
        &generated,
        &[update(&id, &next, &fields, layout, false)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert_eq!(saved.objects, generated.objects);
    assert_eq!(saved.variable_templates[0].generated, record.generated);
    assert_eq!(
        saved.variable_templates[0].generated_value_fingerprints,
        record.generated_value_fingerprints
    );
    let revised = prepare(
        &saved,
        &[update(&id, &next, &fields, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert!(revised
        .objects
        .iter()
        .skip(1)
        .all(|o| matches!(&o.content_source,Some(ContentSource::Code(s)) if s.content=="S-007")));
    let detached = prepare(
        &revised,
        &[ApplicationStep::DetachSeries { series_id: id }],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert_eq!(detached.objects, revised.objects);
    assert_eq!(detached.pages, revised.pages);
    assert!(detached.variable_templates.is_empty());
}
#[test]
fn conflicts_refuse_atomically_and_explicit_detach_preserves_the_manual_artwork() {
    let (doc, mut data, fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let mut generated = prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let record = generated.variable_templates[0].clone();
    let edited_id = record.generated[0].object_id;
    generated
        .objects
        .iter_mut()
        .find(|o| o.id == edited_id)
        .unwrap()
        .size[0] += 1.;
    let manual = generated
        .objects
        .iter()
        .find(|o| o.id == edited_id)
        .unwrap()
        .clone();
    data.rows[0].values[0] = "new value".into();
    let step = update(&record.id, &data, &fields, layout, true);
    assert!(step.requires_review());
    assert!(step.allows_artwork_removal());
    let before = generated.clone();
    let error = prepare(&generated, std::slice::from_ref(&step), &cancel, None)
        .err()
        .unwrap();
    assert!(format!("{error:?}").contains("explicit conflict decisions"));
    assert_eq!(generated, before);
    let mut resolved = step;
    let ApplicationStep::UpdateSeries { decisions, .. } = &mut resolved else {
        unreachable!()
    };
    decisions.push(series::ItemDecision {
        item_key: record.generated[0].item_key.clone(),
        decision: ConflictDecision::Detach,
    });
    let result = prepare(&generated, &[resolved], &cancel, None)
        .unwrap()
        .document;
    assert_eq!(
        result.objects.iter().find(|o| o.id == edited_id),
        Some(&manual)
    );
    assert!(result.variable_templates[0]
        .detached_item_keys
        .contains(&record.generated[0].item_key));
    assert_eq!(result.objects[0], doc.objects[0]);
}
#[test]
fn invalid_inputs_cancellation_and_unknown_decisions_never_change_the_document() {
    let (doc, data, fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let before = doc.clone();
    let mut bad = data.clone();
    bad.fields.push(bad.fields[0].clone());
    assert!(prepare(
        &doc,
        &[
            ApplicationStep::TranslateArtwork {
                objects: vec![EntityRef::Id(doc.objects[0].id)],
                delta_mm: [4., 0.]
            },
            create(&doc, &bad, &fields, layout, true)
        ],
        &cancel,
        None
    )
    .is_err());
    assert_eq!(doc, before);
    cancel.store(true, Ordering::Release);
    assert!(prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, true)],
        &cancel,
        None
    )
    .is_err());
    cancel.store(false, Ordering::Release);
    let generated = prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert!(series::update(
        &generated,
        series::Update {
            id: &generated.variable_templates[0].id,
            data: &data,
            bindings: &fields,
            layout,
            generate: true,
            relayout: false,
            decisions: &HashMap::from([("invented:1".into(), ConflictDecision::Replace)])
        },
        &cancel
    )
    .is_err());
}
#[test]
fn series_schema_is_lazy_and_reads_never_include_font_pixels_or_host_owned_hashes() {
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(scope
        .schema()
        .get("$defs")
        .and_then(|d| d.get("series_dataset"))
        .is_none());
    scope.enable("series").unwrap();
    let schema = scope.schema();
    assert!(schema["$defs"]["series_dataset"]["properties"]["rows"].is_object());
    let (doc, data, fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let generated = prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let id = &generated.variable_templates[0].id;
    for section in ["id", "fields", "rows", "bindings", "sources", "ownership"] {
        let read = crate::assistant::chat::SceneRead {
            family: crate::assistant::chat::ReadFamily::Series,
            query: format!("{section}:{id}"),
            offset: 0,
            limit: 100,
            target: None,
        };
        let value = super::series_read::capture(&generated, &read, &cancel).unwrap();
        let text = value.to_string();
        assert!(!text.contains("source_snapshots"));
        assert!(!text.contains("fingerprint"));
        assert!(!text.contains("font_bytes"));
        assert!(!value["items"].as_array().unwrap().is_empty());
    }
}

#[test]
fn large_literal_cells_remain_fully_addressable_through_ordered_read_segments() {
    let (doc, mut data, fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    data.rows[0].values[0] = "😀".repeat(16384);
    let model = prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, false)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let id = &model.variable_templates[0].id;
    let mut read = crate::assistant::chat::SceneRead {
        family: crate::assistant::chat::ReadFamily::Series,
        query: format!("rows:{id}"),
        offset: 0,
        limit: 100,
        target: None,
    };
    let row = super::series_read::capture(&model, &read, &cancel).unwrap();
    assert_eq!(row["items"][0]["values_inline"], false);
    assert!(row["items"][0]["values"].is_null());
    read.query = format!("value:{id}:0:0");
    let mut rebuilt = String::new();
    let mut pages = 0;
    loop {
        let value = super::series_read::capture(&model, &read, &cancel).unwrap();
        let items = value["items"].as_array().unwrap();
        assert!(!items.is_empty());
        for item in items {
            rebuilt.push_str(item["text"].as_str().unwrap());
        }
        pages += 1;
        if let Some(next) = value["next_offset"].as_u64() {
            assert!(next > read.offset as u64);
            read.offset = next as usize;
        } else {
            break;
        }
    }
    assert!(pages >= 2);
    assert_eq!(rebuilt, data.rows[0].values[0]);
    cancel.store(true, Ordering::Release);
    assert!(super::series_read::capture(&model, &read, &cancel).is_err());
}

#[test]
fn replacement_and_row_removal_share_native_ownership_and_require_review() {
    let (doc, mut data, fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let mut generated = prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let record = generated.variable_templates[0].clone();
    let edited_id = record.generated[0].object_id;
    generated
        .objects
        .iter_mut()
        .find(|o| o.id == edited_id)
        .unwrap()
        .size[0] += 1.;
    data.rows[0].values[0] = "replacement".into();
    data.rows[0].quantity = "1".into();
    let mut step = update(&record.id, &data, &fields, layout, true);
    let ApplicationStep::UpdateSeries { decisions, .. } = &mut step else {
        unreachable!()
    };
    decisions.push(series::ItemDecision {
        item_key: record.generated[0].item_key.clone(),
        decision: ConflictDecision::Replace,
    });
    let result = prepare(&generated, &[step], &cancel, None)
        .unwrap()
        .document;
    assert_eq!(result.objects[0], doc.objects[0]);
    assert_eq!(result.variable_templates[0].generated.len(), 1);
    let output = result
        .objects
        .iter()
        .find(|o| o.id == result.variable_templates[0].generated[0].object_id)
        .unwrap();
    assert!(
        matches!(&output.content_source,Some(ContentSource::Code(s)) if s.content=="S-replacement")
    );
    let mut history = crate::document::History::default();
    history.record(generated.clone(), &result);
    let mut current = result.clone();
    history.undo(&mut current);
    assert_eq!(current, generated);
    history.redo(&mut current);
    assert_eq!(current, result);
}

#[test]
fn compact_sequence_creation_and_column_edits_preserve_tail_metadata_and_native_baselines() {
    use crate::variable_text::data_input::{ColumnInput, Values};
    let (doc, mut data, fields, layout) = fixture();
    data.rows.clear();
    let cancel = AtomicBool::new(false);
    let mut step = create(&doc, &data, &fields, layout, false);
    let ApplicationStep::CreateSeries { inputs, .. } = &mut step else {
        unreachable!()
    };
    inputs.push(ColumnInput {
        field_id: "code".into(),
        values: Values::Sequence {
            start: -2,
            step: 2,
            count: 500,
            digits: 4,
            prefix: "N".into(),
            suffix: "é".into(),
        },
    });
    let created = prepare(&doc, &[step], &cancel, None).unwrap().document;
    assert_eq!(created.objects, doc.objects);
    assert_eq!(created.pages, doc.pages);
    let record = &created.variable_templates[0];
    assert_eq!(record.dataset.rows.len(), 500);
    assert_eq!(record.dataset.rows[0].values[0], "N-0002é");
    assert_eq!(record.dataset.rows[499].values[0], "N0996é");
    let mut retained = created.clone();
    std::sync::Arc::make_mut(&mut retained.variable_templates[0].dataset).rows[1].included = false;
    std::sync::Arc::make_mut(&mut retained.variable_templates[0].dataset).rows[0].quantity =
        "003".into();
    let edit = ApplicationStep::EditSeriesData {
        series_id: record.id.clone(),
        inputs: vec![ColumnInput {
            field_id: "code".into(),
            values: Values::Sequence {
                start: 7,
                step: 1,
                count: 2,
                digits: 3,
                prefix: String::new(),
                suffix: String::new(),
            },
        }],
        generate: false,
        relayout: false,
        decisions: vec![],
    };
    let revised = prepare(&retained, &[edit], &cancel, None).unwrap().document;
    let rows = &revised.variable_templates[0].dataset.rows;
    assert_eq!(rows.len(), 500);
    assert_eq!(rows[0].values[0], "007");
    assert_eq!(rows[1].values[0], "008");
    for (a, b) in rows
        .iter()
        .zip(&retained.variable_templates[0].dataset.rows)
    {
        assert_eq!(a.id, b.id);
        assert_eq!(a.included, b.included);
        assert_eq!(a.quantity, b.quantity);
    }
    assert_eq!(rows[2..], retained.variable_templates[0].dataset.rows[2..]);
    assert_eq!(revised.objects, retained.objects);
    let edit = ApplicationStep::EditSeriesData {
        series_id: record.id.clone(),
        inputs: vec![ColumnInput {
            field_id: "code".into(),
            values: Values::List(" A \r\n\nCaffè\n".into()),
        }],
        generate: false,
        relayout: false,
        decisions: vec![],
    };
    let listed = prepare(&revised, &[edit], &cancel, None).unwrap().document;
    let rows = &listed.variable_templates[0].dataset.rows;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].values[0], " A ");
    assert_eq!(rows[1].values[0], "");
    assert_eq!(rows[2].values[0], "Caffè");
    assert_eq!(rows[0].quantity, "003");
    assert!(!rows[1].included);
}

#[test]
fn compact_inputs_fail_atomically_and_old_literal_create_still_deserializes() {
    use crate::variable_text::data_input::{ColumnInput, Values};
    let (doc, data, fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let step = create(&doc, &data, &fields, layout, false);
    let mut json = serde_json::to_value(&step).unwrap();
    json.as_object_mut().unwrap().remove("inputs");
    let old: ApplicationStep = serde_json::from_value(json).unwrap();
    assert_eq!(old, step);
    let mut invalid = step.clone();
    let ApplicationStep::CreateSeries { inputs, .. } = &mut invalid else {
        unreachable!()
    };
    inputs.push(ColumnInput {
        field_id: "code".into(),
        values: Values::Sequence {
            start: i64::MAX,
            step: 1,
            count: 2,
            digits: 0,
            prefix: String::new(),
            suffix: String::new(),
        },
    });
    let before = doc.clone();
    assert!(prepare(&doc, &[invalid], &cancel, None).is_err());
    assert_eq!(doc, before);
    let mut invalid = step;
    let ApplicationStep::CreateSeries {
        inputs, dataset, ..
    } = &mut invalid
    else {
        unreachable!()
    };
    dataset.rows[0].values.clear();
    inputs.push(ColumnInput {
        field_id: "code".into(),
        values: Values::List("x".into()),
    });
    assert!(prepare(&doc, &[invalid], &cancel, None).is_err());
    assert!(crate::variable_text::serial_values_cancel(
        0,
        1,
        10,
        0,
        ("", ""),
        &AtomicBool::new(true)
    )
    .is_err());
    assert_eq!(
        crate::variable_text::serial_values(i64::MIN, 0, 1, 4, "", "").unwrap(),
        vec![i64::MIN.to_string()]
    );
    assert!(crate::variable_text::serial_values(1, 1, 1, 0, &"😀".repeat(16384), "").is_err());
    assert!(
        crate::variable_text::serial_values(1, 1, 0, 0, &"😀".repeat(16385), "")
            .unwrap()
            .is_empty()
    );
}

#[test]
fn compact_edits_generate_through_native_review_and_input_schema_stays_lazy() {
    use crate::variable_text::data_input::{ColumnInput, Values};
    let (doc, data, fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let generated = prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let record = &generated.variable_templates[0];
    let ids = record.generated_object_ids.clone();
    let edit = ApplicationStep::EditSeriesData {
        series_id: record.id.clone(),
        inputs: vec![ColumnInput {
            field_id: "code".into(),
            values: Values::Sequence {
                start: 7,
                step: 1,
                count: 1,
                digits: 3,
                prefix: String::new(),
                suffix: String::new(),
            },
        }],
        generate: true,
        relayout: false,
        decisions: vec![],
    };
    assert!(edit.requires_review());
    assert!(edit.allows_artwork_removal());
    let result = prepare(&generated, &[edit], &cancel, None)
        .unwrap()
        .document;
    assert_eq!(result.variable_templates[0].id, record.id);
    assert_eq!(
        result.variable_templates[0].dataset.rows[1],
        record.dataset.rows[1]
    );
    assert_eq!(result.variable_templates[0].bindings, record.bindings);
    assert_eq!(result.variable_templates[0].layout, record.layout);
    assert_eq!(
        result.variable_templates[0].generated_object_ids.len(),
        ids.len()
    );
    assert_eq!(result.objects[0], doc.objects[0]);
    assert!(result
        .objects
        .iter()
        .skip(1)
        .all(|o| matches!(&o.content_source,Some(ContentSource::Code(s)) if s.content=="S-007")));
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(scope.schema()["$defs"]["series_inputs"].is_null());
    scope.enable("series").unwrap();
    let schema = scope.schema();
    assert!(schema["$defs"]["series_inputs"]["items"].is_object());
    let reply = crate::assistant::chat::ChatReply {
        generated_images: vec![],
        finish_after_apply: false,
        reads: vec![],
        python: None,
        task: None,
        reported_tokens: None,
        symbol_choices: vec![],
        message: "test".into(),
        actions: vec![],
        operations: vec![create(&doc, &data, &fields, layout, false)],
        read: None,
    };
    let bytes = serde_json::to_vec(&reply).unwrap();
    assert!(crate::assistant::chat::ChatReply::parse(&bytes).is_ok());
}

fn refresh(id: &str, generate: bool) -> ApplicationStep {
    ApplicationStep::RefreshSeriesSources {
        series_id: id.into(),
        generate,
        relayout: false,
        decisions: vec![],
    }
}

#[test]
fn explicit_source_refresh_save_only_retains_manual_outputs_and_trusted_baselines() {
    let (mut doc, data, fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let static_id = doc.add("Static border", Geometry::Rectangle, [50., 20.], [10., 5.]);
    let mut generated = prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let record = generated.variable_templates[0].clone();
    generated
        .objects
        .iter_mut()
        .find(|o| o.id == static_id)
        .unwrap()
        .size[0] = 12.;
    let output = record.generated[0].object_id;
    generated
        .objects
        .iter_mut()
        .find(|o| o.id == output)
        .unwrap()
        .size[0] += 1.;
    let unchanged_model = prepare(
        &generated,
        &[update(&record.id, &data, &fields, layout, false)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    assert_eq!(
        unchanged_model.variable_templates[0].source_snapshots,
        record.source_snapshots
    );
    let before = generated.clone();
    let result = prepare(&generated, &[refresh(&record.id, false)], &cancel, None)
        .unwrap()
        .document;
    let next = &result.variable_templates[0];
    assert_eq!(result.objects, generated.objects);
    assert_eq!(result.pages, generated.pages);
    assert_eq!(
        next.source_snapshots
            .iter()
            .find(|o| o.id == static_id)
            .unwrap()
            .size[0],
        12.
    );
    assert_ne!(next.template_fingerprint, record.template_fingerprint);
    assert_eq!(next.dataset, record.dataset);
    assert_eq!(next.bindings, record.bindings);
    assert_eq!(next.layout, record.layout);
    assert_eq!(next.generated, record.generated);
    assert_eq!(
        next.generated_definition_fingerprint,
        record.generated_definition_fingerprint
    );
    assert_eq!(
        next.generated_value_fingerprints,
        record.generated_value_fingerprints
    );
    assert_eq!(generated, before);
    assert!(prepare(&result, &[refresh(&record.id, true)], &cancel, None).is_err());
}

#[test]
fn refresh_and_regenerate_reuses_native_owned_update_and_preserves_source_geometry() {
    let (mut doc, data, fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let static_id = doc.add("Static border", Geometry::Rectangle, [50., 20.], [10., 5.]);
    let mut generated = prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let record = generated.variable_templates[0].clone();
    generated
        .objects
        .iter_mut()
        .find(|o| o.id == static_id)
        .unwrap()
        .size[0] = 12.;
    let step = refresh(&record.id, true);
    assert!(step.requires_review());
    assert!(step.allows_artwork_removal());
    let result = prepare(&generated, &[step], &cancel, None)
        .unwrap()
        .document;
    assert_eq!(&result.objects[..2], &generated.objects[..2]);
    assert_eq!(result.variable_templates[0].id, record.id);
    let outputs = result.variable_templates[0]
        .generated
        .iter()
        .filter(|part| part.source_object_id == static_id)
        .map(|part| {
            result
                .objects
                .iter()
                .find(|o| o.id == part.object_id)
                .unwrap()
        })
        .collect::<Vec<_>>();
    assert_eq!(outputs.len(), 2);
    assert!(outputs.iter().all(|o| o.size[0] == 12.));
    let mut history = crate::document::History::default();
    history.record(generated.clone(), &result);
    let mut current = result.clone();
    history.undo(&mut current);
    assert_eq!(current, generated);
    history.redo(&mut current);
    assert_eq!(current, result);
}

#[test]
fn source_refresh_rejects_missing_moved_wrong_kind_and_cancelled_capture() {
    let (doc, data, fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let generated = prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let record = &generated.variable_templates[0];
    let source = doc.objects[0].id;
    for case in 0..3 {
        let mut broken = generated.clone();
        match case {
            0 => broken.objects.retain(|o| o.id != source),
            1 => {
                let page = record.generated_page_ids[0];
                broken
                    .objects
                    .iter_mut()
                    .find(|o| o.id == source)
                    .unwrap()
                    .location = page.into();
            }
            _ => {
                broken
                    .objects
                    .iter_mut()
                    .find(|o| o.id == source)
                    .unwrap()
                    .content_source = None
            }
        }
        let before = broken.clone();
        assert!(prepare(&broken, &[refresh(&record.id, false)], &cancel, None).is_err());
        assert_eq!(broken, before);
    }
    cancel.store(true, Ordering::Release);
    assert!(prepare(&generated, &[refresh(&record.id, false)], &cancel, None).is_err());
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(scope.schema()["$defs"]["series_decisions"].is_null());
    scope.enable("series").unwrap();
    let schema = scope.schema();
    let variants = schema["properties"]["operations"]["items"]["anyOf"]
        .as_array()
        .unwrap();
    let variant = variants
        .iter()
        .find(|v| v["properties"]["kind"]["enum"][0] == "refresh_series_sources")
        .unwrap();
    assert_eq!(
        variant["properties"]["decisions"]["$ref"],
        "#/$defs/series_decisions"
    );
}

#[test]
fn oversized_metadata_is_addressable_without_nonadvancing_pages_or_private_source_payloads() {
    let (doc, mut data, mut fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    data.fields[0].label = "😀".repeat(10000);
    fields[0].prefix = "\"\\\n😀".repeat(6000);
    let model = prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, false)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let id = &model.variable_templates[0].id;
    for (section, expected) in [
        ("fields", serde_json::to_value(&data.fields[0]).unwrap()),
        ("bindings", serde_json::to_value(&fields[0]).unwrap()),
    ] {
        let mut read = crate::assistant::chat::SceneRead {
            family: crate::assistant::chat::ReadFamily::Series,
            query: format!("{section}:{id}"),
            offset: 0,
            limit: 100,
            target: None,
        };
        let page = super::series_read::capture(&model, &read, &cancel).unwrap();
        assert_eq!(page["items"][0]["record_inline"], false);
        assert!(page["next_offset"].is_null());
        read.query = page["items"][0]["json_query"].as_str().unwrap().into();
        let mut full = String::new();
        loop {
            let page = super::series_read::capture(&model, &read, &cancel).unwrap();
            assert!(!page["items"].as_array().unwrap().is_empty());
            for item in page["items"].as_array().unwrap() {
                full.push_str(item["text"].as_str().unwrap());
            }
            if let Some(next) = page["next_offset"].as_u64() {
                assert!(next > read.offset as u64);
                read.offset = next as usize;
            } else {
                break;
            }
        }
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&full).unwrap(),
            expected
        );
    }
    let read = crate::assistant::chat::SceneRead {
        family: crate::assistant::chat::ReadFamily::Series,
        query: format!("json:{id}:source_snapshots:0"),
        offset: 0,
        limit: 100,
        target: None,
    };
    assert!(super::series_read::capture(&model, &read, &cancel).is_err());
}

#[test]
fn enlarged_refreshed_codes_refuse_old_slot_overlap_until_explicit_relayout() {
    let (mut doc, data, fields, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let fill = doc
        .add_layer(
            "Codes",
            [0, 128, 160],
            crate::document::LayerMode::Fill,
            1000.,
            20.,
        )
        .unwrap();
    let source = doc.objects[0].id;
    doc.objects[0].layer_id = fill;
    let ContentSource::Code(old) = doc.objects[0].content_source.as_ref().unwrap() else {
        unreachable!()
    };
    let mut spec = (**old).clone();
    spec.sizing = crate::generators::CodeSizing::OverallWidthMm(30.);
    let generated_code = crate::generators::generate(&spec, &cancel).unwrap();
    doc.objects[0].geometry = crate::commands::code::normalized_geometry(&generated_code).unwrap();
    doc.objects[0].size = generated_code.footprint_mm;
    doc.objects[0].content_source = Some(ContentSource::Code(Box::new(spec.clone())));
    let initial = prepare(
        &doc,
        &[create(&doc, &data, &fields, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let record = initial.variable_templates[0].clone();
    spec.sizing = crate::generators::CodeSizing::OverallWidthMm(40.);
    let refreshed = prepare(
        &initial,
        &[
            ApplicationStep::UpdateCode {
                object: EntityRef::Id(source),
                spec,
            },
            refresh(&record.id, false),
        ],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    for id in &record.generated_object_ids {
        assert_eq!(
            initial.objects.iter().find(|o| o.id == *id),
            refreshed.objects.iter().find(|o| o.id == *id)
        );
    }
    let before = refreshed.clone();
    let error = prepare(&refreshed, &[refresh(&record.id, true)], &cancel, None)
        .err()
        .unwrap();
    assert!(format!("{error:?}").contains("overlap"));
    assert_eq!(refreshed, before);
    let mut step = refresh(&record.id, true);
    let ApplicationStep::RefreshSeriesSources { relayout, .. } = &mut step else {
        unreachable!()
    };
    *relayout = true;
    let result = prepare(&refreshed, &[step], &cancel, None)
        .unwrap()
        .document;
    assert_eq!(result.objects[0], refreshed.objects[0]);
    assert_eq!(result.variable_templates[0].generated.len(), 2);
    for part in result.variable_templates[0].generated.iter() {
        let object = result
            .objects
            .iter()
            .find(|o| o.id == part.object_id)
            .unwrap();
        assert!((object.bounds().width() - 40.).abs() < 1e-9);
    }
    assert_ne!(result.active_page, refreshed.active_page);
    assert!(!result
        .pages
        .iter()
        .any(|p| record.generated_page_ids.contains(&p.id)));
}

fn import_step(id: &str, text: &str, generate: bool) -> ApplicationStep {
    ApplicationStep::ImportSeriesData {
        series_id: id.into(),
        text: text.into(),
        delimiter: ';',
        mappings: vec![crate::variable_text::import_data::FieldMapping {
            field_id: "code".into(),
            column: 1,
        }],
        quantity_column: Some(2),
        generate,
        relayout: generate,
        decisions: vec![],
    }
}

#[test]
fn delimited_replacement_is_reviewed_and_preserves_model_and_existing_outputs_until_generation() {
    let (doc, data, bindings, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let initial = prepare(
        &doc,
        &[create(&doc, &data, &bindings, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let record = &initial.variable_templates[0];
    let step = import_step(
        &record.id,
        "Name;Code;Quantity\nCaffè;0007;003\n\"Two\nlines\";0008;1\n",
        false,
    );
    assert!(step.requires_review());
    assert!(!step.allows_artwork_removal());
    let imported = prepare(&initial, &[step], &cancel, None).unwrap().document;
    assert_eq!(imported.objects, initial.objects);
    assert_eq!(imported.pages, initial.pages);
    let next = &imported.variable_templates[0];
    assert_eq!(next.id, record.id);
    assert_eq!(next.bindings, record.bindings);
    assert_eq!(next.source_snapshots, record.source_snapshots);
    assert_eq!(next.layout, record.layout);
    assert_eq!(next.generated, record.generated);
    assert_eq!(next.dataset.fields[1].id, "code");
    assert_eq!(next.dataset.rows[0].values, ["Caffè", "0007", "003"]);
    assert_eq!(next.dataset.rows[0].quantity, "003");
    assert_eq!(
        next.generated_value_fingerprints,
        record.generated_value_fingerprints
    );
    let mut history = crate::document::History::default();
    history.record(initial.clone(), &imported);
    let mut current = imported.clone();
    history.undo(&mut current);
    assert_eq!(current, initial);
    history.redo(&mut current);
    assert_eq!(current, imported);

    assert_eq!(next.dataset.rows[1].values[0], "Two\nlines");
    assert!(next.dataset.rows.iter().all(|row| row.included));
    assert!(next
        .dataset
        .rows
        .iter()
        .all(|row| !data.rows.iter().any(|old| row.id == old.id)));
    let step = import_step(&record.id, "Name;Code;Quantity\nCaffè;0009;2\n", true);
    assert!(step.requires_review());
    assert!(step.allows_artwork_removal());
    let generated = prepare(&imported, &[step], &cancel, None).unwrap().document;
    assert_eq!(generated.variable_templates[0].generated.len(), 2);
    assert_eq!(generated.objects[0], doc.objects[0]);
    for part in generated.variable_templates[0].generated.iter() {
        let object = generated
            .objects
            .iter()
            .find(|o| o.id == part.object_id)
            .unwrap();
        let Some(ContentSource::Code(code)) = &object.content_source else {
            panic!("editable code lost")
        };
        assert_eq!(code.content, "S-0009");
    }
}

#[test]
fn invalid_delimited_mapping_and_quantity_never_publish_partial_batch() {
    let (doc, data, bindings, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let initial = prepare(
        &doc,
        &[create(&doc, &data, &bindings, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    let id = initial.variable_templates[0].id.clone();
    for text in ["Name;Code;Quantity\nA;7", "Name;Code;Quantity\nA;7;invalid"] {
        let before = initial.clone();
        assert!(prepare(&initial, &[import_step(&id, text, false)], &cancel, None).is_err());
        assert_eq!(initial, before);
    }
    let base = import_step(&id, "Name;Code;Quantity\nA;0007;1", false);
    for mappings in [
        vec![],
        vec![crate::variable_text::import_data::FieldMapping {
            field_id: "missing".into(),
            column: 1,
        }],
        vec![crate::variable_text::import_data::FieldMapping {
            field_id: "code".into(),
            column: 255,
        }],
        vec![
            crate::variable_text::import_data::FieldMapping {
                field_id: "code".into(),
                column: 1
            };
            2
        ],
    ] {
        let mut step = base.clone();
        let ApplicationStep::ImportSeriesData {
            mappings: target, ..
        } = &mut step
        else {
            unreachable!()
        };
        *target = mappings;
        assert!(prepare(&initial, &[step], &cancel, None).is_err());
    }
    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    assert!(prepare(&initial, &[base], &cancel, None).is_err());
}

#[test]
fn delimited_import_is_lazy_schema_and_supports_native_dialects_without_quantity_coercion() {
    let mut scope = crate::assistant::chat_context::SchemaScope::default();
    assert!(!scope.schema().to_string().contains("import_series_data"));
    scope.enable("series").unwrap();
    let schema = scope.schema();
    let variants = schema
        .pointer("/properties/operations/items/anyOf")
        .unwrap()
        .as_array()
        .unwrap();
    let import = variants
        .iter()
        .find(|variant| {
            variant
                .pointer("/properties/kind/enum/0")
                .and_then(serde_json::Value::as_str)
                == Some("import_series_data")
        })
        .unwrap();
    assert_eq!(
        import["properties"]["decisions"]["$ref"],
        "#/$defs/series_decisions"
    );
    let (doc, data, bindings, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let initial = prepare(
        &doc,
        &[create(&doc, &data, &bindings, layout, false)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    for (delimiter, text) in [
        (',', "Name,Code,Quantity\nCaffè,0007,003"),
        ('\t', "Name\tCode\tQuantity\nCaffè\t0007\t003"),
    ] {
        let mut step = import_step(&initial.variable_templates[0].id, text, false);
        let ApplicationStep::ImportSeriesData {
            delimiter: dialect,
            quantity_column,
            ..
        } = &mut step
        else {
            unreachable!()
        };
        *dialect = delimiter;
        *quantity_column = None;
        let wire = serde_json::to_value(&step).unwrap();
        assert_eq!(
            serde_json::from_value::<ApplicationStep>(wire).unwrap(),
            step
        );
        let result = prepare(&initial, &[step], &cancel, None).unwrap().document;
        let data = &result.variable_templates[0].dataset;
        assert!(!data.quantities);
        assert_eq!(data.rows[0].quantity, "1");
        assert_eq!(data.rows[0].values, ["Caffè", "0007", "003"]);
    }
}

#[test]
fn attachment_reference_import_uses_exact_host_data_and_refuses_missing_duplicate_or_revoked_authority(
) {
    use crate::assistant::dataset_attachment::{DatasetAttachment, DatasetEncoding};
    let (doc, data, bindings, layout) = fixture();
    let cancel = AtomicBool::new(false);
    let initial = prepare(
        &doc,
        &[create(&doc, &data, &bindings, layout, true)],
        &cancel,
        None,
    )
    .unwrap()
    .document;
    // "zq" cannot occur in a hexadecimal identifier, unlike a bare "0007".
    let attachment = DatasetAttachment::admit(
        "private.csv",
        b"Name;Code;Quantity\nCaff\xe9;0007zq;002",
        DatasetEncoding::Windows1252,
        ';',
        &cancel,
    )
    .unwrap();
    let step = ApplicationStep::ImportSeriesAttachment {
        series_id: initial.variable_templates[0].id.clone(),
        attachment_id: attachment.id().into(),
        mappings: vec![crate::variable_text::import_data::FieldMapping {
            field_id: "code".into(),
            column: 1,
        }],
        quantity_column: Some(2),
        generate: false,
        relayout: false,
        decisions: vec![],
    };
    let wire = serde_json::to_string(&step).unwrap();
    assert!(!wire.contains("Caff"));
    assert!(!wire.contains("0007zq"));
    assert!(!wire.contains("private.csv"));
    assert!(step.requires_review());
    assert!(prepare(&initial, std::slice::from_ref(&step), &cancel, None).is_err());
    let resources = vec![attachment.clone()];
    let imported = prepare_with_resources(
        &initial,
        std::slice::from_ref(&step),
        &cancel,
        None,
        None,
        &resources,
    )
    .unwrap()
    .document;
    assert_eq!(imported.objects, initial.objects);
    assert_eq!(imported.pages, initial.pages);
    assert_eq!(
        imported.variable_templates[0].dataset.rows[0].values,
        ["Caffé", "0007zq", "002"]
    );
    assert_eq!(
        imported.variable_templates[0].dataset.rows[0].quantity,
        "002"
    );
    assert_eq!(
        imported.variable_templates[0].bindings,
        initial.variable_templates[0].bindings
    );
    assert_eq!(
        imported.variable_templates[0].generated,
        initial.variable_templates[0].generated
    );
    assert!(prepare_with_resources(
        &initial,
        std::slice::from_ref(&step),
        &cancel,
        None,
        None,
        &[attachment.clone(), attachment.clone()]
    )
    .is_err());
    let request = crate::assistant::direct::DirectRequest {
        protocol_version: crate::assistant::direct::DIRECT_PROTOCOL_VERSION,
        document_id: "document-attachment".into(),
        request_id: "import-1".into(),
        expected_revision: 1,
        command: crate::assistant::direct::DirectCommand::ApplicationTransaction {
            steps: vec![step.clone()],
        },
    };
    let mut session = crate::assistant::direct::DirectSession::new(
        "document-attachment".into(),
        &initial,
        1,
        &[],
    )
    .unwrap();
    let first = session
        .prepare_with_resources(
            &initial,
            1,
            request.clone(),
            &cancel,
            None,
            None,
            &resources,
        )
        .unwrap();
    let replay = session
        .prepare_with_resources(
            &initial,
            1,
            request.clone(),
            &cancel,
            None,
            None,
            &resources,
        )
        .unwrap();
    assert_eq!(first, replay);
    assert!(session
        .prepare_with_resources(&initial, 1, request, &cancel, None, None, &[])
        .is_err());
    let mut history = crate::document::History::default();
    history.record(initial.clone(), &imported);
    let mut current = imported.clone();
    history.undo(&mut current);
    assert_eq!(current, initial);
    history.redo(&mut current);
    assert_eq!(current, imported);
    assert_eq!(
        attachment.dataset().rows[0].values,
        ["Caffé", "0007zq", "002"]
    );
}
