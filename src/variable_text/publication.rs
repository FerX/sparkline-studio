//! Private complete-series publication proposals; the host alone commits history.
use super::{generation::PreparedGeneration, *};
use crate::document::Document;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) fn new_identity(doc: &Document) -> Result<String, String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|error| format!("Could not create template identity: {error}"))?;
    let id = format!("variable-{:032x}", u128::from_le_bytes(bytes));
    if doc.variable_templates.iter().any(|saved| saved.id == id) {
        return Err("Could not create a unique template identity. Retry.".into());
    }
    Ok(id)
}

pub(crate) struct Append<'a> {
    pub template_page_id: u64,
    /// Trusted immutable source snapshot fingerprint, captured by the preparation worker.
    pub source_fingerprint: [u8; 32],
    /// Trusted current input digest, checked by the caller before adoption.
    pub input_fingerprint: [u8; 32],
    pub sources: &'a [Object],
    pub dataset: &'a Dataset,
    pub bindings: &'a [VariableBinding],
    pub layout: SeriesLayout,
    pub record_id: String,
    pub batch: PreparedGeneration,
}
pub(crate) struct Proposal {
    pub document: Document,
    pub generated_ids: Vec<u64>,
}
fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Variable publication cancelled".into())
    } else {
        Ok(())
    }
}

pub(crate) fn append(
    document: &Document,
    request: Append<'_>,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    checkpoint(cancel)?;
    let Append {
        template_page_id,
        source_fingerprint,
        input_fingerprint,
        sources,
        dataset,
        bindings,
        layout,
        record_id,
        batch,
    } = request;
    if !document
        .pages
        .iter()
        .any(|page| page.id == template_page_id && page.job_id == document.active_job)
    {
        return Err("Variable template must belong to the active Job".into());
    }
    if document
        .variable_templates
        .iter()
        .any(|record| record.id == record_id && !record.generated.is_empty())
    {
        return Err("Appending must not replace a generated series identity".into());
    }
    if batch.items.is_empty()
        || batch.items.len() != batch.destinations.len()
        || batch
            .items
            .iter()
            .any(|item| item.objects.len() != item.content_fingerprints.len())
    {
        return Err("Complete variable generation is required before publication".into());
    }
    if batch.input_fingerprint != input_fingerprint
        || batch.definition_fingerprint
            != definition_fingerprint(source_fingerprint, bindings).map_err(|e| e.to_string())?
    {
        return Err("Variable generation no longer matches its inputs".into());
    }
    let generated_definition_fingerprint = Some(batch.definition_fingerprint);
    let generated_value_fingerprints = Arc::new(
        batch
            .items
            .iter()
            .map(|item| (item.item_key.clone(), item.value_fingerprint))
            .collect(),
    );
    let mut draft = document.clone();
    let page_count = batch
        .destinations
        .iter()
        .map(|destination| destination.page_index)
        .max()
        .map_or(0, |value| value + 1);
    let mut page_ids = Vec::new();
    for index in 0..page_count {
        checkpoint(cancel)?;
        let origin = crate::workspace_canvas::suggest_page_origin(&draft, draft.active_job);
        page_ids.push(draft.add_page(
            draft.active_job,
            &format!("Variable {}", index + 1),
            layout.page_size_mm,
            origin,
        )?);
    }
    let mut generated_ids = Vec::new();
    let mut generated = Vec::new();
    for (item, destination) in batch.items.into_iter().zip(batch.destinations) {
        checkpoint(cancel)?;
        let page_id = *page_ids
            .get(destination.page_index)
            .ok_or("Invalid variable destination")?;
        for (mut object, content_fingerprint) in
            item.objects.into_iter().zip(item.content_fingerprints)
        {
            checkpoint(cancel)?;
            let source_object_id = object.id;
            object.id = draft.next_id;
            draft.next_id = draft
                .next_id
                .checked_add(1)
                .ok_or("Variable object identity overflow")?;
            object.location = page_id.into();
            object.placement = object
                .placement
                .translate_world(destination.translation_mm)?;
            let fingerprint = object_fingerprint(&object).map_err(|e| e.to_string())?;
            let baseline = update::OutputBaseline {
                content_fingerprint,
                placement: object.placement,
                processing_fingerprint: update::processing_fingerprint(&draft, &object)
                    .map_err(|e| e.to_string())?,
                groups: Vec::new(),
            };
            generated_ids.push(object.id);
            generated.push(GeneratedObjectOwnership {
                item_key: item.item_key.clone(),
                page_id,
                object_id: object.id,
                source_object_id,
                object_fingerprint: fingerprint,
                baseline: Some(baseline),
            });
            draft.objects.push(object);
        }
    }
    grouping::attach_new_items(
        &mut draft,
        &mut generated,
        &generated_ids.iter().copied().collect(),
        cancel,
    )?;
    let persisted = PersistedVariableTemplate {
        schema: PersistedVariableTemplate::SCHEMA,
        id: record_id,
        template_page_id,
        source_object_ids: sources.iter().map(|object| object.id).collect(),
        source_snapshots: Arc::new(sources.to_vec()),
        template_fingerprint: source_fingerprint,
        dataset: Arc::new(dataset.clone()),
        bindings: Arc::new(bindings.to_vec()),
        layout,
        generated_page_ids: page_ids.clone(),
        generated_object_ids: generated_ids.clone(),
        generated: Arc::new(generated),
        detached_item_keys: Vec::new(),
        generated_definition_fingerprint,
        generated_value_fingerprints,
    };
    persisted.validate().map_err(|e| e.to_string())?;
    if let Some(index) = draft
        .variable_templates
        .iter()
        .position(|record| record.id == persisted.id)
    {
        draft.variable_templates[index] = persisted;
    } else {
        draft.variable_templates.push(persisted);
    }
    if let Some(page) = page_ids.first() {
        draft.active_page = *page;
    }
    draft.validate()?;
    checkpoint(cancel)?;
    Ok(Proposal {
        document: draft,
        generated_ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{ContentSource, Geometry};

    #[test]
    fn private_publication_preserves_sources_and_rejects_stale_inputs_and_owned_identity() {
        let mut doc = Document::default();
        let id = doc.add("Code template", Geometry::Rectangle, [10., 20.], [20., 20.]);
        doc.objects[0].content_source = Some(ContentSource::Code(Box::new(
            crate::generators::StoredCode::qr("template"),
        )));
        let sources = doc.objects.clone();
        let dataset = Dataset {
            fields: vec![Field {
                id: "value".into(),
                label: "Value".into(),
            }],
            rows: vec![Row {
                id: "row-a".into(),
                values: vec!["literal 001".into()],
                included: true,
                quantity: "2".into(),
            }],
            quantities: true,
        };
        let bindings = vec![VariableBinding {
            source_object_id: id,
            field_id: "value".into(),
            required: true,
            prefix: String::new(),
            suffix: String::new(),
            policy: FitPolicy::KeepSize,
            width_mm: 30.,
            height_mm: 30.,
            minimum_height_mm: 1.,
            maximum_lines: 1,
            kind: VariableKind::Code,
        }];
        let layout = SeriesLayout {
            mode: DestinationMode::Matrix,
            page_size_mm: [100., 100.],
            columns: 2,
            rows: 1,
            gap_mm: [5., 5.],
            margin_mm: 2.,
            order: FillOrder::Rows,
        };
        let cancel = AtomicBool::new(false);
        let fingerprint = template_fingerprint_cancel(&sources, &cancel).unwrap();
        let batch = generation::prepare(
            &sources,
            &dataset,
            &bindings,
            layout,
            &cancel,
            Some(fingerprint),
        )
        .unwrap();
        let request = |batch, dataset| Append {
            template_page_id: doc.active_page,
            source_fingerprint: fingerprint,
            input_fingerprint: generation::generation_fingerprint(dataset, &bindings, layout)
                .unwrap(),
            sources: &sources,
            dataset,
            bindings: &bindings,
            layout,
            record_id: "variable-test".into(),
            batch,
        };
        let before = doc.clone();
        let proposal = append(&doc, request(batch.clone(), &dataset), &cancel).unwrap();
        assert_eq!(doc, before);
        assert_eq!(proposal.document.objects[0], doc.objects[0]);
        assert_eq!(proposal.generated_ids.len(), 2);
        assert_eq!(proposal.document.variable_templates[0].generated.len(), 2);
        let mut changed = dataset.clone();
        changed.rows[0].values[0] = "different".into();
        assert!(append(&doc, request(batch.clone(), &changed), &cancel)
            .err()
            .unwrap()
            .contains("no longer matches"));
        cancel.store(true, Ordering::Release);
        assert!(append(&doc, request(batch.clone(), &dataset), &cancel).is_err());
        cancel.store(false, Ordering::Release);
        assert!(append(&proposal.document, request(batch, &dataset), &cancel).is_err());
        assert_eq!(doc, before);
    }
}
