//! Exact, lightweight output baselines. This module never mutates a document.
use super::{object_fingerprint_cancel, PersistedVariableTemplate, VariableError};
use crate::{
    document::{Document, Object},
    placement::AffinePlacement,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OutputBaseline {
    pub content_fingerprint: [u8; 32],
    pub placement: AffinePlacement,
    pub processing_fingerprint: [u8; 32],
    pub groups: Vec<(u64, [u8; 32])>,
}

fn invalid(message: impl Into<String>) -> VariableError {
    VariableError::Invalid(message.into())
}

/// Pose and destination do not change editable content. All other fields, including
/// fonts, processing assignment, local origin and geometry, remain hashed.
pub(crate) fn content_fingerprint(object: &Object) -> Result<[u8; 32], VariableError> {
    content_fingerprint_cancel(object, &AtomicBool::new(false))
}

pub(crate) fn content_fingerprint_cancel(
    object: &Object,
    cancel: &AtomicBool,
) -> Result<[u8; 32], VariableError> {
    let mut content = object.clone();
    content.id = 0;
    content.name.clear();
    content.visible = true;
    content.location = 0.into();
    content.placement = AffinePlacement::identity();
    object_fingerprint_cancel(&content, cancel)
}

pub(crate) fn group_fingerprint(group: &crate::document::Group) -> Result<[u8; 32], VariableError> {
    let mut digest = Sha256::new();
    let mut members = group.member_ids.clone();
    members.sort_unstable();
    if let Some(parent) = group.parent_id {
        serde_json::to_writer(&mut digest, &(group.id, parent, &members, &group.source))
    } else {
        serde_json::to_writer(&mut digest, &(group.id, &members, &group.source))
    }
    .map_err(|e| invalid(e.to_string()))?;
    Ok(digest.finalize().into())
}

fn group_fingerprints(doc: &Document, object: u64) -> Result<Vec<(u64, [u8; 32])>, VariableError> {
    let mut groups = Vec::new();
    for group in &doc.groups {
        if group.member_ids.contains(&object) {
            groups.push((group.id, group_fingerprint(group)?));
        }
    }
    groups.sort_by_key(|entry| entry.0);
    Ok(groups)
}

pub(crate) fn processing_fingerprint(
    doc: &Document,
    object: &Object,
) -> Result<[u8; 32], VariableError> {
    let layer = doc
        .layers
        .iter()
        .find(|layer| layer.id == object.layer_id)
        .ok_or_else(|| invalid("Variable output layer is missing"))?;
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &(layer.enabled, &layer.program))
        .map_err(|error| invalid(error.to_string()))?;
    Ok(digest.finalize().into())
}

impl OutputBaseline {
    pub fn capture(doc: &Document, object: &Object) -> Result<Self, VariableError> {
        Ok(Self {
            content_fingerprint: content_fingerprint(object)?,
            placement: object.placement,
            processing_fingerprint: processing_fingerprint(doc, object)?,
            groups: group_fingerprints(doc, object.id)?,
        })
    }
    pub fn validate(&self) -> Result<(), VariableError> {
        self.placement.validate().map_err(invalid)?;
        if self.groups.len() > 4096 || self.groups.windows(2).any(|pair| pair[0].0 >= pair[1].0) {
            return Err(invalid("Invalid variable output group baseline"));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    MissingPart,
    ForeignOwnership,
    InvalidPage,
    ContentEdited,
    GroupEdited,
    IndependentMovement,
    MissingBaseline,
    DependentArtwork,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ItemInspection {
    pub key: String,
    pub parts: usize,
    pub moved: bool,
    pub conflict: Option<Conflict>,
}

/// Inspect stable logical items. Missing metadata never acquires a trusted baseline
/// from live artwork. Legacy full-hash-equal parts are still known to be unchanged.
/// Cancellation is checked between parts and during streamed object fingerprints.
pub fn inspect(
    doc: &Document,
    saved: &PersistedVariableTemplate,
    cancel: &AtomicBool,
) -> Result<Vec<ItemInspection>, VariableError> {
    let check_cancel = || {
        if cancel.load(Ordering::Acquire) {
            Err(invalid("Variable output review cancelled"))
        } else {
            Ok(())
        }
    };
    check_cancel()?;
    let mut groups_by_object: HashMap<u64, Vec<(u64, [u8; 32])>> = HashMap::new();
    for group in &doc.groups {
        check_cancel()?;
        let mut members = group.member_ids.clone();
        members.sort_unstable();
        let hash = group_fingerprint(group)?;
        for id in members {
            groups_by_object
                .entry(id)
                .or_default()
                .push((group.id, hash));
        }
    }
    for groups in groups_by_object.values_mut() {
        groups.sort_by_key(|entry| entry.0);
    }
    let mut processing_by_layer = HashMap::new();
    let objects: HashMap<_, _> = doc.objects.iter().map(|o| (o.id, o)).collect();
    let pages: HashMap<_, _> = doc.pages.iter().map(|p| (p.id, p.job_id)).collect();
    let job = pages
        .get(&saved.template_page_id)
        .ok_or_else(|| invalid("Variable template Page is missing"))?;
    let foreign: HashSet<_> = doc
        .variable_templates
        .iter()
        .filter(|r| r.id != saved.id)
        .flat_map(|r| {
            r.generated_object_ids
                .iter()
                .copied()
                .chain(r.source_object_ids.iter().copied())
        })
        .collect();
    let mut items = BTreeMap::<&str, Vec<_>>::new();
    for owned in saved.generated.iter() {
        items.entry(&owned.item_key).or_default().push(owned);
    }
    let mut result = Vec::with_capacity(items.len());
    for (key, parts) in items {
        let mut item = ItemInspection {
            key: key.into(),
            parts: parts.len(),
            moved: false,
            conflict: None,
        };
        let mut common_delta: Option<[f64; 6]> = None;
        let mut common_page = None;
        let mut unknown_baseline = false;
        for owned in parts {
            check_cancel()?;
            if foreign.contains(&owned.object_id) {
                item.conflict = Some(Conflict::ForeignOwnership);
                break;
            }
            let Some(object) = objects.get(&owned.object_id) else {
                item.conflict = Some(Conflict::MissingPart);
                break;
            };
            let Some(page) = object.location.page_id() else {
                item.conflict = Some(Conflict::InvalidPage);
                break;
            };
            if pages.get(&page) != Some(job) || common_page.is_some_and(|id| id != page) {
                item.conflict = Some(Conflict::InvalidPage);
                break;
            }
            common_page = Some(page);
            let Some(baseline) = &owned.baseline else {
                unknown_baseline = true;
                let fingerprint = object_fingerprint_cancel(object, cancel);
                check_cancel()?;
                if fingerprint? != owned.object_fingerprint {
                    item.conflict = Some(Conflict::MissingBaseline);
                    break;
                }
                continue;
            };
            baseline.validate()?;
            let processing = match processing_by_layer.entry(object.layer_id) {
                std::collections::hash_map::Entry::Occupied(value) => *value.get(),
                std::collections::hash_map::Entry::Vacant(value) => {
                    *value.insert(processing_fingerprint(doc, object)?)
                }
            };
            let fingerprint = content_fingerprint_cancel(object, cancel);
            check_cancel()?;
            if fingerprint? != baseline.content_fingerprint
                || processing != baseline.processing_fingerprint
            {
                item.conflict = Some(Conflict::ContentEdited);
                break;
            }
            if groups_by_object
                .get(&object.id)
                .map_or(&[][..], Vec::as_slice)
                != baseline.groups
            {
                item.conflict = Some(Conflict::GroupEdited);
                break;
            }
            let delta = baseline
                .placement
                .inverse()
                .map_err(invalid)?
                .then(object.placement)
                .map_err(invalid)?
                .matrix;
            if common_delta.is_some_and(|previous| {
                previous
                    .iter()
                    .zip(delta)
                    .any(|(a, b)| (a - b).abs() > 1e-6)
            }) {
                item.conflict = Some(Conflict::IndependentMovement);
                break;
            }
            common_delta = Some(delta);
            item.moved |= page != owned.page_id || object.placement != baseline.placement;
        }
        if item.conflict.is_none() && unknown_baseline && item.moved {
            item.conflict = Some(Conflict::MissingBaseline);
        }
        result.push(item);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::Geometry,
        variable_text::{
            object_fingerprint, template_fingerprint, Dataset, Field, FitPolicy,
            GeneratedObjectOwnership, Row, SeriesLayout, VariableBinding, VariableKind,
        },
    };
    use std::sync::Arc;
    fn fixture() -> (Document, PersistedVariableTemplate) {
        let mut doc = Document::default();
        doc.add("part one", Geometry::Rectangle, [10., 10.], [5., 5.]);
        doc.add("part two", Geometry::Rectangle, [20., 10.], [5., 5.]);
        let objects = doc.objects.clone();
        let owned = objects
            .iter()
            .map(|object| GeneratedObjectOwnership {
                item_key: "row-a:1".into(),
                page_id: doc.active_page,
                object_id: object.id,
                source_object_id: object.id,
                object_fingerprint: object_fingerprint(object).unwrap(),
                baseline: Some(OutputBaseline::capture(&doc, object).unwrap()),
            })
            .collect::<Vec<_>>();
        let saved = PersistedVariableTemplate {
            schema: 1,
            id: "series".into(),
            template_page_id: doc.active_page,
            source_object_ids: objects.iter().map(|o| o.id).collect(),
            source_snapshots: Arc::new(objects.clone()),
            template_fingerprint: template_fingerprint(&objects).unwrap(),
            dataset: Arc::new(Dataset {
                fields: vec![Field {
                    id: "field".into(),
                    label: "Name".into(),
                }],
                rows: vec![Row {
                    id: "row-a".into(),
                    values: vec!["Sample".into()],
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
                mode: super::super::DestinationMode::Matrix,
                page_size_mm: [400., 400.],
                columns: 2,
                rows: 2,
                gap_mm: [2., 2.],
                margin_mm: 2.,
                order: super::super::FillOrder::Rows,
            },
            generated_page_ids: vec![doc.active_page],
            generated_object_ids: objects.iter().map(|o| o.id).collect(),
            generated: Arc::new(owned),
            detached_item_keys: vec![],
            generated_definition_fingerprint: None,
            generated_value_fingerprints: Arc::new(Default::default()),
        };
        (doc, saved)
    }
    fn status(doc: &Document, saved: &PersistedVariableTemplate) -> ItemInspection {
        inspect(doc, saved, &AtomicBool::new(false))
            .unwrap()
            .remove(0)
    }
    #[test]
    fn rigid_affine_movement_preserves_content_and_is_not_a_conflict() {
        let (mut doc, saved) = fixture();
        let before = doc.clone();
        assert_eq!(status(&doc, &saved).conflict, None);
        let delta = AffinePlacement::new([0., 1., -1., 0., 120., 5.]).unwrap();
        for object in &mut doc.objects {
            object.placement = object.placement.then(delta).unwrap();
        }
        let moved = status(&doc, &saved);
        assert!(moved.moved);
        assert_eq!(moved.conflict, None);
        assert_eq!(moved.parts, 2);
        assert_eq!(moved.key, "row-a:1");
        assert_ne!(doc, before);
    }
    #[test]
    fn separate_movement_content_and_missing_parts_are_distinct_conflicts() {
        let (doc, saved) = fixture();
        let mut edited = doc.clone();
        edited.objects[0].placement = edited.objects[0]
            .placement
            .translate_world([2., 0.])
            .unwrap();
        assert_eq!(
            status(&edited, &saved).conflict,
            Some(Conflict::IndependentMovement)
        );
        edited = doc.clone();
        edited.objects[0].size[0] += 0.001;
        assert_eq!(
            status(&edited, &saved).conflict,
            Some(Conflict::ContentEdited)
        );
        edited = doc.clone();
        edited.objects.remove(0);
        assert_eq!(
            status(&edited, &saved).conflict,
            Some(Conflict::MissingPart)
        );
        assert_eq!(status(&doc, &saved).conflict, None);
    }
    #[test]
    fn old_ledgers_only_trust_exact_unchanged_parts() {
        let (mut doc, mut saved) = fixture();
        for part in Arc::make_mut(&mut saved.generated) {
            part.baseline = None;
        }
        assert_eq!(status(&doc, &saved).conflict, None);
        doc.objects[0].placement = doc.objects[0].placement.translate_world([1., 0.]).unwrap();
        assert_eq!(
            status(&doc, &saved).conflict,
            Some(Conflict::MissingBaseline)
        );
    }
    #[test]
    fn cross_page_and_foreign_ownership_are_rejected_without_mutation() {
        let (mut doc, saved) = fixture();
        let page = doc
            .add_page(doc.active_job, "Second", [400., 400.], [0., 0.])
            .unwrap();
        doc.objects[0].location = page.into();
        let before = doc.clone();
        assert_eq!(status(&doc, &saved).conflict, Some(Conflict::InvalidPage));
        assert_eq!(doc, before);
        let (mut doc, saved) = fixture();
        let mut foreign = saved.clone();
        foreign.id = "other".into();
        doc.variable_templates.push(foreign);
        assert_eq!(
            status(&doc, &saved).conflict,
            Some(Conflict::ForeignOwnership)
        );
        assert!(inspect(&doc, &saved, &AtomicBool::new(true)).is_err());
    }
    #[test]
    fn compact_baseline_roundtrip_has_no_geometry_or_font_payload() {
        let (doc, saved) = fixture();
        let baseline = saved.generated[0].baseline.as_ref().unwrap();
        let bytes = serde_json::to_vec(baseline).unwrap();
        assert!(bytes.len() < 512);
        assert_eq!(
            serde_json::from_slice::<OutputBaseline>(&bytes).unwrap(),
            *baseline
        );
        assert!(saved.validate_structure().is_ok());
        let mut conflict = saved.clone();
        conflict.detached_item_keys.push("row-a:1".into());
        assert!(conflict.validate_structure().is_err());
        assert_eq!(status(&doc, &saved).conflict, None);
    }
    #[test]
    fn labels_and_visibility_are_not_content_but_recipe_and_groups_are() {
        let (mut doc, saved) = fixture();
        doc.objects[0].name = "Renamed by operator".into();
        doc.objects[0].visible = false;
        assert_eq!(status(&doc, &saved).conflict, None);
        doc.layers[0].enabled = false;
        assert_eq!(status(&doc, &saved).conflict, Some(Conflict::ContentEdited));
        let (mut doc, saved) = fixture();
        let ids = saved.generated_object_ids.clone();
        doc.create_group(doc.active_page, "Pair", &ids).unwrap();
        assert_eq!(status(&doc, &saved).conflict, Some(Conflict::GroupEdited));
        let mut saved = saved;
        for owned in Arc::make_mut(&mut saved.generated) {
            owned.baseline = Some(
                OutputBaseline::capture(
                    &doc,
                    doc.objects
                        .iter()
                        .find(|o| o.id == owned.object_id)
                        .unwrap(),
                )
                .unwrap(),
            );
        }
        assert_eq!(status(&doc, &saved).conflict, None);
        doc.groups[0].name = "New label".into();
        assert_eq!(status(&doc, &saved).conflict, None);
        doc.groups[0].member_ids.pop();
        assert_eq!(status(&doc, &saved).conflict, Some(Conflict::GroupEdited));
    }
    #[test]
    fn partial_legacy_baselines_cannot_hide_an_independent_move() {
        let (mut doc, mut saved) = fixture();
        Arc::make_mut(&mut saved.generated)[1].baseline = None;
        doc.objects[0].placement = doc.objects[0].placement.translate_world([1., 0.]).unwrap();
        assert_eq!(
            status(&doc, &saved).conflict,
            Some(Conflict::MissingBaseline)
        );
    }
    #[test]
    fn schema14_requires_explicit_upgrade_and_never_adopts_old_baselines() {
        let (mut doc, mut saved) = fixture();
        doc.variable_templates.push(saved.clone());
        assert!(doc.validate().is_ok());
        let bytes = serde_json::to_vec(&doc).unwrap();
        let roundtrip: Document = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(roundtrip, doc);
        assert!(roundtrip.validate().is_ok());
        doc.version = 14;
        assert!(doc.validate().unwrap_err().contains("version 15"));
        for part in Arc::make_mut(&mut saved.generated) {
            part.baseline = None;
        }
        doc.variable_templates = vec![saved];
        assert!(doc.validate().is_ok());
        assert!(doc.requires_save_as());
        let source = std::env::temp_dir().join("sparkline-ui96-protected-source.spark");
        let legacy_bytes = serde_json::to_vec(&doc).unwrap();
        let loaded = Document::load_legacy_bytes(&legacy_bytes, source.clone()).unwrap();
        assert!(loaded.requires_save_as());
        assert!(loaded.save(&source).is_err());
        assert!(loaded.save_as_current(&source).is_err());
        assert_eq!(serde_json::to_vec(&loaded).unwrap(), legacy_bytes);
        let upgraded = doc.upgraded_copy().unwrap();
        assert_eq!(upgraded.version, crate::document::CURRENT_VERSION);
        assert_eq!(doc.version, 14);
        assert!(upgraded.variable_templates[0]
            .generated
            .iter()
            .all(|part| part.baseline.is_none()));
        assert_eq!(
            serde_json::from_slice::<Document>(&serde_json::to_vec(&upgraded).unwrap()).unwrap(),
            upgraded
        );
    }
}
