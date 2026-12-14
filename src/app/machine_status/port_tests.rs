use super::*;
use crate::machine::{FaultRecovery, FaultRecoveryBlocker};

#[test]
fn ports556_localized_port_errors_preserve_raw_recovery_and_higher_priority_states() {
    let ctx = egui::Context::default();
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        localization::set_locale(&ctx, locale);
        for (raw, port_error) in [
            ("Controller port open failed: [serial-open:not-found] Cannot open test: driver à", PortError::Missing),
            ("Controller port open failed: [serial-open:permission-denied] Cannot open test: driver à", PortError::Denied),
            ("Controller port open failed: Cannot open test: driver à", PortError::Open),
            ("Controller port read failed: driver à", PortError::Read),
            ("Controller port write failed: driver à", PortError::Write),
            ("Malformed Offsets observation: Controller port read failed: driver à", PortError::Read),
        ] {
            let (summary, help) = port_error_keys(port_error);
            let issue = Some(CommunicationIssue::Port(port_error));
            let view = presentation_with_issue(&ctx, raw, None, Some((RuntimeState::Error, raw)), issue);
            assert_eq!(view.summary, localization::text(&ctx, summary));
            assert_eq!(view.detail.as_deref(), Some(raw));
            assert_eq!(view.guidance.as_deref(), Some(localization::text(&ctx, help).as_str()));
            assert!(!view.summary.contains("[missing:") && !view.guidance.as_ref().unwrap().contains("[missing:"));
            for state in [RuntimeState::Uncertain, RuntimeState::Alarm] {
                let view = presentation_with_issue(&ctx, raw, None, Some((state, raw)), issue);
                assert_eq!(view.summary, localization::text(&ctx, runtime_key(state)));
                assert_eq!(view.detail.as_deref(), Some(raw));
            }
            for recovery in [FaultRecovery::Checking, FaultRecovery::Verified, FaultRecovery::Unavailable(FaultRecoveryBlocker::ResetUnconfirmed)] {
                let expected = fault_presentation(&ctx, "original fault", &recovery, None).summary;
                let view = fault_presentation(&ctx, raw, &recovery, issue);
                assert_eq!(view.summary, expected);
                assert_eq!(view.detail.as_deref(), Some(raw));
            }
        }
        for raw in [
            "Machine communication call stalled: write; earlier cause: Controller port write failed: driver",
            "Controller port is still owned by the previous communication worker: test",
            "Controller port open failed: [serial-open:not-found] Cannot open test: driver à",
            "Controller Build observation timed out",
        ] {
            let view = presentation(&ctx, raw, None, Some((RuntimeState::Error, raw)));
            assert_eq!(view.summary, localization::text(&ctx, runtime_key(RuntimeState::Error)));
            assert_eq!(view.detail.as_deref(), Some(raw));
        }
    }
}
