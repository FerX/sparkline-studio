//! Read-only controller identity and readiness feedback; never grants an admission.
use super::*;
use crate::machine::{ReadinessBlocker, RuntimeStatus};

#[derive(Default)]
pub(super) struct ControllerPresentation {
    pub(super) identity: Option<String>,
    pub(super) reasons: Vec<String>,
    pub(super) configuration_required: bool,
    pub(super) profile_changed: bool,
}
fn configuration(blocker: &ReadinessBlocker, build: Option<&str>) -> bool {
    use ReadinessBlocker::*;
    match blocker {
        SpindleMaxMismatch { .. }
        | NonZeroSpindleMinimum { .. }
        | LaserModeDisabled
        | HomingDisabled
        | HomingProfileNotConfigured
        | ManualPositioningRequired { .. }
        | StartupBlockConfigured { .. }
        | ReportUnitsInches => true,
        UnsupportedBuild { observed } => build == Some(observed.as_str()),
        Incomplete(_)
        | LaserPowerNotZero
        | NonZeroG92Offset
        | ParserModeMismatch { .. }
        | NotIdle { .. }
        | ReceiveCapacityTooSmall { .. }
        | StaleConnection
        | ProfileChanged
        | NonFiniteOffset { .. }
        | UnverifiedWorkOffset { .. }
        | Toocaa { .. }
        | MalformedResponse { .. }
        | CommunicationFailure { .. }
        | TimedOut { .. } => false,
    }
}
pub(super) fn reason(ctx: &egui::Context, blocker: &ReadinessBlocker) -> String {
    use ReadinessBlocker::*;
    let (key, values) = match blocker {
        Incomplete(_) => ("incomplete", vec![]),
        UnsupportedBuild { .. } => ("unsupported", vec![]),
        SpindleMaxMismatch {
            profile,
            controller,
        } => (
            "power",
            vec![
                ("profile", profile.to_string()),
                ("controller", controller.to_string()),
            ],
        ),
        NonZeroSpindleMinimum { .. } => ("minimum", vec![]),
        LaserModeDisabled => ("laser", vec![]),
        HomingDisabled => ("homing", vec![]),
        HomingProfileNotConfigured => ("home_profile", vec![]),
        ManualPositioningRequired { controller } => {
            ("manual", vec![("controller", controller.clone())])
        }
        LaserPowerNotZero => ("output", vec![]),
        NonZeroG92Offset => ("offset", vec![]),
        StartupBlockConfigured { index } => ("startup", vec![("index", index.to_string())]),
        ReportUnitsInches => ("units", vec![]),
        ParserModeMismatch { expected } => ("parser", vec![("mode", expected.clone())]),
        NotIdle { observed } => ("state", vec![("state", observed.clone())]),
        ReceiveCapacityTooSmall { .. } => ("buffer", vec![]),
        StaleConnection => ("stale", vec![]),
        ProfileChanged => ("profile", vec![]),
        NonFiniteOffset { offset, axis } => (
            "nonfinite_offset",
            vec![
                ("offset", format!("{offset:?}")),
                ("axis", format!("{axis:?}")),
            ],
        ),
        UnverifiedWorkOffset { axis, reason } => {
            use crate::machine::WorkOffsetFailure::*;
            let key = match reason {
                ConnectionLost => "wco_lost",
                Missing => "wco_missing",
                InvalidStatus => "wco_invalid",
                Prerequisites => "wco_prerequisites",
                Conflict(_) => "wco_conflict",
            };
            let mut values = vec![("axis", format!("{axis:?}"))];
            if let Conflict(other) = reason {
                values.push(("other", format!("{other:?}")));
            }
            (key, values)
        }

        Toocaa { query, fault } => {
            use crate::machine::ToocaaFault::*;
            let phase = query.map_or_else(
                || localization::text(ctx, "controller.nova.async"),
                |kind| kind.command().trim_end().to_owned(),
            );
            let (label, code) = match fault {
                CoverOpen => ("controller.nova.cover", "LD".to_owned()),
                Alarm(code) => (
                    match *code {
                        "L2" => "controller.nova.fire",
                        "L3" => "controller.nova.heat",
                        "M2" => "controller.nova.tilt",
                        _ => "controller.nova.alarm",
                    },
                    (*code).to_owned(),
                ),
                Exception(code) => ("controller.nova.error", format!("ER {code}")),
                ChildLock => ("controller.nova.lock", "".to_owned()),
                Identity => ("controller.nova.unknown", "F1".to_owned()),
                Status => ("controller.nova.unknown", "F2".to_owned()),
                Invalid => ("controller.nova.unknown", "FF".to_owned()),
            };
            return localization::text_with(ctx, label, &[("phase", phase), ("code", code)]);
        }
        MalformedResponse { detail, .. } if detail == "Missing GRBL buffer capacities" => {
            ("missing_capacity", vec![])
        }
        MalformedResponse { .. } => ("invalid", vec![]),
        CommunicationFailure { issue, .. } => {
            let (summary, _) = super::super::machine_status::issue_keys(*issue);
            return localization::text(ctx, summary);
        }
        TimedOut { query } => {
            return localization::text(
                ctx,
                super::super::machine_status::observation_timeout_key(*query),
            );
        }
    };
    localization::text_with(ctx, &format!("controller.reason.{key}"), &values)
}
pub(super) fn observed_firmware(
    status: &RuntimeStatus,
) -> Option<crate::machine::ControllerDialect> {
    let checking = matches!(
        status.state,
        RuntimeState::Connecting | RuntimeState::Observing
    );
    let stale = status.readiness_blockers.iter().any(|b| {
        matches!(
            b,
            ReadinessBlocker::StaleConnection | ReadinessBlocker::ProfileChanged
        )
    });
    let rejected_identity = status.readiness_blockers.iter().any(|b| {
        if let ReadinessBlocker::UnsupportedBuild { observed } = b {
            status.observation.as_ref().is_some_and(|o| {
                o.build
                    .creality_build
                    .as_deref()
                    .unwrap_or(&o.build.version)
                    != observed
            })
        } else {
            false
        }
    });
    // Recovery explains the previous coherent cause, not the pending verification.
    if (checking && status.fault_recovery.is_none()) || stale || rejected_identity {
        None
    } else {
        status
            .observation
            .as_ref()
            .and_then(|o| o.detected_firmware())
    }
}
fn present(
    ctx: &egui::Context,
    status: &RuntimeStatus,
    profile_matches: bool,
    live: bool,
) -> ControllerPresentation {
    if !profile_matches {
        return ControllerPresentation {
            profile_changed: true,
            reasons: vec![reason(ctx, &ReadinessBlocker::ProfileChanged)],
            ..Default::default()
        };
    }
    let checking = matches!(
        status.state,
        RuntimeState::Connecting | RuntimeState::Observing
    );
    let firmware = if checking {
        None
    } else {
        observed_firmware(status)
    };
    let historical = !live
        || matches!(
            status.state,
            RuntimeState::Error
                | RuntimeState::Alarm
                | RuntimeState::Uncertain
                | RuntimeState::Diagnostics
                | RuntimeState::Disconnected
        );
    let identity = Some(match firmware {
        Some(firmware) => localization::text_with(
            ctx,
            if historical {
                "controller.firmware_last"
            } else {
                "controller.firmware"
            },
            &[("controller", firmware_label(ctx, firmware.key()))],
        ),
        None => localization::text(
            ctx,
            if checking {
                "controller.checking"
            } else {
                "controller.unverified"
            },
        ),
    });
    ControllerPresentation {
        identity,
        configuration_required: matches!(
            status.state,
            RuntimeState::Error | RuntimeState::NotReady
        ) && !status.readiness_blockers.is_empty()
            && status.readiness_blockers.iter().all(|b| {
                configuration(
                    b,
                    firmware.and(status.observation.as_ref()).map(|o| {
                        o.build
                            .creality_build
                            .as_deref()
                            .unwrap_or(&o.build.version)
                    }),
                )
            }),
        reasons: status
            .readiness_blockers
            .iter()
            .map(|b| reason(ctx, b))
            .collect(),
        profile_changed: false,
    }
}
impl MachineUi {
    pub(super) fn controller_presentation(&self, ctx: &egui::Context) -> ControllerPresentation {
        self.runtime
            .as_ref()
            .map(|r| {
                present(
                    ctx,
                    r.status(),
                    self.active() == Some(r.profile()),
                    r.connection_alive() && !r.disconnect_requested() && !r.communication_stalled(),
                )
            })
            .unwrap_or_default()
    }
    pub(super) fn controller_status_override(
        &self,
        ctx: &egui::Context,
    ) -> Option<super::super::machine_status::StatusPresentation> {
        status_override(
            ctx,
            self.runtime.as_ref()?.status(),
            self.controller_presentation(ctx),
        )
    }
}
fn status_override(
    ctx: &egui::Context,
    status: &RuntimeStatus,
    view: ControllerPresentation,
) -> Option<super::super::machine_status::StatusPresentation> {
    if status.fault_recovery.is_some()
        || !matches!(
            status.state,
            RuntimeState::Ready
                | RuntimeState::Complete
                | RuntimeState::NeedsHome
                | RuntimeState::Error
                | RuntimeState::NotReady
        )
        || (view.profile_changed
            && status.state == RuntimeState::Error
            && !present(ctx, status, true, false).configuration_required
            && status.communication_issue.is_none())
    {
        return None;
    }
    if !view.configuration_required && !view.profile_changed {
        return None;
    }
    Some(super::super::machine_status::StatusPresentation {
        summary: localization::text(
            ctx,
            if view.profile_changed {
                "controller.profile_changed"
            } else if status.state == RuntimeState::NotReady {
                "connection.not_ready"
            } else {
                "controller.configure"
            },
        ),
        guidance: Some(if view.configuration_required {
            localization::text(
                ctx,
                if status.state == RuntimeState::NotReady {
                    "controller.configuration_help_connected"
                } else {
                    "controller.configuration_help"
                },
            ) + "\n"
                + &view.reasons.join("\n")
        } else {
            view.reasons.join("\n")
        }),
        detail: (!view.profile_changed).then(|| status.message.clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::ObservationKind;

    fn fixture() -> (Studio, egui::Context) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let profile = MachineProfile {
            id: "presentation553".into(),
            name: "Virtual presentation".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115200,
            workspace_mm: [400., 400.],
            s_max: 1000,
            version_prefix: "1.1h".into(),
            coordinate_mode: CoordinateMode::DeclaredBounds,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        };
        app.machine_ui.catalog.profiles = vec![profile.clone()];
        app.machine_ui.catalog.active_profile = Some(profile.id.clone());
        app.machine_ui.runtime = Some(RuntimeHandle::connect_virtual(profile).unwrap());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while app.machine_ui.runtime.as_mut().unwrap().poll().state != RuntimeState::Ready {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        (app, ctx)
    }
    #[test]
    fn controller553_known_identity_is_independent_of_configuration_and_link_lifetime() {
        let (app, ctx) = fixture();
        let original = app.machine_ui.runtime.as_ref().unwrap().status();
        for (locale, known, historical) in [
            (
                localization::UiLocale::English,
                "Firmware: GRBL",
                "Last recognized firmware:",
            ),
            (
                localization::UiLocale::Italian,
                "Firmware: GRBL",
                "Ultimo firmware riconosciuto:",
            ),
        ] {
            localization::set_locale(&ctx, locale);
            for state in [
                RuntimeState::Ready,
                RuntimeState::Running,
                RuntimeState::Holding,
            ] {
                let mut status = original.clone();
                status.state = state;
                let view = present(&ctx, &status, true, true);
                assert!(view.identity.unwrap().starts_with(known));
                assert!(!view.configuration_required);
            }
            for blocker in [
                ReadinessBlocker::LaserModeDisabled,
                ReadinessBlocker::SpindleMaxMismatch {
                    profile: 1000,
                    controller: 255,
                },
            ] {
                let mut status = original.clone();
                status.state = RuntimeState::Error;
                status.readiness_blockers = vec![blocker];
                for live in [false, true] {
                    let view = present(&ctx, &status, true, live);
                    assert!(view.identity.unwrap().starts_with(historical));
                    assert!(view.configuration_required);
                    assert!(!view.reasons[0].contains("[missing:"));
                }
            }
        }
    }
    #[test]
    fn controller553_partial_and_mixed_failures_never_claim_configuration_is_sufficient() {
        let (app, ctx) = fixture();
        localization::set_locale(&ctx, localization::UiLocale::English);
        let mut status = app.machine_ui.runtime.as_ref().unwrap().status().clone();
        status.state = RuntimeState::Error;
        status.readiness_blockers = vec![
            ReadinessBlocker::LaserModeDisabled,
            ReadinessBlocker::TimedOut {
                query: ObservationKind::Status,
            },
        ];
        let view = present(&ctx, &status, true, false);
        assert!(!view.configuration_required);
        assert_eq!(view.reasons.len(), 2);
        // Previous coherent identity is historical, never proof of current readiness.
        assert!(view
            .identity
            .unwrap()
            .starts_with("Last recognized firmware:"));
        status.observation = None;
        status.message = "Grbl 1.1h ['$' for help]".into();
        assert_eq!(
            present(&ctx, &status, true, false).identity.as_deref(),
            Some("Firmware: not verified")
        );
        status.state = RuntimeState::Observing;
        assert_eq!(
            present(&ctx, &status, true, true).identity.as_deref(),
            Some("Firmware: verification in progress")
        );
    }
    #[test]
    fn controller553_same_id_profile_edits_hide_previous_facts_without_document_changes() {
        let (mut app, ctx) = fixture();
        localization::set_locale(&ctx, localization::UiLocale::English);
        let doc = app.doc.clone();
        let original = app.machine_ui.catalog.profiles[0].clone();
        assert!(app
            .machine_ui
            .controller_presentation(&ctx)
            .identity
            .is_some());
        for change_port in [true, false] {
            app.machine_ui.catalog.profiles[0] = original.clone();
            if change_port {
                app.machine_ui.catalog.profiles[0].serial_port = "different port".into();
            } else {
                app.machine_ui.catalog.profiles[0].s_max = 255;
            }
            let view = app.machine_ui.controller_presentation(&ctx);
            assert!(view.profile_changed);
            assert!(view.identity.is_none());
            assert_eq!(
                app.machine_ui.runtime.as_ref().unwrap().profile(),
                &original
            );
            let presentation = app.machine_ui.controller_status_override(&ctx).unwrap();
            assert!(!presentation.summary.is_empty());
            assert!(presentation.detail.is_none());
            ctx.enable_accesskit();
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.machine_diagnostics(ui, ctx));
                },
            );
            assert!(output.platform_output.accesskit_update.is_some());
            let text = output
                .shapes
                .iter()
                .filter_map(|shape| {
                    if let egui::Shape::Text(text) = &shape.shape {
                        Some(text.galley.text())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(text.contains(&presentation.summary), "{text}");
            assert!(
                !text.contains("Firmware:") && !text.contains("GRBL "),
                "{text}"
            );
        }
        assert_eq!(app.doc, doc);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn controller553_incoherent_build_and_stale_observation_are_unverified() {
        let (app, ctx) = fixture();
        localization::set_locale(&ctx, localization::UiLocale::English);
        let mut status = app.machine_ui.runtime.as_ref().unwrap().status().clone();
        status.state = RuntimeState::Error;
        status.observation.as_mut().unwrap().build.version = "unknown".into();
        status.readiness_blockers = vec![ReadinessBlocker::UnsupportedBuild {
            observed: "unknown".into(),
        }];
        let view = present(&ctx, &status, true, false);
        assert_eq!(view.identity.as_deref(), Some("Firmware: not verified"));
        assert!(!view.configuration_required);
        status.readiness_blockers = vec![ReadinessBlocker::StaleConnection];
        assert_eq!(
            present(&ctx, &status, true, false).identity.as_deref(),
            Some("Firmware: not verified")
        );
    }
    #[test]
    fn controller553_old_identity_never_turns_identity_change_into_configuration() {
        let (app, ctx) = fixture();
        localization::set_locale(&ctx, localization::UiLocale::English);
        let mut status = app.machine_ui.runtime.as_ref().unwrap().status().clone();
        status.state = RuntimeState::Error;
        let version = status.observation.as_ref().unwrap().build.version.clone();
        status.readiness_blockers = vec![ReadinessBlocker::UnsupportedBuild { observed: version }];
        assert!(present(&ctx, &status, true, false).configuration_required);
        status.readiness_blockers = vec![ReadinessBlocker::UnsupportedBuild {
            observed: "controller identity changed during verification: new build".into(),
        }];
        let view = present(&ctx, &status, true, false);
        assert!(!view.configuration_required);
        assert_eq!(view.identity.as_deref(), Some("Firmware: not verified"));
        assert!(status_override(&ctx, &status, view).is_none());
    }
    #[test]
    fn controller553_profile_warning_cannot_hide_fault_recovery_or_stall() {
        let (app, ctx) = fixture();
        let original = app.machine_ui.runtime.as_ref().unwrap().status();
        assert!(status_override(&ctx, original, present(&ctx, original, false, true)).is_some());
        for state in [
            RuntimeState::Alarm,
            RuntimeState::Uncertain,
            RuntimeState::Diagnostics,
            RuntimeState::Error,
            RuntimeState::Running,
            RuntimeState::Holding,
            RuntimeState::Stopping,
            RuntimeState::Homing,
            RuntimeState::Jogging,
            RuntimeState::Disconnected,
        ] {
            let mut status = original.clone();
            status.state = state;
            assert!(status_override(&ctx, &status, present(&ctx, &status, false, true)).is_none());
        }
        let mut status = original.clone();
        status.state = RuntimeState::Error;
        status.readiness_blockers = vec![ReadinessBlocker::SpindleMaxMismatch {
            profile: 1000,
            controller: 255,
        }];
        let corrected_profile =
            status_override(&ctx, &status, present(&ctx, &status, false, false)).unwrap();
        assert!(corrected_profile.detail.is_none());
        status = original.clone();
        status.fault_recovery = Some(crate::machine::FaultRecovery::Verified);
        assert!(status_override(&ctx, &status, present(&ctx, &status, false, true)).is_none());
        status.fault_recovery = None;
        status.message = "Machine communication call stalled: synthetic".into();
        assert!(status_override(&ctx, &status, present(&ctx, &status, false, true)).is_some());
        status.state = RuntimeState::Uncertain;
        assert!(status_override(&ctx, &status, present(&ctx, &status, false, true)).is_none());
    }
    #[test]
    fn nova825_connection_identifies_the_step_and_alarm_in_both_catalogs() {
        let ctx = egui::Context::default();
        for (locale, label) in [
            (localization::UiLocale::Italian, "fiamma"),
            (localization::UiLocale::English, "flame"),
        ] {
            localization::set_locale(&ctx, locale);
            let text = reason(
                &ctx,
                &ReadinessBlocker::Toocaa {
                    query: Some(ObservationKind::Settings),
                    fault: crate::machine::ToocaaFault::Alarm("L2"),
                },
            );
            assert!(
                text.contains("$$") && text.contains("L2") && text.to_lowercase().contains(label),
                "{text}"
            );
        }
    }

    #[test]
    fn controller553_all_typed_reasons_are_localized_in_both_catalogs() {
        use ReadinessBlocker::*;
        let ctx = egui::Context::default();
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            for blocker in [
                Incomplete(ObservationKind::Build),
                UnsupportedBuild {
                    observed: "unknown".into(),
                },
                SpindleMaxMismatch {
                    profile: 1000,
                    controller: 255,
                },
                NonZeroSpindleMinimum { observed: 1 },
                LaserModeDisabled,
                HomingDisabled,
                HomingProfileNotConfigured,
                ManualPositioningRequired {
                    controller: "test".into(),
                },
                LaserPowerNotZero,
                NonZeroG92Offset,
                StartupBlockConfigured { index: 1 },
                ReportUnitsInches,
                ParserModeMismatch {
                    expected: "G21".into(),
                },
                NotIdle {
                    observed: "Hold".into(),
                },
                ReceiveCapacityTooSmall { observed: 1 },
                StaleConnection,
                ProfileChanged,
                MalformedResponse {
                    query: ObservationKind::Settings,
                    detail: "test".into(),
                },
                TimedOut {
                    query: ObservationKind::Status,
                },
            ] {
                let text = reason(&ctx, &blocker);
                assert!(
                    !text.is_empty() && !text.contains("[missing:") && !text.contains('{'),
                    "{text}"
                );
            }
        }
    }
    #[test]
    fn codes554_unverified_observations_never_supply_family_specific_meanings() {
        let (app, ctx) = fixture();
        localization::set_locale(&ctx, localization::UiLocale::English);
        let original = app.machine_ui.runtime.as_ref().unwrap().status().clone();
        for blocker in [
            ReadinessBlocker::StaleConnection,
            ReadinessBlocker::ProfileChanged,
            ReadinessBlocker::UnsupportedBuild {
                observed: "controller identity changed during verification: other".into(),
            },
        ] {
            let mut status = original.clone();
            status.state = RuntimeState::Alarm;
            status.readiness_blockers = vec![blocker];
            let firmware = observed_firmware(&status);
            assert!(firmware.is_none());
            let explanation = super::super::super::controller_errors::explain(
                &ctx,
                firmware,
                crate::machine::ControllerCode::from_record("ALARM:10"),
            )
            .unwrap();
            assert!(explanation.guidance.starts_with("No specific explanation"));
        }
    }
    #[test]
    fn codes554_recovery_keeps_cause_identity_while_current_verification_is_pending() {
        let (app, ctx) = fixture();
        localization::set_locale(&ctx, localization::UiLocale::English);
        let mut status = app.machine_ui.runtime.as_ref().unwrap().status().clone();
        status.state = RuntimeState::Observing;
        status.fault_recovery = Some(crate::machine::FaultRecovery::Checking);
        assert_eq!(
            observed_firmware(&status).map(crate::machine::ControllerDialect::key),
            Some("1.1h")
        );
        assert_eq!(
            present(&ctx, &status, true, true).identity.as_deref(),
            Some("Firmware: verification in progress")
        );
    }
}

#[cfg(test)]
mod port556_tests {
    use super::*;
    #[test]
    fn ports556_transport_blockers_are_not_invalid_controller_responses() {
        let ctx = egui::Context::default();
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            let blocker = ReadinessBlocker::CommunicationFailure {
                query: crate::machine::ObservationKind::Offsets,
                issue: crate::machine::CommunicationIssue::Port(crate::machine::PortError::Read),
                detail: "Controller port read failed: driver".into(),
            };
            assert_eq!(
                reason(&ctx, &blocker),
                localization::text(&ctx, "machine.port_read_failed")
            );
            let blocker = ReadinessBlocker::MalformedResponse {
                query: crate::machine::ObservationKind::Offsets,
                detail: "controller returned invalid data".into(),
            };
            assert_eq!(
                reason(&ctx, &blocker),
                localization::text(&ctx, "controller.reason.invalid")
            );
            for detail in [
                "Controller port read failed: driver",
                "Controller port open failed: [serial-open:not-found] Cannot open x: driver",
                "Malformed Build observation: Controller port read failed: driver",
            ] {
                let blocker = ReadinessBlocker::MalformedResponse {
                    query: crate::machine::ObservationKind::Offsets,
                    detail: detail.into(),
                };
                assert_eq!(
                    reason(&ctx, &blocker),
                    localization::text(&ctx, "controller.reason.invalid")
                );
            }
        }
    }
}
