use super::*;

#[test]
fn unchanged_settings_keep_daily_jog_override_and_changed_default_never_connects() {
    let directory = tempfile::tempdir().unwrap();
    let mut machine = MachineUi::load(directory.path().join("machines.json"));
    machine.apply_jog_default(2400.123456);
    assert_eq!(machine.jog_feed_mm_min, 2400.123456);
    machine.jog_feed_mm_min = 700.;
    machine.apply_changed_jog_default(2400.123456, 2400.123456);
    assert_eq!(machine.jog_feed_mm_min, 700.);
    machine.apply_changed_jog_default(2400.123456, 1800.765432);
    assert_eq!(machine.jog_feed_mm_min, 1800.765432);
    assert!(machine.runtime.is_none());
    assert!(machine.start_job.is_none());
    assert!(machine.operation_review.is_none());
    assert!(machine.catalog.profiles.is_empty());
}
