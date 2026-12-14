//! Native nesting defaults only; capture/search/publication are separate operations.
use crate::assistant::chat::SceneRead;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
pub fn capture(request: &SceneRead, cancel: &AtomicBool) -> Result<Value, String> {
    request.validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err("Nesting read cancelled".into());
    }
    if !matches!(request.query.as_str(), "" | "settings") {
        return Err("Nesting discovery query must be empty or settings".into());
    }
    let settings = serde_json::to_value(crate::nesting_host::NestingSettings::default())
        .map_err(|_| "Could not project native nesting defaults")?;
    let fields = settings
        .as_object()
        .ok_or("Native nesting defaults are not an object")?;
    let rows = fields
        .iter()
        .skip(request.offset)
        .take(request.limit)
        .map(|(field, value)| json!({"field":field,"value":value}))
        .collect();
    let mut result = super::read::page_window(rows, fields.len(), request.offset, request.limit);
    result["scope"]=json!("Native default settings, not current editor preferences or a calculated layout. Load nesting capabilities to use the reviewed nest_artwork operation.");
    result["semantics"]=json!("Physical f64 mm. keep_internal_objects defaults true: fully enclosed visible artwork follows its outer contour as a temporary rigid unit, never automatic usable waste. Explicit groups remain rigid when disabled. NewPages copies native rigid/dependency units; existing destinations move originals with native closure/obstacle rules. fill_sheet repeats complete sets of the selected independent rigid types on one finite active Page with equal copies per type, moves each original once per type and appends globally bounded copies. It finds verified copies within time/memory limits, not a guaranteed maximum; unused speculative copies are not missing fixed-quantity demand. No-go stock is never machined. Ordinary incomplete layouts require explicit intent and native verification before publication.");
    Ok(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_nesting_defaults_reconstruct_exactly_with_cancellation_and_query_refusal() {
        let mut request = SceneRead {
            family: crate::assistant::chat::ReadFamily::Nesting,
            query: "settings".into(),
            target: None,
            offset: 0,
            limit: 2,
        };
        let cancel = AtomicBool::new(false);
        let mut fields = serde_json::Map::new();
        loop {
            let page = capture(&request, &cancel).unwrap();
            for row in page["items"].as_array().unwrap() {
                assert!(fields
                    .insert(row["field"].as_str().unwrap().into(), row["value"].clone())
                    .is_none());
            }
            match page["next_offset"].as_u64() {
                Some(next) => request.offset = next as usize,
                None => break,
            }
        }
        let settings: crate::nesting_host::NestingSettings =
            serde_json::from_value(Value::Object(fields)).unwrap();
        assert_eq!(settings, crate::nesting_host::NestingSettings::default());
        settings.validate_persistent().unwrap();
        assert!(capture(&request, &AtomicBool::new(true)).is_err());
        request.query = "invented".into();
        assert!(capture(&request, &cancel).is_err());
    }
}
