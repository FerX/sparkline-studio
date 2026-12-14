//! Localized explanations only; never changes controller state or admission.
use super::{localization, machine_status::StatusPresentation};
use crate::machine::{ControllerCode, ControllerDialect};
use eframe::egui;

fn lookup(
    firmware: Option<ControllerDialect>,
    code: ControllerCode,
) -> Option<(String, &'static str)> {
    let firmware = firmware?;
    // Allowlist: a dialect without verified code assignments keeps the generic text.
    if !matches!(
        firmware,
        ControllerDialect::Grbl11f
            | ControllerDialect::Grbl11h
            | ControllerDialect::GrblHalXyz
            | ControllerDialect::FluidNcLaser
    ) {
        return None;
    }
    let hal = firmware == ControllerDialect::GrblHalXyz;
    let fluid = firmware == ControllerDialect::FluidNcLaser;
    let n = code.number();
    if code.is_alarm() {
        let action = match n {
            1..=3 => "position",
            4..=5 => "probe",
            6..=9 => "home",
            10 if firmware == ControllerDialect::Grbl11h => "home",
            10 if hal => "emergency",
            10 if fluid => "output",
            11 if hal => "home",
            12 if hal => "home",
            13 if hal => "probe",
            14 if hal => "output",
            15 if hal => "home",
            18 if hal => "home",
            16..=22 if hal => "settings",
            12 | 14 if fluid => "home",
            13 if fluid => "position",
            17 if fluid => "program",
            18 if fluid => "probe",
            11..=18 if fluid => "settings",
            _ => return None,
        };
        let suffix = if n <= 9 {
            n.to_string()
        } else if hal {
            format!("{n}_hal")
        } else if fluid {
            format!("{n}_fluid")
        } else {
            n.to_string()
        };
        Some((format!("controller.code.alarm.{suffix}"), action))
    } else {
        let (suffix, action) = match n {
            1..=4 | 16 | 20..=37 => (n.to_string(), "program"),
            5..=7 | 10 | 12 | 14 | 17 => (n.to_string(), "settings"),
            8..=9 => (n.to_string(), "state"),
            11 => (n.to_string(), "program"),
            13 => (n.to_string(), "door"),
            15 => (n.to_string(), "limits"),
            18..=19 if hal => (format!("{n}_hal"), "settings"),
            18..=19 if fluid => (format!("{n}_fluid"), "home"),
            38 if hal => ("38_hal".into(), "program"),
            38 if fluid => ("38_fluid".into(), "program"),
            38 => ("38".into(), "program"),
            50 if hal => ("50_hal".into(), "emergency"),
            51 if hal => ("51_hal".into(), "settings"),
            120 if fluid => ("120_fluid".into(), "state"),
            152 if fluid => ("152_fluid".into(), "settings"),
            _ => return None,
        };
        Some((format!("controller.code.error.{suffix}"), action))
    }
}
pub(super) struct Explanation {
    pub(super) summary: String,
    pub(super) guidance: String,
}
/// Explains a code that the runtime read from the controller record itself.
/// The surrounding cause text is never searched for a code.
pub(super) fn explain(
    ctx: &egui::Context,
    firmware: Option<ControllerDialect>,
    code: Option<ControllerCode>,
) -> Option<Explanation> {
    let code = code?;
    let (key, action) = lookup(firmware, code).unwrap_or_else(|| {
        (
            if code.is_alarm() {
                "controller.code.unknown_alarm"
            } else {
                "controller.code.unknown_error"
            }
            .into(),
            "unknown",
        )
    });
    let record = code.record();
    Some(Explanation {
        summary: format!("{record} — {}", localization::text(ctx, &key)),
        guidance: localization::text(ctx, &format!("controller.code.action.{action}")),
    })
}
pub(super) fn annotate(
    mut view: StatusPresentation,
    explanation: Option<Explanation>,
) -> StatusPresentation {
    if let Some(explanation) = explanation {
        let mut guidance = explanation.summary + "\n" + &explanation.guidance;
        if let Some(existing) = view.guidance.filter(|s| !s.is_empty()) {
            guidance += "\n";
            guidance += &existing;
        }
        view.guidance = Some(guidance);
    }
    view
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{ExecutionSnapshot, GrblSession, MachineProfile};
    use std::sync::Arc;
    /// The former sentence interpreter, kept only to prove that the typed code
    /// agrees with it for every valid runtime-produced cause.
    fn parse(raw: &str) -> Option<ControllerCode> {
        let head = if let Some((head, suffix)) = raw.split_once("; Fault reset ") {
            if suffix != "byte transmitted; physical stop remains unverified"
                && suffix
                    .strip_prefix("could not be transmitted: ")
                    .is_none_or(|tail| tail.is_empty())
            {
                return None;
            }
            head
        } else {
            raw
        };
        let head = head.strip_prefix("Home failed: ").unwrap_or(head);
        let (alarm, digits) = if let Some(digits) = head.strip_prefix("ALARM:") {
            (true, digits)
        } else {
            (
                false,
                head.strip_prefix("Controller rejected command: ")
                    .unwrap_or(head)
                    .strip_prefix("error:")?,
            )
        };
        let number: u8 = digits.parse().ok()?;
        (number > 0 && digits == number.to_string()).then(|| {
            let number = std::num::NonZeroU8::new(number).unwrap();
            if alarm {
                ControllerCode::Alarm(number)
            } else {
                ControllerCode::Error(number)
            }
        })
    }
    fn explain_raw(
        ctx: &egui::Context,
        firmware: Option<ControllerDialect>,
        raw: &str,
    ) -> Option<Explanation> {
        explain(ctx, firmware, parse(raw))
    }
    /// Test rows keep the saved firmware keys; unknown keys carry no identity.
    fn dialect(key: &str) -> Option<ControllerDialect> {
        ControllerDialect::from_key(key)
    }
    #[test]
    fn codes554_strict_records_do_not_interpret_embedded_or_malformed_codes() {
        for raw in [
            "error:20",
            "Controller rejected command: error:20",
            "ALARM:1",
            "Home failed: ALARM:8",
        ] {
            assert!(parse(raw).is_some(), "{raw}");
        }
        for raw in [
            "error:0",
            "error:256",
            "error:020",
            "error:+20",
            "error:２０",
            "error:20 ",
            "error:20\n",
            "ALARM:-1",
            "error:20 extra",
            "note error:20",
            "Unknown GRBL response: ALARM:1",
            "[MSG:error:20]",
            "[1 ms RX] ALARM:1",
            "ALARM:1; arbitrary",
            "ALARM:1; Fault reset unknown",
            "ALARM:1; Fault reset could not be transmitted: ",
        ] {
            assert!(parse(raw).is_none(), "{raw}");
        }
    }
    #[test]
    fn codes554_uses_real_protocol_reset_cause_without_changing_it() {
        let profile: MachineProfile = serde_json::from_str(r#"{"id":"codes","name":"Virtual","serial_port":"virtual://grbl","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"1.1h","coordinate_mode":"DeclaredBounds"}"#).unwrap();
        for (record, outcome) in [
            ("error:20", Ok(())),
            ("error:20", Err("synthetic driver error:20".into())),
            ("ALARM:1", Ok(())),
            ("ALARM:1", Err("synthetic driver ALARM:9".into())),
        ] {
            let mut session = GrblSession::new(profile.clone(), 1000).unwrap();
            session
                .start(
                    ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 F100 S0\n".to_vec())).unwrap(),
                    0,
                )
                .unwrap();
            let write = session.next_write().unwrap().unwrap();
            session
                .advance_write(write.kind, write.bytes.len(), 1)
                .unwrap();
            session
                .receive(format!("{record}\r\n").as_bytes(), 2)
                .unwrap();
            session.note_fault_reset_result(outcome);
            let raw = session.fault().unwrap().to_owned();
            // The code read from the record agrees with the former sentence
            // interpreter for every valid response, with either reset outcome.
            let code = session.fault_cause().unwrap().code;
            assert_eq!(code, ControllerCode::from_record(record));
            assert_eq!(code, parse(&raw), "{raw}");
            assert!(code.is_some());
            let ctx = egui::Context::default();
            let _ = explain_raw(&ctx, dialect("1.1h"), &raw).unwrap();
            assert_eq!(session.fault(), Some(raw.as_str()));
        }
    }
    #[test]
    fn codes554_family_specific_numbers_and_unknowns_never_share_guessed_meanings() {
        let ctx = egui::Context::default();
        localization::set_locale(&ctx, localization::UiLocale::English);
        for (firmware, raw, expected) in [
            ("1.1h", "ALARM:10", "second axis switch"),
            ("grblhal-xyz", "ALARM:10", "Emergency stop"),
            ("fluidnc-laser", "ALARM:10", "output control"),
            ("grblhal-xyz", "error:18", "reset"),
            ("fluidnc-laser", "error:18", "homing cycle"),
            ("grblhal-xyz", "error:19", "positive value"),
            ("fluidnc-laser", "error:19", "single-axis homing"),
            ("1.1h", "error:38", "Tool number"),
            ("grblhal-xyz", "error:38", "tool table"),
            ("fluidnc-laser", "error:38", "G-code value"),
        ] {
            assert!(explain_raw(&ctx, dialect(firmware), raw)
                .unwrap()
                .summary
                .contains(expected));
        }
        for (firmware, raw) in [
            (None, "error:20"),
            (Some("auto"), "error:20"),
            (Some("creality-falcon2-pro"), "ALARM:1"),
            (Some("1.1f"), "ALARM:10"),
            (Some("1.1h"), "error:18"),
            (Some("1.1h"), "error:255"),
        ] {
            let view = explain_raw(&ctx, firmware.and_then(dialect), raw).unwrap();
            assert!(view.guidance.starts_with("No specific explanation"));
            assert!(view.summary.starts_with(raw));
        }
    }
    #[test]
    fn codes554_all_explanations_localize_and_preserve_recovery_and_raw_details() {
        let ctx = egui::Context::default();
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            for firmware in ["1.1f", "1.1h", "grblhal-xyz", "fluidnc-laser"] {
                for prefix in ["error", "ALARM"] {
                    for n in 1..=255 {
                        let raw = format!("{prefix}:{n}");
                        let explanation = explain_raw(&ctx, dialect(firmware), &raw).unwrap();
                        assert!(
                            !explanation.summary.contains("[missing:")
                                && !explanation.guidance.contains("[missing:")
                        );
                        assert!(explanation.summary.starts_with(&raw));
                    }
                }
            }
            let cause = "Controller rejected command: error:20; Fault reset byte transmitted; physical stop remains unverified";
            for recovery in [
                crate::machine::FaultRecovery::Checking,
                crate::machine::FaultRecovery::Verified,
                crate::machine::FaultRecovery::Unavailable(
                    crate::machine::FaultRecoveryBlocker::PositionUnproven,
                ),
            ] {
                let view =
                    super::super::machine_status::fault_presentation(&ctx, cause, &recovery, None);
                let before = (view.summary.clone(), view.detail.clone());
                let view = annotate(view, explain_raw(&ctx, dialect("1.1h"), cause));
                assert_eq!(view.summary, before.0);
                assert_eq!(view.detail, before.1);
                assert!(view.detail.unwrap().contains(cause));
                let guidance = view.guidance.unwrap();
                assert!(
                    guidance.contains(if locale == localization::UiLocale::Italian {
                        "Comando G-code non supportato"
                    } else {
                        "G-code command not supported"
                    })
                );
            }
        }
    }
    #[test]
    fn codes554_extended_alarm_guidance_matches_the_reported_condition() {
        let ctx = egui::Context::default();
        localization::set_locale(&ctx, localization::UiLocale::English);
        for (firmware, code, expected) in [
            ("fluidnc-laser", 12, "limit switches"),
            ("fluidnc-laser", 14, "homing"),
            ("fluidnc-laser", 17, "G-code"),
            ("fluidnc-laser", 18, "probe"),
            ("fluidnc-laser", 13, "position"),
            ("grblhal-xyz", 18, "homing"),
            ("grblhal-xyz", 12, "limit switches"),
        ] {
            assert!(
                explain_raw(&ctx, dialect(firmware), &format!("ALARM:{code}"))
                    .unwrap()
                    .guidance
                    .contains(expected)
            );
        }
    }
}
