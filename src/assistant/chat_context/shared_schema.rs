//! Exact reuse of common shapes in the host-owned reply schema.
use serde_json::{json, Value};

fn replace(value: &mut Value, shape: &Value, reference: &Value) -> usize {
    if value == shape {
        *value = reference.clone();
        return 1;
    }
    match value {
        Value::Object(fields) => fields
            .values_mut()
            .map(|v| replace(v, shape, reference))
            .sum(),
        Value::Array(items) => items.iter_mut().map(|v| replace(v, shape, reference)).sum(),
        _ => 0,
    }
}

pub(super) fn compact(schema: &mut Value) {
    let id = json!({"type":"integer","minimum":0});
    let shapes = [
        (
            "ids",
            json!({"type":"array","items":id,"minItems":1,"maxItems":1000}),
        ),
        (
            "pair",
            json!({"type":"array","items":{"type":"number"},"minItems":2,"maxItems":2}),
        ),
        (
            "entity",
            json!({"anyOf":[id,crate::assistant::chat_schema::object(vec![("created",json!({"type":"string","minLength":1,"maxLength":256}))])]}),
        ),
    ];
    for (name, shape) in shapes {
        let mut candidate = schema.clone();
        let reference = json!({"$ref":format!("#/$defs/{name}")});
        if replace(&mut candidate, &shape, &reference) < 2 {
            continue;
        }
        candidate["$defs"][name] = shape;
        if candidate.to_string().len() < schema.to_string().len() {
            *schema = candidate;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::chat_context::SchemaScope;

    fn expand(value: &Value, root: &Value) -> Value {
        if let Some(reference) = value.get("$ref").and_then(Value::as_str) {
            assert!(reference.starts_with("#/$defs/"));
            return expand(
                root.pointer(&reference[1..])
                    .expect("Local reference resolves"),
                root,
            );
        }
        match value {
            Value::Object(fields) => Value::Object(
                fields
                    .iter()
                    .filter(|(name, _)| *name != "$defs")
                    .map(|(name, v)| (name.clone(), expand(v, root)))
                    .collect(),
            ),
            Value::Array(items) => Value::Array(items.iter().map(|v| expand(v, root)).collect()),
            _ => value.clone(),
        }
    }

    #[test]
    fn shared_shapes_preserve_every_constraint_and_description_in_every_scope() {
        let mut scopes = vec![
            SchemaScope::default(),
            SchemaScope::all(),
            SchemaScope::probe(),
        ];
        for family in crate::assistant::application::capabilities::FAMILIES
            .iter()
            .filter(|f| f.available)
        {
            let mut scope = SchemaScope::default();
            scope.enable(family.name).unwrap();
            scopes.push(scope);
        }
        for scope in scopes {
            let original = scope.projected_schema();
            let actual = scope.schema();
            assert_eq!(
                expand(&actual, &actual),
                expand(&original, &original),
                "{:?}",
                scope.names()
            );
            assert!(actual.to_string().len() <= original.to_string().len());
            println!(
                "Schema {:?}: {} -> {} bytes",
                scope.names(),
                original.to_string().len(),
                actual.to_string().len()
            );
        }
    }

    #[test]
    fn existing_schema_without_repetition_is_unchanged() {
        let mut schema = json!({"type":"string","description":"Keep every user-facing constraint"});
        let before = schema.clone();
        compact(&mut schema);
        assert_eq!(schema, before);
    }
}

#[cfg(test)]
#[test]
fn old_usage_records_default_read_counts_without_changing_byte_totals() {
    use crate::assistant::{
        chat::ConnectionKind,
        chat_context::{InputEstimate, SchemaScope},
    };
    let original = InputEstimate::measure(
        ConnectionKind::CodexCli,
        "Untrimmed input",
        &SchemaScope::default(),
    );
    let mut old = serde_json::to_value(&original).unwrap();
    old.as_object_mut().unwrap().remove("fresh_read_results");
    let mut restored: InputEstimate = serde_json::from_value(old).unwrap();
    assert_eq!(restored.fresh_read_results, 0);
    assert_eq!(restored, original);
    restored.fresh_read_results = 3;
    assert_eq!(restored.total_bytes(), original.total_bytes());
}
