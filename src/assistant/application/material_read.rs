//! Lazy native catalog discovery; recipe data is never executable code.
use crate::{
    assistant::chat::SceneRead, document::Document, material_contract::ProcessingFamily,
    materials::MaterialLibraries,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selector {
    library_id: String,
    recipe_id: Option<String>,
}

pub fn capture(
    document: &Document,
    catalog: &MaterialLibraries,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    request.validate()?;
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err("Material read cancelled".to_string())
        } else {
            Ok(())
        }
    };
    check()?;
    let version = crate::commands::materials::catalog_version(catalog)?;
    let mut rows = Vec::new();
    let mut bytes = 2048;
    let mut push = |row: Value| -> Result<bool, String> {
        check()?;
        let size = serde_json::to_vec(&row)
            .map_err(|_| "Could not encode material read")?
            .len();
        if bytes + size > 46 * 1024 {
            return Ok(false);
        }
        bytes += size;
        rows.push(row);
        Ok(true)
    };
    let total;
    let mut identity = None;
    if request.query.is_empty() {
        total = catalog.libraries().len();
        for library in catalog
            .libraries()
            .iter()
            .skip(request.offset)
            .take(request.limit)
        {
            if !push(
                json!({"library_id":library.id,"name":library.name,"loaded":library.loaded,"recipe_count":library.recipes().len(),"reference_machine":library.reference_machine,"recipes_query":json!({"library_id":library.id,"recipe_id":null}).to_string()}),
            )? {
                break;
            }
        }
    } else if let Some(id) = request.query.strip_prefix("layer:") {
        if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(
                "Material status query must be layer: followed by a decimal layer ID".into(),
            );
        }
        let id = id.parse::<u64>().map_err(|_| "Invalid material layer ID")?;
        let layer = document.layer(id).ok_or("Material layer does not exist")?;
        total = 2;
        for family in [ProcessingFamily::Vector, ProcessingFamily::Image]
            .into_iter()
            .skip(request.offset)
            .take(request.limit)
        {
            let status =
                crate::material_operations::document_link_status(document, id, catalog, family)
                    .map_err(|error| error.to_string())?;
            use crate::material_operations::{
                MaterialLinkStatus as Status, MissingMaterialLink as Missing,
            };
            let status = match status {
                None => json!({"kind":"unlinked"}),
                Some(Status::Current) => json!({"kind":"current"}),
                Some(Status::UpdateAvailable) => json!({"kind":"update_available"}),
                Some(Status::Modified) => json!({"kind":"modified"}),
                Some(Status::Missing(reason)) => {
                    json!({"kind":"missing","reason":match reason {Missing::Library=>"library",Missing::Recipe=>"recipe",Missing::Family=>"family"}})
                }
            };
            if !push(
                json!({"layer_id":id,"job_id":layer.job_id,"layer_sha256":crate::commands::processing::layer_version(layer)?,"family":family,"link":layer.material_links.get(family),"status":status,"processing_query":id.to_string()}),
            )? {
                break;
            }
        }
    } else if request.query.trim_start().starts_with('{') {
        let selector: Selector = serde_json::from_str(&request.query)
            .map_err(|error| format!("Invalid material selector: {error}"))?;
        let library = catalog
            .libraries()
            .iter()
            .find(|library| library.id.as_str() == selector.library_id)
            .ok_or("Material library does not exist")?;
        if let Some(id) = selector.recipe_id {
            let recipe = library
                .recipes()
                .iter()
                .find(|recipe| recipe.id.as_str() == id)
                .ok_or("Material recipe does not exist")?;
            let encoded = serde_json::to_string(recipe)
                .map_err(|_| "Could not encode native material recipe")?;
            total = encoded.chars().count().div_ceil(1024);
            let mut chars = encoded
                .chars()
                .skip(request.offset.min(total).saturating_mul(1024));
            for index in request.offset..request.offset.saturating_add(request.limit).min(total) {
                if !push(
                    json!({"segment_index":index,"text":chars.by_ref().take(1024).collect::<String>()}),
                )? {
                    break;
                }
            }
            identity = Some(
                json!({"library_id":library.id,"recipe_id":recipe.id,"library_loaded":library.loaded,"encoding":"Concatenate ordered1024-scalar text segments, then parse native MaterialRecipe JSON once; reject mixed catalog_sha256 pages"}),
            );
        } else {
            total = library.recipes().len();
            for recipe in library
                .recipes()
                .iter()
                .skip(request.offset)
                .take(request.limit)
            {
                if !push(recipe_row(library, recipe))? {
                    break;
                }
            }
        }
    } else {
        let query = request.query.to_lowercase();
        let mut count = 0;
        let mut transport_full = false;
        for library in catalog.libraries().iter().filter(|library| library.loaded) {
            for recipe in library.recipes() {
                check()?;
                if ![
                    recipe.name.as_str(),
                    recipe.material.as_str(),
                    recipe.description.as_str(),
                    library.name.as_str(),
                ]
                .iter()
                .any(|text| text.to_lowercase().contains(&query))
                {
                    continue;
                }
                if !transport_full
                    && count >= request.offset
                    && count - request.offset < request.limit
                {
                    // Keep counting after a transport-full page so total remains exact.
                    transport_full = !push(recipe_row(library, recipe))?;
                }
                count += 1;
            }
        }
        total = count;
    }
    check()?;
    let mut result = super::read::page_window(rows, total, request.offset, request.limit);
    result["catalog_sha256"] = json!(version);
    result["recipe"] = json!(identity);
    result["scope"]=json!("Native catalog snapshot and persisted-link status; no machine compatibility or material safety approval, no processing executed. Catalog writes are unavailable.");
    Ok(result)
}
fn recipe_row(
    library: &crate::materials::MaterialLibrary,
    recipe: &crate::materials::MaterialRecipe,
) -> Value {
    json!({"library_id":library.id,"recipe_id":recipe.id,"name":recipe.name,"material":recipe.material,"thickness_mm":recipe.thickness_mm,"library_loaded":library.loaded,"stage_count":recipe.program.stages().len(),"recipe_query":json!({"library_id":library.id,"recipe_id":recipe.id}).to_string()})
}
