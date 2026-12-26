use super::*;
use preferences::{load_preferences, save_preferences_atomic};
use serde_json::json;
use std::fs;
fn profile() -> MachineProfile {
    serde_json::from_value(json!({"id":"local-id","name":"Demo","serial_port":"private-port","baud":115200,"workspace_mm":[400.,320.],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"})).unwrap()
}
fn prefs(distance: f64) -> Preferences {
    let mut p = Preferences::default();
    p.save_preset("modifier-offset","Oak",&json!({"version":1,"distance":distance,"count":1,"step":1.0,"side":0,"close_contour":false,"cap":0,"join":0,"keep_original":true})).unwrap();
    p
}
#[test]
fn backup801_safe_merge_idempotence_and_verified_undo() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.sparkprofile");
    let path = dir.path().join("prefs.json");
    let stop = AtomicBool::new(false);
    let mut other = prefs(2.);
    other.display.interface_zoom_percent = 93;
    other.debug_mode = true;
    other
        .save_preset("nesting_session", "Last", &"private-session")
        .unwrap();
    let all = Selection::default();
    transfer::export(&file, &other, &[profile()], all, admit, &stop).unwrap();
    let txt = fs::read_to_string(&file).unwrap();
    for token in [
        "private-port",
        "local-id",
        "private-session",
        "debug_mode",
        "assistant",
        "control_lines",
        "profile_undo",
    ] {
        assert!(!txt.contains(token));
    }
    assert!(transfer::export(&file, &other, &[], all, admit, &stop).is_err());
    let local = prefs(1.);
    save_preferences_atomic(&path, &local).unwrap();
    let review =
        Review::prepare(&path, Some(&file), local.clone(), &[], all, admit, &stop).unwrap();
    assert_eq!(review.renamed.len(), 1);
    assert_eq!(load_preferences(&path).preferences, local);
    let next = review.publish(&stop).unwrap();
    assert_eq!(next.display.interface_zoom_percent, 93);
    assert!(!next.debug_mode);
    assert_eq!(next.preset_names("modifier-offset").unwrap().len(), 2);
    let draft = next.device_templates[0].draft("draft".into());
    assert!(draft.serial_port.is_empty() && draft.validate().is_err());
    assert_eq!(load_preferences(&path).preferences, next);
    let repeated =
        Review::prepare(&path, Some(&file), next.clone(), &[], all, admit, &stop).unwrap();
    assert_eq!(repeated.next, next);
    assert_eq!(repeated.skipped, 2);
    let undo = Review::prepare(&path, None, next, &[], all, admit, &stop).unwrap();
    assert_eq!(undo.publish(&stop).unwrap(), local);
    assert_eq!(load_preferences(&path).preferences, local);
}
#[test]
fn backup801_selective_restore_rejects_changes_corruption_and_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.sparkprofile");
    let path = dir.path().join("prefs.json");
    let stop = AtomicBool::new(false);
    let mut other = prefs(2.);
    other.display.interface_zoom_percent = 95;
    let all = Selection::default();
    transfer::export(&file, &other, &[profile()], all, admit, &stop).unwrap();
    let local = prefs(1.);
    save_preferences_atomic(&path, &local).unwrap();
    let review = || {
        Review::prepare(
            &path,
            Some(&file),
            local.clone(),
            &[],
            Selection {
                devices: false,
                presets: false,
                settings: true,
            },
            admit,
            &stop,
        )
    };
    let staged = review().unwrap();
    assert!(staged.next.device_templates.is_empty());
    assert_eq!(
        staged.next.preset_names("modifier-offset").unwrap().len(),
        1
    );
    assert!(staged.publish(&AtomicBool::new(true)).is_err());
    assert_eq!(load_preferences(&path).preferences, local);
    let staged = review().unwrap();
    save_preferences_atomic(&path, &other).unwrap();
    assert!(staged.publish(&stop).is_err());
    save_preferences_atomic(&path, &local).unwrap();
    let data = fs::read_to_string(&file).unwrap();
    fs::write(&file, data.replace("Demo", "Fake")).unwrap();
    assert!(review().is_err());
    assert_eq!(load_preferences(&path).preferences, local);
    assert!(admit("modifier-offset", &json!({"version":2})).is_err());
}
