//! Transient processing expansion for compact calibration publications.
//!
//! Schema 4 stores all samples on one ordinary source layer.  Preview, export and
//! execution need the exact recipe of every sample, but those derived layers must
//! never be persisted back into the artwork document.  This adapter therefore
//! borrows documents without compact publications and materializes one private
//! working copy only when expansion is required.

use crate::{
    calibration::ProcessMode,
    document::{Document, GeneratorSource, JobId, LayerMode, ProcessingProgram, ProcessingStage},
    job_layers::unique_layer_name,
};
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashMap},
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone)]
struct CellExpansion {
    object_id: u64,
    source_layer: u64,
    role: String,
    color: [u8; 3],
    mode: LayerMode,
    speed_mm_min: f64,
    power_percent: f64,
    program: ProcessingProgram,
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Calibration processing expansion was cancelled".into())
    } else {
        Ok(())
    }
}

/// Expand verified compact calibration samples into transient per-cell layers.
///
/// The caller must verify the original document with
/// `calibration_integrity::verify_job` first.  The returned owned document is a
/// planner-only view: its generated layer assignment intentionally no longer
/// matches the persisted integrity manifest and must not be saved or reverified.
pub fn expand_verified_job<'a>(
    document: &'a Document,
    job: JobId,
    cancel: &AtomicBool,
) -> Result<Cow<'a, Document>, String> {
    checkpoint(cancel)?;
    if !document.jobs.iter().any(|candidate| candidate.id == job) {
        return Err("Calibration processing Job does not exist".into());
    }

    let objects: HashMap<_, _> = document
        .objects
        .iter()
        .map(|object| (object.id, object))
        .collect();
    let mut publications = Vec::new();
    for group in &document.groups {
        checkpoint(cancel)?;
        let Some(page_id) = group.location.page_id() else {
            continue;
        };
        if !document
            .pages
            .iter()
            .any(|page| page.id == page_id && page.job_id == job)
        {
            continue;
        }
        let Some(GeneratorSource::Calibration(stored)) = &group.source else {
            continue;
        };
        if stored.schema_version != 4 {
            continue;
        }
        let publication = stored
            .publication
            .as_ref()
            .ok_or("Compact calibration publication metadata is missing")?;
        let manifest = publication
            .integrity
            .as_ref()
            .ok_or("Compact calibration integrity manifest is missing")?;
        if group.member_ids.len() != manifest.members.len() {
            return Err("Compact calibration members no longer match their roles".into());
        }
        publications.push((
            publication.instance_id,
            publication.page_index,
            group.id,
            group,
            stored.as_ref(),
            manifest,
        ));
    }
    if publications.is_empty() {
        return Ok(Cow::Borrowed(document));
    }

    // Integrity verification already guarantees complete publications. Sorting
    // explicitly makes transient layer order independent of incidental group order.
    publications.sort_by_key(|(instance, page, group, ..)| (*instance, *page, *group));
    let mut cells = Vec::new();
    for (_, _, _, group, stored, manifest) in publications {
        for (&object_id, member) in group.member_ids.iter().zip(&manifest.members) {
            checkpoint(cancel)?;
            if member.role == "annotations" {
                continue;
            }
            let cell_id = member
                .role
                .strip_prefix("sample:")
                .ok_or("Compact calibration contains an unsupported member role")?;
            let object = objects
                .get(&object_id)
                .copied()
                .ok_or("Compact calibration contains a missing sample object")?;
            let recipe = stored
                .recipe_for_cell(cell_id)
                .map_err(|error| error.to_string())?;
            let program = recipe.processing_program()?;
            cells.push(CellExpansion {
                object_id,
                source_layer: object.layer_id,
                role: cell_id.to_owned(),
                color: object.color,
                mode: match recipe.mode {
                    ProcessMode::Line => LayerMode::Line,
                    ProcessMode::Fill => LayerMode::Fill,
                    ProcessMode::Image => LayerMode::Image,
                },
                speed_mm_min: recipe.speed_mm_min,
                power_percent: recipe.power_percent,
                program,
            });
        }
    }
    if cells.is_empty() {
        return Err("Compact calibration contains no sample cells".into());
    }

    checkpoint(cancel)?;
    let mut working = document.clone();
    let source_layers: BTreeSet<_> = cells.iter().map(|cell| cell.source_layer).collect();
    let mut replacements: HashMap<u64, Vec<u64>> = HashMap::new();
    for cell in cells {
        checkpoint(cancel)?;
        let name = unique_layer_name(
            &format!("Calibration {}", cell.role),
            job,
            working.layers.iter(),
        );
        let layer_id = working.add_layer_for_job(
            job,
            &name,
            cell.color,
            cell.mode,
            cell.speed_mm_min,
            cell.power_percent,
        )?;

        // Preserve the unique transient stage identity allocated by Document while
        // using the exact generated recipe/program semantics for this sample.
        let allocated_id = working
            .layer(layer_id)
            .and_then(|layer| layer.program.stages().first())
            .map(|stage| stage.id)
            .ok_or("Transient calibration layer has no processing stage")?;
        if cell.program.stages().len() != 1 {
            return Err("Calibration sample recipe must contain one processing stage".into());
        }
        let source_stage = &cell.program.stages()[0];
        let program = ProcessingProgram::new(
            vec![ProcessingStage {
                id: allocated_id,
                name: source_stage.name.clone(),
                enabled: source_stage.enabled,
                recipe: source_stage.recipe.clone(),
            }],
            cell.program.global_passes(),
        )?;
        let source = document
            .layer(cell.source_layer)
            .ok_or("Missing calibration source layer")?;
        let transient = working
            .layers
            .iter_mut()
            .find(|layer| layer.id == layer_id)
            .ok_or("Transient calibration layer disappeared")?;
        transient.program = program;
        transient.air_assist = source.air_assist;
        transient.view_enabled = source.view_enabled;
        transient.enabled = source.is_processing_output();
        working
            .objects
            .iter_mut()
            .find(|object| object.id == cell.object_id)
            .ok_or("Transient calibration sample disappeared")?
            .layer_id = layer_id;
        replacements
            .entry(cell.source_layer)
            .or_default()
            .push(layer_id);
    }

    // The compact source layer is an output layer in the saved document. Leaving
    // it enabled and empty in the planner view would create a misleading extra
    // processing phase, so remove it only when expansion made it unused.
    let removable: Vec<_> = source_layers
        .into_iter()
        .filter(|layer_id| {
            working
                .layer(*layer_id)
                .is_some_and(|layer| layer.job_id == job)
                && !working
                    .objects
                    .iter()
                    .any(|object| object.layer_id == *layer_id)
        })
        .collect();
    if let Some(active) = working
        .jobs
        .iter_mut()
        .find(|candidate| candidate.id == job)
    {
        if removable.contains(&active.active_layer) {
            active.active_layer = replacements
                .get(&active.active_layer)
                .and_then(|ids| ids.first())
                .copied()
                .ok_or("Calibration expansion is empty")?;
        }
    }
    checkpoint(cancel)?;
    // `add_layer_for_job` appends by design. Move those transient layers back to
    // the compact source layer's position so existing annotation-first and
    // unrelated processing order is preserved exactly.
    let generated_ids: BTreeSet<_> = replacements
        .values()
        .flat_map(|ids| ids.iter().copied())
        .collect();
    let removable: BTreeSet<_> = removable.into_iter().collect();
    let mut generated = HashMap::new();
    let mut ordinary = Vec::with_capacity(working.layers.len());
    for layer in std::mem::take(&mut working.layers) {
        if generated_ids.contains(&layer.id) {
            generated.insert(layer.id, layer);
        } else {
            ordinary.push(layer);
        }
    }
    let mut ordered = Vec::with_capacity(ordinary.len() + generated.len());
    for layer in ordinary {
        checkpoint(cancel)?;
        let source_id = layer.id;
        if !removable.contains(&source_id) {
            ordered.push(layer);
        }
        if let Some(ids) = replacements.get(&source_id) {
            for id in ids {
                ordered.push(
                    generated
                        .remove(id)
                        .ok_or("Transient calibration layer ordering is incomplete")?,
                );
            }
        }
    }
    if !generated.is_empty() {
        return Err("Transient calibration source layer is missing".into());
    }
    working.layers = ordered;

    Ok(Cow::Owned(working))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        calibration::{
            AxisParameter, CalibrationConfig, CalibrationPublication, StoredCalibration, Sweep,
        },
        calibration_integrity::{Manifest, MemberDigest},
        document::{Geometry, DEFAULT_JOB_ID},
    };

    fn compact_document() -> (Document, u64, u64, u64) {
        let mut document = Document::default();
        let sample_layer = document
            .add_layer_for_job(
                DEFAULT_JOB_ID,
                "Samples",
                [190, 40, 40],
                LayerMode::Fill,
                1_000.0,
                20.0,
            )
            .unwrap();
        let annotation_layer = document
            .add_layer_for_job(
                DEFAULT_JOB_ID,
                "Annotations",
                [96, 96, 96],
                LayerMode::Line,
                1_000.0,
                10.0,
            )
            .unwrap();
        // Published compact tests place annotations before their shared sample
        // layer, so transient cell layers naturally follow annotations.
        let annotation_index = document
            .layers
            .iter()
            .position(|layer| layer.id == annotation_layer)
            .unwrap();
        let annotation = document.layers.remove(annotation_index);
        let sample_index = document
            .layers
            .iter()
            .position(|layer| layer.id == sample_layer)
            .unwrap();
        document.layers.insert(sample_index, annotation);

        let sample = document.add("Sample", Geometry::Rectangle, [10.0, 10.0], [12.0, 12.0]);
        let object = document
            .objects
            .iter_mut()
            .find(|object| object.id == sample)
            .unwrap();
        object.layer_id = sample_layer;
        object.color = [190, 40, 40];
        object.fill = Some(object.color);
        let annotation = document.add("Labels", Geometry::Rectangle, [5.0, 5.0], [30.0, 1.0]);
        document
            .objects
            .iter_mut()
            .find(|object| object.id == annotation)
            .unwrap()
            .layer_id = annotation_layer;

        let group_id = document
            .create_group(document.active_page, "Calibration", &[sample, annotation])
            .unwrap();
        let config = CalibrationConfig {
            horizontal: Sweep::explicit(AxisParameter::Power, vec![35.0]).unwrap(),
            vertical: None,
            ..CalibrationConfig::default()
        };
        let stored = StoredCalibration {
            schema_version: 4,
            config,
            results: Vec::new(),
            publication: Some(CalibrationPublication {
                instance_id: 7,
                page_index: 0,
                page_count: 1,
                page_size_mm: document.page_size(),
                margin_mm: 8.0,
                integrity: Some(Manifest {
                    version: 2,
                    members: vec![
                        MemberDigest {
                            role: "sample:R1C1".into(),
                            digest: "0".repeat(64),
                        },
                        MemberDigest {
                            role: "annotations".into(),
                            digest: "1".repeat(64),
                        },
                    ],
                }),
            }),
        };
        document
            .groups
            .iter_mut()
            .find(|group| group.id == group_id)
            .unwrap()
            .source = Some(GeneratorSource::Calibration(Box::new(stored)));
        document
            .jobs
            .iter_mut()
            .find(|job| job.id == DEFAULT_JOB_ID)
            .unwrap()
            .active_layer = sample_layer;
        (document, sample, sample_layer, annotation_layer)
    }

    #[test]
    fn compact_sample_expands_without_mutating_persisted_artwork() {
        let (document, sample, shared, annotations) = compact_document();
        let source = document.clone();
        let expanded =
            expand_verified_job(&document, DEFAULT_JOB_ID, &AtomicBool::new(false)).unwrap();
        let Cow::Owned(expanded) = expanded else {
            panic!("schema 4 must create a transient working document");
        };
        assert_eq!(document, source);
        assert!(expanded.layer(shared).is_none());
        let sample_object = expanded
            .objects
            .iter()
            .find(|object| object.id == sample)
            .unwrap();
        assert_ne!(sample_object.layer_id, shared);
        assert_eq!(sample_object.geometry, Geometry::Rectangle);
        assert_eq!(expanded.groups, source.groups);
        let annotation_index = expanded
            .layers
            .iter()
            .position(|layer| layer.id == annotations)
            .unwrap();
        let sample_index = expanded
            .layers
            .iter()
            .position(|layer| layer.id == sample_object.layer_id)
            .unwrap();
        assert!(annotation_index < sample_index);
        assert_eq!(
            expanded
                .layer(sample_object.layer_id)
                .unwrap()
                .power_percent,
            35.0
        );
        assert_eq!(
            expanded
                .jobs
                .iter()
                .find(|job| job.id == DEFAULT_JOB_ID)
                .unwrap()
                .active_layer,
            sample_object.layer_id
        );
    }

    #[test]
    fn legacy_and_ordinary_documents_are_borrowed() {
        let (mut document, _, _, _) = compact_document();
        let Some(GeneratorSource::Calibration(stored)) = &mut document.groups[0].source else {
            panic!("fixture source");
        };
        stored.schema_version = 3;
        let result =
            expand_verified_job(&document, DEFAULT_JOB_ID, &AtomicBool::new(false)).unwrap();
        assert!(matches!(result, Cow::Borrowed(_)));
        let ordinary = Document::default();
        assert!(matches!(
            expand_verified_job(&ordinary, DEFAULT_JOB_ID, &AtomicBool::new(false)).unwrap(),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn expansion_is_scoped_to_the_requested_job() {
        let (mut document, _, _, _) = compact_document();
        let other = document.add_job("Other job").unwrap();
        let before = document.clone();
        assert!(matches!(
            expand_verified_job(&document, other, &AtomicBool::new(false)).unwrap(),
            Cow::Borrowed(_)
        ));
        assert_eq!(document, before);
    }

    #[test]
    fn cancellation_never_materializes_a_partial_clone() {
        let (document, _, _, _) = compact_document();
        let cancel = AtomicBool::new(true);
        assert!(expand_verified_job(&document, DEFAULT_JOB_ID, &cancel)
            .unwrap_err()
            .contains("cancelled"));
    }
}
