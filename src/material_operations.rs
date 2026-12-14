//! Pure family-scoped material operations.
//!
//! These functions return complete validated processing-program proposals. They
//! never mutate a document, catalog or link record; the application transaction
//! boundary adopts a proposal later.

use crate::document::{Document, LayerId, ProcessingProgram, StageId};
pub use crate::material_contract::{MaterialFamilyLink, MaterialLinks, ProcessingFamily};
use crate::materials::{LibraryId, MaterialLibraries, MaterialRecipe, RecipeId};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub struct FamilyReplacement {
    pub program: ProcessingProgram,
    pub next_stage_id: StageId,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MaterialDocumentProposal {
    pub layer_id: LayerId,
    pub family: ProcessingFamily,
    pub program: ProcessingProgram,
    pub material_links: MaterialLinks,
    pub next_stage_id: StageId,
    expected_program: ProcessingProgram,
    expected_links: MaterialLinks,
    expected_family_fingerprint: [u8; 32],
    expected_next_stage_id: StageId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ApplyReceipt {
    pub layer_id: LayerId,
    pub family: ProcessingFamily,
    pub linked: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MissingMaterialLink {
    Library,
    Recipe,
    Family,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaterialLinkStatus {
    Current,
    UpdateAvailable,
    Modified,
    Missing(MissingMaterialLink),
}

#[derive(Debug, Eq, PartialEq)]
pub enum MaterialOperationError {
    MissingTargetFamily,
    MissingIncomingFamily,
    GlobalPassMismatch,
    StaleStageIdentitySeed,
    StageIdentityExhausted,
    InvalidProgram(String),
    Fingerprint(String),
    LayerNotFound,
    LinkNotFound,
    CatalogLibraryNotFound,
    CatalogRecipeNotFound,
    StaleDocument,
}

impl fmt::Display for MaterialOperationError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingTargetFamily => {
                formatter.write_str("The destination program does not contain this family")
            }
            Self::MissingIncomingFamily => {
                formatter.write_str("The material recipe does not contain this family")
            }
            Self::GlobalPassMismatch => formatter
                .write_str("Global repetitions differ; match them or use a separate color layer"),
            Self::StaleStageIdentitySeed => formatter.write_str(
                "The next processing-stage identity must be newer than every target stage",
            ),
            Self::StageIdentityExhausted => {
                formatter.write_str("No fresh processing-stage identity is available")
            }
            Self::InvalidProgram(error) => write!(formatter, "Invalid material proposal: {error}"),
            Self::Fingerprint(error) => {
                write!(
                    formatter,
                    "Could not fingerprint material settings: {error}"
                )
            }
            Self::LayerNotFound => formatter.write_str("Material destination layer does not exist"),
            Self::LinkNotFound => formatter.write_str("This processing family is not linked"),
            Self::CatalogLibraryNotFound => {
                formatter.write_str("The linked material library is not available")
            }
            Self::CatalogRecipeNotFound => {
                formatter.write_str("The linked material recipe is not available")
            }
            Self::StaleDocument => formatter
                .write_str("The layer changed while the material operation was being prepared"),
        }
    }
}

impl std::error::Error for MaterialOperationError {}

/// Replace one processing family while preserving every stage in the other
/// family exactly. Incoming stages receive fresh document-owned identities.
pub fn replace_program_family(
    target: &ProcessingProgram,
    incoming: &ProcessingProgram,
    family: ProcessingFamily,
    next_stage_id: StageId,
) -> Result<FamilyReplacement, MaterialOperationError> {
    target
        .validate()
        .map_err(MaterialOperationError::InvalidProgram)?;
    incoming
        .validate()
        .map_err(MaterialOperationError::InvalidProgram)?;

    let target_has_family = target
        .stages()
        .iter()
        .any(|stage| family.contains(stage.recipe.mode));
    if !target_has_family {
        return Err(MaterialOperationError::MissingTargetFamily);
    }
    let incoming_family = incoming
        .stages()
        .iter()
        .filter(|stage| family.contains(stage.recipe.mode))
        .collect::<Vec<_>>();
    if incoming_family.is_empty() {
        return Err(MaterialOperationError::MissingIncomingFamily);
    }
    let target_has_other = target
        .stages()
        .iter()
        .any(|stage| !family.contains(stage.recipe.mode));
    if target_has_other && target.global_passes() != incoming.global_passes() {
        return Err(MaterialOperationError::GlobalPassMismatch);
    }

    let newest_target_id = target
        .stages()
        .iter()
        .map(|stage| stage.id)
        .max()
        .unwrap_or(0);
    if next_stage_id == 0 || next_stage_id <= newest_target_id {
        return Err(MaterialOperationError::StaleStageIdentitySeed);
    }

    // Never reuse an identity from the target, including a stage being replaced.
    // Document next-ID counters are expected to be monotonic, while this check
    // keeps a malformed seed from producing an invalid proposal.
    let mut occupied = target
        .stages()
        .iter()
        .map(|stage| stage.id)
        .collect::<HashSet<_>>();
    let mut candidate = next_stage_id;
    let mut replacements = Vec::with_capacity(incoming_family.len());
    for stage in incoming_family {
        let id = allocate_stage_id(&mut candidate, &occupied)?;
        occupied.insert(id);
        let mut replacement = stage.clone();
        replacement.id = id;
        replacements.push(replacement);
    }

    let mut stages = Vec::with_capacity(
        target.stages().len()
            - target
                .stages()
                .iter()
                .filter(|stage| family.contains(stage.recipe.mode))
                .count()
            + replacements.len(),
    );
    let mut inserted = false;
    for stage in target.stages() {
        if family.contains(stage.recipe.mode) {
            if !inserted {
                stages.extend(replacements.iter().cloned());
                inserted = true;
            }
        } else {
            stages.push(stage.clone());
        }
    }
    let global_passes = if target_has_other {
        target.global_passes()
    } else {
        incoming.global_passes()
    };
    let program = ProcessingProgram::new(stages, global_passes)
        .map_err(MaterialOperationError::InvalidProgram)?;
    Ok(FamilyReplacement {
        program,
        next_stage_id: candidate,
    })
}

/// Fingerprint effective family semantics. Stage IDs are deliberately excluded:
/// applying a recipe allocates fresh document IDs, but order, names, enabled state,
/// settings and global repetitions remain semantically significant.
pub fn family_fingerprint(
    program: &ProcessingProgram,
    family: ProcessingFamily,
) -> Result<[u8; 32], MaterialOperationError> {
    program
        .validate()
        .map_err(MaterialOperationError::InvalidProgram)?;
    let stages = program
        .stages()
        .iter()
        .filter(|stage| family.contains(stage.recipe.mode))
        .collect::<Vec<_>>();
    if stages.is_empty() {
        return Err(MaterialOperationError::MissingTargetFamily);
    }
    // The hash input is explicitly domain/version separated and length-prefixed.
    // StageRecipe uses its typed serde representation; field order is the Rust
    // struct definition, while the surrounding record prevents concatenation or
    // family ambiguity. Changing this encoding requires a fingerprint version.
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"SparkLine.MaterialFamily\0");
    bytes.extend_from_slice(&1_u32.to_le_bytes());
    bytes.push(match family {
        ProcessingFamily::Vector => 1,
        ProcessingFamily::Image => 2,
    });
    bytes.extend_from_slice(&program.global_passes().to_le_bytes());
    append_length(&mut bytes, stages.len())?;
    for stage in stages {
        append_bytes(&mut bytes, stage.name.as_bytes())?;
        bytes.push(u8::from(stage.enabled));
        let recipe = serde_json::to_vec(&stage.recipe)
            .map_err(|error| MaterialOperationError::Fingerprint(error.to_string()))?;
        append_bytes(&mut bytes, &recipe)?;
    }
    Ok(Sha256::digest(bytes).into())
}

pub fn link_for_applied_program(
    library_id: LibraryId,
    recipe_id: RecipeId,
    applied_program: &ProcessingProgram,
    family: ProcessingFamily,
) -> Result<MaterialFamilyLink, MaterialOperationError> {
    Ok(MaterialFamilyLink {
        library_id,
        recipe_id,
        applied_fingerprint: family_fingerprint(applied_program, family)?,
    })
}

/// Compare a retained document snapshot with its applied link and current catalog.
/// Missing catalog data is a visible state, not an error and never changes output.
pub fn link_status(
    current_program: &ProcessingProgram,
    libraries: &MaterialLibraries,
    link: &MaterialFamilyLink,
    family: ProcessingFamily,
) -> Result<MaterialLinkStatus, MaterialOperationError> {
    let Some(library) = libraries.library(&link.library_id) else {
        return Ok(MaterialLinkStatus::Missing(MissingMaterialLink::Library));
    };
    let Some(recipe) = library.recipe(&link.recipe_id) else {
        return Ok(MaterialLinkStatus::Missing(MissingMaterialLink::Recipe));
    };
    let available = match family_fingerprint(&recipe.program, family) {
        Ok(fingerprint) => fingerprint,
        Err(MaterialOperationError::MissingTargetFamily) => {
            return Ok(MaterialLinkStatus::Missing(MissingMaterialLink::Family));
        }
        Err(error) => return Err(error),
    };
    let current = match family_fingerprint(current_program, family) {
        Ok(fingerprint) => fingerprint,
        Err(MaterialOperationError::MissingTargetFamily) => {
            return Ok(MaterialLinkStatus::Modified);
        }
        Err(error) => return Err(error),
    };
    if current != link.applied_fingerprint {
        Ok(MaterialLinkStatus::Modified)
    } else if available != current {
        Ok(MaterialLinkStatus::UpdateAvailable)
    } else {
        Ok(MaterialLinkStatus::Current)
    }
}

pub fn propose_apply_family(
    document: &Document,
    layer_id: LayerId,
    recipe: &MaterialRecipe,
    family: ProcessingFamily,
) -> Result<MaterialDocumentProposal, MaterialOperationError> {
    propose_replacement(document, layer_id, &recipe.program, family, None)
}

pub fn propose_link_family(
    document: &Document,
    layer_id: LayerId,
    library_id: LibraryId,
    recipe: &MaterialRecipe,
    family: ProcessingFamily,
) -> Result<MaterialDocumentProposal, MaterialOperationError> {
    let replacement = replace_program_family(
        &document
            .layer(layer_id)
            .ok_or(MaterialOperationError::LayerNotFound)?
            .program,
        &recipe.program,
        family,
        document.next_stage_id,
    )?;
    let link =
        link_for_applied_program(library_id, recipe.id.clone(), &replacement.program, family)?;
    proposal_from_replacement(document, layer_id, family, replacement, Some(link))
}

pub fn propose_refresh_family(
    document: &Document,
    layer_id: LayerId,
    libraries: &MaterialLibraries,
    family: ProcessingFamily,
) -> Result<MaterialDocumentProposal, MaterialOperationError> {
    let layer = document
        .layer(layer_id)
        .ok_or(MaterialOperationError::LayerNotFound)?;
    let link = layer
        .material_links
        .get(family)
        .ok_or(MaterialOperationError::LinkNotFound)?;
    let library = libraries
        .library(&link.library_id)
        .ok_or(MaterialOperationError::CatalogLibraryNotFound)?;
    let recipe = library
        .recipe(&link.recipe_id)
        .ok_or(MaterialOperationError::CatalogRecipeNotFound)?;
    if document_link_status(document, layer_id, libraries, family)?
        == Some(MaterialLinkStatus::Current)
    {
        return Ok(MaterialDocumentProposal {
            layer_id,
            family,
            program: layer.program.clone(),
            material_links: layer.material_links.clone(),
            next_stage_id: document.next_stage_id,
            expected_program: layer.program.clone(),
            expected_links: layer.material_links.clone(),
            expected_family_fingerprint: family_fingerprint(&layer.program, family)?,
            expected_next_stage_id: document.next_stage_id,
        });
    }
    propose_link_family(document, layer_id, link.library_id.clone(), recipe, family)
}

pub fn propose_unlink_family(
    document: &Document,
    layer_id: LayerId,
    family: ProcessingFamily,
) -> Result<MaterialDocumentProposal, MaterialOperationError> {
    let layer = document
        .layer(layer_id)
        .ok_or(MaterialOperationError::LayerNotFound)?;
    if layer.material_links.get(family).is_none() {
        return Err(MaterialOperationError::LinkNotFound);
    }
    let mut material_links = layer.material_links.clone();
    material_links.set(family, None);
    Ok(MaterialDocumentProposal {
        layer_id,
        family,
        program: layer.program.clone(),
        material_links,
        next_stage_id: document.next_stage_id,
        expected_program: layer.program.clone(),
        expected_links: layer.material_links.clone(),
        expected_family_fingerprint: family_fingerprint(&layer.program, family)?,
        expected_next_stage_id: document.next_stage_id,
    })
}

/// Atomically adopt a previously reviewed proposal. Both the selected family and
/// the full program/link snapshot are checked so an unrelated family edit cannot
/// be overwritten by a late result.
pub fn adopt_material_proposal(
    document: &mut Document,
    proposal: MaterialDocumentProposal,
) -> Result<ApplyReceipt, MaterialOperationError> {
    let layer = document
        .layer(proposal.layer_id)
        .ok_or(MaterialOperationError::LayerNotFound)?;
    let current_fingerprint = family_fingerprint(&layer.program, proposal.family)?;
    if document.next_stage_id != proposal.expected_next_stage_id
        || current_fingerprint != proposal.expected_family_fingerprint
        || layer.program != proposal.expected_program
        || layer.material_links != proposal.expected_links
    {
        return Err(MaterialOperationError::StaleDocument);
    }
    proposal
        .program
        .validate()
        .map_err(MaterialOperationError::InvalidProgram)?;
    proposal
        .material_links
        .validate_for_program(&proposal.program)
        .map_err(MaterialOperationError::InvalidProgram)?;

    let mut next = document.clone();
    let target = next
        .layers
        .iter_mut()
        .find(|layer| layer.id == proposal.layer_id)
        .ok_or(MaterialOperationError::LayerNotFound)?;
    target.program = proposal.program;
    target.material_links = proposal.material_links;
    next.next_stage_id = proposal.next_stage_id;
    next.validate()
        .map_err(MaterialOperationError::InvalidProgram)?;
    let linked = target_linked(&next, proposal.layer_id, proposal.family);
    *document = next;
    Ok(ApplyReceipt {
        layer_id: proposal.layer_id,
        family: proposal.family,
        linked,
    })
}

pub fn document_link_status(
    document: &Document,
    layer_id: LayerId,
    libraries: &MaterialLibraries,
    family: ProcessingFamily,
) -> Result<Option<MaterialLinkStatus>, MaterialOperationError> {
    let layer = document
        .layer(layer_id)
        .ok_or(MaterialOperationError::LayerNotFound)?;
    layer
        .material_links
        .get(family)
        .map(|link| link_status(&layer.program, libraries, link, family))
        .transpose()
}

pub fn capture_family_program(
    document: &Document,
    layer_id: LayerId,
    family: ProcessingFamily,
) -> Result<ProcessingProgram, MaterialOperationError> {
    let layer = document
        .layer(layer_id)
        .ok_or(MaterialOperationError::LayerNotFound)?;
    let stages = layer
        .program
        .stages()
        .iter()
        .filter(|stage| family.contains(stage.recipe.mode))
        .cloned()
        .collect::<Vec<_>>();
    if stages.is_empty() {
        return Err(MaterialOperationError::MissingTargetFamily);
    }
    ProcessingProgram::new(stages, layer.program.global_passes())
        .map_err(MaterialOperationError::InvalidProgram)
}

fn propose_replacement(
    document: &Document,
    layer_id: LayerId,
    incoming: &ProcessingProgram,
    family: ProcessingFamily,
    link: Option<MaterialFamilyLink>,
) -> Result<MaterialDocumentProposal, MaterialOperationError> {
    let layer = document
        .layer(layer_id)
        .ok_or(MaterialOperationError::LayerNotFound)?;
    let replacement =
        replace_program_family(&layer.program, incoming, family, document.next_stage_id)?;
    proposal_from_replacement(document, layer_id, family, replacement, link)
}

fn proposal_from_replacement(
    document: &Document,
    layer_id: LayerId,
    family: ProcessingFamily,
    replacement: FamilyReplacement,
    link: Option<MaterialFamilyLink>,
) -> Result<MaterialDocumentProposal, MaterialOperationError> {
    let layer = document
        .layer(layer_id)
        .ok_or(MaterialOperationError::LayerNotFound)?;
    let mut material_links = layer.material_links.clone();
    material_links.set(family, link);
    material_links
        .validate_for_program(&replacement.program)
        .map_err(MaterialOperationError::InvalidProgram)?;
    Ok(MaterialDocumentProposal {
        layer_id,
        family,
        program: replacement.program,
        material_links,
        next_stage_id: replacement.next_stage_id,
        expected_program: layer.program.clone(),
        expected_links: layer.material_links.clone(),
        expected_family_fingerprint: family_fingerprint(&layer.program, family)?,
        expected_next_stage_id: document.next_stage_id,
    })
}

fn target_linked(document: &Document, layer_id: LayerId, family: ProcessingFamily) -> bool {
    document
        .layer(layer_id)
        .and_then(|layer| layer.material_links.get(family))
        .is_some()
}

fn allocate_stage_id(
    next: &mut StageId,
    occupied: &HashSet<StageId>,
) -> Result<StageId, MaterialOperationError> {
    loop {
        if *next == 0 || *next == StageId::MAX {
            return Err(MaterialOperationError::StageIdentityExhausted);
        }
        let candidate = *next;
        *next = next
            .checked_add(1)
            .ok_or(MaterialOperationError::StageIdentityExhausted)?;
        if !occupied.contains(&candidate) {
            return Ok(candidate);
        }
    }
}

fn append_length(bytes: &mut Vec<u8>, length: usize) -> Result<(), MaterialOperationError> {
    let length = u32::try_from(length).map_err(|_| {
        MaterialOperationError::Fingerprint("Fingerprint field is too large".into())
    })?;
    bytes.extend_from_slice(&length.to_le_bytes());
    Ok(())
}

fn append_bytes(bytes: &mut Vec<u8>, value: &[u8]) -> Result<(), MaterialOperationError> {
    append_length(bytes, value.len())?;
    bytes.extend_from_slice(value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{LayerMode, ProcessingStage, StageRecipe};
    use crate::materials::{MaterialLibrary, MaterialRecipe};

    fn stage(id: StageId, name: &str, mode: LayerMode, speed: f64) -> ProcessingStage {
        let mut recipe = StageRecipe::line(speed, 20.0);
        recipe.mode = mode;
        ProcessingStage {
            id,
            name: name.into(),
            enabled: true,
            recipe,
        }
    }

    fn program(stages: Vec<ProcessingStage>, global_passes: u32) -> ProcessingProgram {
        ProcessingProgram::new(stages, global_passes).unwrap()
    }

    fn recipe(id: &str, program: ProcessingProgram) -> MaterialRecipe {
        MaterialRecipe {
            id: RecipeId::new(id).unwrap(),
            name: id.into(),
            material: "Synthetic".into(),
            thickness_mm: None,
            description: String::new(),
            program,
        }
    }

    #[test]
    fn image_material_apply_link_refresh_preserve_exact_tone_and_source() {
        let mut doc = mixed_document();
        let id = doc.active_layer_id();
        let source = doc.objects.clone();
        let make = |brightness| {
            let mut image = stage(90, "Image recipe", LayerMode::Image, 1234.56789);
            image.recipe.image_tone = Some(crate::image_tools::ToneSettings {
                brightness,
                dither: crate::image_tools::Dither::Stucki,
                ..crate::image_tools::ToneSettings::default()
            });
            recipe("photo", program(vec![image], 1))
        };
        let first = make(0.123456789);
        let library_id = LibraryId::new("image-library").unwrap();
        let libraries = MaterialLibraries::default()
            .with_library(
                MaterialLibrary::new(library_id.clone(), "Image")
                    .unwrap()
                    .with_recipe(first.clone())
                    .unwrap(),
            )
            .unwrap();
        let proposal = propose_link_family(
            &doc,
            id,
            library_id.clone(),
            &first,
            ProcessingFamily::Image,
        )
        .unwrap();
        adopt_material_proposal(&mut doc, proposal).unwrap();
        assert_eq!(doc.objects, source);
        assert_eq!(
            document_link_status(&doc, id, &libraries, ProcessingFamily::Image).unwrap(),
            Some(MaterialLinkStatus::Current)
        );
        let unchanged = doc.clone();
        let refresh =
            propose_refresh_family(&doc, id, &libraries, ProcessingFamily::Image).unwrap();
        adopt_material_proposal(&mut doc, refresh).unwrap();
        assert_eq!(
            doc, unchanged,
            "current refresh must preserve identities and snapshot"
        );
        let updated = make(-0.234567891);
        let libraries = libraries
            .with_library(
                libraries
                    .library(&library_id)
                    .unwrap()
                    .with_recipe(updated.clone())
                    .unwrap(),
            )
            .unwrap();
        assert_eq!(
            document_link_status(&doc, id, &libraries, ProcessingFamily::Image).unwrap(),
            Some(MaterialLinkStatus::UpdateAvailable)
        );
        let proposal =
            propose_refresh_family(&doc, id, &libraries, ProcessingFamily::Image).unwrap();
        adopt_material_proposal(&mut doc, proposal).unwrap();
        assert_eq!(
            capture_family_program(&doc, id, ProcessingFamily::Image)
                .unwrap()
                .primary()
                .image_tone,
            updated.program.primary().image_tone
        );
        assert_eq!(doc.objects, source);
        let proposal = propose_apply_family(&doc, id, &first, ProcessingFamily::Image).unwrap();
        adopt_material_proposal(&mut doc, proposal).unwrap();
        assert!(doc.layer(id).unwrap().material_links.image.is_none());
        assert_eq!(doc.objects, source);
    }

    #[test]
    fn vector_replacement_preserves_image_exactly_and_allocates_fresh_ids() {
        let image = stage(2, "Image retained", LayerMode::Image, 2_000.0);
        let target = program(
            vec![
                stage(1, "Old vector A", LayerMode::Line, 1_000.0),
                image.clone(),
                stage(3, "Old vector B", LayerMode::Fill, 1_100.0),
            ],
            2,
        );
        let incoming = program(
            vec![
                stage(40, "New line", LayerMode::Line, 3_000.0),
                stage(41, "New fill", LayerMode::Fill, 3_100.0),
            ],
            2,
        );
        let replaced =
            replace_program_family(&target, &incoming, ProcessingFamily::Vector, 4).unwrap();
        assert_eq!(replaced.program.stages().len(), 3);
        assert_eq!(replaced.program.stages()[0].name, "New line");
        assert_eq!(replaced.program.stages()[0].id, 4);
        assert_eq!(replaced.program.stages()[1].name, "New fill");
        assert_eq!(replaced.program.stages()[1].id, 5);
        assert_eq!(replaced.program.stages()[2], image);
        assert_eq!(replaced.next_stage_id, 6);
        assert_eq!(replaced.program.global_passes(), 2);
    }

    #[test]
    fn stale_or_exhausted_stage_identity_seed_is_rejected() {
        let target = program(
            vec![
                stage(8, "Line", LayerMode::Line, 1_000.0),
                stage(9, "Image", LayerMode::Image, 2_000.0),
            ],
            1,
        );
        let incoming = program(vec![stage(50, "New line", LayerMode::Line, 3_000.0)], 1);
        assert_eq!(
            replace_program_family(&target, &incoming, ProcessingFamily::Vector, 9),
            Err(MaterialOperationError::StaleStageIdentitySeed)
        );
        assert_eq!(
            replace_program_family(&target, &incoming, ProcessingFamily::Vector, StageId::MAX),
            Err(MaterialOperationError::StageIdentityExhausted)
        );
    }

    #[test]
    fn shared_global_passes_mismatch_rejects_but_single_family_adopts() {
        let mixed = program(
            vec![
                stage(1, "Line", LayerMode::Line, 1_000.0),
                stage(2, "Image", LayerMode::Image, 2_000.0),
            ],
            1,
        );
        let incoming = program(vec![stage(8, "New line", LayerMode::Line, 3_000.0)], 3);
        assert_eq!(
            replace_program_family(&mixed, &incoming, ProcessingFamily::Vector, 10),
            Err(MaterialOperationError::GlobalPassMismatch)
        );
        let vector_only = program(vec![stage(1, "Line", LayerMode::Line, 1_000.0)], 1);
        let replaced =
            replace_program_family(&vector_only, &incoming, ProcessingFamily::Vector, 10).unwrap();
        assert_eq!(replaced.program.global_passes(), 3);
    }

    #[test]
    fn absent_target_or_recipe_family_fails_without_partial_proposal() {
        let vector = program(vec![stage(1, "Line", LayerMode::Line, 1_000.0)], 1);
        let image = program(vec![stage(2, "Image", LayerMode::Image, 2_000.0)], 1);
        assert_eq!(
            replace_program_family(&image, &vector, ProcessingFamily::Vector, 10),
            Err(MaterialOperationError::MissingTargetFamily)
        );
        assert_eq!(
            replace_program_family(&vector, &image, ProcessingFamily::Vector, 10),
            Err(MaterialOperationError::MissingIncomingFamily)
        );
    }

    #[test]
    fn fingerprint_ignores_stage_ids_but_not_order_names_or_settings() {
        let first = program(
            vec![
                stage(1, "A", LayerMode::Line, 1_000.0),
                stage(2, "B", LayerMode::Fill, 2_000.0),
            ],
            2,
        );
        let same = program(
            vec![
                stage(101, "A", LayerMode::Line, 1_000.0),
                stage(102, "B", LayerMode::Fill, 2_000.0),
            ],
            2,
        );
        assert_eq!(
            family_fingerprint(&first, ProcessingFamily::Vector).unwrap(),
            family_fingerprint(&same, ProcessingFamily::Vector).unwrap()
        );
        let reordered = program(
            vec![
                stage(102, "B", LayerMode::Fill, 2_000.0),
                stage(101, "A", LayerMode::Line, 1_000.0),
            ],
            2,
        );
        assert_ne!(
            family_fingerprint(&first, ProcessingFamily::Vector).unwrap(),
            family_fingerprint(&reordered, ProcessingFamily::Vector).unwrap()
        );
    }

    #[test]
    fn status_distinguishes_current_update_modified_and_missing() {
        let library_id = LibraryId::new("library").unwrap();
        let recipe_id = RecipeId::new("recipe").unwrap();
        let current = program(vec![stage(1, "Line", LayerMode::Line, 1_000.0)], 1);
        let stored_recipe = recipe(recipe_id.as_str(), current.clone());
        let library = MaterialLibrary::new(library_id.clone(), "Library")
            .unwrap()
            .with_recipe(stored_recipe)
            .unwrap();
        let libraries = MaterialLibraries::default().with_library(library).unwrap();
        let link = link_for_applied_program(
            library_id.clone(),
            recipe_id.clone(),
            &current,
            ProcessingFamily::Vector,
        )
        .unwrap();
        assert_eq!(
            link_status(&current, &libraries, &link, ProcessingFamily::Vector).unwrap(),
            MaterialLinkStatus::Current
        );

        let changed_recipe = recipe(
            recipe_id.as_str(),
            program(vec![stage(80, "Line", LayerMode::Line, 1_400.0)], 1),
        );
        let changed_library = libraries
            .active()
            .unwrap()
            .with_recipe(changed_recipe)
            .unwrap();
        let changed_libraries = libraries.with_library(changed_library).unwrap();
        assert_eq!(
            link_status(
                &current,
                &changed_libraries,
                &link,
                ProcessingFamily::Vector
            )
            .unwrap(),
            MaterialLinkStatus::UpdateAvailable
        );

        let locally_modified = program(vec![stage(1, "Line", LayerMode::Line, 900.0)], 1);
        assert_eq!(
            link_status(
                &locally_modified,
                &changed_libraries,
                &link,
                ProcessingFamily::Vector
            )
            .unwrap(),
            MaterialLinkStatus::Modified
        );

        assert_eq!(
            link_status(
                &current,
                &MaterialLibraries::default(),
                &link,
                ProcessingFamily::Vector
            )
            .unwrap(),
            MaterialLinkStatus::Missing(MissingMaterialLink::Library)
        );
        let missing_recipe = MaterialLibraries::default()
            .with_library(MaterialLibrary::new(library_id, "Library").unwrap())
            .unwrap();
        assert_eq!(
            link_status(&current, &missing_recipe, &link, ProcessingFamily::Vector).unwrap(),
            MaterialLinkStatus::Missing(MissingMaterialLink::Recipe)
        );

        let image_only_library =
            MaterialLibrary::new(LibraryId::new("image-library").unwrap(), "Image library")
                .unwrap()
                .with_recipe(recipe(
                    "image-recipe",
                    program(vec![stage(90, "Image", LayerMode::Image, 2_000.0)], 1),
                ))
                .unwrap();
        let image_only_libraries = MaterialLibraries::default()
            .with_library(image_only_library)
            .unwrap();
        let incompatible_link = MaterialFamilyLink {
            library_id: LibraryId::new("image-library").unwrap(),
            recipe_id: RecipeId::new("image-recipe").unwrap(),
            applied_fingerprint: link.applied_fingerprint,
        };
        assert_eq!(
            link_status(
                &current,
                &image_only_libraries,
                &incompatible_link,
                ProcessingFamily::Vector
            )
            .unwrap(),
            MaterialLinkStatus::Missing(MissingMaterialLink::Family)
        );
    }

    fn mixed_document() -> Document {
        let mut document = Document::default();
        let layer_id = document.active_layer_id();
        let mut image = StageRecipe::line(2_000.0, 15.0);
        image.mode = LayerMode::Image;
        document
            .add_processing_stage(layer_id, 1, "Image", image)
            .unwrap();
        document
    }

    #[test]
    fn apply_and_link_are_family_scoped_and_adopt_atomically() {
        let mut document = mixed_document();
        let layer_id = document.active_layer_id();
        let image_stage = document.layer(layer_id).unwrap().program.stages()[1].clone();
        let image_link = MaterialFamilyLink {
            library_id: LibraryId::new("images").unwrap(),
            recipe_id: RecipeId::new("photo").unwrap(),
            applied_fingerprint: family_fingerprint(
                &document.layer(layer_id).unwrap().program,
                ProcessingFamily::Image,
            )
            .unwrap(),
        };
        document
            .layers
            .iter_mut()
            .find(|layer| layer.id == layer_id)
            .unwrap()
            .material_links
            .image = Some(image_link.clone());
        let incoming = recipe(
            "cut",
            program(vec![stage(90, "New vector", LayerMode::Line, 3_000.0)], 1),
        );
        let proposal = propose_link_family(
            &document,
            layer_id,
            LibraryId::new("workshop").unwrap(),
            &incoming,
            ProcessingFamily::Vector,
        )
        .unwrap();
        let receipt = adopt_material_proposal(&mut document, proposal).unwrap();
        assert!(receipt.linked);
        let layer = document.layer(layer_id).unwrap();
        assert_eq!(layer.program.stages()[1], image_stage);
        assert_eq!(layer.material_links.image, Some(image_link));
        assert_eq!(
            layer.material_links.vector.as_ref().unwrap().recipe_id,
            incoming.id
        );

        let independent =
            propose_apply_family(&document, layer_id, &incoming, ProcessingFamily::Vector).unwrap();
        adopt_material_proposal(&mut document, independent).unwrap();
        let layer = document.layer(layer_id).unwrap();
        assert!(layer.material_links.vector.is_none());
        assert!(layer.material_links.image.is_some());
    }

    #[test]
    fn stale_proposal_and_missing_refresh_are_non_mutating() {
        let mut document = mixed_document();
        let layer_id = document.active_layer_id();
        let incoming = recipe(
            "cut",
            program(vec![stage(90, "New vector", LayerMode::Line, 3_000.0)], 1),
        );
        let proposal = propose_link_family(
            &document,
            layer_id,
            LibraryId::new("workshop").unwrap(),
            &incoming,
            ProcessingFamily::Vector,
        )
        .unwrap();
        document
            .layers
            .iter_mut()
            .find(|layer| layer.id == layer_id)
            .unwrap()
            .update_primary_stage(|recipe| recipe.speed_mm_min = 999.0)
            .unwrap();
        let before_adopt = document.clone();
        assert_eq!(
            adopt_material_proposal(&mut document, proposal),
            Err(MaterialOperationError::StaleDocument)
        );
        assert_eq!(document, before_adopt);
        let before_refresh = document.clone();
        assert_eq!(
            propose_refresh_family(
                &document,
                layer_id,
                &MaterialLibraries::default(),
                ProcessingFamily::Vector
            ),
            Err(MaterialOperationError::LinkNotFound)
        );
        assert_eq!(document, before_refresh);
    }

    #[test]
    fn refresh_and_unlink_keep_the_effective_snapshot_explicit() {
        let mut document = mixed_document();
        let layer_id = document.active_layer_id();
        let library_id = LibraryId::new("workshop").unwrap();
        let recipe_id = RecipeId::new("cut").unwrap();
        let initial = recipe(
            recipe_id.as_str(),
            program(vec![stage(90, "Vector", LayerMode::Line, 3_000.0)], 1),
        );
        let initial_link = propose_link_family(
            &document,
            layer_id,
            library_id.clone(),
            &initial,
            ProcessingFamily::Vector,
        )
        .unwrap();
        adopt_material_proposal(&mut document, initial_link).unwrap();
        let updated = recipe(
            recipe_id.as_str(),
            program(vec![stage(91, "Vector", LayerMode::Line, 4_000.0)], 1),
        );
        let library = MaterialLibrary::new(library_id, "Workshop")
            .unwrap()
            .with_recipe(updated)
            .unwrap();
        let libraries = MaterialLibraries::default().with_library(library).unwrap();
        let refresh =
            propose_refresh_family(&document, layer_id, &libraries, ProcessingFamily::Vector)
                .unwrap();
        adopt_material_proposal(&mut document, refresh).unwrap();
        assert_eq!(document.layer(layer_id).unwrap().speed_mm_min, 4_000.0);
        let program_before_unlink = document.layer(layer_id).unwrap().program.clone();
        let unlink = propose_unlink_family(&document, layer_id, ProcessingFamily::Vector).unwrap();
        adopt_material_proposal(&mut document, unlink).unwrap();
        let layer = document.layer(layer_id).unwrap();
        assert_eq!(layer.program, program_before_unlink);
        assert!(layer.material_links.vector.is_none());
    }
}
