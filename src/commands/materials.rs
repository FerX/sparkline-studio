//! Native material-family proposals against an immutable catalog snapshot.
use crate::{
    document::{Document, LayerId},
    material_contract::{LibraryId, ProcessingFamily, RecipeId},
    material_operations,
    materials::MaterialLibraries,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    Apply {
        library_id: LibraryId,
        recipe_id: RecipeId,
        link: bool,
    },
    Refresh,
    Unlink,
}
pub fn catalog_version(catalog: &MaterialLibraries) -> Result<String, String> {
    let encoded =
        serde_json::to_vec(catalog).map_err(|_| "Could not fingerprint native material catalog")?;
    Ok(format!("{:x}", Sha256::digest(encoded)))
}
pub fn require_catalog(catalog: Option<&MaterialLibraries>, expected: &str) -> Result<(), String> {
    let catalog = catalog.ok_or("Native material catalog snapshot is unavailable")?;
    if catalog_version(catalog)? != expected {
        return Err("Material catalog changed; read the current catalog and recipe again".into());
    }
    Ok(())
}
#[allow(clippy::too_many_arguments)]
pub fn prepare(
    source: &Document,
    layer_id: LayerId,
    layer_sha256: &str,
    catalog: &MaterialLibraries,
    catalog_sha256: &str,
    family: ProcessingFamily,
    edit: &Edit,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err("Material operation cancelled".to_string())
        } else {
            Ok(())
        }
    };
    check()?;
    require_catalog(Some(catalog), catalog_sha256)?;
    let layer = source
        .layer(layer_id)
        .ok_or("Material destination layer does not exist")?;
    if super::processing::layer_version(layer)? != layer_sha256 {
        return Err("Material destination changed; read its current program again".into());
    }
    let proposal = match edit {
        Edit::Apply {
            library_id,
            recipe_id,
            link,
        } => {
            library_id.validate()?;
            recipe_id.validate()?;
            let library = catalog
                .library(library_id)
                .filter(|library| library.loaded)
                .ok_or("Material library is missing or unloaded")?;
            let recipe = library
                .recipe(recipe_id)
                .ok_or("Material recipe does not exist")?;
            if *link {
                material_operations::propose_link_family(
                    source,
                    layer_id,
                    library_id.clone(),
                    recipe,
                    family,
                )
            } else {
                material_operations::propose_apply_family(source, layer_id, recipe, family)
            }
        }
        Edit::Refresh => {
            let link = layer
                .material_links
                .get(family)
                .ok_or("Material family is not linked")?;
            if !catalog
                .library(&link.library_id)
                .is_some_and(|library| library.loaded)
            {
                return Err("Linked material library is missing or unloaded".into());
            }
            material_operations::propose_refresh_family(source, layer_id, catalog, family)
        }
        Edit::Unlink => material_operations::propose_unlink_family(source, layer_id, family),
    }
    .map_err(|error| error.to_string())?;
    check()?;
    let mut document = source.clone();
    material_operations::adopt_material_proposal(&mut document, proposal)
        .map_err(|error| error.to_string())?;
    check()?;
    Ok(super::Proposal {
        document,
        selection: vec![],
    })
}
