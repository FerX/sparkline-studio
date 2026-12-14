//! Lazy native box identities and lossless parameter reads; no generated geometry.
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
            Err("Box read cancelled".to_string())
        } else {
            Ok(())
        }
    };
    check()?;
    if request.query == "new" {
        let definition = crate::commands::boxes::default_definition();
        let encoded = serde_json::to_string(&definition)
            .map_err(|_| "Could not encode native box defaults")?;
        let total = encoded.chars().count().div_ceil(1024);
        let mut chars = encoded
            .chars()
            .skip(request.offset.min(total).saturating_mul(1024));
        let mut rows = Vec::new();
        let mut bytes = 2048;
        for index in request.offset..request.offset.saturating_add(request.limit).min(total) {
            check()?;
            let row =
                json!({"segment_index":index,"text":chars.by_ref().take(1024).collect::<String>()});
            let size = serde_json::to_vec(&row)
                .map_err(|_| "Could not encode box defaults segment")?
                .len();
            if bytes + size > 46 * 1024 {
                break;
            }
            bytes += size;
            rows.push(row);
        }
        let mut result = super::read::page_window(rows, total, request.offset, request.limit);
        result["encoding"] =
            json!("Concatenate ordered1024-scalar text segments, then parse JSON once");
        result["source"] =
            json!("Exact shared native Box Designer defaults; not a recorded family");
        result["dimensions"]=json!("width/depth/height are INTERNAL clear mm. External body width/depth add twice thickness; body height adds thickness; lids/handles may extend beyond body.");
        result["publication"] = json!({
            "creation":"Creates Box Pieces Pages in the active Job; current Page supplies size, not destination.",
            "existing_page_workflow":"Remember target Page ID; generate, read all new-family members, activate target and move complete native units with active_page nesting; then delete only newly created empty staging Pages. Preserve geometry, groups, family and existing objects. Use normal operations; Python currently lacks the required host runtime.",
            "member_query":"Exact family ID, paginated; selection only covers active Page."
        });
        result["lid_styles"] = json!([
            "none",
            "flat",
            "over_the_top",
            "on_top",
            "flat_brim",
            "flat_fang",
            "inset"
        ]);
        result["lid_handles"] = json!([
            "none",
            "long_rounded",
            "long_trapezoid",
            "long_double_rounded",
            "knob"
        ]);
        return Ok(result);
    }
    let (family_id, definition) = request
        .query
        .strip_suffix(":definition")
        .map_or((request.query.as_str(), false), |id| (id, true));
    let mut rows = Vec::new();
    let mut bytes = 2048;
    let mut push = |value: Value| -> Result<bool, String> {
        check()?;
        let size = serde_json::to_vec(&value)
            .map_err(|_| "Could not encode box read")?
            .len();
        if bytes + size > 46 * 1024 {
            return Ok(false);
        }
        bytes += size;
        rows.push(value);
        Ok(true)
    };
    let total;
    if request.query.is_empty() {
        total = document.box_families.len();
        for family in document
            .box_families
            .iter()
            .skip(request.offset)
            .take(request.limit)
        {
            if !push(
                json!({"family_id":family.id,"dimensions_mm":[family.definition.width,family.definition.depth,family.definition.height],"thickness_mm":family.definition.thickness,"member_count":family.members.len(),"reference_sheet_count":family.reference_sheet_ids.len(),"group_panels":family.group_panels,"definition_query":format!("{}:definition",family.id)}),
            )? {
                break;
            }
        }
    } else {
        let family = document
            .box_families
            .iter()
            .find(|f| f.id == family_id)
            .ok_or(
                "Box read requires an exact recorded family ID, optionally followed by :definition",
            )?;
        if definition {
            check()?;
            let encoded = serde_json::to_string(&family.definition)
                .map_err(|_| "Could not encode box definition")?;
            check()?;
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
        } else {
            total = family.members.len();
            for member in family
                .members
                .iter()
                .skip(request.offset)
                .take(request.limit)
            {
                if !push(
                    json!({"key":member.key,"object_id":member.object_id,"nominal_size_mm":member.nominal_size_mm,"artwork_present":document.objects.iter().any(|o|o.id==member.object_id)}),
                )? {
                    break;
                }
            }
        }
    }
    check()?;
    let mut result = super::read::page_window(rows, total, request.offset, request.limit);
    result["scope"] = json!("Recorded native box families only; read access does not imply generation/regeneration support");
    if !request.query.is_empty() {
        result["family_id"] = json!(family_id);
        result["family_version"] = json!(crate::commands::boxes::family_version(
            document, family_id, cancel
        )?);
    }
    if definition {
        result["encoding"] =
            json!("Concatenate ordered1024-scalar text segments, then parse JSON once");
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assistant::chat::ReadFamily,
        document::{BoxFamily, BoxFamilyMember},
    };
    fn request(query: &str, offset: usize) -> SceneRead {
        SceneRead {
            family: ReadFamily::Boxes,
            query: query.into(),
            offset,
            limit: 1,
            target: None,
        }
    }
    #[test]
    fn native_box_discovery_pages_members_and_reconstructs_definition_without_mutation() {
        let mut document = Document::default();
        let definition = serde_json::from_value(json!({"width":80.123456789,"depth":60.,"height":35.,"thickness":3.,"compartments":false,"columns":1,"rows":1,"divider_height":25.,"finger_width":6.,"finger_space":6.,"joint_clearance":0.,"lid_style":"flat","lid_handle":"none"})).unwrap();
        document.box_families.push(BoxFamily {
            version: 1,
            id: "box-family/3".into(),
            definition,
            members: (1..=2)
                .map(|id| BoxFamilyMember {
                    key: format!("panel-{id}"),
                    object_id: id,
                    geometry_sha256: "a".repeat(64),
                    nominal_size_mm: [80., 60.],
                    nominal_origin_mm: Some([0., 0.]),
                })
                .collect(),
            create_reference_sheet: false,
            group_panels: true,
            reference_sheet_ids: vec![],
        });
        let before = document.clone();
        let cancel = AtomicBool::new(false);
        let list = capture(&document, &request("", 0), &cancel).unwrap();
        assert_eq!(list["items"][0]["dimensions_mm"][0], json!(80.123456789));
        let members = capture(&document, &request("box-family/3", 0), &cancel).unwrap();
        assert_eq!(members["next_offset"], 1);
        assert_eq!(members["family_version"].as_str().unwrap().len(), 64);
        let version = members["family_version"].clone();
        assert_eq!(members["items"][0]["artwork_present"], false);
        assert_eq!(
            capture(&document, &request("box-family/3", 1), &cancel).unwrap()["items"][0]
                ["object_id"],
            2
        );
        let mut encoded = String::new();
        let mut offset = 0;
        loop {
            let page = capture(
                &document,
                &request("box-family/3:definition", offset),
                &cancel,
            )
            .unwrap();
            assert_eq!(page["family_version"], version);
            for item in page["items"].as_array().unwrap() {
                encoded.push_str(item["text"].as_str().unwrap());
            }
            match page["next_offset"].as_u64() {
                Some(next) => offset = next as usize,
                None => break,
            }
        }
        assert_eq!(
            serde_json::from_str::<Value>(&encoded).unwrap(),
            serde_json::to_value(&document.box_families[0].definition).unwrap()
        );
        assert!(capture(&document, &request("invented", 0), &cancel).is_err());
        assert!(capture(&document, &request("", 0), &AtomicBool::new(true)).is_err());
        assert_eq!(document, before);
    }
}
