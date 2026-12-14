//! Native calibration metadata/config discovery, without generating or exposing paths.
use crate::{
    assistant::chat::SceneRead,
    calibration::{CalibrationConfig, CalibrationKind},
    document::{Document, GeneratorSource},
};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, Ordering},
};

pub fn capture(
    document: &Document,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    request.validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err("Calibration read cancelled".into());
    }
    let query = request.query.trim();
    if query == "new" || query.starts_with("new:") {
        let mut config = CalibrationConfig::default();
        if let Some(kind) = query.strip_prefix("new:") {
            let kind: CalibrationKind = serde_json::from_value(json!(kind))
                .map_err(|_| "Unknown native calibration kind")?;
            config.select_kind(kind);
        }
        return Ok(
            json!({"config_json":serde_json::to_string(&config).map_err(|_|"Could not encode native calibration defaults")?,
            "page_size_mm":document.page_size(),"margin_mm":crate::calibration::DEFAULT_MARGIN_MM,"replace_group":null,"publication_sha256":null,
            "kinds":CalibrationKind::ALL,"output_languages":["english","italian"],"scope":"Exact native defaults. Use these values for unspecified sample size, process mode and labels; execute the requested generation without asking for values that already have valid native defaults. Config is JSON DATA; preserve unrequested fields. Generation creates an offline native Job/Pages, never operates machines or records observations."}),
        );
    }
    if let Some(group) = query.strip_suffix(":results") {
        let group = group
            .parse()
            .map_err(|_| "Calibration results require one group ID")?;
        let publication =
            crate::commands::calibration::ownership::resolve_with_cancel(document, group, cancel)?;
        let total = publication.stored.results.len();
        let values = publication
            .stored
            .results
            .iter()
            .skip(request.offset)
            .take(request.limit)
            .map(|result| {
                serde_json::to_value(result)
                    .map_err(|_| "Could not encode native manual result".to_string())
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut result = super::read::page_window(values, total, request.offset, request.limit);
        result["scope"] =
            json!("Recorded native manual observations only; never generated or measured by AI.");
        return Ok(result);
    }
    if let Some(group) = query.strip_suffix(":definition") {
        let group = group
            .parse()
            .map_err(|_| "Calibration definition requires one group ID")?;
        let publication =
            crate::commands::calibration::ownership::resolve_with_cancel(document, group, cancel)?;
        let version = crate::commands::calibration::stored_fingerprint(&publication.stored)?;
        return Ok(json!({"group_id":group,"publication_sha256":version,
            "config_json":serde_json::to_string(&publication.stored.config).map_err(|_|"Could not encode native calibration config")?,
            "page_size_mm":publication.page_size_mm,"margin_mm":publication.stored.publication.as_ref().map_or(crate::calibration::DEFAULT_MARGIN_MM,|p|p.margin_mm),"recorded_observation_count":publication.stored.results.len(),
            "scope":"Verified native saved test. Preserve recorded manual observations; incompatible regeneration is refused. Never invent measured outcomes."}));
    }
    if !query.is_empty() {
        return Err(
            "Use calibration query:new, new:<kind>, <group_id>:definition, or <group_id>:results"
                .into(),
        );
    }
    let mut instances = BTreeSet::new();
    let mut rows = Vec::new();
    for group in &document.groups {
        if cancel.load(Ordering::Acquire) {
            return Err("Calibration read cancelled".into());
        }
        let Some(GeneratorSource::Calibration(stored)) = &group.source else {
            continue;
        };
        let instance = stored
            .publication
            .as_ref()
            .map_or(group.id, |p| p.instance_id);
        if instances.insert(instance) {
            rows.push(json!({"group_id":group.id,"instance_id":instance,
            "name":group.name.chars().take(128).collect::<String>(),"name_truncated":group.name.chars().count()>128,"kind":stored.config.kind,"recorded_observation_count":stored.results.len(),
            "definition_query":format!("{}:definition",group.id)}));
        }
    }
    let total = rows.len();
    Ok(super::read::page_window(
        rows.into_iter().skip(request.offset).collect(),
        total,
        request.offset,
        request.limit,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn read(query: &str) -> SceneRead {
        SceneRead {
            family: crate::assistant::chat::ReadFamily::Calibration,
            query: query.into(),
            target: None,
            offset: 0,
            limit: 100,
        }
    }
    #[test]
    fn every_native_kind_has_valid_defaults_and_lazy_reads_never_generate() {
        let document = Document::default();
        let baseline = document.clone();
        for kind in CalibrationKind::ALL {
            let kind = serde_json::to_value(kind).unwrap();
            let response = capture(
                &document,
                &read(&format!("new:{}", kind.as_str().unwrap())),
                &AtomicBool::new(false),
            )
            .unwrap();
            let config: CalibrationConfig =
                serde_json::from_str(response["config_json"].as_str().unwrap()).unwrap();
            config.validate().unwrap();
            assert_eq!(response["margin_mm"], crate::calibration::DEFAULT_MARGIN_MM);
            assert_eq!(serde_json::to_value(config.kind).unwrap(), kind);
        }
        assert_eq!(document, baseline);
        assert_eq!(
            capture(&document, &read(""), &AtomicBool::new(false)).unwrap()["total"],
            0
        );
        assert!(capture(&document, &read("new:unknown"), &AtomicBool::new(false)).is_err());
        assert!(capture(&document, &read("new"), &AtomicBool::new(true)).is_err());
    }
}
