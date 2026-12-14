//! Lossless lazy inspection of document-owned processing settings; no plan execution.
use crate::{assistant::chat::SceneRead, document::Document};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

pub fn capture(
    document: &Document,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    request.validate()?;
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err("Processing read cancelled".to_string())
        } else {
            Ok(())
        }
    };
    check()?;
    let mut rows = Vec::new();
    let mut bytes = 2048;
    let mut push = |row: Value| -> Result<bool, String> {
        check()?;
        let size = serde_json::to_vec(&row)
            .map_err(|_| "Could not encode processing read")?
            .len();
        // Same transport envelope as existing native box reads, not a token cap.
        if bytes + size > 46 * 1024 {
            return Ok(false);
        }
        bytes += size;
        rows.push(row);
        Ok(true)
    };
    if request.query.is_empty() {
        for layer in document
            .layers
            .iter()
            .skip(request.offset)
            .take(request.limit)
        {
            if !push(json!({
                "layer_id":layer.id,"job_id":layer.job_id,
                "name":layer.name.chars().take(128).collect::<String>(),
                "name_truncated":layer.name.chars().count()>128,
                "enabled":layer.enabled,"visible":layer.view_enabled,
                "stage_count":layer.program.stages().len(),
                "layer_sha256":crate::commands::processing::layer_version(layer)?,
                "program_query":layer.id.to_string()
            }))? {
                break;
            }
        }
        return Ok(super::read::page_window(
            rows,
            document.layers.len(),
            request.offset,
            request.limit,
        ));
    }
    if !request.query.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("Processing query must be empty or an exact decimal layer ID".into());
    }
    let id = request
        .query
        .parse::<u64>()
        .map_err(|_| "Invalid processing layer ID")?;
    let layer = document
        .layers
        .iter()
        .find(|layer| layer.id == id)
        .ok_or("Processing layer does not exist")?;
    let digest = crate::commands::processing::layer_version(layer)?;
    check()?;
    let encoded = serde_json::to_string(&json!({
        "program":layer.program,"material_links":layer.material_links
    }))
    .map_err(|_| "Could not encode native processing program")?;
    let total = encoded.chars().count().div_ceil(1024);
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
    let mut result = super::read::page_window(rows, total, request.offset, request.limit);
    result["layer_id"] = json!(layer.id);
    result["job_id"] = json!(layer.job_id);
    result["layer_sha256"] = json!(digest);
    result["encoding"] = json!("Concatenate ordered1024-scalar text segments, then parse JSON once. Reject mixed layer_sha256 pages.");
    result["scope"] = json!("Exact native document program and persisted links. Catalog availability/freshness, machine compatibility, finalized plan and physical safety have not been checked. No processing was executed.");
    check()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::chat::ReadFamily;

    fn request(query: &str) -> SceneRead {
        SceneRead {
            family: ReadFamily::Processing,
            query: query.into(),
            target: None,
            offset: 0,
            limit: 1,
        }
    }

    #[test]
    fn complete_native_program_links_and_unicode_reconstruct_without_document_changes() {
        let mut document = Document::default();
        let id = document.layers[0].id;
        document.layers[0].name = "工序🪵".repeat(300);
        let recipe = document.layers[0].program.stages()[0].recipe.clone();
        for index in 1..5 {
            document
                .add_processing_stage(
                    id,
                    index,
                    &format!("{} {index}", "Incisione🪵".repeat(8)),
                    recipe.clone(),
                )
                .unwrap();
        }
        let layer = &mut document.layers[0];
        let mut stages = layer.program.stages().to_vec();
        stages[1].enabled = false;
        layer
            .replace_program(crate::document::ProcessingProgram::new(stages, 3).unwrap())
            .unwrap();
        let link = crate::material_contract::MaterialFamilyLink {
            library_id: crate::material_contract::LibraryId::new("test-library").unwrap(),
            recipe_id: crate::material_contract::RecipeId::new("test-recipe").unwrap(),
            applied_fingerprint: [17; 32],
        };
        layer.material_links.vector = Some(link);
        let id = layer.id;
        let expected = json!({"program":layer.program,"material_links":layer.material_links});
        document.validate().unwrap();
        let before = document.clone();
        let cancel = AtomicBool::new(false);
        let listing = capture(&document, &request(""), &cancel).unwrap();
        assert_eq!(listing["items"][0]["layer_id"], id);
        assert_eq!(listing["items"][0]["name_truncated"], true);
        assert_eq!(
            listing["items"][0]["layer_sha256"],
            crate::commands::processing::layer_version(&document.layers[0]).unwrap()
        );
        let mut read = request(&id.to_string());
        let mut encoded = String::new();
        let mut digest = None;
        let mut segments = 0;
        loop {
            let page = super::super::read::capture(
                &document,
                &read,
                &crate::symbols::SymbolCatalog::builtins(),
                &cancel,
            )
            .unwrap();
            if let Some(digest) = &digest {
                assert_eq!(&page["layer_sha256"], digest);
            } else {
                digest = Some(page["layer_sha256"].clone());
            }
            for row in page["items"].as_array().unwrap() {
                assert_eq!(row["segment_index"], segments);
                encoded.push_str(row["text"].as_str().unwrap());
                segments += 1;
            }
            match page["next_offset"].as_u64() {
                Some(offset) => read.offset = offset as usize,
                None => break,
            }
        }
        assert!(segments > 2);
        assert_eq!(serde_json::from_str::<Value>(&encoded).unwrap(), expected);
        assert_eq!(document, before);
        document.layers[0].enabled = !document.layers[0].enabled;
        assert_ne!(
            capture(&document, &request(&id.to_string()), &cancel).unwrap()["layer_sha256"],
            digest.unwrap()
        );
    }

    #[test]
    fn paginated_listing_versions_match_details_and_refresh_after_layer_mask_change() {
        let mut doc = Document::default();
        let extra = doc
            .add_layer(
                "Second",
                [4, 5, 6],
                crate::document::LayerMode::Line,
                500.,
                10.,
            )
            .unwrap();
        let cancel = AtomicBool::new(false);
        let first = capture(&doc, &request(""), &cancel).unwrap();
        assert_eq!(first["next_offset"], 1);
        let mut query = request("");
        query.offset = 1;
        let second = capture(&doc, &query, &cancel).unwrap();
        assert!(second["next_offset"].is_null());
        assert_eq!(second["items"][0]["layer_id"], extra);
        let old = second["items"][0]["layer_sha256"].clone();
        assert_eq!(
            old,
            capture(&doc, &request(&extra.to_string()), &cancel).unwrap()["layer_sha256"]
        );
        doc.set_layer_processing_enabled(extra, false).unwrap();
        assert_ne!(
            capture(&doc, &query, &cancel).unwrap()["items"][0]["layer_sha256"],
            old
        );
        doc.set_layer_visibility(extra, false).unwrap();
        let current = capture(&doc, &query, &cancel).unwrap();
        assert_eq!(
            current["items"][0]["layer_sha256"],
            capture(&doc, &request(&extra.to_string()), &cancel).unwrap()["layer_sha256"]
        );
        assert_eq!(current["items"][0]["visible"], false);
        assert_eq!(current["items"][0]["enabled"], false);
    }

    #[test]
    fn invalid_missing_cancelled_and_out_of_range_reads_do_not_mutate() {
        let schema = crate::assistant::chat_schema::reply_schema();
        assert!(
            schema["$defs"]["read_request"]["properties"]["family"]["enum"]
                .as_array()
                .unwrap()
                .contains(&json!("processing"))
        );
        let decoded: SceneRead = serde_json::from_value(
            json!({"family":"processing","query":"","target":null,"offset":0,"limit":1}),
        )
        .unwrap();
        assert_eq!(decoded.family, ReadFamily::Processing);
        let document = Document::default();
        let before = document.clone();
        let cancel = AtomicBool::new(false);
        for query in [
            "-1",
            "1:program",
            "name",
            " 0",
            "18446744073709551616",
            "999999999",
        ] {
            assert!(
                capture(&document, &request(query), &cancel).is_err(),
                "{query}"
            );
        }
        assert!(capture(&document, &request(""), &AtomicBool::new(true)).is_err());
        let mut read = request(&document.layers[0].id.to_string());
        read.offset = 1000;
        let page = capture(&document, &read, &cancel).unwrap();
        assert_eq!(page["items"], json!([]));
        assert!(page["next_offset"].is_null());
        assert_eq!(document, before);
    }
}
