//! Shared native Job profile admission; preparation stays on the caller's worker.
use crate::{
    document::{Document, JobId},
    path_optimization::{OptimizationProfile, OptimizationSettings},
};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};

pub fn fingerprint(document: &Document, job_id: JobId) -> Result<String, String> {
    let job = document
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .ok_or("Optimization Job does not exist")?;
    Ok(format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&(job_id, &job.optimization))
                .map_err(|_| "Could not encode optimization profile")?
        )
    ))
}

pub fn decode_complete(encoded: &str) -> Result<OptimizationSettings, String> {
    let value: serde_json::Value =
        serde_json::from_str(encoded).map_err(|_| "Invalid optimization option JSON data")?;
    let defaults = serde_json::to_value(OptimizationSettings::default())
        .map_err(|_| "Could not inspect optimization options")?;
    let expected = defaults.as_object().unwrap();
    let actual = value
        .as_object()
        .ok_or("Optimization options must be a complete native object")?;
    if actual.len() != expected.len() || expected.keys().any(|key| !actual.contains_key(key)) {
        return Err(
            "Read current Job optimization options and preserve every unrequested field".into(),
        );
    }
    let settings: OptimizationSettings =
        serde_json::from_value(value).map_err(|_| "Invalid native optimization option")?;
    settings.validate()?;
    Ok(settings)
}

/// UI calls this only after its current native preview succeeds. AI uses prepare.
pub fn adopt(
    document: &Document,
    job_id: JobId,
    expected: &str,
    settings: OptimizationSettings,
) -> Result<Document, String> {
    if fingerprint(document, job_id)? != expected {
        return Err("Job optimization changed; read the current profile again".into());
    }
    let profile = OptimizationProfile::new(settings)?;
    let mut draft = document.clone();
    draft
        .jobs
        .iter_mut()
        .find(|job| job.id == job_id)
        .ok_or("Optimization Job does not exist")?
        .optimization = Some(profile);
    draft.validate()?;
    Ok(draft)
}

pub fn prepare(
    document: &Document,
    job_id: JobId,
    expected: &str,
    settings: OptimizationSettings,
    cancel: &AtomicBool,
) -> Result<Document, String> {
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err("Optimization proposal cancelled".to_owned())
        } else {
            Ok(())
        }
    };
    check()?;
    if job_id != document.active_job {
        return Err(
            "Activate a Page of the requested Job before preparing its optimization".into(),
        );
    }
    let draft = adopt(document, job_id, expected, settings.clone())?;
    // Same active-Page native preflight as OptimizationEditor; this does not
    // publish/export a plan or operate a machine.
    crate::processing::prepare_with_optimization(document, settings, cancel, |_, _| {})?;
    check()?;
    Ok(draft)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn profile_preflight_preserves_every_other_document_field_and_exact_history() {
        let mut document = Document::default();
        document.add(
            "Preserved",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [20., 20.],
        );
        let key = fingerprint(&document, document.active_job).unwrap();
        let settings = OptimizationSettings {
            enabled: true,
            inner_first: true,
            by_group: true,
            ..Default::default()
        };
        let result = prepare(
            &document,
            document.active_job,
            &key,
            settings.clone(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let mut expected = document.clone();
        expected.jobs[0].optimization = Some(OptimizationProfile::new(settings).unwrap());
        assert_eq!(result, expected);
        let mut history = crate::document::History::default();
        history.record(document.clone(), &result);
        let mut current = result.clone();
        history.undo(&mut current);
        assert_eq!(current, document);
        history.redo(&mut current);
        assert_eq!(current, result);
        assert!(adopt(
            &result,
            document.active_job,
            &key,
            OptimizationSettings::default()
        )
        .is_err());
    }
    #[test]
    fn incomplete_invalid_stale_wrong_owner_and_cancelled_options_never_publish() {
        let document = Document::default();
        let key = fingerprint(&document, document.active_job).unwrap();
        assert!(decode_complete("{\"enabled\":true}").is_err());
        let mut value = serde_json::to_value(OptimizationSettings::default()).unwrap();
        value["extra"] = true.into();
        assert!(decode_complete(&value.to_string()).is_err());
        value.as_object_mut().unwrap().remove("extra");
        value["shared_cut_tolerance_um"] = 1001.into();
        assert!(decode_complete(&value.to_string()).is_err());
        assert!(prepare(
            &document,
            document.active_job,
            &key,
            OptimizationSettings::default(),
            &AtomicBool::new(true)
        )
        .is_err());
        assert!(prepare(
            &document,
            u64::MAX,
            &key,
            OptimizationSettings::default(),
            &AtomicBool::new(false)
        )
        .is_err());
        assert!(adopt(
            &document,
            document.active_job,
            "stale",
            OptimizationSettings::default()
        )
        .is_err());
    }
}
