//! Localized interruption evidence, independent of state and recovery decisions.
use super::{
    controller_errors, localization,
    machine_status::{self, StatusPresentation},
};
use crate::machine::{
    CommunicationIssue, ControllerCode, ControllerDialect, Interruption, RuntimeState, StopAttempt,
};
use eframe::egui;

/// `code` must come from the same evidence as `cause`.
pub(super) fn cause_summary(
    ctx: &egui::Context,
    cause: &str,
    code: Option<ControllerCode>,
    issue: Option<CommunicationIssue>,
    firmware: Option<ControllerDialect>,
) -> String {
    controller_errors::explain(ctx, firmware, code)
        .map(|e| e.summary)
        .unwrap_or_else(|| {
            machine_status::presentation_with_issue(
                ctx,
                cause,
                None,
                Some((RuntimeState::Error, cause)),
                issue,
            )
            .summary
        })
}

pub(super) fn description(
    ctx: &egui::Context,
    evidence: &Interruption,
    firmware: Option<ControllerDialect>,
) -> String {
    let key = match evidence.stop {
        StopAttempt::Pending => "machine.interruption.pending",
        StopAttempt::NotRequired => "machine.interruption.not_required",
        StopAttempt::Transmitted => "machine.interruption.transmitted",
        StopAttempt::Unconfirmed => "machine.interruption.unconfirmed",
    };
    format!(
        "{}: {}\n{}: {}",
        localization::text(ctx, "machine.interruption.cause"),
        cause_summary(
            ctx,
            &evidence.cause,
            evidence.code,
            evidence.communication_issue,
            firmware
        ),
        localization::text(ctx, "machine.interruption.stop"),
        localization::text(ctx, key)
    )
}

pub(super) fn annotate(
    ctx: &egui::Context,
    mut view: StatusPresentation,
    evidence: Option<&Interruption>,
    firmware: Option<ControllerDialect>,
) -> StatusPresentation {
    if let Some(evidence) = evidence {
        let description = description(ctx, evidence, firmware);
        view.guidance = Some(match view.guidance {
            Some(existing) => format!("{existing}\n{description}"),
            None => description,
        });
        if evidence.communication_issue != Some(CommunicationIssue::DriverStalled) {
            view.detail = Some(format!(
                "{}: {}\n{}",
                localization::text(ctx, "machine.interruption.cause"),
                evidence.cause,
                view.detail.unwrap_or_default()
            ));
        }
    }
    view
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{FaultRecovery, FaultRecoveryBlocker};
    #[test]
    fn interruption557_primary_evidence_is_localized_separately_without_changing_recovery() {
        let ctx = egui::Context::default();
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            for cause in [
                "Controller port read failed: original à; Fault reset could not be transmitted: driver prose",
                "Controller port write failed: original β",
                "Controller rejected command: error:20",
                "unknown error:20 in arbitrary driver text",
            ] {
                for stop in [StopAttempt::Pending, StopAttempt::NotRequired, StopAttempt::Transmitted, StopAttempt::Unconfirmed] {
                    let mut evidence = Interruption::new(cause);
                    evidence.stop = stop;
                    for recovery in [FaultRecovery::Checking, FaultRecovery::Verified, FaultRecovery::Unavailable(FaultRecoveryBlocker::ResetUnconfirmed)] {
                        let raw = "Connection lost; execution outcome is uncertain; Fault reset could not be transmitted: SECONDARY";
                        let base = machine_status::fault_presentation(&ctx, raw, &recovery, None);
                        let summary = base.summary.clone();
                        let view = annotate(&ctx, base, Some(&evidence), ControllerDialect::from_key("1.1h"));
                        assert_eq!(view.summary, summary);
                        let detail = view.detail.unwrap();
                        assert!(detail.contains(cause) && detail.contains(raw));
                        let help = view.guidance.unwrap();
                        assert!(help.contains(&localization::text(&ctx, "machine.interruption.cause")));
                        assert!(help.contains(&localization::text(&ctx, "machine.interruption.stop")));
                        assert!(!help.contains("[missing:"));
                    }
                }
            }
            let watchdog = "Machine communication call stalled: write; worker owns port";
            let base = machine_status::watchdog_presentation(&ctx, watchdog, false, None);
            let summary = base.summary.clone();
            let view = annotate(
                &ctx,
                base,
                Some(&Interruption::new("Controller port read failed: ORIGINAL")),
                None,
            );
            assert_eq!(view.summary, summary);
            assert!(view.detail.unwrap().contains("ORIGINAL"));
        }
    }
}
