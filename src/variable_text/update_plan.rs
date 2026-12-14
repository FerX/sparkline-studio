//! Pure, reviewed replacement planning for an existing variable-data series.
//!
//! This module only works on a private `Document` snapshot.  The application owns
//! revision checks, Undo and publication of the returned proposal.

use super::{
    generation::PreparedItem, object_fingerprint, update, Destination, GeneratedObjectOwnership,
    PersistedVariableTemplate, VariableError,
};
use crate::document::{ArtworkLocation, Document, Object, PageId};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

const GEOMETRY_TOLERANCE_MM: f64 = 1e-7;

#[derive(Clone, Debug)]
pub struct DesiredItem {
    key: String,
    row_index: usize,
    objects: Vec<Object>,
    content_fingerprints: Vec<[u8; 32]>,
    destination: Destination,
}

impl DesiredItem {
    pub(crate) fn from_prepared(item: PreparedItem, destination: Destination) -> Self {
        Self {
            key: item.item_key,
            row_index: item.row_index,
            objects: item.objects,
            content_fingerprints: item.content_fingerprints,
            destination,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Request {
    pub document: Document,
    pub record: PersistedVariableTemplate,
    pub definition: PersistedVariableTemplate,
    pub items: Vec<DesiredItem>,
    pub relayout: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    Added,
    Removed,
    Changed,
    Unchanged,
    Detached,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub key: String,
    pub row_index: Option<usize>,
    pub kind: ChangeKind,
    pub moved: bool,
    pub conflict: Option<update::Conflict>,
    pub can_replace: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Detach,
    Replace,
}

#[derive(Clone, Debug)]
pub struct Review {
    pub changes: Vec<Change>,
    request: Arc<Request>,
    input_definition: [u8; 32],
    input_values: BTreeMap<String, [u8; 32]>,
    pub input_baselines_missing: bool,
}

fn invalid(message: impl Into<String>) -> String {
    message.into()
}

fn cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err(invalid("Variable output review cancelled"))
    } else {
        Ok(())
    }
}

fn variable_error(error: VariableError) -> String {
    error.to_string()
}

type ReviewRows<'a> = HashMap<String, (usize, &'a [String])>;

fn rows<'a>(
    record: &'a PersistedVariableTemplate,
    cancel: &AtomicBool,
) -> Result<ReviewRows<'a>, String> {
    let expanded = record.dataset.expand_cancel(cancel);
    cancelled(cancel)?;
    expanded
        .map_err(variable_error)?
        .into_iter()
        .map(|row| {
            cancelled(cancel)?;
            Ok((
                format!("{}:{}", row.row_id, row.copy_ordinal),
                (row.row_index, row.values),
            ))
        })
        .collect()
}

fn owned_by_key(
    record: &PersistedVariableTemplate,
) -> BTreeMap<&str, Vec<&GeneratedObjectOwnership>> {
    let mut result = BTreeMap::new();
    for part in record.generated.iter() {
        result
            .entry(part.item_key.as_str())
            .or_insert_with(Vec::new)
            .push(part);
    }
    result
}

fn desired_fingerprints(item: &DesiredItem) -> BTreeMap<u64, [u8; 32]> {
    item.objects
        .iter()
        .map(|object| object.id)
        .zip(item.content_fingerprints.iter().copied())
        .collect()
}

fn expected_fingerprints(parts: &[&GeneratedObjectOwnership]) -> Option<BTreeMap<u64, [u8; 32]>> {
    parts
        .iter()
        .map(|part| {
            part.baseline
                .as_ref()
                .map(|baseline| (part.source_object_id, baseline.content_fingerprint))
        })
        .collect()
}

pub fn review(request: Request, cancel: &AtomicBool) -> Result<Review, String> {
    cancelled(cancel)?;
    request
        .document
        .validate()
        .map_err(|error| error.to_string())?;
    request.record.validate().map_err(variable_error)?;
    request.definition.validate().map_err(variable_error)?;
    if request.record.id != request.definition.id {
        return Err(invalid(
            "Variable definition does not identify the reviewed series",
        ));
    }
    if request.record.template_page_id != request.definition.template_page_id {
        return Err(invalid(
            "Variable definition does not belong to the reviewed template Page",
        ));
    }
    if request
        .document
        .pages
        .iter()
        .find(|page| page.id == request.record.template_page_id)
        .is_none_or(|page| page.job_id != request.document.active_job)
    {
        return Err(invalid("Variable template must belong to the active Job"));
    }
    let Some(current) = request
        .document
        .variable_templates
        .iter()
        .find(|entry| entry.id == request.record.id)
    else {
        return Err(invalid("Variable series no longer exists in this document"));
    };
    if current != &request.record {
        return Err(invalid(
            "Variable series changed before review; load its current saved definition",
        ));
    }
    if request.items.iter().any(|item| item.key.trim().is_empty()) {
        return Err(invalid("Variable item key cannot be empty"));
    }
    let desired: HashMap<_, _> = request
        .items
        .iter()
        .map(|item| (item.key.as_str(), item))
        .collect();
    if desired.len() != request.items.len() {
        return Err(invalid("Variable item keys must be unique"));
    }

    let old_rows = rows(&request.record, cancel)?;
    let new_rows = rows(&request.definition, cancel)?;
    let input_definition = super::definition_fingerprint(
        request.definition.template_fingerprint,
        &request.definition.bindings,
    )
    .map_err(variable_error)?;
    let mut row_fingerprints = HashMap::new();
    let mut input_values = BTreeMap::new();
    for (key, (row, values)) in &new_rows {
        cancelled(cancel)?;
        let hash = match row_fingerprints.entry(*row) {
            std::collections::hash_map::Entry::Occupied(value) => *value.get(),
            std::collections::hash_map::Entry::Vacant(value) => {
                *value.insert(super::value_fingerprint(values).map_err(variable_error)?)
            }
        };
        input_values.insert(key.clone(), hash);
    }
    let desired_keys: HashSet<_> = desired.keys().copied().collect();
    let expanded_keys: HashSet<_> = new_rows.keys().map(String::as_str).collect();
    if desired_keys != expanded_keys {
        return Err(invalid(
            "Prepared items must exactly match the expanded variable dataset",
        ));
    }
    let known_sources: HashSet<_> = request
        .definition
        .source_object_ids
        .iter()
        .copied()
        .collect();
    let desired_part_count = request
        .items
        .iter()
        .try_fold(0usize, |total, item| total.checked_add(item.objects.len()));
    if desired_part_count.is_none_or(|count| count > crate::document::MAX_DOCUMENT_OBJECTS) {
        return Err(invalid(
            "Prepared variable artwork exceeds the document object budget",
        ));
    }
    for item in &request.items {
        cancelled(cancel)?;
        if item.content_fingerprints.len() != item.objects.len() {
            return Err(invalid(
                "Prepared variable content baselines are incomplete",
            ));
        }
        if new_rows.get(&item.key).map(|entry| entry.0) != Some(item.row_index) {
            return Err(invalid(
                "Prepared item row does not match its expanded dataset identity",
            ));
        }
        let ids: HashSet<_> = item.objects.iter().map(|object| object.id).collect();
        if ids.is_empty()
            || ids.len() != item.objects.len()
            || !ids.iter().all(|id| known_sources.contains(id))
        {
            return Err(invalid(
                "Prepared item parts must have unique known template source identities",
            ));
        }
    }
    let old = owned_by_key(&request.record);
    let inspections: HashMap<_, _> = update::inspect(&request.document, &request.record, cancel)
        .map_err(variable_error)?
        .into_iter()
        .map(|item| (item.key.clone(), item))
        .collect();
    let detached: HashSet<_> = request
        .record
        .detached_item_keys
        .iter()
        .map(String::as_str)
        .collect();
    let definition_changed =
        request.record.generated_definition_fingerprint != Some(input_definition);
    let mut linked_endpoints = HashSet::new();
    for link in &request.document.linked_artwork {
        cancelled(cancel)?;
        linked_endpoints.extend(link.endpoint_ids());
    }
    let mut keys: Vec<_> = old
        .keys()
        .copied()
        .chain(desired.keys().copied())
        .chain(detached.iter().copied())
        .collect();
    keys.sort_unstable();
    keys.dedup();
    let mut changes = Vec::with_capacity(keys.len());
    for key in keys {
        cancelled(cancel)?;
        let wanted = desired.get(key).copied();
        let prior = old.get(key);
        let row_index = wanted
            .map(|item| item.row_index)
            .or_else(|| old_rows.get(key).map(|entry| entry.0));
        if detached.contains(key) {
            changes.push(Change {
                key: key.into(),
                row_index,
                kind: ChangeKind::Detached,
                moved: false,
                conflict: None,
                can_replace: false,
            });
            continue;
        }
        let inspection = inspections.get(key);
        let mut conflict = inspection.and_then(|value| value.conflict);
        if prior
            .into_iter()
            .flatten()
            .any(|part| linked_endpoints.contains(&part.object_id))
        {
            conflict = Some(update::Conflict::DependentArtwork);
        }
        let kind = match (prior, wanted) {
            (None, Some(_)) => ChangeKind::Added,
            (Some(_), None) => ChangeKind::Removed,
            (Some(parts), Some(item)) => {
                let values_changed =
                    request.record.generated_value_fingerprints.get(key) != input_values.get(key);
                let desired_hashes = desired_fingerprints(item);
                let content_changed = expected_fingerprints(parts)
                    .is_none_or(|old_hashes| old_hashes != desired_hashes);
                if request.relayout || definition_changed || values_changed || content_changed {
                    ChangeKind::Changed
                } else {
                    ChangeKind::Unchanged
                }
            }
            (None, None) => ChangeKind::Detached,
        };
        let can_replace = !matches!(
            conflict,
            Some(update::Conflict::ForeignOwnership)
                | Some(update::Conflict::GroupEdited)
                | Some(update::Conflict::DependentArtwork)
        );
        changes.push(Change {
            key: key.into(),
            row_index,
            kind,
            moved: inspection.is_some_and(|item| item.moved),
            conflict,
            can_replace,
        });
    }
    let input_baselines_missing = request.record.generated_definition_fingerprint.is_none()
        || request.record.generated.iter().any(|part| {
            !request
                .record
                .generated_value_fingerprints
                .contains_key(&part.item_key)
        });
    Ok(Review {
        changes,
        input_baselines_missing,
        request: Arc::new(request),
        input_definition,
        input_values,
    })
}

fn overlap(a: kurbo::Rect, b: kurbo::Rect) -> bool {
    a.x1.min(b.x1) - a.x0.max(b.x0) > GEOMETRY_TOLERANCE_MM
        && a.y1.min(b.y1) - a.y0.max(b.y0) > GEOMETRY_TOLERANCE_MM
}

fn union_bounds(objects: &[&Object]) -> Result<kurbo::Rect, String> {
    let mut iter = objects.iter();
    let first = iter
        .next()
        .ok_or_else(|| invalid("Variable item has no artwork"))?
        .bounds();
    Ok(iter.fold(first, |bounds, object| bounds.union(object.bounds())))
}

impl Review {
    pub fn propose(
        &self,
        decisions: &HashMap<String, Decision>,
        cancel: &AtomicBool,
    ) -> Result<Document, String> {
        cancelled(cancel)?;
        if decisions.keys().any(|key| {
            !self
                .changes
                .iter()
                .any(|change| &change.key == key && change.conflict.is_some())
        }) {
            return Err(invalid(
                "A decision does not belong to the current conflict review",
            ));
        }
        for change in &self.changes {
            if change.conflict.is_some() && !decisions.contains_key(&change.key) {
                return Err(invalid(format!(
                    "Resolve the conflict for row {:?} explicitly",
                    change.row_index
                )));
            }
            if decisions.get(&change.key) == Some(&Decision::Replace) && !change.can_replace {
                return Err(invalid(format!(
                    "{} can only be detached safely",
                    change.key
                )));
            }
        }
        let request = &self.request;
        let mut document = request.document.clone();
        let old = owned_by_key(&request.record);
        let desired: HashMap<_, _> = request
            .items
            .iter()
            .map(|item| (item.key.as_str(), item))
            .collect();
        let persistent_detached: HashSet<_> =
            request.record.detached_item_keys.iter().cloned().collect();
        let mut detached = persistent_detached.clone();
        for (key, decision) in decisions {
            if *decision == Decision::Detach {
                detached.insert(key.clone());
            }
        }

        let change_by_key: HashMap<_, _> = self
            .changes
            .iter()
            .map(|change| (change.key.as_str(), change))
            .collect();
        let mut remove_ids = HashSet::new();
        for (key, parts) in &old {
            cancelled(cancel)?;
            if detached.contains(*key) {
                continue;
            }
            let removed = !desired.contains_key(*key);
            let replaced = change_by_key.get(*key).is_some_and(|change| {
                request.relayout
                    || change.kind == ChangeKind::Changed
                    || decisions.get(*key) == Some(&Decision::Replace)
            });
            if removed || replaced {
                remove_ids.extend(parts.iter().map(|part| part.object_id));
            }
        }

        // Remove replaced parts from the private draft before creating Pages: an
        // otherwise valid replacement must not exceed the object cap transiently.
        // The immutable request still owns all live poses/labels for reconstruction.
        document
            .objects
            .retain(|object| !remove_ids.contains(&object.id));
        let old_groups = std::mem::take(&mut document.groups);
        document.groups = old_groups
            .iter()
            .filter(|group| !group.member_ids.iter().any(|id| remove_ids.contains(id)))
            .cloned()
            .collect();
        let mut new_generated = Vec::new();
        let mut fresh_ids = HashSet::new();
        let mut new_page_ids = Vec::new();
        let mut pages = HashMap::<usize, PageId>::new();
        let active_job = document.active_job;
        let mut ensure_page = |index: usize, document: &mut Document| -> Result<PageId, String> {
            if let Some(id) = pages.get(&index) {
                return Ok(*id);
            }
            let origin = crate::workspace_canvas::suggest_page_origin(document, active_job);
            let id = document.add_page(
                active_job,
                &format!("Variable update {}", index + 1),
                request.definition.layout.page_size_mm,
                origin,
            )?;
            pages.insert(index, id);
            new_page_ids.push(id);
            Ok(id)
        };

        for item in &request.items {
            cancelled(cancel)?;
            if detached.contains(&item.key) {
                continue;
            }
            let change = change_by_key
                .get(item.key.as_str())
                .ok_or("Missing reviewed item")?;
            let keep = !request.relayout
                && change.kind == ChangeKind::Unchanged
                && decisions.get(&item.key) != Some(&Decision::Replace);
            if keep {
                for part in old.get(item.key.as_str()).into_iter().flatten() {
                    let object = document
                        .objects
                        .iter()
                        .find(|object| object.id == part.object_id)
                        .ok_or("Reviewed variable output disappeared")?;
                    new_generated.push(GeneratedObjectOwnership {
                        item_key: item.key.clone(),
                        page_id: object
                            .location
                            .page_id()
                            .ok_or("Variable output is not on a Page")?,
                        object_id: object.id,
                        source_object_id: part.source_object_id,
                        // Final hashes are captured after all group remapping below.
                        object_fingerprint: [0; 32],
                        baseline: None,
                    });
                }
                continue;
            }

            let previous = old.get(item.key.as_str());
            let previous_by_source: HashMap<_, _> = previous
                .into_iter()
                .flatten()
                .map(|part| (part.source_object_id, *part))
                .collect();
            let target_page = if request.relayout || previous.is_none() {
                ensure_page(item.destination.page_index, &mut document)?
            } else {
                let template_job = document
                    .pages
                    .iter()
                    .find(|page| page.id == request.record.template_page_id)
                    .map(|page| page.job_id)
                    .ok_or("Variable template Page is missing")?;
                let live_pages: HashSet<_> = previous_by_source
                    .values()
                    .filter_map(|part| {
                        request
                            .document
                            .objects
                            .iter()
                            .find(|object| object.id == part.object_id)
                            .and_then(|object| object.location.page_id())
                    })
                    .collect();
                let page = if live_pages.is_empty() {
                    let stored_pages: HashSet<_> = previous_by_source
                        .values()
                        .map(|part| part.page_id)
                        .collect();
                    if stored_pages.len() != 1 {
                        return Err(invalid(
                            "Original item Page is unavailable; choose Re-layout",
                        ));
                    }
                    *stored_pages.iter().next().unwrap()
                } else if live_pages.len() == 1 {
                    *live_pages.iter().next().unwrap()
                } else {
                    return Err(invalid(
                        "Current item parts span multiple Pages; choose Re-layout",
                    ));
                };
                if document
                    .pages
                    .iter()
                    .find(|candidate| candidate.id == page)
                    .is_none_or(|candidate| candidate.job_id != template_job)
                {
                    return Err(invalid(
                        "Current item Page is unavailable; choose Re-layout",
                    ));
                }
                page
            };
            for desired_object in &item.objects {
                cancelled(cancel)?;
                let source_id = desired_object.id;
                let mut object = desired_object.clone();
                if request.relayout || previous.is_none() {
                    object.placement = object
                        .placement
                        .translate_world(item.destination.translation_mm)?;
                } else {
                    let Some(previous_part) = previous_by_source.get(&source_id) else {
                        return Err(invalid(
                            "Optional item membership changed; choose Re-layout",
                        ));
                    };
                    let previous_object = request
                        .document
                        .objects
                        .iter()
                        .find(|candidate| candidate.id == previous_part.object_id);
                    let placement = previous_object
                        .map(|candidate| candidate.placement)
                        .or_else(|| {
                            previous_part
                                .baseline
                                .as_ref()
                                .map(|baseline| baseline.placement)
                        })
                        .ok_or_else(|| {
                            invalid("Missing part has no reviewed pose; choose Re-layout")
                        })?;
                    object.placement = placement;
                    if let Some(previous_object) = previous_object {
                        object.name = previous_object.name.clone();
                        object.visible = previous_object.visible;
                    }
                }
                object.id = document.next_id;
                document.next_id = document
                    .next_id
                    .checked_add(1)
                    .ok_or("Artwork identifier overflow")?;
                object.location = ArtworkLocation::Page(target_page);
                let object_id = object.id;
                fresh_ids.insert(object_id);
                document.objects.push(object);
                new_generated.push(GeneratedObjectOwnership {
                    item_key: item.key.clone(),
                    page_id: target_page,
                    object_id,
                    source_object_id: source_id,
                    object_fingerprint: [0; 32],
                    baseline: None,
                });
            }
        }

        document
            .objects
            .retain(|object| !remove_ids.contains(&object.id));
        let old_key_by_id: HashMap<_, _> = old
            .iter()
            .flat_map(|(key, parts)| parts.iter().map(move |part| (part.object_id, *key)))
            .collect();
        let replacement_ids =
            new_generated
                .iter()
                .fold(HashMap::<&str, Vec<u64>>::new(), |mut result, part| {
                    result
                        .entry(part.item_key.as_str())
                        .or_default()
                        .push(part.object_id);
                    result
                });
        let mut retained_groups = Vec::with_capacity(document.groups.len());
        for mut group in old_groups {
            if group.member_ids.iter().any(|id| remove_ids.contains(id)) {
                if !group.member_ids.iter().all(|id| remove_ids.contains(id)) {
                    return Err(invalid(
                        "A generated group contains foreign artwork; detach the item",
                    ));
                }
                let keys: HashSet<_> = group
                    .member_ids
                    .iter()
                    .filter_map(|id| old_key_by_id.get(id).copied())
                    .collect();
                if keys.len() != 1 {
                    return Err(invalid(
                        "A generated group spans logical items; detach those items",
                    ));
                }
                let key = *keys.iter().next().unwrap();
                let Some(ids) = replacement_ids.get(key) else {
                    // The removed logical item wholly owned this group.
                    continue;
                };
                group.member_ids = ids.clone();
                if let Some(first) = group
                    .member_ids
                    .first()
                    .and_then(|id| document.objects.iter().find(|o| o.id == *id))
                {
                    group.location = first.location;
                }
            }
            retained_groups.push(group);
        }
        document.groups = retained_groups;
        super::grouping::attach_new_items(&mut document, &mut new_generated, &fresh_ids, cancel)?;

        let desired_ids: HashSet<_> = new_generated.iter().map(|part| part.object_id).collect();
        let mut item_objects = BTreeMap::<&str, Vec<&Object>>::new();
        for part in &new_generated {
            let object = document
                .objects
                .iter()
                .find(|object| object.id == part.object_id)
                .ok_or("Generated proposal object is missing")?;
            item_objects.entry(&part.item_key).or_default().push(object);
        }
        let mut boxes = Vec::new();
        for (key, objects) in item_objects {
            cancelled(cancel)?;
            let page = objects[0]
                .location
                .page_id()
                .ok_or("Generated item is not on a Page")?;
            if objects.iter().any(|object| !object.location.is_page(page)) {
                return Err(invalid("A generated item spans multiple Pages"));
            }
            let bounds = union_bounds(&objects)?;
            let page_record = document
                .pages
                .iter()
                .find(|candidate| candidate.id == page)
                .ok_or("Generated Page is missing")?;
            if bounds.x0 < -GEOMETRY_TOLERANCE_MM
                || bounds.y0 < -GEOMETRY_TOLERANCE_MM
                || bounds.x1 > page_record.size[0] + GEOMETRY_TOLERANCE_MM
                || bounds.y1 > page_record.size[1] + GEOMETRY_TOLERANCE_MM
            {
                return Err(invalid(format!("Updated item {key} exceeds its Page")));
            }
            for (other_key, other_page, other_bounds) in &boxes {
                if *other_page == page && overlap(bounds, *other_bounds) {
                    return Err(invalid(format!(
                        "Updated items {other_key} and {key} overlap"
                    )));
                }
            }
            for foreign in document
                .objects
                .iter()
                .filter(|object| object.location.is_page(page) && !desired_ids.contains(&object.id))
            {
                if overlap(bounds, foreign.bounds()) {
                    return Err(invalid(format!(
                        "Updated item {key} overlaps preserved artwork"
                    )));
                }
            }
            boxes.push((key, page, bounds));
        }

        for part in &mut new_generated {
            let object = document
                .objects
                .iter()
                .find(|object| object.id == part.object_id)
                .unwrap();
            part.object_fingerprint = object_fingerprint(object).map_err(variable_error)?;
            part.baseline =
                Some(update::OutputBaseline::capture(&document, object).map_err(variable_error)?);
        }
        let mut saved = request.definition.clone();
        saved.id = request.record.id.clone();
        saved.generated_definition_fingerprint =
            (!new_generated.is_empty()).then_some(self.input_definition);
        saved.generated_value_fingerprints = Arc::new(
            new_generated
                .iter()
                .map(|part| {
                    self.input_values
                        .get(&part.item_key)
                        .copied()
                        .map(|hash| (part.item_key.clone(), hash))
                        .ok_or_else(|| invalid("Generated copy has no reviewed input baseline"))
                })
                .collect::<Result<BTreeMap<_, _>, _>>()?,
        );
        saved.generated = Arc::new(new_generated);
        saved.generated_object_ids = saved.generated.iter().map(|part| part.object_id).collect();
        saved.generated_page_ids = Vec::new();
        for page in saved
            .generated
            .iter()
            .map(|part| part.page_id)
            .chain(new_page_ids)
        {
            if !saved.generated_page_ids.contains(&page) {
                saved.generated_page_ids.push(page);
            }
        }
        saved.detached_item_keys = detached.into_iter().collect();
        saved.detached_item_keys.sort();
        saved.validate().map_err(variable_error)?;
        let index = document
            .variable_templates
            .iter()
            .position(|entry| entry.id == saved.id)
            .ok_or("Variable series disappeared")?;
        document.variable_templates[index] = saved;
        if let Some(first) = document.variable_templates[index].generated.first() {
            document.active_page = first.page_id;
        }
        let old_pages = request.record.generated_page_ids.clone();
        document.remove_pages_if_empty(&old_pages)?;
        document.validate().map_err(|error| error.to_string())?;
        Ok(document)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::Geometry,
        variable_text::{
            template_fingerprint, Dataset, DestinationMode, Field, FillOrder, FitPolicy, Row,
            SeriesLayout, VariableBinding, VariableKind,
        },
    };

    fn fixture() -> (Document, PersistedVariableTemplate, Vec<DesiredItem>) {
        let mut doc = Document::default();
        doc.add("left", Geometry::Rectangle, [10., 10.], [5., 5.]);
        doc.add("right", Geometry::Rectangle, [20., 10.], [5., 5.]);
        let objects = doc.objects.clone();
        let generated = objects
            .iter()
            .map(|object| GeneratedObjectOwnership {
                item_key: "row-a:1".into(),
                page_id: doc.active_page,
                object_id: object.id,
                source_object_id: object.id,
                object_fingerprint: object_fingerprint(object).unwrap(),
                baseline: Some(update::OutputBaseline::capture(&doc, object).unwrap()),
            })
            .collect::<Vec<_>>();
        let mut saved = PersistedVariableTemplate {
            schema: PersistedVariableTemplate::SCHEMA,
            id: "series".into(),
            template_page_id: doc.active_page,
            source_object_ids: objects.iter().map(|object| object.id).collect(),
            source_snapshots: Arc::new(objects.clone()),
            template_fingerprint: template_fingerprint(&objects).unwrap(),
            dataset: Arc::new(Dataset {
                fields: vec![Field {
                    id: "field".into(),
                    label: "Name".into(),
                }],
                rows: vec![Row {
                    id: "row-a".into(),
                    values: vec!["Alpha".into()],
                    included: true,
                    quantity: "1".into(),
                }],
                quantities: false,
            }),
            bindings: Arc::new(vec![VariableBinding {
                source_object_id: objects[0].id,
                field_id: "field".into(),
                required: true,
                prefix: String::new(),
                suffix: String::new(),
                policy: FitPolicy::KeepSize,
                width_mm: 0.,
                height_mm: 0.,
                minimum_height_mm: 1.,
                maximum_lines: 1,
                kind: VariableKind::Text,
            }]),
            layout: SeriesLayout {
                mode: DestinationMode::Matrix,
                page_size_mm: [100., 100.],
                columns: 2,
                rows: 2,
                gap_mm: [2., 2.],
                margin_mm: 2.,
                order: FillOrder::Rows,
            },
            generated_page_ids: vec![doc.active_page],
            generated_object_ids: objects.iter().map(|object| object.id).collect(),
            generated: Arc::new(generated),
            detached_item_keys: Vec::new(),
            generated_definition_fingerprint: None,
            generated_value_fingerprints: Arc::new(Default::default()),
        };
        saved.generated_definition_fingerprint = Some(
            super::super::definition_fingerprint(saved.template_fingerprint, &saved.bindings)
                .unwrap(),
        );
        saved.generated_value_fingerprints = Arc::new(
            [(
                "row-a:1".into(),
                super::super::value_fingerprint(&saved.dataset.rows[0].values).unwrap(),
            )]
            .into_iter()
            .collect(),
        );
        doc.variable_templates.push(saved.clone());
        let item = DesiredItem {
            key: "row-a:1".into(),
            row_index: 1,
            objects,
            content_fingerprints: Vec::new(),
            destination: Destination {
                page_index: 0,
                translation_mm: [0., 0.],
            },
        };
        (doc, saved, vec![item])
    }

    fn request(
        document: Document,
        record: PersistedVariableTemplate,
        definition: PersistedVariableTemplate,
        mut items: Vec<DesiredItem>,
        relayout: bool,
    ) -> Request {
        // These fixtures edit proposed geometry directly. Refresh its fingerprints
        // before passing it to the same review path as the prepared generation.
        for item in &mut items {
            item.content_fingerprints = item
                .objects
                .iter()
                .map(|object| update::content_fingerprint(object).unwrap())
                .collect();
        }
        Request {
            document,
            record,
            definition,
            items,
            relayout,
        }
    }

    #[test]
    fn review_rejects_incomplete_prepared_content_fingerprints() {
        let (document, record, items) = fixture();
        let mut request = request(document, record.clone(), record, items, false);
        request.items[0].content_fingerprints.pop();
        let Err(error) = review(request, &AtomicBool::new(false)) else {
            panic!("Incomplete fingerprints must not produce a review");
        };
        assert_eq!(error, "Prepared variable content baselines are incomplete");
    }

    #[test]
    #[ignore = "manual profile using a locally generated series fixture"]
    fn profile_prepared_review_fingerprints() {
        use std::{path::Path, time::Instant};

        let fixture = std::env::var("SPARKLINE_SERIES_OPEN_FIXTURE").unwrap();
        let cancel = AtomicBool::new(false);
        let document = crate::project_storage::load(Path::new(&fixture), &cancel)
            .unwrap()
            .document;
        let record = &document.variable_templates[0];
        let batch = super::super::generation::prepare(
            &record.source_snapshots,
            &record.dataset,
            &record.bindings,
            record.layout,
            &cancel,
            Some(record.template_fingerprint),
        )
        .unwrap();
        let items: Vec<_> = batch
            .items
            .into_iter()
            .zip(batch.destinations)
            .map(|(item, destination)| DesiredItem::from_prepared(item, destination))
            .collect();
        let part_count: usize = items.iter().map(|item| item.objects.len()).sum();
        assert_eq!((items.len(), part_count), (128, 384));

        for run in 1..=3 {
            let start = Instant::now();
            let recomputed: Vec<BTreeMap<_, _>> = items
                .iter()
                .map(|item| {
                    item.objects
                        .iter()
                        .map(|object| (object.id, update::content_fingerprint(object).unwrap()))
                        .collect()
                })
                .collect();
            let recomputed_time = start.elapsed();
            let start = Instant::now();
            let reused: Vec<_> = items.iter().map(desired_fingerprints).collect();
            let reused_time = start.elapsed();
            assert_eq!(reused, recomputed);
            println!(
                "run={run} recomputed_ms={:.3} reused_ms={:.3}",
                recomputed_time.as_secs_f64() * 1000.0,
                reused_time.as_secs_f64() * 1000.0
            );
        }
    }

    #[test]
    fn review_rejects_a_generated_part_that_exceeds_the_fingerprint_budget() {
        let (mut document, record, items) = fixture();
        let (width, height) = (2048, 2080);
        document.objects[0].geometry = Geometry::Image {
            width,
            height,
            rgba: Arc::new(vec![255; width as usize * height as usize * 4]),
        };

        let Err(error) = review(
            request(document, record.clone(), record, items, false),
            &AtomicBool::new(false),
        ) else {
            panic!("An unhashable part must not produce an update review");
        };
        assert!(
            error.contains("fingerprint work budget exceeded"),
            "{error}"
        );
    }

    #[test]
    fn replacing_grouped_copy_retains_group_identity_name_and_fresh_baselines() {
        let (mut doc, mut saved, items) = fixture();
        let group_id = doc
            .create_group(doc.active_page, "Operator name", &[1, 2])
            .unwrap();
        for part in Arc::make_mut(&mut saved.generated) {
            let object = doc.objects.iter().find(|o| o.id == part.object_id).unwrap();
            part.baseline = Some(update::OutputBaseline::capture(&doc, object).unwrap());
        }
        doc.variable_templates[0] = saved.clone();
        let mut definition = saved.clone();
        Arc::make_mut(&mut definition.dataset).rows[0].values[0] = "Beta".into();
        let output = review(
            request(doc, saved, definition, items, false),
            &AtomicBool::new(false),
        )
        .unwrap()
        .propose(&HashMap::new(), &AtomicBool::new(false))
        .unwrap();
        assert_eq!(output.groups.len(), 1);
        assert_eq!(output.groups[0].id, group_id);
        assert_eq!(output.groups[0].name, "Operator name");
        assert_eq!(output.groups[0].member_ids, vec![3, 4]);
        let record = &output.variable_templates[0];
        let checks = update::inspect(&output, record, &AtomicBool::new(false)).unwrap();
        assert!(checks
            .iter()
            .all(|item| item.conflict.is_none() && !item.moved));
        let no_op = review(
            request(
                output.clone(),
                record.clone(),
                record.clone(),
                vec![DesiredItem {
                    key: "row-a:1".into(),
                    row_index: 1,
                    objects: record.source_snapshots.as_ref().clone(),
                    content_fingerprints: Vec::new(),
                    destination: Destination {
                        page_index: 0,
                        translation_mm: [0., 0.],
                    },
                }],
                false,
            ),
            &AtomicBool::new(false),
        )
        .unwrap()
        .propose(&HashMap::new(), &AtomicBool::new(false))
        .unwrap();
        assert_eq!(no_op, output);
    }

    #[test]
    fn save_only_cannot_hide_unused_cell_or_binding_changes() {
        for change_binding in [false, true] {
            let (mut doc, mut saved, items) = fixture();
            if change_binding {
                Arc::make_mut(&mut saved.bindings)[0].required = false;
            } else {
                // Saving an unused extra cell changes the saved dataset, not the
                // immutable fingerprint of values that created existing output.
                let data = Arc::make_mut(&mut saved.dataset);
                data.fields.push(Field {
                    id: "unused".into(),
                    label: "Unused".into(),
                });
                data.rows[0].values.push("0007\nCaffè".into());
            }
            let before_parts = saved.generated.clone();
            doc.variable_templates[0] = saved.clone();
            let plan = review(
                request(doc.clone(), saved.clone(), saved, items, false),
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(plan.changes[0].kind, ChangeKind::Changed);
            let result = plan
                .propose(&HashMap::new(), &AtomicBool::new(false))
                .unwrap();
            assert_eq!(doc.variable_templates[0].generated, before_parts);
            assert_ne!(
                result.variable_templates[0].generated_object_ids,
                doc.variable_templates[0].generated_object_ids
            );
            let now = &result.variable_templates[0];
            assert_eq!(
                now.generated_value_fingerprints["row-a:1"],
                super::super::value_fingerprint(&now.dataset.rows[0].values).unwrap()
            );
            assert_eq!(
                now.generated_definition_fingerprint,
                Some(
                    super::super::definition_fingerprint(now.template_fingerprint, &now.bindings)
                        .unwrap()
                )
            );
        }
    }

    #[test]
    fn old_unknown_inputs_refresh_only_after_review_and_never_on_read() {
        let (mut doc, mut saved, items) = fixture();
        saved.generated_definition_fingerprint = None;
        saved.generated_value_fingerprints = Arc::new(Default::default());
        doc.variable_templates[0] = saved.clone();
        let before = doc.clone();
        let plan = review(
            request(doc.clone(), saved.clone(), saved, items, false),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(plan.changes[0].kind, ChangeKind::Changed);
        assert_eq!(doc, before);
        let result = plan
            .propose(&HashMap::new(), &AtomicBool::new(false))
            .unwrap();
        assert!(result.variable_templates[0]
            .generated_definition_fingerprint
            .is_some());
        assert_eq!(
            result.variable_templates[0]
                .generated_value_fingerprints
                .len(),
            1
        );
        assert_eq!(doc, before);
    }

    #[test]
    fn input_baselines_reject_foreign_keys_and_protect_project15() {
        let (mut doc, saved, _) = fixture();
        let mut malformed = saved.clone();
        Arc::make_mut(&mut malformed.generated_value_fingerprints)
            .insert("foreign:1".into(), [1; 32]);
        assert!(malformed.validate().is_err());
        doc.version = 15;
        assert!(doc.validate().unwrap_err().contains("version 16"));
        let old_source = std::env::temp_dir().join("sparkline-variable99-protected.spark");
        let mut legacy = saved;
        legacy.generated_definition_fingerprint = None;
        legacy.generated_value_fingerprints = Arc::new(Default::default());
        doc.variable_templates[0] = legacy;
        let bytes = serde_json::to_vec(&doc).unwrap();
        let loaded = Document::load_legacy_bytes(&bytes, old_source.clone()).unwrap();
        assert!(loaded.requires_save_as());
        assert!(loaded.save(&old_source).is_err());
        assert!(loaded.save_as_current(&old_source).is_err());
        assert_eq!(serde_json::to_vec(&loaded).unwrap(), bytes);
        let upgraded = loaded.upgraded_copy().unwrap();
        assert_eq!(upgraded.version, crate::document::CURRENT_VERSION);
        assert!(upgraded.variable_templates[0]
            .generated_definition_fingerprint
            .is_none());
        assert!(upgraded.variable_templates[0]
            .generated_value_fingerprints
            .is_empty());
    }

    #[test]
    fn no_op_and_rigid_movement_keep_exact_ids() {
        let (doc, saved, items) = fixture();
        let ids = saved.generated_object_ids.clone();
        let initial_review = review(
            request(
                doc.clone(),
                saved.clone(),
                saved.clone(),
                items.clone(),
                false,
            ),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(initial_review.changes[0].kind, ChangeKind::Unchanged);
        let proposal = initial_review
            .propose(&HashMap::new(), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(proposal.variable_templates[0].generated_object_ids, ids);
        assert_eq!(doc.objects, proposal.objects);

        let mut moved = doc;
        let delta = crate::placement::AffinePlacement::new([1., 0., 0., 1., 3., 4.]).unwrap();
        for object in &mut moved.objects {
            object.placement = object.placement.then(delta).unwrap();
        }
        let moved_review = review(
            request(moved, saved.clone(), saved, items, false),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(moved_review.changes[0].moved);
        assert_eq!(
            moved_review
                .propose(&HashMap::new(), &AtomicBool::new(false))
                .unwrap()
                .variable_templates[0]
                .generated_object_ids,
            ids
        );
    }

    #[test]
    fn changed_multi_part_item_preserves_page_pose_label_and_replaces_whole_item() {
        let (mut doc, saved, mut items) = fixture();
        doc.objects[0].name = "preserved".into();
        for object in &mut doc.objects {
            object.placement = object.placement.translate_world([7., 8.]).unwrap();
        }
        items[0].objects[0].size[0] += 1.;
        let old_ids = saved.generated_object_ids.clone();
        let result = review(
            request(doc.clone(), saved.clone(), saved, items, false),
            &AtomicBool::new(false),
        )
        .unwrap()
        .propose(&HashMap::new(), &AtomicBool::new(false))
        .unwrap();
        let parts = &result.variable_templates[0].generated;
        assert!(parts.iter().all(|part| !old_ids.contains(&part.object_id)));
        let first = result
            .objects
            .iter()
            .find(|object| object.id == parts[0].object_id)
            .unwrap();
        assert_eq!(first.name, "preserved");
        assert_eq!(first.placement, doc.objects[0].placement);
        assert_eq!(first.location, doc.objects[0].location);
    }

    #[test]
    fn changed_item_moved_as_a_unit_to_another_page_stays_on_that_page() {
        let (mut doc, saved, mut items) = fixture();
        let moved_page = doc
            .add_page(doc.active_job, "Moved here", [100., 100.], [120., 0.])
            .unwrap();
        for object in &mut doc.objects {
            object.location = ArtworkLocation::Page(moved_page);
            object.placement = object.placement.translate_world([2., 3.]).unwrap();
        }
        items[0].objects[0].size[0] += 0.5;
        let reviewed = review(
            request(doc, saved.clone(), saved, items, false),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(reviewed.changes[0].moved);
        let result = reviewed
            .propose(&HashMap::new(), &AtomicBool::new(false))
            .unwrap();
        assert!(result.variable_templates[0]
            .generated
            .iter()
            .all(|part| part.page_id == moved_page));
        assert!(result.variable_templates[0]
            .generated
            .iter()
            .all(|part| result
                .objects
                .iter()
                .find(|object| object.id == part.object_id)
                .unwrap()
                .location
                .is_page(moved_page)));
    }

    #[test]
    fn missing_part_needs_decision_and_detach_is_permanent_without_mutation() {
        let (mut doc, saved, mut items) = fixture();
        doc.objects.remove(0);
        items[0].objects[0].size[0] += 1.;
        let before = doc.clone();
        let reviewed = review(
            request(doc, saved.clone(), saved, items, false),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            reviewed.changes[0].conflict,
            Some(update::Conflict::MissingPart)
        );
        assert!(reviewed
            .propose(&HashMap::new(), &AtomicBool::new(false))
            .is_err());
        let detached = reviewed
            .propose(
                &HashMap::from([("row-a:1".into(), Decision::Detach)]),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(
            detached.variable_templates[0].detached_item_keys,
            ["row-a:1"]
        );
        assert_eq!(before.objects, detached.objects);
        let replaced = reviewed
            .propose(
                &HashMap::from([("row-a:1".into(), Decision::Replace)]),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(replaced.variable_templates[0].generated.len(), 2);
        assert_eq!(
            before.objects.len(),
            1,
            "the reviewed snapshot was not mutated"
        );
    }

    #[test]
    fn admission_bounds_overlap_group_foreign_owner_and_cancellation_are_conservative() {
        let (mut doc, saved, mut items) = fixture();
        items[0].objects[0].size = [500., 500.];
        assert!(review(
            request(doc.clone(), saved.clone(), saved.clone(), items, false),
            &AtomicBool::new(false),
        )
        .unwrap()
        .propose(&HashMap::new(), &AtomicBool::new(false))
        .is_err());

        let (mut collision_doc, collision_saved, mut collision_items) = fixture();
        collision_doc.add("foreign", Geometry::Rectangle, [12., 12.], [2., 2.]);
        collision_items[0].objects[0].size[0] += 0.5;
        assert!(review(
            request(
                collision_doc,
                collision_saved.clone(),
                collision_saved,
                collision_items,
                false,
            ),
            &AtomicBool::new(false),
        )
        .unwrap()
        .propose(&HashMap::new(), &AtomicBool::new(false))
        .unwrap_err()
        .contains("overlaps preserved artwork"));

        doc.create_group(doc.active_page, "edited group", &[1, 2])
            .unwrap();
        let group = review(
            request(
                doc.clone(),
                saved.clone(),
                saved.clone(),
                fixture().2,
                false,
            ),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            group.changes[0].conflict,
            Some(update::Conflict::GroupEdited)
        );
        assert!(!group.changes[0].can_replace);

        doc.groups.clear();
        let mut foreign = saved.clone();
        foreign.id = "foreign".into();
        doc.variable_templates.push(foreign);
        let owned = review(
            request(doc, saved.clone(), saved, fixture().2, false),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            owned.changes[0].conflict,
            Some(update::Conflict::ForeignOwnership)
        );
        assert!(!owned.changes[0].can_replace);

        let cancel = AtomicBool::new(true);
        let (doc, saved, items) = fixture();
        assert!(
            review(request(doc, saved.clone(), saved, items, false), &cancel)
                .unwrap_err()
                .contains("cancelled")
        );
    }

    #[test]
    fn added_removed_keys_optional_membership_and_relayout_are_explicit() {
        let (mut doc, saved, mut items) = fixture();
        let extra_id = doc.add("optional", Geometry::Rectangle, [30., 10.], [4., 4.]);
        let extra = doc.objects.last().unwrap().clone();
        let mut definition = saved.clone();
        definition.source_object_ids.push(extra_id);
        Arc::make_mut(&mut definition.source_snapshots).push(extra.clone());
        definition.template_fingerprint =
            template_fingerprint(&definition.source_snapshots).unwrap();
        items[0].objects.push(extra);
        assert!(review(
            request(
                doc.clone(),
                saved.clone(),
                definition.clone(),
                items.clone(),
                false
            ),
            &AtomicBool::new(false),
        )
        .unwrap()
        .propose(&HashMap::new(), &AtomicBool::new(false))
        .unwrap_err()
        .contains("Re-layout"));
        assert!(
            review(
                request(doc.clone(), saved.clone(), definition, items, true),
                &AtomicBool::new(false),
            )
            .unwrap()
            .propose(&HashMap::new(), &AtomicBool::new(false))
            .unwrap()
            .pages
            .len()
                > 1
        );

        let mut changed = saved.clone();
        Arc::make_mut(&mut changed.dataset).rows[0].id = "row-b".into();
        let mut replacement = fixture().2;
        replacement[0].key = "row-b:1".into();
        let diff = review(
            request(doc, saved, changed, replacement, false),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(diff
            .changes
            .iter()
            .any(|change| change.kind == ChangeKind::Added));
        assert!(diff
            .changes
            .iter()
            .any(|change| change.kind == ChangeKind::Removed));
    }

    #[test]
    fn old_baseline_free_metadata_is_never_adopted_after_movement() {
        let (mut doc, mut saved, items) = fixture();
        for part in Arc::make_mut(&mut saved.generated) {
            part.baseline = None;
        }
        doc.variable_templates[0] = saved.clone();
        let exact = review(
            request(
                doc.clone(),
                saved.clone(),
                saved.clone(),
                items.clone(),
                false,
            ),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(exact.changes[0].conflict, None);
        assert_eq!(exact.changes[0].kind, ChangeKind::Changed);

        doc.objects[0].placement = doc.objects[0].placement.translate_world([1., 0.]).unwrap();
        let moved = review(
            request(doc, saved.clone(), saved, items, false),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            moved.changes[0].conflict,
            Some(update::Conflict::MissingBaseline)
        );
        assert!(moved
            .propose(&HashMap::new(), &AtomicBool::new(false))
            .is_err());
    }

    #[test]
    fn linked_endpoint_is_dependent_artwork_and_can_only_be_detached() {
        let (doc, saved, items) = fixture();
        let linked = crate::linked_artwork::create_in_document(
            &doc,
            saved.generated_object_ids[0],
            crate::linked_artwork::LinkKind::Clone,
            [40., 0.],
            &AtomicBool::new(false),
        )
        .unwrap()
        .document;
        let reviewed = review(
            request(linked, saved.clone(), saved, items, false),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            reviewed.changes[0].conflict,
            Some(update::Conflict::DependentArtwork)
        );
        assert!(!reviewed.changes[0].can_replace);
        assert!(reviewed
            .propose(
                &HashMap::from([("row-a:1".into(), Decision::Replace)]),
                &AtomicBool::new(false),
            )
            .is_err());
        assert!(reviewed
            .propose(
                &HashMap::from([("row-a:1".into(), Decision::Detach)]),
                &AtomicBool::new(false),
            )
            .unwrap()
            .variable_templates[0]
            .detached_item_keys
            .contains(&"row-a:1".into()));
    }

    #[test]
    fn admission_requires_active_template_job_and_exact_expanded_row_index() {
        let (doc, saved, mut items) = fixture();
        items[0].row_index = 2;
        assert!(review(
            request(doc.clone(), saved.clone(), saved.clone(), items, false,),
            &AtomicBool::new(false),
        )
        .unwrap_err()
        .contains("row"));

        let mut other_job = doc;
        other_job.add_job("Other Job").unwrap();
        assert!(review(
            request(other_job, saved.clone(), saved, fixture().2, false,),
            &AtomicBool::new(false),
        )
        .unwrap_err()
        .contains("active Job"));
    }
    #[test]
    fn relayout_selects_the_result_before_removing_an_empty_old_active_page() {
        let (mut doc, mut saved, items) = fixture();
        let old = doc
            .add_page(doc.active_job, "Old output", [100., 100.], [420., 0.])
            .unwrap();
        for object in &mut doc.objects {
            object.location = old.into();
        }
        for owned in Arc::make_mut(&mut saved.generated) {
            let object = doc
                .objects
                .iter()
                .find(|object| object.id == owned.object_id)
                .unwrap();
            owned.page_id = old;
            owned.object_fingerprint = object_fingerprint(object).unwrap();
            owned.baseline = Some(update::OutputBaseline::capture(&doc, object).unwrap());
        }
        saved.generated_page_ids = vec![old];
        doc.variable_templates[0] = saved.clone();
        doc.active_page = old;
        let proposal = review(
            request(doc.clone(), saved.clone(), saved, items, true),
            &AtomicBool::new(false),
        )
        .unwrap()
        .propose(&HashMap::new(), &AtomicBool::new(false))
        .unwrap();
        assert!(!proposal.pages.iter().any(|page| page.id == old));
        assert_ne!(proposal.active_page, old);
        assert!(proposal.validate().is_ok());
        assert!(doc.pages.iter().any(|page| page.id == old));
    }
}
