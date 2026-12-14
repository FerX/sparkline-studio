//! Lazy effect-stack metadata; immutable source binaries never enter this projection.
use crate::{
    assistant::chat::SceneRead,
    document::{ContentSource, Document},
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

pub fn capture(
    document: &Document,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    request.validate()?;
    let parts = request.query.split(':').collect::<Vec<_>>();
    let id = parts[0]
        .parse::<u64>()
        .map_err(|_| "Effect read requires a decimal artwork ID query")?;
    let snapshot = crate::commands::effects::snapshot(document, id, cancel)?;
    let definition = &snapshot.definition;
    if parts.len() > 1 {
        if parts.len() != 3 || parts[1] != "stage" {
            return Err("Effect stage query must be ID:stage:INDEX".into());
        }
        let index = parts[2]
            .parse::<usize>()
            .map_err(|_| "Invalid effect stage index")?;
        let stage = definition
            .stages
            .get(index)
            .ok_or("Effect stage no longer exists")?;
        let encoded = serde_json::to_string(stage).map_err(|_| "Could not encode effect stage")?;
        let total = encoded.chars().count().div_ceil(1024);
        let mut chars = encoded
            .chars()
            .skip(request.offset.min(total).saturating_mul(1024));
        let mut items = Vec::new();
        let mut bytes = 2048;
        for index in request.offset..request.offset.saturating_add(request.limit).min(total) {
            if cancel.load(Ordering::Acquire) {
                return Err("Effect read cancelled".into());
            }
            let item =
                json!({"segment_index":index,"text":chars.by_ref().take(1024).collect::<String>()});
            let size = serde_json::to_vec(&item)
                .map_err(|_| "Could not encode effect segment")?
                .len();
            if bytes + size > 46 * 1024 {
                break;
            }
            bytes += size;
            items.push(item);
        }
        let mut result = super::read::page_window(items, total, request.offset, request.limit);
        result["object_id"] = json!(id);
        result["effect_version"] = json!(snapshot.version);
        result["encoding"] =
            json!("Concatenate ordered1024-scalar text segments, then parse JSON once");
        return Ok(result);
    }
    let mut items = Vec::new();
    let mut bytes = 2048;
    for (index, stage) in definition
        .stages
        .iter()
        .enumerate()
        .skip(request.offset)
        .take(request.limit)
    {
        if cancel.load(Ordering::Acquire) {
            return Err("Effect read cancelled".into());
        }
        let value = serde_json::to_value(stage).map_err(|_| "Could not encode effect stage")?;
        let size = serde_json::to_vec(&value)
            .map_err(|_| "Could not encode effect stage")?
            .len();
        let item = if size > 24 * 1024 {
            json!({"stage_index":index,"stage_inline":false,"json_query":format!("{id}:stage:{index}")})
        } else {
            json!({"stage_index":index,"stage_inline":true,"stage":value})
        };
        let size = serde_json::to_vec(&item)
            .map_err(|_| "Could not encode effect stage")?
            .len();
        if bytes + size > 46 * 1024 {
            break;
        }
        bytes += size;
        items.push(item);
    }
    let total = definition.stages.len();
    let next = request.offset.saturating_add(items.len());
    let source_kind = match &definition.source_content {
        Some(source) => match source.as_ref() {
            ContentSource::Text(_) => "text",
            ContentSource::Code(_) => "code",
            ContentSource::Drawing(_) => "drawing",
            ContentSource::Symbol(_) => "symbol",
            ContentSource::TextOnPath(_) => "text_path",
            ContentSource::Effects(_) => "effects",
            ContentSource::Image(_) => "image",
        },
        None if definition.source_text.is_some() => "text",
        None => "contours",
    };
    Ok(
        json!({"object_id":id,"effect_version":snapshot.version,"requires_unlink":snapshot.requires_unlink,
        "coordinate_frame":"object-local f64 millimetres before artwork affine placement",
        "source_kind":source_kind,"source_frame_mm":snapshot.source_frame_mm,
        "enabled":definition.enabled,"tolerance_mm":definition.tolerance_mm,"precision_contract":"Native cumulative approximation bound does not exceed tolerance_mm; evaluation refuses if it cannot meet the requested bound",
        "total":total,"offset":request.offset,"items":items,"next_offset":if next<total {Some(next)}else{None}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::Geometry,
        effect_stack::{StoredBendFit, StoredEffect, StoredStage},
    };
    fn request(id: u64) -> SceneRead {
        SceneRead {
            family: crate::assistant::chat::ReadFamily::Effects,
            query: id.to_string(),
            target: None,
            offset: 0,
            limit: 100,
        }
    }
    #[test]
    fn effect_read_uses_local_original_and_discloses_no_parametric_payload() {
        let mut document = Document::default();
        let id = document.add("Source", Geometry::Rectangle, [10., 20.], [30., 40.]);
        document.objects[0].placement =
            crate::placement::AffinePlacement::new([0., 1., -1., 0., 100., 0.]).unwrap();
        document.objects[0].content_source = Some(ContentSource::Code(Box::new(
            crate::generators::StoredCode::qr("hidden-content"),
        )));
        let before = document.clone();
        let cancel = AtomicBool::new(false);
        let result = capture(&document, &request(id), &cancel).unwrap();
        assert_eq!(result["source_frame_mm"], json!([10., 20., 30., 40.]));
        assert_eq!(result["source_kind"], "code");
        assert_eq!(result["total"], 0);
        assert!(!result.to_string().contains("hidden-content"));
        assert_eq!(document, before);
        let old = result["effect_version"].clone();
        document.objects[0].name = "New source name".into();
        assert_ne!(
            capture(&document, &request(id), &cancel).unwrap()["effect_version"],
            old
        );
        assert!(capture(&document, &request(id), &AtomicBool::new(true)).is_err());
    }
    #[test]
    fn oversized_effect_stage_has_complete_bounded_json_segments() {
        let mut document = Document::default();
        let id = document.add("Source", Geometry::Rectangle, [10., 20.], [30., 40.]);
        let guide = (0..256)
            .map(|n| {
                std::array::from_fn(|i| {
                    [
                        n as f64 + i as f64 / 3. + 0.123456789012345,
                        0.345678901234567,
                    ]
                })
            })
            .collect();
        let stage = StoredStage {
            id: "guide".into(),
            enabled: true,
            frame: [10., 20., 30., 40.],
            fit_input: false,
            effect: StoredEffect::GuideBend {
                guide,
                baseline_mm: 20.,
                offset_mm: 0.,
                reverse: false,
                fit: StoredBendFit::StretchToGuide,
            },
        };
        let mut definition = crate::commands::effects::definition(&document.objects[0]).unwrap();
        definition.stages = vec![stage.clone()];
        definition.validate().unwrap();
        document.objects[0].content_source = Some(ContentSource::Effects(Box::new(definition)));
        let cancel = AtomicBool::new(false);
        let mut read = request(id);
        let result = capture(&document, &read, &cancel).unwrap();
        assert_eq!(result["items"][0]["stage_inline"], false);
        read.query = result["items"][0]["json_query"].as_str().unwrap().into();
        let mut text = String::new();
        loop {
            let page = capture(&document, &read, &cancel).unwrap();
            assert!(serde_json::to_vec(&page).unwrap().len() < 48 * 1024);
            for item in page["items"].as_array().unwrap() {
                text.push_str(item["text"].as_str().unwrap());
            }
            if page["next_offset"].is_null() {
                break;
            }
            let next = page["next_offset"].as_u64().unwrap() as usize;
            assert!(next > read.offset);
            read.offset = next;
        }
        assert_eq!(serde_json::from_str::<StoredStage>(&text).unwrap(), stage);
    }
}
