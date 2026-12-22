//! Independent protocol fixtures, distinct from the in-process virtual controller.
use super::*;
use crate::machine::GrblSession;
use serde::Deserialize;
#[derive(Clone, Deserialize)]
struct Fixture {
    provenance: String,
    source: String,
    release: String,
    stages: Vec<Stage>,
}
#[derive(Clone, Deserialize)]
struct Stage {
    query: String,
    reply: String,
}
fn fixture(release: &str) -> Fixture {
    serde_json::from_str(match release {
        "1.1f" => include_str!("../../tests/fixtures/firmware/grbl-1.1f.json"),
        "1.1h" => include_str!("../../tests/fixtures/firmware/grbl-1.1h.json"),
        _ => unreachable!(),
    })
    .unwrap()
}
fn replay(fixture: &Fixture, read_fragment: usize, write_fragment: usize) -> ObservationSession {
    replay_from(
        ObservationSession::initial(),
        fixture,
        read_fragment,
        write_fragment,
    )
}
fn replay_from(
    mut session: ObservationSession,
    fixture: &Fixture,
    read_fragment: usize,
    write_fragment: usize,
) -> ObservationSession {
    for stage in &fixture.stages {
        let mut tx = vec![];
        while let Some(bytes) = session.next_write() {
            let count = bytes.len().min(write_fragment);
            tx.extend_from_slice(&bytes[..count]);
            session.written(count).unwrap();
        }
        assert_eq!(tx, stage.query.as_bytes(), "query before {}", stage.reply);
        for bytes in stage.reply.as_bytes().chunks(read_fragment) {
            session.feed(bytes);
        }
        if session.failure().is_some() {
            break;
        }
    }
    session
}
fn profile(release: &str) -> MachineProfile {
    serde_json::from_str(&format!(r#"{{"id":"conformance","name":"Protocol fixture","serial_port":"virtual://grbl","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"{release}","coordinate_mode":"ManualPositioning"}}"#)).unwrap()
}

#[test]
fn automatic_profile_roundtrip_preserves_all_physical_settings() {
    let automatic = profile("auto");
    automatic.validate().unwrap();
    let encoded = serde_json::to_vec(&automatic).unwrap();
    let decoded: MachineProfile = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(decoded, automatic);
    let fixed = profile("1.1h");
    fixed.validate().unwrap();
    let mut changed = fixed.clone();
    changed.version_prefix = "auto".into();
    assert_eq!(changed, automatic);
}

#[test]
fn automatic_controller_reuses_the_five_explicit_observation_paths() {
    let cases = [
        ("1.1f", fixture("1.1f")),
        ("1.1h", fixture("1.1h")),
        (
            "creality-falcon2-pro",
            serde_json::from_str(include_str!(
                "../../tests/fixtures/firmware/creality-falcon2-pro.json"
            ))
            .unwrap(),
        ),
        ("grblhal-xyz", grblhal_laser_fixture()),
        (
            "fluidnc-laser",
            serde_json::from_str(include_str!(
                "../../tests/fixtures/firmware/fluidnc-laser.json"
            ))
            .unwrap(),
        ),
    ];
    for (fixed, fixture) in cases {
        for (read, write) in [(1, 1), (7, 2), (512, 8)] {
            let observed = replay_from(
                ObservationSession::for_profile(&profile("auto")),
                &fixture,
                read,
                write,
            )
            .finish(7, 42)
            .unwrap();
            assert!(
                observed.blockers(&profile("auto"), 7).is_empty(),
                "{fixed}: {:?}",
                observed.blockers(&profile("auto"), 7)
            );
            assert!(observed.blockers(&profile(fixed), 7).is_empty());
        }
    }
}
#[test]
fn documented_f_h_roundtrips_preserve_basis_across_read_and_write_fragmentation() {
    for release in ["1.1f", "1.1h"] {
        let fixture = fixture(release);
        assert!(fixture.source.starts_with("https://github.com/gnea/grbl/"));
        assert!(fixture.provenance.starts_with("Synthetic"));
        for read in [1, 2, 7, 31, 512] {
            for write in [1, 2, 8] {
                let observed = replay(&fixture, read, write).finish(7, 42).unwrap();
                assert!(observed.blockers(&profile(&fixture.release), 7).is_empty());
                assert_eq!(observed.coordinate_basis.wco_mm(), [12.5, -8.25, 0.]);
                assert!(observed
                    .blockers(&profile(release), 8)
                    .contains(&ReadinessBlocker::StaleConnection));
            }
        }
    }
}
#[test]
fn release_lookalikes_and_banner_build_disagreement_never_authorize_operation() {
    for value in [
        "1.1hacked",
        "1.1h.",
        "1.1h.20190825x",
        "1.1f.nan",
        "1.1e",
        "1.3a",
        "0.9j",
    ] {
        let mut fixture = fixture("1.1h");
        fixture.stages[0].reply = format!("Grbl {value} ['$' for help]\n");
        assert!(replay(&fixture, 1, 1).failure().is_some(), "{value}");
    }
    let mut fixture = fixture("1.1h");
    fixture.stages[1].reply = "[VER:1.1f.20170801:]\n[OPT:V,15,128]\nok\n".into();
    let observed = replay(&fixture, 1, 1).finish(7, 42).unwrap();
    for release in ["1.1f", "1.1h"] {
        assert!(observed
            .blockers(&profile(release), 7)
            .iter()
            .any(|b| matches!(b, ReadinessBlocker::UnsupportedBuild { .. })));
    }
}
#[test]
fn nonfinite_falcon_offsets_identify_the_record_and_axis_for_every_fragment_size() {
    // The anomalous value is from the public Falcon2 Pro transcript recorded in
    // the owning task; other stages are synthetic, not a complete device capture.
    let mut fixture = fixture("1.1f");
    fixture.stages[1].reply = "[VER:1.1f.20220810:]\n[OPT:VHL,127,65536]\n[software versions: CV50-Pro-MASTER-Release V1.0.0 20231129-1024]\nok\n".into();
    use crate::machine::{OffsetAxis, OffsetRecord};
    for (offset, label) in [(OffsetRecord::G54, "G54"), (OffsetRecord::G92, "G92")] {
        for (index, axis) in [OffsetAxis::X, OffsetAxis::Y, OffsetAxis::Z]
            .into_iter()
            .enumerate()
        {
            let mut coordinates = ["1.619"; 3];
            coordinates[index] = "-nan";
            fixture.stages[4].reply =
                format!("[{label}:{}]\n[TLO:0.000]\nok\n", coordinates.join(","));
            for fragment in [1, 2, 7, 512] {
                let session = replay(&fixture, fragment, 1);
                assert_eq!(
                    session.failure(),
                    Some(&if offset == OffsetRecord::G54 {
                        ReadinessBlocker::UnverifiedWorkOffset {
                            axis,
                            reason: WorkOffsetFailure::Prerequisites,
                        }
                    } else {
                        ReadinessBlocker::NonFiniteOffset { offset, axis }
                    })
                );
                assert!(session.finish(7, 42).is_err());
            }
        }
    }
}

#[test]
fn finite_creality_transcript_cannot_enter_the_upstream_grbl_motion_path() {
    let mut fixture = fixture("1.1f");
    fixture.stages[1].reply = "[VER:1.1f.20220810:]\n[OPT:VHL,127,65536]\n[software versions: CV50-Pro-MASTER-Release V1.0.0 20231129-1024]\nok\n".into();
    let observed = replay(&fixture, 2, 1).finish(7, 42).unwrap();
    assert!(observed.blockers(&profile("1.1f"), 7).iter().any(|blocker|
        matches!(blocker, ReadinessBlocker::UnsupportedBuild { observed } if observed.contains("CV50-Pro-MASTER-Release"))
    ));
}

#[test]
fn extended_firmware_build_reports_stop_before_upstream_capability_queries() {
    for (family, source) in [
        (
            "grblHAL",
            include_str!("../../tests/fixtures/firmware/grblhal-simulator-stock.json"),
        ),
        (
            "FluidNC",
            include_str!("../../tests/fixtures/firmware/fluidnc-build.json"),
        ),
    ] {
        for banner in [true, false] {
            for chunk in [1, 7, 512] {
                let fixture: Fixture = serde_json::from_str(source).unwrap();
                let mut session = ObservationSession::initial();
                if banner {
                    let boot = &fixture.stages[0].reply;
                    // The stock simulator reports an EEPROM error on first boot.
                    // Check the refusal and the separate clean-boot identity boundary.
                    let banner = if let Some(clean) = boot.strip_prefix("error:7\r\n") {
                        let mut failed = ObservationSession::initial();
                        for fragment in boot.as_bytes().chunks(chunk) {
                            failed.feed(fragment);
                        }
                        assert!(
                            matches!(failed.failure(), Some(ReadinessBlocker::MalformedResponse {
                            query: ObservationKind::Build, detail
                        }) if detail == "error:7")
                        );
                        assert!(failed.next_write().is_none());
                        clean
                    } else {
                        boot
                    };
                    for fragment in banner.as_bytes().chunks(chunk) {
                        session.feed(fragment);
                    }
                } else {
                    session.probe_running_controller();
                }
                for remaining in [b"$I\n".as_slice(), b"I\n", b"\n"] {
                    assert_eq!(
                        session.next_write(),
                        Some(remaining),
                        "{family} banner={banner}"
                    );
                    session.written(1).unwrap();
                }
                for fragment in fixture.stages[1].reply.as_bytes().chunks(chunk) {
                    session.feed(fragment);
                }
                assert!(
                    matches!(session.failure(), Some(ReadinessBlocker::UnsupportedBuild { observed }) if observed.contains(family))
                );
                assert!(session.next_write().is_none());
            }
        }
    }
}

#[test]
fn extended_build_identity_rejects_conflicts_and_does_not_match_metadata_mentions() {
    for (records, expected) in [
        ("[FIRMWARE:grblHAL]\n[VER:3.4 FluidNC v3.4.8:]\n", true),
        ("[FIRMWARE:grblHAL]\n[FIRMWARE:grblHAL]\n", true),
        (
            "[FIRMWARE:grblHAL]\n[software versions: CV50-Pro-MASTER-Release V1.0.0]\n",
            true,
        ),
        (
            "[MSG:INFO: documentation mentions FluidNC and grblHAL]\n",
            false,
        ),
        // An unknown identity is stronger than descriptive text. Fail closed.
        ("[FIRMWARE:grblHAL-lookalike]\n", true),
    ] {
        let mut session = ObservationSession::initial();
        session.probe_running_controller();
        assert_eq!(session.next_write(), Some(b"$I\n".as_slice()));
        session.written(3).unwrap();
        session.feed(format!("{records}[OPT:V,15,128]\n[VER:1.1f.20170801:]\nok\n").as_bytes());
        if expected {
            assert!(matches!(
                session.failure(),
                Some(ReadinessBlocker::MalformedResponse {
                    query: ObservationKind::Build,
                    ..
                })
            ));
            assert!(session.next_write().is_none());
        } else {
            assert!(session.failure().is_none());
            assert_eq!(session.next_write(), Some(b"$$\n".as_slice()));
        }
    }
}

fn grblhal_laser_fixture() -> Fixture {
    let mut fixture: Fixture = serde_json::from_str(include_str!(
        "../../tests/fixtures/firmware/grblhal-simulator-laser.json"
    ))
    .unwrap();
    fixture.stages.retain(|stage| stage.query != "$N\n");
    fixture
}

#[test]
fn grblhal_xyz_profile_accepts_pinned_laser_simulator_observation() {
    let profile = profile("grblhal-xyz");
    profile.validate().unwrap();
    let fixture = grblhal_laser_fixture();
    let observed = replay_from(ObservationSession::for_profile(&profile), &fixture, 7, 1)
        .finish(7, 42)
        .unwrap();
    assert!(observed.blockers(&profile, 7).is_empty());
}

#[test]
fn grblhal_xyz_rejects_capability_and_power_mismatches() {
    let profile = profile("grblhal-xyz");
    for (command, old, new, kind) in [
        ("$I\n", "3:XYZ", "3:XYA", ObservationKind::Build),
        ("$I\n", "RT+", "RT-", ObservationKind::Build),
        ("$I\n", "1024,3,0", "1024,3,1", ObservationKind::Build),
        ("$SPINDLESH\n", "*DLRV", "*DRV", ObservationKind::Spindle),
        (
            "$SPINDLESH\n",
            "0.0,1000.0",
            "0.0,900.0",
            ObservationKind::Spindle,
        ),
        ("$G\n", " T0 ", " T1 ", ObservationKind::Parser),
        ("$#\n", "[TLO:0.000", "[TLO:0.100", ObservationKind::Offsets),
        ("$#\n", "[TLO:0.000", "[TLO:nan", ObservationKind::Offsets),
    ] {
        let mut fixture = grblhal_laser_fixture();
        let stage = fixture
            .stages
            .iter_mut()
            .find(|stage| stage.query == command)
            .unwrap();
        assert!(stage.reply.contains(old));
        stage.reply = stage.reply.replace(old, new);
        let session = replay_from(ObservationSession::for_profile(&profile), &fixture, 1, 1);
        if new == "[TLO:nan" {
            assert_eq!(
                session.failure(),
                Some(&ReadinessBlocker::NonFiniteOffset {
                    offset: crate::machine::OffsetRecord::Tlo,
                    axis: crate::machine::OffsetAxis::X,
                })
            );
        } else {
            assert!(
                matches!(session.failure(), Some(ReadinessBlocker::MalformedResponse { query, .. }) if *query == kind),
                "{command} {new}: {:?}",
                session.failure()
            );
        }
        assert!(session.next_write().is_none());
    }
}

#[test]
fn fluidnc_laser_profile_qualifies_documented_readonly_configuration() {
    let profile = profile("fluidnc-laser");
    profile.validate().unwrap();
    let fixture: Fixture = serde_json::from_str(include_str!(
        "../../tests/fixtures/firmware/fluidnc-laser.json"
    ))
    .unwrap();
    let observed = replay_from(ObservationSession::for_profile(&profile), &fixture, 1, 1)
        .finish(7, 42)
        .unwrap();
    assert!(observed.blockers(&profile, 7).is_empty());
}

#[test]
fn fluidnc_configuration_rejects_ambiguous_power_and_automatic_macros() {
    let profile = profile("fluidnc-laser");
    for (old, new) in [
        ("1000=100.00%", "1000=50.00%"),
        ("0=0.00%", "0=nan%"),
        ("  tool_num: 0", "  tool_num: 1"),
        ("  startup_line0: ", "  startup_line0: M3 S1000"),
        ("  after_reset: ", "  after_reset: G0 X100"),
        ("report_inches: false", "report_inches: true"),
        (
            "Laser: ",
            "Laser: \r\n  tool_num: 0\r\n  speed_map: 0=0.00% 1000=100.00%\r\nLaser: ",
        ),
    ] {
        let mut fixture: Fixture = serde_json::from_str(include_str!(
            "../../tests/fixtures/firmware/fluidnc-laser.json"
        ))
        .unwrap();
        let stage = fixture
            .stages
            .iter_mut()
            .find(|stage| stage.query == "$CD\n")
            .unwrap();
        assert!(stage.reply.contains(old));
        stage.reply = stage.reply.replace(old, new);
        let session = replay_from(ObservationSession::for_profile(&profile), &fixture, 1, 1);
        assert!(
            matches!(
                session.failure(),
                Some(ReadinessBlocker::MalformedResponse {
                    query: ObservationKind::Configuration,
                    ..
                })
            ),
            "{new}: {:?}",
            session.failure()
        );
    }
}

#[test]
fn explicit_falcon_profile_accepts_valid_observed_capabilities_only() {
    let falcon = profile("creality-falcon2-pro");
    falcon.validate().unwrap();
    let fixture: Fixture = serde_json::from_str(include_str!(
        "../../tests/fixtures/firmware/creality-falcon2-pro.json"
    ))
    .unwrap();
    for read in [1, 7, 512] {
        let observed = replay_from(ObservationSession::for_profile(&falcon), &fixture, read, 1)
            .finish(7, 42)
            .unwrap();
        assert!(observed.blockers(&falcon, 7).is_empty());
        assert!(observed
            .blockers(&profile("1.1f"), 7)
            .iter()
            .any(|blocker| matches!(blocker, ReadinessBlocker::UnsupportedBuild { .. })));
    }
}

#[test]
fn falcon_rechecks_refuse_missing_signature_changed_release_and_missing_live_proof() {
    let falcon = profile("creality-falcon2-pro");
    let source = include_str!("../../tests/fixtures/firmware/creality-falcon2-pro.json");
    let baseline: Fixture = serde_json::from_str(source).unwrap();
    let previous = replay_from(ObservationSession::for_profile(&falcon), &baseline, 7, 1)
        .finish(7, 42)
        .unwrap();
    for (old, new) in [
        (
            "[software versions: CV50-Pro-MASTER-Release V1.0.0 20231129-1024]\r\n",
            "",
        ),
        ("1.1f.20220810", "1.1h.20190825"),
    ] {
        let mut fixture: Fixture = serde_json::from_str(source).unwrap();
        assert!(fixture.stages[1].reply.contains(old));
        fixture.stages[1].reply = fixture.stages[1].reply.replace(old, new);
        fixture.stages.remove(0);
        assert!(matches!(
            replay_from(ObservationSession::recheck(&previous), &fixture, 1, 1).finish(7, 42),
            Err(ReadinessBlocker::UnsupportedBuild { .. })
        ));
    }
    let mut fixture: Fixture = serde_json::from_str(source).unwrap();
    fixture.stages[4].reply = fixture.stages[4].reply.replace("12.500", "-nan");
    fixture.stages.remove(0);
    fixture.stages.last_mut().unwrap().reply = "<Idle|MPos:0,0,0>\n".into();
    let session = replay_from(ObservationSession::recheck(&previous), &fixture, 1, 1);
    assert!(!session.is_complete());
    assert_eq!(
        session.pending_offset_failure(),
        Some(ReadinessBlocker::UnverifiedWorkOffset {
            axis: OffsetAxis::X,
            reason: WorkOffsetFailure::Missing
        })
    );
    assert!(session.finish(7, 42).is_err());
}

/// 724: upstream 1.1g is served with the 1.1h rules. The transcript is the
/// retained 1.1h one with its release renamed; no real 1.1g report exists yet.
#[test]
fn upstream_1_1g_is_served_as_1_1h_and_larger_known_buffers_raise_the_credit() {
    let mut fixture = fixture("1.1h");
    for stage in &mut fixture.stages {
        stage.reply = stage.reply.replace("1.1h", "1.1g");
    }
    for expected in ["auto", "1.1h"] {
        let observed = replay_from(
            ObservationSession::for_profile(&profile(expected)),
            &fixture,
            1,
            1,
        )
        .finish(7, 42)
        .unwrap();
        assert!(observed.build.version.starts_with("1.1g"));
        assert_eq!(
            observed.detected_firmware(),
            Some(ControllerDialect::Grbl11h)
        );
        assert!(observed.blockers(&profile(expected), 7).is_empty());
    }
    let observed = replay(&fixture, 1, 1).finish(7, 42).unwrap();
    assert!(!observed.blockers(&profile("1.1f"), 7).is_empty());

    // Receive credit: one less than a known reported size, 127 otherwise.
    let line = b"G1 X1.000 Y1.000 S100\n";
    for (reported, credit) in [
        (128, 127),
        (254, 253),
        (255, 254),
        (256, 255),
        (200, 127),
        (1024, 127),
    ] {
        let mut observed = observed.clone();
        observed.build.rx_buffer_bytes = Some(reported);
        let mut session = crate::machine::GrblSession::new(profile("1.1h"), 5_000).unwrap();
        session.seed_controller_observation(&observed).unwrap();
        session
            .start(
                crate::machine::ExecutionSnapshot::from_bytes(std::sync::Arc::new(line.repeat(40)))
                    .unwrap(),
                0,
            )
            .unwrap();
        while let Some(pending) = session.next_write().unwrap() {
            if pending.kind != crate::machine::WriteKind::Ordinary {
                break;
            }
            session
                .advance_write(pending.kind, pending.bytes.len(), 1)
                .unwrap();
        }
        let reserved = session.progress().reserved_rx_bytes;
        assert_eq!(reserved, credit / line.len() * line.len(), "{reported}");
        assert!(reserved <= credit);
    }
    // Any build that is not plain upstream GRBL keeps the 127-byte bound.
    let mut vendor = observed.clone();
    vendor.build.rx_buffer_bytes = Some(255);
    vendor.build.creality_build = Some("CV50-Pro-MASTER-Release V1.0.0".into());
    assert_eq!(vendor.detected_firmware(), None);
    let mut session = crate::machine::GrblSession::new(profile("1.1h"), 5_000).unwrap();
    session.seed_controller_observation(&vendor).unwrap();
    session
        .start(
            crate::machine::ExecutionSnapshot::from_bytes(std::sync::Arc::new(line.repeat(40)))
                .unwrap(),
            0,
        )
        .unwrap();
    while let Some(pending) = session.next_write().unwrap() {
        if pending.kind != crate::machine::WriteKind::Ordinary {
            break;
        }
        session
            .advance_write(pending.kind, pending.bytes.len(), 1)
            .unwrap();
    }
    assert_eq!(
        session.progress().reserved_rx_bytes,
        127 / line.len() * line.len()
    );
}

#[test]
fn automatic_without_a_banner_uses_the_existing_single_readonly_probe() {
    for release in ["1.1f", "1.1h"] {
        let mut fixture = fixture(release);
        fixture.stages.remove(0);
        let mut session = ObservationSession::for_profile(&profile("auto"));
        session.probe_running_controller();
        let observed = replay_from(session, &fixture, 1, 1).finish(7, 42).unwrap();
        assert_eq!(
            observed.detected_firmware().map(ControllerDialect::key),
            Some(release)
        );
        assert!(observed.blockers(&profile("auto"), 7).is_empty());
    }
}

#[test]
fn automatic_rejects_conflicting_and_unidentified_extended_capabilities_before_settings() {
    for extra in [
        "[AXS:3:XYZ]\r\n[NEWOPT:RT+]\r\n",
        "[FIRMWARE:grblHAL]\r\n[software versions: CV50-Pro-MASTER-Release V1]\r\n",
        "[FIRMWARE:grblHAL]\r\n[FIRMWARE:grblHAL]\r\n",
    ] {
        let mut fixture = fixture("1.1f");
        fixture.stages[1].reply = fixture.stages[1]
            .reply
            .replace("ok\r\n", &format!("{extra}ok\r\n"));
        let session = replay_from(
            ObservationSession::for_profile(&profile("auto")),
            &fixture,
            1,
            1,
        );
        assert!(session.failure().is_some(), "{extra}");
        assert!(session.next_write().is_none());
    }
}

#[test]
fn automatic_keeps_physical_guards_and_reports_known_manual_positioning_requirements() {
    for source in [
        include_str!("../../tests/fixtures/firmware/grblhal-simulator-laser.json"),
        include_str!("../../tests/fixtures/firmware/fluidnc-laser.json"),
    ] {
        let mut fixture: Fixture = serde_json::from_str(source).unwrap();
        if fixture.stages[1].reply.contains("[FIRMWARE:grblHAL]") {
            fixture.stages.retain(|stage| stage.query != "$N\n");
        }
        let observed = replay_from(
            ObservationSession::for_profile(&profile("auto")),
            &fixture,
            7,
            2,
        )
        .finish(7, 42)
        .unwrap();
        let mut configured = profile("auto");
        configured.homing = HomingAssumption::ControllerConfigured;
        let blockers = observed.blockers(&configured, 7);
        assert!(blockers
            .iter()
            .any(|b| matches!(b, ReadinessBlocker::ManualPositioningRequired { .. })));
        assert!(!blockers
            .iter()
            .any(|b| matches!(b, ReadinessBlocker::UnsupportedBuild { .. })));
        let mut power = profile("auto");
        power.s_max += 1;
        assert!(observed
            .blockers(&power, 7)
            .iter()
            .any(|b| matches!(b, ReadinessBlocker::SpindleMaxMismatch { .. })));
        let mut units = observed.clone();
        units.settings.report_inches = true;
        assert!(units
            .blockers(&profile("auto"), 7)
            .contains(&ReadinessBlocker::ReportUnitsInches));
        let mut laser = observed.clone();
        laser.settings.laser_mode = false;
        assert!(laser
            .blockers(&profile("auto"), 7)
            .contains(&ReadinessBlocker::LaserModeDisabled));
        let mut offsets = observed.clone();
        offsets.coordinate_basis.g92_mm[0] = 1.;
        assert!(offsets
            .blockers(&profile("auto"), 7)
            .contains(&ReadinessBlocker::NonZeroG92Offset));
        let mut homing = observed.clone();
        homing.settings.homing_enabled = true;
        assert!(homing
            .blockers(&profile("auto"), 7)
            .iter()
            .any(|b| matches!(b, ReadinessBlocker::ManualPositioningRequired { .. })));
    }
}

#[test]
fn automatic_never_falls_back_for_unknown_or_disagreeing_releases() {
    for replacement in ["1.1hacked", "1.1f.20170801"] {
        let mut fixture = fixture("1.1h");
        fixture.stages[1].reply = fixture.stages[1]
            .reply
            .replace("1.1h.20190825", replacement);
        let observed = replay_from(
            ObservationSession::for_profile(&profile("auto")),
            &fixture,
            1,
            2,
        )
        .finish(7, 42)
        .unwrap();
        assert_eq!(observed.detected_firmware(), None);
        assert!(observed
            .blockers(&profile("auto"), 7)
            .iter()
            .any(|b| matches!(b, ReadinessBlocker::UnsupportedBuild { .. })));
    }
}

#[test]
fn automatic_rechecks_pin_the_initial_falcon_vendor_and_release() {
    let source = include_str!("../../tests/fixtures/firmware/creality-falcon2-pro.json");
    let fixture: Fixture = serde_json::from_str(source).unwrap();
    let previous = replay_from(
        ObservationSession::for_profile(&profile("auto")),
        &fixture,
        1,
        1,
    )
    .finish(7, 42)
    .unwrap();
    for remove_vendor in [false, true] {
        let mut changed: Fixture = serde_json::from_str(source).unwrap();
        if remove_vendor {
            changed.stages[1].reply = changed.stages[1]
                .reply
                .split_inclusive('\n')
                .filter(|line| !line.starts_with("[software versions:"))
                .collect();
        } else {
            changed.stages[1].reply = changed.stages[1]
                .reply
                .replace("1.1f.20220810", "1.1h.20190825");
        }
        changed.stages.remove(0);
        assert!(matches!(
            replay_from(ObservationSession::recheck(&previous), &changed, 1, 1).finish(7, 43),
            Err(ReadinessBlocker::UnsupportedBuild { .. })
        ));
    }
}

#[test]
fn automatic_home_still_requires_the_explicit_physical_homing_policy() {
    let fixture = fixture("1.1h");
    let mut observed = replay_from(
        ObservationSession::for_profile(&profile("auto")),
        &fixture,
        1,
        1,
    )
    .finish(7, 42)
    .unwrap();
    observed.controller_state = ObservedControllerState::Alarm;
    observed.settings.homing_enabled = true;
    assert!(observed.home_admission(&profile("auto"), 7).is_err());
    let mut configured = profile("auto");
    configured.homing = HomingAssumption::ControllerConfigured;
    configured.coordinate_mode = super::super::CoordinateMode::DeclaredBounds;
    assert!(observed.home_admission(&configured, 7).is_ok());
    assert_eq!(configured.version_prefix, "auto");
}

#[test]
fn initial_falcon_retries_nonfinite_offsets_only_after_ack_and_a_quiet_window() {
    let profile = profile("creality-falcon2-pro");
    for fragment in [1, 7, 512] {
        for outcome in [
            "valid",
            "persistent",
            "missing ack",
            "duplicate ack",
            "incomplete retry",
        ] {
            let mut fixture: Fixture = serde_json::from_str(include_str!(
                "../../tests/fixtures/firmware/creality-falcon2-pro.json"
            ))
            .unwrap();
            let status = fixture.stages.pop().unwrap();
            let valid_offsets = fixture.stages[4].reply.clone();
            let invalid_offsets =
                include_str!("../../tests/fixtures/firmware/falcon-nonfinite-offsets.txt");
            fixture.stages[4].reply = invalid_offsets.into();
            // Report Idle and WCO before the separate offset exchange.
            fixture.stages.insert(
                2,
                Stage {
                    query: status.query.clone(),
                    reply: "<Idle|MPos:17,23,0|Bf:127,65535|FS:0,0|WCO:0,0,0>\n".into(),
                },
            );
            let mut initial = ObservationSession::for_profile(&profile);
            initial.enable_initial_retry();
            let mut session = replay_from(initial, &fixture, fragment, 1);
            assert!(session.failure().is_none());
            session.offset_retry_tick(0);
            session.offset_retry_tick(499);
            assert!(session.next_write().is_none());

            if outcome == "missing ack" {
                session.offset_retry_tick(500);
            } else {
                session.feed(b"ok\r\n");
                session.offset_retry_tick(500);
                session.offset_retry_tick(899);
                assert!(session.next_write().is_none());
                if outcome == "duplicate ack" {
                    session.feed(b"ok\r\n");
                } else {
                    session.offset_retry_tick(900);
                    assert_eq!(session.next_write(), Some(b"$#\n".as_slice()));
                    session.written(3).unwrap();
                    let reply = match outcome {
                        "persistent" => format!("{invalid_offsets}ok\n"),
                        "incomplete retry" => "[G54:0,0,0]\nok\n".into(),
                        _ => valid_offsets,
                    };
                    for bytes in reply.as_bytes().chunks(fragment) {
                        session.feed(bytes);
                    }
                }
            }

            match outcome {
                "valid" => {
                    assert_eq!(session.next_write(), Some(status.query.as_bytes()));
                    session.written(status.query.len()).unwrap();
                    session.feed(status.reply.as_bytes());
                    assert!(session
                        .finish(7, 42)
                        .unwrap()
                        .blockers(&profile, 7)
                        .is_empty());
                }
                "persistent" => {
                    assert_eq!(session.next_write(), Some(b"?".as_slice()));
                    session.written(1).unwrap();
                    session.feed(b"<Idle|MPos:0,0,0|WCO:0,0,0>\n");
                    assert!(
                        matches!(
                            session.failure(),
                            Some(ReadinessBlocker::UnverifiedWorkOffset {
                                axis: OffsetAxis::X,
                                reason: WorkOffsetFailure::Conflict(_)
                            })
                        ),
                        "unexpected diagnostic with {fragment}-byte reads: {:?}",
                        session.failure()
                    );
                }
                "incomplete retry" => assert!(matches!(
                    session.failure(),
                    Some(ReadinessBlocker::MalformedResponse {
                        query: ObservationKind::Offsets,
                        ..
                    })
                )),
                _ => {
                    assert_eq!(
                        session.failure(),
                        Some(&ReadinessBlocker::NonFiniteOffset {
                            offset: super::OffsetRecord::G54,
                            axis: super::OffsetAxis::X,
                        }),
                        "{outcome}",
                    );
                    assert!(session.next_write().is_none());
                }
            }
        }
    }
}

#[test]
fn initial_falcon_waits_for_home_before_requesting_settings_and_offsets() {
    let mut fixture: Fixture = serde_json::from_str(include_str!(
        "../../tests/fixtures/firmware/creality-falcon2-pro.json"
    ))
    .unwrap();
    let remaining = fixture.stages.split_off(2);
    let profile = profile("creality-falcon2-pro");
    let mut initial = ObservationSession::for_profile(&profile);
    initial.enable_initial_retry();
    let mut session = replay_from(initial, &fixture, 1, 1);
    assert_eq!(session.next_write(), Some(b"?".as_slice()));

    // Only a report after a transmitted poll can advance startup.
    session.feed(b"<Idle|MPos:0,0,0>\n");
    assert_eq!(session.next_write(), Some(b"?".as_slice()));
    session.written(1).unwrap();

    let mut busy = session.clone();
    busy.feed(b"<Run|MPos:0,0,0>\n");
    assert_eq!(
        busy.failure(),
        Some(&ReadinessBlocker::NotIdle {
            observed: "Run".into()
        })
    );
    assert!(busy.next_write().is_none());

    for started in [0, 250] {
        for chunk in b"<Home|MPos:0,0,0>\r\n".chunks(3) {
            session.feed(chunk);
        }
        assert!(session.next_write().is_none());
        session.startup_homing_tick(started);
        session.startup_homing_tick(started + 249);
        assert!(session.next_write().is_none());
        session.startup_homing_tick(started + 250);
        assert_eq!(session.next_write(), Some(b"?".as_slice()));
        session.written(1).unwrap();
    }

    session.feed(b"<Idle|MPos:0,0,0>\n");
    fixture.stages = remaining;
    let session = replay_from(session, &fixture, 7, 1);
    assert!(session
        .finish(7, 42)
        .unwrap()
        .blockers(&profile, 7)
        .is_empty());
}

#[test]
fn five_dialects_recover_one_axis_only_from_same_response_coordinates() {
    for (release, source) in [
        ("1.1f", fixture("1.1f")),
        ("1.1h", fixture("1.1h")),
        (
            "creality-falcon2-pro",
            serde_json::from_str(include_str!(
                "../../tests/fixtures/firmware/creality-falcon2-pro.json"
            ))
            .unwrap(),
        ),
        ("grblhal-xyz", grblhal_laser_fixture()),
        (
            "fluidnc-laser",
            serde_json::from_str(include_str!(
                "../../tests/fixtures/firmware/fluidnc-laser.json"
            ))
            .unwrap(),
        ),
    ] {
        for (axis, g54) in [
            (OffsetAxis::X, "-nan,2,3"),
            (OffsetAxis::Y, "1,nan,3"),
            (OffsetAxis::Z, "1,2,nan"),
        ] {
            for (report, valid) in [
                ("<Idle|MPos:11,22,33|WCO:1,2,3>", true),
                ("<Idle|MPos:11,22,33|WPos:10,20,30>", true),
                ("<Idle|MPos:11,22,33|WCO:9,9,9>", false),
                ("<Idle|MPos:11,22,33|WPos:10,20,32|WCO:1,2,3>", false),
                ("<Idle|MPos:11,22,33|WCO:1,2,NaN>", false),
                ("<Idle|MPos:11,22,33|WCO:1,2,3|WCO:1,2,3>", false),
            ] {
                let mut fixture = source.clone();
                for stage in &mut fixture.stages {
                    if stage.query == "$#\n" {
                        let end = stage.reply.find(']').unwrap();
                        stage.reply.replace_range(..=end, &format!("[G54:{g54}]"));
                    } else if stage.query == "?" {
                        stage.reply = format!("{report}\r\n");
                    }
                }
                let tested = replay_from(
                    ObservationSession::for_profile(&profile("auto")),
                    &fixture,
                    1,
                    1,
                )
                .finish(7, 42);
                assert_eq!(
                    tested.is_ok(),
                    valid,
                    "{release} {axis:?} {report}: {tested:?}"
                );
                if let Ok(observed) = tested {
                    assert_eq!(observed.coordinate_basis.recovered_axis, Some(axis));
                    assert_eq!(observed.coordinate_basis.wco_mm(), [1., 2., 3.]);
                    assert!(observed.blockers(&profile(release), 7).is_empty());
                    assert!(!observed.blockers(&profile(release), 8).is_empty());
                }
            }
        }
    }
}

#[test]
fn cv50_uses_the_complete_live_g54_only_for_the_identified_build_and_bad_x() {
    let mut fixture: Fixture = serde_json::from_str(include_str!(
        "../../tests/fixtures/firmware/creality-falcon2-pro.json"
    ))
    .unwrap();
    let build = &mut fixture.stages[1].reply;
    *build = build.replace("20231129-1024", "20231204-1353");
    let offsets = &mut fixture.stages[4].reply;
    *offsets = offsets.replace("[G54:12.500,-8.250,0.000]", "[G54:-nan,0.008,0]");
    let report = "<Idle|MPos:10,20,30|WCO:1,-2,3>\r\n";
    fixture.stages[5].reply = report.into();
    let automatic = profile("auto");

    let observed = replay_from(ObservationSession::for_profile(&automatic), &fixture, 1, 1)
        .finish(7, 42)
        .unwrap();
    assert_eq!(observed.coordinate_basis.wco_mm(), [1., -2., 3.]);
    assert_eq!(
        observed.coordinate_basis.recovered_axis,
        Some(OffsetAxis::X)
    );
    assert!(observed.blockers(&automatic, 7).is_empty());
    assert!(!observed.blockers(&profile("1.1f"), 7).is_empty());

    let mut session = GrblSession::new(automatic.clone(), 5_000).unwrap();
    session.seed_controller_observation(&observed).unwrap();
    assert!(session.latest_coordinates().is_none());
    session
        .seed_current_controller_observation(&observed)
        .unwrap();
    let position = session.latest_coordinates().unwrap();
    assert_eq!(position.machine_mm, [10., 20.]);
    assert_eq!(position.work_mm, [9., 22.]);
    assert_eq!(position.wco_mm, [1., -2.]);
    assert_eq!(position.observed_ms, 42);
    let baseline = Some(position.observed_ms);
    session.request_status().unwrap();
    let request = session.next_write().unwrap().unwrap();
    assert_eq!(request.bytes, b"?");
    session.advance_write(request.kind, 1, 43).unwrap();
    assert!(!session.finished_idle_refresh(baseline));
    session.receive(b"<Idle|MPos:11,21,31>\r\n", 44).unwrap();
    assert!(session.finished_idle_refresh(baseline));
    assert_eq!(session.latest_coordinates().unwrap().work_mm, [10., 23.]);

    for (stage, from, to) in [
        (1, "20231204-1353", "20231204-1354"),
        (1, "1.1f.20220810", "1.1f.20220811"),
        (1, "CV50-Pro-MASTER-Release", "CV50-Pro-SIMILAR"),
        (4, "[G54:-nan,0.008,0]", "[G54:0,nan,0]"),
        (4, "[G54:-nan,0.008,0]", "[G54:-nan,0.008,nan]"),
        (4, "[G92:0.000", "[G92:0.001"),
        (4, "[TLO:0.000]", "[TLO:0.001]"),
        (3, "G54 G17", "G54 G55 G17"),
        (5, "WCO:1,-2,3", "WCO:1,-2,NaN"),
        (5, "WCO:1,-2,3", "WPos:9,20,27|WCO:1,-2,3"),
        (5, "<Idle|", "<Run|"),
    ] {
        let mut rejected = fixture.clone();
        let reply = &mut rejected.stages[stage].reply;
        assert!(reply.contains(from), "{from} not found in {reply:?}");
        *reply = reply.replace(from, to);
        assert!(
            replay_from(ObservationSession::for_profile(&automatic), &rejected, 7, 1,)
                .finish(7, 43)
                .is_err(),
            "{from} -> {to}"
        );
    }
}

#[test]
fn partial_g54_requires_acknowledged_complete_parameters_and_a_new_status_query() {
    let mut fixture = fixture("1.1h");
    fixture.stages.pop();
    let offset = fixture.stages.last_mut().unwrap();
    offset.reply = offset.reply.replace("12.500", "-nan");
    let baseline = offset.reply.clone();
    for (from, to) in [
        ("[G92:0.000", "[G92:0.001"),
        ("[TLO:0.000]", "[TLO:1.000]"),
        ("[G92:0.000,0.000,0.000]", "[G92:0,0,nan]"),
        ("[G54:-nan,-8.250,0.000]", "[G54:-nan,inf,0]"),
        ("[G54:-nan,-8.250,0.000]", "[G54:-nan,0,nan]"),
        ("[TLO:0.000]", "[TLO:0.000]\n[G54:0,0,0]"),
        ("[TLO:0.000]", "[TLO:0.000]\nALARM:3"),
        ("[TLO:0.000]", "[TLO:0.000]\n<Home|MPos:0,0,0>"),
        ("[TLO:0.000]", "[TLO:0.000]\nGrbl 1.1h ['$' for help]"),
    ] {
        fixture.stages.last_mut().unwrap().reply = baseline.replace(from, to);
        let session = replay(&fixture, 1, 1);
        assert!(session.failure().is_some(), "{from} -> {to}");
        assert!(!session.is_complete());
    }
    fixture.stages.last_mut().unwrap().reply = baseline;
    let mut session = replay(&fixture, 2, 1);
    // A status already in the receive buffer before '?' is written is stale.
    session.feed(b"<Idle|MPos:0,0,0|WCO:12.5,-8.25");
    assert!(session.next_write().is_none());
    session.feed(b",0>\n");
    assert!(!session.is_complete());
    for n in 0..12 {
        assert_eq!(session.next_write(), Some(b"?".as_slice()));
        session.written(1).unwrap();
        session.feed(b"<Idle|MPos:0,0,0>\n");
        session.work_offset_tick(1000 * n);
        session.work_offset_tick(1000 * n + 124);
        assert!(session.next_write().is_none());
        session.work_offset_tick(1000 * n + 125);
    }
    assert!(matches!(
        session.failure(),
        Some(ReadinessBlocker::UnverifiedWorkOffset {
            axis: OffsetAxis::X,
            reason: WorkOffsetFailure::Missing
        })
    ));
}

#[test]
fn unsolicited_home_during_identity_defers_configuration_on_all_five_profiles() {
    for mut fixture in [
        fixture("1.1f"),
        fixture("1.1h"),
        grblhal_laser_fixture(),
        serde_json::from_str(include_str!(
            "../../tests/fixtures/firmware/fluidnc-laser.json"
        ))
        .unwrap(),
        serde_json::from_str(include_str!(
            "../../tests/fixtures/firmware/creality-falcon2-pro.json"
        ))
        .unwrap(),
    ] {
        fixture.stages.truncate(2);
        fixture.stages[1].reply.insert_str(0, "<Home|MPos:1,0,0>\n");
        let mut session = ObservationSession::for_profile(&profile("auto"));
        session.enable_initial_retry();
        let mut session = replay_from(session, &fixture, 1, 1);
        for tick in [0, 250, 500] {
            assert_eq!(session.next_write(), Some(b"?".as_slice()));
            session.written(1).unwrap();
            session.feed(b"<Home|MPos:0,0,0>\n");
            assert!(session.take_home_reply());
            session.startup_homing_tick(tick);
            assert!(session.next_write().is_none());
            session.startup_homing_tick(tick + 250);
        }
        session.written(1).unwrap();
        session.feed(b"<Idle|MPos:0,0,0>\n");
        assert_eq!(session.next_write(), Some(b"$$\n".as_slice()));
    }
}
// Reference matrices for MACHINE-MODULARITY-01B, step 0: the bytes written, the
// point where a sequence stops and the exact blocker, for every profile choice
// against the five retained transcripts. Expectations are literal on purpose.
const REFERENCE_FIRMWARES: [&str; 5] = ["1.1f", "1.1h", "falcon", "grblhal", "fluidnc"];
const REFERENCE_PROFILES: [&str; 7] = [
    "auto",
    "1.1f",
    "1.1h",
    "creality-falcon2-pro",
    "grblhal-xyz",
    "fluidnc-laser",
    "1.1g",
];

/// The retained transcript. Only the powered observation asks for startup
/// blocks: grblHAL keeps its recorded `$N` reply, upstream and Falcon get the
/// same empty-block reply, and FluidNC reports them through `$CD` instead.
fn reference_fixture(firmware: &str, startup_query: bool) -> Fixture {
    let mut fixture: Fixture = serde_json::from_str(match firmware {
        "1.1f" => include_str!("../../tests/fixtures/firmware/grbl-1.1f.json"),
        "1.1h" => include_str!("../../tests/fixtures/firmware/grbl-1.1h.json"),
        "falcon" => include_str!("../../tests/fixtures/firmware/creality-falcon2-pro.json"),
        "grblhal" => include_str!("../../tests/fixtures/firmware/grblhal-simulator-laser.json"),
        "fluidnc" => include_str!("../../tests/fixtures/firmware/fluidnc-laser.json"),
        _ => unreachable!(),
    })
    .unwrap();
    let recorded = fixture.stages.iter().any(|stage| stage.query == "$N\n");
    if !startup_query {
        fixture.stages.retain(|stage| stage.query != "$N\n");
    } else if !recorded && firmware != "fluidnc" {
        let status = fixture.stages.len() - 1;
        fixture.stages.insert(
            status,
            Stage {
                query: "$N\n".into(),
                reply: "$N0=\r\n$N1=\r\nok\r\n".into(),
            },
        );
    }
    fixture
}

fn reference_key(firmware: &str) -> &'static str {
    match firmware {
        "1.1f" => "1.1f",
        "1.1h" => "1.1h",
        "falcon" => "creality-falcon2-pro",
        "grblhal" => "grblhal-xyz",
        "fluidnc" => "fluidnc-laser",
        _ => unreachable!(),
    }
}

/// Queries after the banner stage, in order.
fn reference_queries(firmware: &str) -> Vec<&'static str> {
    match firmware {
        "1.1f" | "1.1h" | "falcon" => vec!["$I\n", "$$\n", "$G\n", "$#\n", "?"],
        "grblhal" => vec!["$I\n", "$$\n", "$SPINDLESH\n", "$G\n", "$#\n", "?"],
        "fluidnc" => vec!["$I\n", "$$\n", "$CD\n", "$G\n", "$#\n", "?"],
        _ => unreachable!(),
    }
}

/// `[VER:]` release and build as each transcript reports it.
fn reference_version(firmware: &str) -> &'static str {
    match firmware {
        "1.1f" => "1.1f.20170801",
        "1.1h" => "1.1h.20190825",
        "falcon" => "1.1f.20220810",
        "grblhal" => "1.1f.20261107",
        "fluidnc" => "[VER:3 FluidNC v3.9.0 (ESP32-ESP32) :]",
        _ => unreachable!(),
    }
}

/// Identity named by a readiness refusal after a complete observation.
fn reference_refused_identity(firmware: &str) -> &'static str {
    match firmware {
        "falcon" => "CV50-Pro-MASTER-Release V1.0.0 20231129-1024",
        other => reference_version(other),
    }
}

/// Identity named when an extended family is refused right after `$I`.
fn reference_early_refusal(firmware: &str) -> ReadinessBlocker {
    ReadinessBlocker::UnsupportedBuild {
        observed: match firmware {
            "grblhal" => "grblHAL: 1.1f.20261107",
            "fluidnc" => "FluidNC: [VER:3 FluidNC v3.9.0 (ESP32-ESP32) :]",
            _ => unreachable!(),
        }
        .into(),
    }
}

const REFERENCE_FRAGMENTS: [(usize, usize); 3] = [(1, 1), (7, 2), (512, 8)];

/// Unlike `replay_from`, records what was written and stops at the first
/// refusal or unexpected query instead of asserting, so refusals can be pinned.
macro_rules! drive_reference {
    ($session:expr, $stages:expr, $read:expr, $write:expr) => {{
        let mut session = $session;
        let mut writes: Vec<String> = vec![];
        for stage in $stages {
            let mut tx = vec![];
            while let Some(bytes) = session.next_write() {
                let count = bytes.len().min($write);
                tx.extend_from_slice(&bytes[..count]);
                session.written(count).unwrap();
            }
            let sent = String::from_utf8(tx).unwrap();
            let unexpected = sent != stage.query;
            writes.push(sent);
            if unexpected {
                break;
            }
            for bytes in stage.reply.as_bytes().chunks($read) {
                session.feed(bytes);
            }
            if session.failure().is_some() {
                break;
            }
        }
        (session, writes)
    }};
}

fn reference_observation(firmware: &str) -> ControllerObservation {
    let fixture = reference_fixture(firmware, false);
    let (session, _) = drive_reference!(
        ObservationSession::for_profile(&profile("auto")),
        &fixture.stages,
        512,
        8
    );
    session.finish(7, 42).unwrap()
}

#[test]
fn ctrl824_even_a_fixed_profile_refuses_conflicting_family_evidence() {
    for (first, second) in [
        ("falcon", "grblhal"),
        ("grblhal", "fluidnc"),
        ("falcon", "fluidnc"),
    ] {
        let mut observed = reference_observation(first);
        if second == "fluidnc" {
            observed.build.fluidnc_laser = true;
        } else {
            observed.build.grblhal_xyz = true;
        }
        assert_eq!(observed.detected_firmware(), None);
        for key in ["auto", reference_key(first), reference_key(second)] {
            let blockers = observed.blockers(&profile(key), 7);
            assert!(
                matches!(
                    blockers.first(),
                    Some(ReadinessBlocker::UnsupportedBuild { .. })
                ),
                "{first} + {second}, {key}: {blockers:?}"
            );
        }
    }
}

#[test]
fn reference_a_first_observation_queries_and_refusal_point_for_every_profile() {
    // Columns follow REFERENCE_PROFILES.
    // R: complete and ready. L: complete, then refused by the readiness check.
    // E: refused right after `$I`, with no further query.
    let grid = [
        ("1.1f", "RRLLLLL"),
        ("1.1h", "RLRLLLL"),
        ("falcon", "RLLRLLL"),
        ("grblhal", "REEEREE"),
        ("fluidnc", "REEEERE"),
    ];
    assert_eq!(grid.map(|(firmware, _)| firmware), REFERENCE_FIRMWARES);
    for (firmware, row) in grid {
        assert_eq!(row.len(), REFERENCE_PROFILES.len());
        for (expectation, cell) in REFERENCE_PROFILES.into_iter().zip(row.chars()) {
            for (read, write) in REFERENCE_FRAGMENTS {
                let context = format!("{firmware} with profile {expectation}, {read}/{write}");
                let fixture = reference_fixture(firmware, false);
                let profile = profile(expectation);
                let (session, writes) = drive_reference!(
                    ObservationSession::for_profile(&profile),
                    &fixture.stages,
                    read,
                    write
                );
                if cell == 'E' {
                    assert_eq!(writes, ["", "$I\n"], "{context}");
                    assert_eq!(
                        session.failure(),
                        Some(&reference_early_refusal(firmware)),
                        "{context}"
                    );
                    assert_eq!(session.next_write(), None, "{context}");
                    continue;
                }
                assert_eq!(writes[0], "", "{context}");
                assert_eq!(writes[1..], reference_queries(firmware), "{context}");
                assert_eq!(session.failure(), None, "{context}");
                let observed = session.finish(7, 42).unwrap();
                assert_eq!(
                    observed.detected_firmware().map(ControllerDialect::key),
                    Some(reference_key(firmware)),
                    "{context}"
                );
                let expected = match cell {
                    'R' => vec![],
                    'L' => vec![ReadinessBlocker::UnsupportedBuild {
                        observed: reference_refused_identity(firmware).into(),
                    }],
                    _ => unreachable!(),
                };
                assert_eq!(observed.blockers(&profile, 7), expected, "{context}");
            }
        }
    }
}

#[test]
fn reference_b_identity_blockers_for_every_profile_and_homing_combination() {
    // Columns follow REFERENCE_PROFILES. Each cell lists, in order:
    // ($22=0, manual profile), ($22=0, configured), ($22=1, manual), ($22=1, configured).
    // '-': no blocker. U: UnsupportedBuild. M: ManualPositioningRequired.
    let grid = [
        (
            "1.1f",
            ["----", "----", "UUUU", "UUUU", "UUUU", "UUUU", "UUUU"],
        ),
        (
            "1.1h",
            ["----", "UUUU", "----", "UUUU", "UUUU", "UUUU", "UUUU"],
        ),
        (
            "falcon",
            ["----", "UUUU", "UUUU", "----", "UUUU", "UUUU", "UUUU"],
        ),
        (
            "grblhal",
            ["-MMM", "UUUU", "UUUU", "UUUU", "-UUU", "UUUU", "UUUU"],
        ),
        (
            "fluidnc",
            ["-MMM", "UUUU", "UUUU", "UUUU", "UUUU", "-UUU", "UUUU"],
        ),
    ];
    assert_eq!(grid.map(|(firmware, _)| firmware), REFERENCE_FIRMWARES);
    for (firmware, row) in grid {
        let observed = reference_observation(firmware);
        for (expectation, cells) in REFERENCE_PROFILES.into_iter().zip(row) {
            let combinations = [
                (false, HomingAssumption::Manual),
                (false, HomingAssumption::ControllerConfigured),
                (true, HomingAssumption::Manual),
                (true, HomingAssumption::ControllerConfigured),
            ];
            assert_eq!(cells.len(), combinations.len());
            for ((controller_homing, profile_homing), cell) in
                combinations.into_iter().zip(cells.chars())
            {
                let mut observed = observed.clone();
                observed.settings.homing_enabled = controller_homing;
                let mut profile = profile(expectation);
                profile.homing = profile_homing;
                let expected = match cell {
                    '-' => vec![],
                    'U' => vec![ReadinessBlocker::UnsupportedBuild {
                        observed: reference_refused_identity(firmware).into(),
                    }],
                    'M' => vec![ReadinessBlocker::ManualPositioningRequired {
                        controller: match firmware {
                            "grblhal" => "grblHAL",
                            "fluidnc" => "FluidNC",
                            _ => unreachable!(),
                        }
                        .into(),
                    }],
                    _ => unreachable!(),
                };
                assert_eq!(
                    observed.blockers(&profile, 7),
                    expected,
                    "{firmware} with profile {expectation}, $22={}, {profile_homing:?}",
                    u8::from(controller_homing)
                );
            }
        }
    }
    // The fixed extended cells with configured homing, and the unknown key, are
    // unit checks of `blockers`: a real connection refuses those profiles first.
    for expectation in ["grblhal-xyz", "fluidnc-laser"] {
        let mut configured = profile(expectation);
        configured.validate().unwrap();
        configured.homing = HomingAssumption::ControllerConfigured;
        assert!(configured.validate().is_err(), "{expectation}");
    }
    assert!(profile("1.1g").validate().is_err());
}

#[test]
fn reference_c_recheck_replies_from_another_firmware_never_pass_as_the_first() {
    // Only the replies to the recheck queries vary: the recheck keeps the first
    // observation's banner. Rows are the first firmware, columns follow
    // REFERENCE_FIRMWARES for the firmware answering the recheck.
    // S: same identity, accepted. I: complete, refused at finish as a changed
    // identity. E: refused right after `$I`.
    let grid = [
        ("1.1f", "SIIEE"),
        ("1.1h", "ISIEE"),
        ("falcon", "IISEE"),
        ("grblhal", "IIISE"),
        ("fluidnc", "IIIES"),
    ];
    assert_eq!(grid.map(|(firmware, _)| firmware), REFERENCE_FIRMWARES);
    for (first, row) in grid {
        let previous = reference_observation(first);
        for (then, cell) in REFERENCE_FIRMWARES.into_iter().zip(row.chars()) {
            for (read, write) in REFERENCE_FRAGMENTS {
                let context = format!("{first} rechecked against {then}, {read}/{write}");
                let fixture = reference_fixture(then, false);
                let (session, writes) = drive_reference!(
                    ObservationSession::recheck(&previous),
                    fixture.stages.iter().skip(1),
                    read,
                    write
                );
                if cell == 'E' {
                    assert_eq!(writes, ["$I\n"], "{context}");
                    assert_eq!(
                        session.failure(),
                        Some(&reference_early_refusal(then)),
                        "{context}"
                    );
                    assert_eq!(session.next_write(), None, "{context}");
                    continue;
                }
                assert_eq!(writes, reference_queries(then), "{context}");
                assert_eq!(session.failure(), None, "{context}");
                let finished = session.finish(7, 43);
                match cell {
                    'S' => assert_eq!(
                        finished
                            .unwrap()
                            .detected_firmware()
                            .map(ControllerDialect::key),
                        Some(reference_key(first)),
                        "{context}"
                    ),
                    'I' => assert_eq!(
                        finished.unwrap_err(),
                        ReadinessBlocker::UnsupportedBuild {
                            observed: format!(
                                "controller identity changed during verification: {}",
                                reference_version(then)
                            ),
                        },
                        "{context}"
                    ),
                    _ => unreachable!(),
                }
            }
        }
    }
}

#[test]
fn reference_c_banner_during_a_recheck_is_a_reset_for_every_first_firmware() {
    for first in REFERENCE_FIRMWARES {
        let previous = reference_observation(first);
        for then in REFERENCE_FIRMWARES {
            let fixture = reference_fixture(then, false);
            let mut session = ObservationSession::recheck(&previous);
            session.feed(fixture.stages[0].reply.as_bytes());
            assert_eq!(
                session.failure(),
                Some(&ReadinessBlocker::MalformedResponse {
                    query: ObservationKind::Build,
                    detail: "Controller reset during observation".into(),
                }),
                "{first} rechecked, then a {then} banner"
            );
        }
    }
}

#[test]
fn reference_d_powered_recheck_closes_with_a_complete_proof_for_every_dialect() {
    for firmware in REFERENCE_FIRMWARES {
        let previous = reference_observation(firmware);
        let mut expected = reference_queries(firmware);
        if firmware != "fluidnc" {
            expected.insert(expected.len() - 1, "$N\n");
        }
        for (read, write) in REFERENCE_FRAGMENTS {
            let context = format!("{firmware}, {read}/{write}");
            let fixture = reference_fixture(firmware, true);
            let (session, writes) = drive_reference!(
                PoweredObservationSession::recheck(&previous),
                fixture.stages.iter().skip(1),
                read,
                write
            );
            assert_eq!(writes, expected, "{context}");
            assert_eq!(session.failure(), None, "{context}");
            assert!(session.is_complete(), "{context}");
            assert_eq!(session.next_write(), None, "{context}");
            let proof = session.finish(7, 43).unwrap();
            assert_eq!(proof.startup_blocks, ["", ""], "{context}");
            assert_eq!(proof.g92_offset_mm, [0.0; 3], "{context}");
            assert_eq!(
                proof
                    .controller
                    .detected_firmware()
                    .map(ControllerDialect::key),
                Some(reference_key(firmware)),
                "{context}"
            );
            assert_eq!(proof.blockers(&profile("auto"), 7), vec![], "{context}");
        }
    }
}

#[path = "observation_feedback_tests.rs"]
mod feedback_tests;

#[test]
fn compat828_only_structured_build_notices_are_advisory() {
    let v = "[V4.00(8M.H35.20230512)]";
    for size in [1, 3, 512] {
        let mut f = fixture("1.1h");
        f.stages[1].reply.insert_str(0, &format!("{v}\r\n"));
        let obs = replay(&f, size, 1).finish(7, 42).unwrap();
        assert_eq!(obs.build.vendor_notice.as_deref(), Some(v));
        assert!(obs.blockers(&profile("auto"), 7).is_empty());
        for extra in [
            v,
            "[V4.00(8M.H35.ALARM)]",
            "[unknown]",
            "ALARM:2",
            "error:3",
            "[MSG:Door]",
            "FF AL L2 1",
            "ok",
        ] {
            let mut bad = f.clone();
            bad.stages[1]
                .reply
                .insert_str(v.len() + 2, &format!("{extra}\n"));
            assert!(replay(&bad, size, 1).failure().is_some(), "{extra}");
        }
        let mut wrong = fixture("1.1h");
        wrong.stages[2].reply.insert_str(0, &format!("{v}\n"));
        assert!(replay(&wrong, size, 1).failure().is_some());
        let mut early = ObservationSession::initial();
        early.feed(format!("Grbl 1.1h ['$' for help]\n{v}\n").as_bytes());
        assert!(early.failure().is_some());
    }
}

#[test]
fn compat829_board_and_standard_variants_require_complete_grbl_evidence() {
    for (release,records) in [
      ("1.1h","[V4.00(8M.H35.20230512)]\r\n[VER:1.1h.2023051201:]\r\n[OPT:VMPH,63,256]\r\n[MSG:Using machine:TTS-20 PRO_20230512]\r\n[MSG:Mode=AP:SSDI=test:IP=1.2.3.4:MAC=AA-BB-CC-DD-EE-FF]\r\nok\r\n"),
      ("1.1f","[VER:1.1f.20170801:]\n[OPT:,15,128]\nok\n"),
      ("1.1f","[VER:1.1f.20170801:]\n[OPT:VI,15,128]\nok\n"),
      ("1.1h","[VER:1.1h.2022051001:]\n[OPT:V,15,128]\n[MSG:Using machine:MKS DLC32]\nok\n")
    ]{
        let mut f=fixture(release);
        f.stages[1].reply=records.into();
        let p=profile("auto");
        for chunk in [1,11,512]{
            let obs=replay_from(ObservationSession::for_profile(&p),&f,chunk,1).finish(1,0).unwrap();
            assert!(obs.blockers(&p,1).is_empty());
            assert_eq!(obs.build.vendor_notice.is_some(),!records.contains("OPT:VI"));
            assert_eq!(obs.supports_parameter_writes(&p),obs.build.vendor_notice.is_none());
            let mut repeat=f.clone();repeat.stages.remove(0);
            let fresh=replay_from(ObservationSession::recheck(&obs),&repeat,chunk,1).finish(1,5).unwrap();
            assert_eq!(fresh.build,obs.build);
        }
        f.stages[2].reply=f.stages[2].reply.replace("$32=1","$32=0");
        let o=replay(&f,1,1).finish(1,0).unwrap();
        assert!(o.blockers(&p,1).contains(&ReadinessBlocker::LaserModeDisabled));
    }
}

#[test]
fn compat829_no_fallback_to_fluidnc_or_invented_buffer() {
    let mut f = fixture("1.1h");
    f.stages[1].reply =
        "[VER:1.1.2022051001:]\n[OPT:PHSW]\n[MSG:Using machine:MKS DLC32]\nok\n".into();
    let result = replay(&f, 1, 1);
    assert!(
        matches!(result.failure(),Some(ReadinessBlocker::MalformedResponse{query:ObservationKind::Build,detail}) if detail=="Missing GRBL buffer capacities")
    );
    for flags in [
        ",0,128",
        ",15",
        "PHSW",
        "",
        ",,128",
        "V,15,128,",
        "V,not-a-number,128",
        "V,15,+128",
        "ALARM:1,15,128",
    ] {
        f.stages[1].reply = format!("[VER:1.1h.2022051001:]\n[OPT:{flags}]\nok\n");
        assert!(replay(&f, 1, 1).failure().is_some(), "{flags}");
    }
}

#[path = "compat_replay.rs"]
mod compat_replay;
