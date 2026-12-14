//! Cancellable native calibration proposals. No UI, files or machine execution.
pub(crate) mod ownership;
pub(crate) mod publication;
use crate::{
    calibration::{CalibrationConfig, GeneratedCalibration},
    document::Document,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub config_json: String,
    pub page_size_mm: [f64; 2],
    pub margin_mm: f64,
    pub replace_group: Option<u64>,
    pub publication_sha256: Option<String>,
}

pub fn publication_fingerprint(
    document: &Document,
    group: u64,
    cancel: &AtomicBool,
) -> Result<String, String> {
    let saved = ownership::resolve_with_cancel(document, group, cancel)?;
    stored_fingerprint(&saved.stored)
}

pub(crate) fn stored_fingerprint(
    stored: &crate::calibration::StoredCalibration,
) -> Result<String, String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(stored).map_err(|_| "Could not encode calibration publication")?
        )
    ))
}

fn config(encoded: &str) -> Result<CalibrationConfig, String> {
    let value: serde_json::Value =
        serde_json::from_str(encoded).map_err(|_| "Invalid native calibration JSON data")?;
    let required = serde_json::to_value(CalibrationConfig::default())
        .map_err(|_| "Could not inspect calibration config")?;
    let actual = value
        .as_object()
        .ok_or("Calibration config must be a complete native object")?;
    if required
        .as_object()
        .unwrap()
        .keys()
        .any(|key| !actual.contains_key(key))
    {
        return Err(
            "Read native calibration defaults/definition and preserve unrequested fields".into(),
        );
    }
    let config: CalibrationConfig =
        serde_json::from_value(value).map_err(|_| "Invalid native calibration field value")?;
    config.validate().map_err(|e| e.to_string())?;
    Ok(config)
}

pub fn prepare(
    source: &Document,
    request: &Request,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Calibration preparation cancelled".into());
    }
    match (request.replace_group,request.publication_sha256.as_deref()) {
        (Some(group),Some(expected)) if publication_fingerprint(source,group,cancel)?==expected=>{},
        (None,None)=>{},
        _=>return Err("Calibration publication changed or identity is incomplete; read its current definition".into()),
    }
    let config = config(&request.config_json)?;
    let generated: GeneratedCalibration = crate::calibration::generate(
        &config,
        request.page_size_mm,
        request.margin_mm,
        cancel,
        |_, _| {},
    )
    .map_err(|e| e.to_string())?;
    let mut document = source.clone();
    let first = publication::publish_proposal_with_cancel(
        &mut document,
        &generated,
        request.replace_group,
        cancel,
    )?;
    Ok(super::Proposal {
        document,
        selection: vec![first],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> Request {
        let config = CalibrationConfig {
            horizontal: crate::calibration::Sweep::explicit(
                crate::calibration::AxisParameter::Power,
                vec![20., 40., 60.],
            )
            .unwrap(),
            vertical: None,
            headers: false,
            grid_lines: false,
            ..CalibrationConfig::default()
        };
        Request {
            config_json: serde_json::to_string(&config).unwrap(),
            page_size_mm: [150., 100.],
            margin_mm: 5.,
            replace_group: None,
            publication_sha256: None,
        }
    }
    #[test]
    fn canonical_calibration_matches_native_publication_retains_recipes_peers_and_exact_history() {
        let cancel = AtomicBool::new(false);
        let mut source = Document::default();
        source.add(
            "Preserved",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        let request = request();
        let prepared = prepare(&source, &request, &cancel).unwrap();
        assert_eq!(prepared.document.jobs.len(), source.jobs.len() + 1);
        assert_eq!(prepared.document.objects[0], source.objects[0]);
        assert_eq!(prepared.document.snapping, source.snapping);
        let config = config(&request.config_json).unwrap();
        let generated = crate::calibration::generate(
            &config,
            request.page_size_mm,
            request.margin_mm,
            &cancel,
            |_, _| {},
        )
        .unwrap();
        let mut native = source.clone();
        publication::publish_proposal_with_cancel(&mut native, &generated, None, &cancel).unwrap();
        assert_eq!(native, prepared.document);
        let group = prepared.document.groups[0].id;
        let saved = ownership::resolve_with_cancel(&prepared.document, group, &cancel).unwrap();
        assert_eq!(
            saved.stored.recipe_for_cell("R1C1").unwrap().power_percent,
            20.
        );
        assert_eq!(
            saved.stored.recipe_for_cell("R1C3").unwrap().power_percent,
            60.
        );
        assert!(saved.stored.results.is_empty());
        crate::processing::prepare(&prepared.document, &cancel, |_, _| {}).unwrap();
        let mut history = crate::document::History::default();
        history.record(source.clone(), &prepared.document);
        let mut current = prepared.document.clone();
        history.undo(&mut current);
        assert_eq!(current, source);
        history.redo(&mut current);
        assert_eq!(current, prepared.document);
        let mut update = request.clone();
        update.replace_group = Some(group);
        update.publication_sha256 =
            Some(publication_fingerprint(&prepared.document, group, &cancel).unwrap());
        let mut changed = config.clone();
        changed.horizontal.values = vec![25., 50.];
        update.config_json = serde_json::to_string(&changed).unwrap();
        let updated = prepare(&prepared.document, &update, &cancel).unwrap();
        assert_eq!(updated.document.jobs.len(), prepared.document.jobs.len());
        assert_eq!(updated.document.objects[0], source.objects[0]);
        let after = ownership::resolve_with_cancel(
            &updated.document,
            updated.document.groups[0].id,
            &cancel,
        )
        .unwrap();
        assert_eq!(after.stored.config.horizontal.values, vec![25., 50.]);
        assert_eq!(
            after.stored.publication.unwrap().instance_id,
            saved.stored.publication.unwrap().instance_id
        );
        assert!(prepare(&updated.document, &update, &cancel).is_err());
    }
    #[test]
    fn invalid_incomplete_cancelled_and_unverified_calibration_never_modify_source() {
        let source = Document::default();
        let baseline = source.clone();
        let original = request();
        for mode in ["partial", "invalid", "cancel", "unverified"] {
            let mut request = original.clone();
            match mode {
                "partial" => request.config_json = "{}".into(),
                "invalid" => request.page_size_mm = [f64::NAN, 100.],
                "unverified" => request.replace_group = Some(1),
                _ => {}
            }
            assert!(
                prepare(&source, &request, &AtomicBool::new(mode == "cancel")).is_err(),
                "{mode}"
            );
            assert_eq!(source, baseline);
        }
    }
}
