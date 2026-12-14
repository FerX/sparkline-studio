//! Document-owned Snap proposals shared by native UI and automation.
use crate::{document::Document, snap_settings::SnapPreferences};
use sha2::{Digest, Sha256};

pub fn fingerprint(settings: &SnapPreferences) -> Result<String, String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(settings).map_err(|_| "Could not encode Snap settings")?)
    ))
}

/// Full native option data is required: missing fields must not silently reset defaults.
pub fn decode_complete(encoded: &str) -> Result<SnapPreferences, String> {
    let value: serde_json::Value =
        serde_json::from_str(encoded).map_err(|_| "Invalid Snap settings JSON data")?;
    let fields = serde_json::to_value(SnapPreferences::default())
        .map_err(|_| "Could not inspect Snap fields")?;
    let expected = fields.as_object().unwrap();
    let actual = value
        .as_object()
        .ok_or("Snap settings must be a complete native option object")?;
    if actual.len() != expected.len() || expected.keys().any(|key| !actual.contains_key(key)) {
        return Err(
            "Read current workspace Snap options and preserve every unrequested field".into(),
        );
    }
    serde_json::from_value(value).map_err(|_| "Invalid native Snap option value".into())
}

pub fn replace(
    source: &Document,
    expected: &str,
    mut settings: SnapPreferences,
) -> Result<Document, String> {
    if fingerprint(&source.snapping)? != expected {
        return Err("Document Snap settings changed; read fresh workspace options".into());
    }
    settings.validate()?;
    settings.inherited_defaults = source.snapping.inherited_defaults;
    let mut draft = source.clone();
    draft.snapping = settings;
    draft.validate()?;
    Ok(draft)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_snap_proposal_preserves_artwork_and_has_exact_history_without_defaults_io() {
        let mut document = Document::default();
        document.add(
            "Preserved",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [30., 40.],
        );
        let mut settings = document.snapping.clone();
        settings.enabled = true;
        settings.grid = true;
        settings.grid_step_mm = 2.;
        let encoded = serde_json::to_string(&settings).unwrap();
        let proposal = replace(
            &document,
            &fingerprint(&document.snapping).unwrap(),
            decode_complete(&encoded).unwrap(),
        )
        .unwrap();
        let mut expected = document.clone();
        expected.snapping = settings;
        assert_eq!(proposal, expected);
        let mut history = crate::document::History::default();
        history.record(document.clone(), &proposal);
        let mut current = proposal.clone();
        history.undo(&mut current);
        assert_eq!(current, document);
        history.redo(&mut current);
        assert_eq!(current, proposal);
        assert!(replace(
            &proposal,
            &fingerprint(&document.snapping).unwrap(),
            document.snapping.clone()
        )
        .is_err());
    }
    #[test]
    fn incomplete_unknown_invalid_and_nonfinite_snap_options_are_refused() {
        assert!(decode_complete(r#"{"enabled":true}"#).is_err());
        let mut value = serde_json::to_value(SnapPreferences::default()).unwrap();
        value["unknown"] = true.into();
        assert!(decode_complete(&value.to_string()).is_err());
        let document = Document::default();
        let key = fingerprint(&document.snapping).unwrap();
        for value in [0., f64::NAN, 10001.] {
            let mut settings = document.snapping.clone();
            settings.grid_step_mm = value;
            assert!(replace(&document, &key, settings).is_err());
        }
    }
}
