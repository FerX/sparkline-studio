//! Avoid repeating wire schemas already supplied by the next system message.
use crate::assistant::chat_context::SchemaScope;
use serde_json::{json, Value};
use std::collections::HashSet;

pub(super) fn project(scene: &mut Value, scope: &SchemaScope) {
    let schema = scope.schema();
    let loaded: HashSet<_> = schema
        .pointer("/properties/operations/items/anyOf")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|variant| variant.pointer("/properties/kind/enum/0")?.as_str())
        .collect();
    project_envelope(scene, &loaded);
    scene["schemas_loaded_in_system"] = json!(scope.names());
}

fn project_envelope(scene: &mut Value, loaded: &HashSet<&str>) {
    if let Some(items) = scene.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            let kind = item
                .pointer("/schema/properties/kind/enum/0")
                .and_then(Value::as_str)
                .filter(|kind| loaded.contains(*kind))
                .map(str::to_owned);
            if let (Some(kind), Some(object)) = (kind, item.as_object_mut()) {
                object.remove("schema");
                object.insert("capability".into(), json!(kind));
            }
        }
    }
    if let Some(families) = scene.get_mut("families").and_then(Value::as_array_mut) {
        for family in families {
            project_envelope(family, loaded);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::{
        application::read,
        chat::{ReadFamily, SceneRead},
    };
    use crate::{document::Document, symbols::SymbolCatalog};
    use std::sync::atomic::AtomicBool;

    #[test]
    fn compound_projection_retains_raw_sdk_schemas_defaults_and_every_loaded_operation() {
        let request = SceneRead {
            family: ReadFamily::Capabilities,
            query: "boxes,nesting,workspace".into(),
            target: None,
            offset: 0,
            limit: 100,
        };
        let document = Document::default();
        let raw = read::capture(
            &document,
            &request,
            &SymbolCatalog::builtins(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let before = raw.clone();
        let mut scope = SchemaScope::default();
        for family in ["boxes", "nesting", "workspace"] {
            scope.enable(family).unwrap();
        }
        let mut actual = raw.clone();
        project(&mut actual, &scope);
        let mut removed = 0;
        for (prior, projected) in before["families"]
            .as_array()
            .unwrap()
            .iter()
            .zip(actual["families"].as_array().unwrap())
        {
            let mut expected = prior.clone();
            for item in expected["items"].as_array_mut().unwrap() {
                let kind = item["schema"]["properties"]["kind"]["enum"][0].clone();
                assert!(scope.schema()["properties"]["operations"]["items"]["anyOf"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|v| v["properties"]["kind"]["enum"][0] == kind));
                let item = item.as_object_mut().unwrap();
                item.remove("schema");
                item.insert("capability".into(), kind);
                removed += 1;
            }
            assert_eq!(*projected, expected);
        }
        assert!(removed >= 3);
        assert_eq!(actual["schemas_loaded_in_system"], json!(scope.names()));
        assert_eq!(raw, before); // Canonical SDK API is immutable.
        let old_bytes = serde_json::to_vec(&raw).unwrap().len();
        let new_bytes = serde_json::to_vec(&actual).unwrap().len();
        assert!(new_bytes < old_bytes);
        println!("Compound capability reply bytes: {old_bytes} -> {new_bytes}");
    }

    #[test]
    fn unloaded_and_arbitrary_schema_data_remain_lossless() {
        let mut scene = json!({"families":[{"items":[
            {"schema":{"properties":{"kind":{"enum":["generate_box"]}}}},
            {"schema":{"custom":"user data"}}
        ], "defaults":{"items":[{"schema":{"properties":{"kind":{"enum":["artwork"]}}}}]}}]});
        let before = scene.clone();
        project(&mut scene, &SchemaScope::default());
        assert_eq!(scene["families"], before["families"]);
        assert!(!scene["schemas_loaded_in_system"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "boxes"));
    }
}
