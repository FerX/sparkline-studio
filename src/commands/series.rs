//! Variable-series automation adapters over native generation and ownership review.
use crate::document::{Document, Object};
use crate::variable_text::{
    self as variable, generation, publication, update_plan, Dataset, PersistedVariableTemplate,
    SeriesLayout, VariableBinding,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictDecision {
    Detach,
    Replace,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ItemDecision {
    pub item_key: String,
    pub decision: ConflictDecision,
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Series preparation cancelled".into())
    } else {
        Ok(())
    }
}
fn saved<'a>(document: &'a Document, id: &str) -> Result<&'a PersistedVariableTemplate, String> {
    let record = document
        .variable_templates
        .iter()
        .find(|r| r.id == id)
        .ok_or("Saved series no longer exists")?;
    if !document
        .pages
        .iter()
        .any(|p| p.id == record.template_page_id && p.job_id == document.active_job)
    {
        return Err("Series must belong to the active Job".into());
    }
    Ok(record)
}

fn definition(
    previous: Option<&PersistedVariableTemplate>,
    sources: Vec<Object>,
    id: String,
    data: &Dataset,
    bindings: &[VariableBinding],
    layout: SeriesLayout,
    cancel: &AtomicBool,
) -> Result<PersistedVariableTemplate, String> {
    checkpoint(cancel)?;
    let source_page = previous
        .map(|r| r.template_page_id)
        .or_else(|| sources.first().and_then(|o| o.location.page_id()))
        .ok_or("Series template requires a Page")?;
    let record = PersistedVariableTemplate {
        schema: PersistedVariableTemplate::SCHEMA,
        id,
        template_page_id: source_page,
        source_object_ids: sources.iter().map(|o| o.id).collect(),
        template_fingerprint: variable::template_fingerprint_cancel(&sources, cancel)
            .map_err(|e| e.to_string())?,
        source_snapshots: Arc::new(sources),
        dataset: Arc::new(data.clone()),
        bindings: Arc::new(bindings.to_vec()),
        layout,
        generated_page_ids: previous
            .map(|r| r.generated_page_ids.clone())
            .unwrap_or_default(),
        generated_object_ids: previous
            .map(|r| r.generated_object_ids.clone())
            .unwrap_or_default(),
        generated: previous.map(|r| r.generated.clone()).unwrap_or_default(),
        detached_item_keys: previous
            .map(|r| r.detached_item_keys.clone())
            .unwrap_or_default(),
        generated_definition_fingerprint: previous.and_then(|r| r.generated_definition_fingerprint),
        generated_value_fingerprints: previous
            .map(|r| r.generated_value_fingerprints.clone())
            .unwrap_or_default(),
    };
    record.validate().map_err(|e| e.to_string())?;
    checkpoint(cancel)?;
    Ok(record)
}

pub struct Create<'a> {
    pub sources: &'a [u64],
    pub data: &'a Dataset,
    pub bindings: &'a [VariableBinding],
    pub layout: SeriesLayout,
    pub generate: bool,
}
pub fn create(
    document: &Document,
    request: Create<'_>,
    cancel: &AtomicBool,
) -> Result<Document, String> {
    checkpoint(cancel)?;
    let unique: HashSet<_> = request.sources.iter().copied().collect();
    if unique.len() != request.sources.len() || unique.is_empty() {
        return Err("Series sources must be explicit, unique and nonempty".into());
    }
    let sources = request
        .sources
        .iter()
        .map(|id| {
            document
                .objects
                .iter()
                .find(|o| o.id == *id)
                .cloned()
                .ok_or_else(|| "Series source no longer exists".to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let page = sources[0]
        .location
        .page_id()
        .ok_or("Series sources require a Page")?;
    if sources.iter().any(|o| !o.location.is_page(page))
        || !document
            .pages
            .iter()
            .any(|p| p.id == page && p.job_id == document.active_job)
    {
        return Err("Series sources must share a Page in the active Job".into());
    }
    let record = definition(
        None,
        sources,
        publication::new_identity(document)?,
        request.data,
        request.bindings,
        request.layout,
        cancel,
    )?;
    if !request.generate {
        let mut draft = document.clone();
        draft.variable_templates.push(record);
        draft.validate()?;
        checkpoint(cancel)?;
        return Ok(draft);
    }
    let batch = generation::prepare(
        &record.source_snapshots,
        request.data,
        request.bindings,
        request.layout,
        cancel,
        Some(record.template_fingerprint),
    )
    .map_err(|e| e.to_string())?;
    publication::append(
        document,
        publication::Append {
            template_page_id: page,
            source_fingerprint: record.template_fingerprint,
            input_fingerprint: batch.input_fingerprint,
            sources: &record.source_snapshots,
            dataset: request.data,
            bindings: request.bindings,
            layout: request.layout,
            record_id: record.id.clone(),
            batch,
        },
        cancel,
    )
    .map(|p| p.document)
}

pub struct Update<'a> {
    pub id: &'a str,
    pub data: &'a Dataset,
    pub bindings: &'a [VariableBinding],
    pub layout: SeriesLayout,
    pub generate: bool,
    pub relayout: bool,
    pub decisions: &'a HashMap<String, ConflictDecision>,
}
pub fn update(
    document: &Document,
    request: Update<'_>,
    cancel: &AtomicBool,
) -> Result<Document, String> {
    checkpoint(cancel)?;
    let record = saved(document, request.id)?;
    let definition = definition(
        Some(record),
        record.source_snapshots.as_ref().clone(),
        record.id.clone(),
        request.data,
        request.bindings,
        request.layout,
        cancel,
    )?;
    update_definition(document, request, record, definition, cancel)
}

fn update_definition(
    document: &Document,
    request: Update<'_>,
    record: &PersistedVariableTemplate,
    definition: PersistedVariableTemplate,
    cancel: &AtomicBool,
) -> Result<Document, String> {
    if !request.generate {
        if !request.decisions.is_empty() || request.relayout {
            return Err("Save-only does not accept output decisions or relayout".into());
        }
        let mut draft = document.clone();
        let slot = draft
            .variable_templates
            .iter_mut()
            .find(|r| r.id == request.id)
            .unwrap();
        *slot = definition;
        draft.validate()?;
        checkpoint(cancel)?;
        return Ok(draft);
    }
    let batch = generation::prepare(
        &definition.source_snapshots,
        request.data,
        request.bindings,
        request.layout,
        cancel,
        Some(definition.template_fingerprint),
    )
    .map_err(|e| e.to_string())?;
    if record.generated.is_empty() && record.generated_object_ids.is_empty() {
        if !request.decisions.is_empty() {
            return Err("An ungenerated model has no output conflicts".into());
        }
        return publication::append(
            document,
            publication::Append {
                template_page_id: record.template_page_id,
                source_fingerprint: definition.template_fingerprint,
                input_fingerprint: batch.input_fingerprint,
                sources: &definition.source_snapshots,
                dataset: request.data,
                bindings: request.bindings,
                layout: request.layout,
                record_id: record.id.clone(),
                batch,
            },
            cancel,
        )
        .map(|p| p.document);
    }
    let items = batch
        .items
        .into_iter()
        .zip(batch.destinations)
        .map(|(item, destination)| update_plan::DesiredItem::from_prepared(item, destination))
        .collect();
    let review = update_plan::review(
        update_plan::Request {
            document: document.clone(),
            record: record.clone(),
            definition,
            items,
            relayout: request.relayout,
        },
        cancel,
    )?;
    let unresolved=review.changes.iter().filter(|change|change.conflict.is_some() && !request.decisions.contains_key(&change.key)).map(|change|serde_json::json!({"item_key":change.key,"row_index":change.row_index,"can_replace":change.can_replace,"conflict":format!("{:?}",change.conflict)})).collect::<Vec<_>>();
    if !unresolved.is_empty() {
        return Err(format!(
            "Series update requires explicit conflict decisions; no changes applied: {}",
            serde_json::json!(unresolved)
        ));
    }
    let decisions = request
        .decisions
        .iter()
        .map(|(key, decision)| {
            (
                key.clone(),
                match decision {
                    ConflictDecision::Detach => update_plan::Decision::Detach,
                    ConflictDecision::Replace => update_plan::Decision::Replace,
                },
            )
        })
        .collect();
    review.propose(&decisions, cancel)
}

pub fn detach(document: &Document, id: &str, cancel: &AtomicBool) -> Result<Document, String> {
    checkpoint(cancel)?;
    saved(document, id)?;
    let mut draft = document.clone();
    draft.variable_templates.retain(|r| r.id != id);
    draft.validate()?;
    checkpoint(cancel)?;
    Ok(draft)
}

pub struct EditData<'a> {
    pub id: &'a str,
    pub inputs: &'a [variable::data_input::ColumnInput],
    pub generate: bool,
    pub relayout: bool,
    pub decisions: &'a HashMap<String, ConflictDecision>,
}
pub fn edit_data(
    document: &Document,
    request: EditData<'_>,
    cancel: &AtomicBool,
) -> Result<Document, String> {
    checkpoint(cancel)?;
    let record = saved(document, request.id)?;
    let data =
        variable::data_input::apply(record.dataset.as_ref().clone(), request.inputs, cancel)?;
    update(
        document,
        Update {
            id: request.id,
            data: &data,
            bindings: &record.bindings,
            layout: record.layout,
            generate: request.generate,
            relayout: request.relayout,
            decisions: request.decisions,
        },
        cancel,
    )
}

pub struct ImportData<'a> {
    pub id: &'a str,
    pub text: &'a str,
    pub delimiter: char,
    pub mappings: &'a [variable::import_data::FieldMapping],
    pub quantity_column: Option<usize>,
    pub generate: bool,
    pub relayout: bool,
    pub decisions: &'a HashMap<String, ConflictDecision>,
}
pub fn import_data(
    document: &Document,
    request: ImportData<'_>,
    cancel: &AtomicBool,
) -> Result<Document, String> {
    checkpoint(cancel)?;
    let record = saved(document, request.id)?;
    let data = variable::import_data::mapped_dataset(
        &record.dataset,
        request.text,
        request.delimiter,
        request.mappings,
        request.quantity_column,
        cancel,
    )?;
    update(
        document,
        Update {
            id: request.id,
            data: &data,
            bindings: &record.bindings,
            layout: record.layout,
            generate: request.generate,
            relayout: request.relayout,
            decisions: request.decisions,
        },
        cancel,
    )
}

pub struct ImportSnapshot<'a> {
    pub id: &'a str,
    pub snapshot: &'a Dataset,
    pub mappings: &'a [variable::import_data::FieldMapping],
    pub quantity_column: Option<usize>,
    pub generate: bool,
    pub relayout: bool,
    pub decisions: &'a HashMap<String, ConflictDecision>,
}
pub fn import_snapshot(
    document: &Document,
    request: ImportSnapshot<'_>,
    cancel: &AtomicBool,
) -> Result<Document, String> {
    checkpoint(cancel)?;
    let record = saved(document, request.id)?;
    let data = variable::import_data::mapped_snapshot(
        &record.dataset,
        request.snapshot,
        request.mappings,
        request.quantity_column,
        cancel,
    )?;
    update(
        document,
        Update {
            id: request.id,
            data: &data,
            bindings: &record.bindings,
            layout: record.layout,
            generate: request.generate,
            relayout: request.relayout,
            decisions: request.decisions,
        },
        cancel,
    )
}

pub struct Refresh<'a> {
    pub id: &'a str,
    pub generate: bool,
    pub relayout: bool,
    pub decisions: &'a HashMap<String, ConflictDecision>,
}
pub fn refresh_sources(
    document: &Document,
    request: Refresh<'_>,
    cancel: &AtomicBool,
) -> Result<Document, String> {
    checkpoint(cancel)?;
    let record = saved(document, request.id)?;
    let sources = variable::source_refresh::capture(
        document,
        record.template_page_id,
        &record.source_snapshots,
        &record.bindings,
        cancel,
    )
    .map_err(|e| e.to_string())?;
    let next = definition(
        Some(record),
        sources,
        record.id.clone(),
        &record.dataset,
        &record.bindings,
        record.layout,
        cancel,
    )?;
    update_definition(
        document,
        Update {
            id: request.id,
            data: &record.dataset,
            bindings: &record.bindings,
            layout: record.layout,
            generate: request.generate,
            relayout: request.relayout,
            decisions: request.decisions,
        },
        record,
        next,
        cancel,
    )
}
