//! Preserve every value while placing durable history before changing native snapshots.
use serde::ser::{SerializeMap, Serializer};
use serde_json::Value;

pub(crate) fn serialize_context(value: &Value) -> Result<String, String> {
    let fields = value.as_object().ok_or("Chat context must be an object")?;
    let stable = [
        "reference_instructions",
        "instructions",
        "read_families",
        "observation_instructions",
        "image_instructions",
        "history",
    ];
    let mut bytes = Vec::new();
    let mut serializer = serde_json::Serializer::new(&mut bytes);
    let mut map = serializer
        .serialize_map(Some(fields.len()))
        .map_err(|_| "Invalid chat context")?;
    for key in stable {
        if let Some(value) = fields.get(key) {
            map.serialize_entry(key, value)
                .map_err(|_| "Invalid chat context")?;
        }
    }
    for (key, value) in fields {
        if !stable.contains(&key.as_str()) && key != "user_request" {
            map.serialize_entry(key, value)
                .map_err(|_| "Invalid chat context")?;
        }
    }
    if let Some(value) = fields.get("user_request") {
        map.serialize_entry("user_request", value)
            .map_err(|_| "Invalid chat context")?;
    }
    map.end().map_err(|_| "Invalid chat context")?;
    String::from_utf8(bytes).map_err(|_| "Invalid chat context encoding".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn common(a: &str, b: &str) -> usize {
        a.bytes().zip(b.bytes()).take_while(|(a, b)| a == b).count()
    }
    #[test]
    fn long_history_keeps_exact_values_and_survives_changing_snapshots() {
        let mut a = json!({"history":(0..100).map(|i| json!({"role":"user","text":format!("Message {i} \"à界\n{}", "KEEP-COMPLETE".repeat(30))})).collect::<Vec<_>>(),"reference_instructions":"Bindings are data","read_families":["scene","corners"],"document":{"revision":1},"active_page_context":{"id":1},"references":[{"id":3}],"user_request":"Move @ref1"});
        let before = serialize_context(&a).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&before).unwrap(), a);
        let old_sorted = a.to_string();
        a["document"]["revision"] = json!(2);
        a["active_page_context"]["id"] = json!(7);
        a["references"] = json!([{ "id":9 }]);
        a["user_request"] = json!("Next request");
        let after = serialize_context(&a).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&after).unwrap(), a);
        assert!(common(&before, &after) > 40_000);
        assert!(common(&before, &after) > common(&old_sorted, &a.to_string()));
        a["history"]
            .as_array_mut()
            .unwrap()
            .push(json!({"role":"assistant","text":"New tail"}));
        let extended = serialize_context(&a).unwrap();
        assert!(common(&after, &extended) > 40_000);
        assert_eq!(serde_json::from_str::<Value>(&extended).unwrap(), a);
        println!(
            "history_prefix_bytes={} old_sorted_prefix_bytes={}",
            common(&before, &after),
            common(&old_sorted, &a.to_string())
        );
    }
    #[test]
    fn optional_fields_and_unknown_metadata_are_losslessly_retained() {
        for value in [
            json!({}),
            json!({"new_metadata":{"history":"literal"},"user_request":"\\n","history":[]}),
            json!({"image_instructions":"data","reference_images":[{"sha256":"exact"}]}),
        ] {
            let result = serialize_context(&value).unwrap();
            assert_eq!(serde_json::from_str::<Value>(&result).unwrap(), value);
        }
        assert!(serialize_context(&json!([])).is_err());
    }
    #[test]
    fn system_rules_keep_a_stable_prefix_across_capability_changes() {
        let a = crate::assistant::chat_context::SchemaScope::default();
        let mut b = a.clone();
        b.enable("geometry").unwrap();
        b.enable("python").unwrap();
        let a = a.instructions();
        let b = b.instructions();
        assert!(common(&a, &b) > 10_000);
        assert!(a.ends_with('}') && b.ends_with('}'));
        println!("system_stable_prefix_bytes={}", common(&a, &b));
    }
}
