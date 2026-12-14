//! Typed inert inputs shared by internal execution and the native automation form.
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ParameterValue {
    Number(f64),
    Boolean(bool),
    Text(String),
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    pub label: String,
    pub value: ParameterValue,
}
pub fn validate(parameters: &BTreeMap<String, Parameter>) -> Result<(), String> {
    if parameters.len() > 64 {
        return Err("Automation supports at most64 named parameters".into());
    }
    for (name, parameter) in parameters {
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .enumerate()
                .all(|(i, c)| c.is_ascii_alphabetic() || c == b'_' || (i > 0 && c.is_ascii_digit()))
            || parameter.label.trim().is_empty()
            || parameter.label.len() > 128
        {
            return Err("Invalid automation parameter name or label".into());
        }
        match &parameter.value {
            ParameterValue::Number(value) if !value.is_finite() => {
                return Err("Automation numbers must be finite".into())
            }
            ParameterValue::Text(value) if value.len() > 4096 || value.contains('\0') => {
                return Err("Invalid automation text value".into())
            }
            _ => {}
        }
    }
    if serde_json::to_vec(parameters)
        .map_err(|e| e.to_string())?
        .len()
        > 16 * 1024
    {
        return Err("Automation parameters exceed the16KiB data admission size".into());
    }
    Ok(())
}
pub fn schema() -> Value {
    json!({"type":"object","maxProperties":64,"propertyNames":{"pattern":"^[A-Za-z_][A-Za-z0-9_]{0,63}$"},
        "additionalProperties":{"type":"object","additionalProperties":false,"required":["label","value"],
        "properties":{"label":{"type":"string","minLength":1,"maxLength":128},
        "value":{"anyOf":[{"type":"number"},{"type":"boolean"},{"type":"string","maxLength":4096}]}}}})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::{chat::ChatReply, python::ScriptSource};
    #[test]
    fn parameters_are_data_and_change_execution_identity() {
        let artifact = json!({"sdk_version":1,"title":"Labels","source":"app.rectangle(params['name'],0,0,params['width'],10)",
            "parameters":{"name":{"label":"Name","value":"'); raise ValueError('injection') #\n雪"},"width":{"label":"Width","value":12.5}}});
        let script: ScriptSource = serde_json::from_value(artifact.clone()).unwrap();
        let source = script.executable_source().unwrap();
        assert!(source.starts_with("params = json.loads(\""));
        assert_eq!(source.lines().count(), 2);
        let reply = |artifact| {
            ChatReply::parse(
                &serde_json::to_vec(
                    &json!({"message":"Create","actions":[],"read":null,"python":artifact}),
                )
                .unwrap(),
            )
            .unwrap()
        };
        let a = reply(artifact.clone());
        let mut changed = artifact.clone();
        changed["parameters"]["width"]["value"] = json!(13.);
        assert_ne!(
            a.batch_fingerprint().unwrap(),
            reply(changed).batch_fingerprint().unwrap()
        );
        assert!(!a.context_request().unwrap().contains("injection"));
        let mut invalid = script;
        invalid.parameters.get_mut("width").unwrap().value = ParameterValue::Number(f64::NAN);
        assert!(invalid.validate().is_err());
        let mut legacy = artifact;
        legacy.as_object_mut().unwrap().remove("parameters");
        let legacy: ScriptSource = serde_json::from_value(legacy).unwrap();
        assert_eq!(legacy.executable_source().unwrap(), legacy.source);
    }
}
