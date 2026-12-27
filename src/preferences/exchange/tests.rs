use super::*;
use serde_json::json;

const NAMESPACE: &str = "editor";

/// Accepts a non-negative `value`, like an editor reader with one limit.
fn admit(value: &Value) -> Result<Value, String> {
    match value.get("value").and_then(Value::as_f64) {
        Some(number) if number >= 0. && value.as_object().is_some_and(|map| map.len() == 1) => {
            Ok(json!({ "value": number }))
        }
        _ => Err("Invalid value".into()),
    }
}

fn store(entries: &[(&str, f64)]) -> Preferences {
    let mut preferences = Preferences::default();
    for (name, value) in entries {
        preferences
            .save_preset(NAMESPACE, name, &json!({ "value": value }))
            .unwrap();
    }
    preferences
}

fn file(entries: &[(&str, f64)]) -> Vec<u8> {
    store(entries).export_presets(NAMESPACE, admit).unwrap()
}

fn names(preferences: &Preferences) -> Vec<&str> {
    preferences.preset_names(NAMESPACE).unwrap()
}

fn value(preferences: &Preferences, name: &str) -> f64 {
    preferences.load_preset::<Value>(NAMESPACE, name).unwrap()["value"]
        .as_f64()
        .unwrap()
}

#[test]
fn export_and_import_round_trip_exact_values_and_order() {
    let source = store(&[("Quercia 4 mm", 0.1 + 0.2), ("Abete", 1. / 3.)]);
    let bytes = source.export_presets(NAMESPACE, admit).unwrap();
    let written: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(written["format"], PRESET_FILE_FORMAT);
    assert_eq!(written["version"], 1);
    assert_eq!(written["namespace"], NAMESPACE);

    let mut target = Preferences::default();
    let report = target.import_presets(NAMESPACE, &bytes, admit).unwrap();
    assert_eq!(
        report,
        PresetImport {
            added: 2,
            ..Default::default()
        }
    );
    assert_eq!(target, source);
    assert_eq!(
        value(&target, "Quercia 4 mm").to_bits(),
        (0.1_f64 + 0.2).to_bits()
    );
    target.validate().unwrap();
}

#[test]
fn taken_names_are_numbered_equal_presets_skipped_and_nothing_replaced() {
    let mut target = store(&[("Oak", 1.), ("Pine", 2.)]);
    let incoming = file(&[("oak", 5.), ("Pine", 2.), ("Beech", 3.)]);
    let report = target.import_presets(NAMESPACE, &incoming, admit).unwrap();
    assert_eq!((report.added, report.skipped), (2, 1));
    assert_eq!(report.renamed, [("oak".into(), "oak (2)".into())]);
    assert_eq!(names(&target), ["Oak", "Pine", "oak (2)", "Beech"]);
    assert_eq!((value(&target, "Oak"), value(&target, "oak (2)")), (1., 5.));

    // The same file again changes nothing, numbered copy included.
    let before = target.clone();
    let again = target.import_presets(NAMESPACE, &incoming, admit).unwrap();
    assert_eq!((again.added, again.skipped), (0, 3));
    assert!(again.renamed.is_empty());
    assert_eq!(target, before);
    target.validate().unwrap();
}

#[test]
fn a_number_never_takes_a_name_the_same_file_or_the_store_holds() {
    let mut target = store(&[("Oak", 1.), ("Oak (2)", 2.)]);
    let incoming = file(&[("Oak", 7.), ("Oak (3)", 8.)]);
    let report = target.import_presets(NAMESPACE, &incoming, admit).unwrap();
    assert_eq!(report.renamed, [("Oak".into(), "Oak (4)".into())]);
    assert_eq!(value(&target, "Oak (3)"), 8.);
    assert_eq!(value(&target, "Oak (4)"), 7.);
    target.validate().unwrap();
}

#[test]
fn long_and_non_ascii_names_stay_admitted_after_numbering() {
    let long = format!("{} è", "a".repeat(75));
    assert!(long.chars().count() <= 80);
    let mut target = store(&[(&long, 1.), ("Èlite", 1.)]);
    let incoming = file(&[(&long, 2.), ("èlite", 2.)]);
    let report = target.import_presets(NAMESPACE, &incoming, admit).unwrap();
    assert_eq!(report.added, 2);
    assert_eq!(report.renamed.len(), 2);
    assert!(report
        .renamed
        .iter()
        .all(|(_, new)| new.chars().count() <= 80));
    assert_eq!(report.renamed[1].1, "èlite (2)");
    target.validate().unwrap();
}

#[test]
fn wrong_files_are_rejected_whole_and_change_nothing() {
    let mut target = store(&[("Oak", 1.)]);
    let before = target.clone();
    let envelope = |namespace: &str, version: u64, presets: Value| {
        serde_json::to_vec(&json!({
            "format": PRESET_FILE_FORMAT,
            "version": version,
            "namespace": namespace,
            "presets": presets,
        }))
        .unwrap()
    };
    let entry = |name: &str, value: f64| json!({ "name": name, "value": { "value": value } });
    let reject = |target: &mut Preferences, bytes: &[u8]| {
        target.import_presets(NAMESPACE, bytes, admit).unwrap_err()
    };

    for bytes in [
        b"".to_vec(),
        b"not json".to_vec(),
        b"[]".to_vec(),
        b"{\"schema_version\": 1}".to_vec(),
        serde_json::to_vec(&target).unwrap(),
        format!("{{\"format\":\"{PRESET_FILE_FORMAT}\"}}").into_bytes(),
        format!(
            "{{\"format\":\"{PRESET_FILE_FORMAT}\",\"version\":1,\"namespace\":\"editor\",\"namespace\":\"editor\",\"presets\":[]}}"
        )
        .into_bytes(),
        envelope(NAMESPACE, 1, json!([{ "name": "Ash" }])),
        envelope(NAMESPACE, 1, json!([{ "name": "Ash", "value": {}, "extra": 1 }])),
    ] {
        assert!(
            matches!(reject(&mut target, &bytes), PresetFileError::NotPresetFile(_)),
            "{}",
            String::from_utf8_lossy(&bytes)
        );
    }
    assert_eq!(
        reject(&mut target, &envelope(NAMESPACE, 2, json!("later shape"))),
        PresetFileError::UnsupportedVersion(2)
    );
    assert_eq!(
        reject(
            &mut target,
            &envelope("other", 1, json!([entry("Ash", 1.)]))
        ),
        PresetFileError::OtherNamespace("other".into())
    );
    assert_eq!(
        reject(&mut target, &envelope(NAMESPACE, 1, json!([]))),
        PresetFileError::Empty
    );
    assert_eq!(
        reject(
            &mut target,
            &envelope(NAMESPACE, 1, json!([entry("Ash", 1.), entry("ASH", 2.)]))
        ),
        PresetFileError::DuplicateName("ASH".into())
    );
    // One bad entry after a good one still admits nothing.
    for bad in [entry("Elm", -1.), entry("../Elm", 1.), entry(" Elm", 1.)] {
        assert!(matches!(
            reject(
                &mut target,
                &envelope(NAMESPACE, 1, json!([entry("Ash", 1.), bad]))
            ),
            PresetFileError::InvalidPreset { .. }
        ));
    }
    assert_eq!(
        reject(&mut target, &vec![b' '; MAX_PRESET_FILE_BYTES + 1]),
        PresetFileError::TooLarge
    );
    assert_eq!(target, before);
}

#[test]
fn the_namespace_limit_counts_only_presets_that_would_be_added() {
    let full: Vec<(String, f64)> = (0..256).map(|n| (format!("P{n}"), n as f64)).collect();
    let borrowed: Vec<(&str, f64)> = full.iter().map(|(n, v)| (n.as_str(), *v)).collect();
    let mut target = store(&borrowed);
    let before = target.clone();
    assert_eq!(
        target.import_presets(NAMESPACE, &file(&[("P0", 0.)]), admit),
        Ok(PresetImport {
            skipped: 1,
            ..Default::default()
        })
    );
    assert_eq!(
        target.import_presets(NAMESPACE, &file(&[("New", 1.)]), admit),
        Err(PresetFileError::TooManyPresets)
    );
    assert_eq!(target, before);
}

#[test]
fn export_refuses_an_empty_namespace_and_a_preset_the_editor_rejects() {
    assert_eq!(
        Preferences::default().export_presets(NAMESPACE, admit),
        Err(PresetFileError::Empty)
    );
    assert!(matches!(
        store(&[("Good", 1.), ("Broken", -1.)]).export_presets(NAMESPACE, admit),
        Err(PresetFileError::InvalidPreset { name, .. }) if name == "Broken"
    ));
}

#[test]
fn files_are_written_whole_and_read_only_from_regular_bounded_files() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("presets.json");
    fs::write(&path, b"previous").unwrap();
    let bytes = file(&[("Oak", 1.)]);
    let destination = crate::plan_export::DestinationReview::capture(path.clone(), true).unwrap();
    write_preset_file(&destination, &bytes).unwrap();
    assert!(matches!(
        write_preset_file(&destination, b"later"),
        Err(PresetFileError::Write(_))
    ));
    assert_eq!(read_preset_file(&path).unwrap(), bytes);
    assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    assert!(matches!(
        write_preset_file(
            &crate::plan_export::DestinationReview::capture(
                folder.path().join("missing/presets.json"),
                true
            )
            .unwrap(),
            &bytes
        ),
        Err(PresetFileError::Write(_))
    ));
    assert!(matches!(
        read_preset_file(folder.path()),
        Err(PresetFileError::Read(_))
    ));
    assert!(matches!(
        read_preset_file(&folder.path().join("absent.json")),
        Err(PresetFileError::Read(_))
    ));
    File::create(&path)
        .unwrap()
        .set_len(MAX_PRESET_FILE_BYTES as u64 + 1)
        .unwrap();
    assert_eq!(read_preset_file(&path), Err(PresetFileError::TooLarge));
}
