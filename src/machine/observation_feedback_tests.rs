//! Exercise the real read-only session with the retained protocol transcripts.
use super::*;

const NOTICE: &str = "[MSG:Mode=AP:SSDI=Test:IP=TEST:MAC=TEST]\r\n";

fn initial_fixture(firmware: &str) -> Fixture {
    let mut f = reference_fixture(firmware, false);
    if firmware == "falcon" {
        f.stages.insert(
            2,
            Stage {
                query: "?".into(),
                reply: "<Idle|MPos:0,0,0>\r\n".into(),
            },
        );
    }
    f
}

fn inject(f: &mut Fixture, query: &str, before: &str, text: &str) {
    let s = &mut f
        .stages
        .iter_mut()
        .find(|s| s.query == query)
        .unwrap()
        .reply;
    let pos = if before.is_empty() {
        s.len()
    } else {
        s.find(before).unwrap()
    };
    s.insert_str(pos, text);
}

#[test]
fn ctrl824_unknown_vendor_records_cannot_complete_a_required_query() {
    let mut cases = 0;
    for fw in REFERENCE_FIRMWARES {
        for (request, before, kind) in [
            ("$I\n", "ok\r\n", ObservationKind::Build),
            ("$$\n", "$22=", ObservationKind::Settings),
        ] {
            for record in ["FF AL 1", "FF LD 1", "FF ER 0", "FF F1 TEST"] {
                let mut f = initial_fixture(fw);
                inject(&mut f, request, before, &format!("{NOTICE}{record}\r\n"));
                for key in ["auto", reference_key(fw)] {
                    for (r, w) in REFERENCE_FRAGMENTS {
                        let mut start = ObservationSession::for_profile(&profile(key));
                        start.enable_initial_retry();
                        let (s, tx) = drive_reference!(start, &f.stages, r, w);
                        assert!(
                            matches!(s.failure(), Some(ReadinessBlocker::Toocaa {
                            query: Some(query), ..
                        }) if *query == kind),
                            "{fw} {key} {record}: {:?}",
                            s.failure()
                        );
                        assert_eq!(tx.last().map(String::as_str), Some(request));
                        assert!(s.finish(7, 42).is_err());
                        cases += 1;
                    }
                }
            }
        }
    }
    assert_eq!(cases, 240);
}

#[test]
fn feedback804_notices_preserve_every_fact_and_query_in_all_dialects() {
    let mut cases = 0;
    for fw in REFERENCE_FIRMWARES {
        let expected = reference_observation(fw);
        let clean = initial_fixture(fw);
        let expected_tx: Vec<_> = clean.stages.iter().map(|s| s.query.clone()).collect();
        let mut positions = vec![
            ("$I\n", "ok\r\n", NOTICE),
            ("$I\n", "", NOTICE),
            ("$$\n", "$22=", NOTICE),
            ("$$\n", "$22=", "<Idle|MPos:1,2,3>\r\n"),
            ("$G\n", "[GC:", NOTICE),
            ("$#\n", "[G54:", NOTICE),
            ("?", "<Idle", NOTICE),
        ];
        match fw {
            "fluidnc" => positions.push(("$CD\n", "  tool_num:", NOTICE)),
            "grblhal" => positions.push(("$SPINDLESH\n", "[SPINDLE:", NOTICE)),
            _ => (),
        }
        // Include the unmodified transcript for each profile and framing.
        for change in std::iter::once(None).chain(positions.into_iter().map(Some)) {
            for name in ["auto", reference_key(fw)] {
                for eol in ["\r", "\n", "\r\n", "\r\r\n"] {
                    let mut f = clean.clone();
                    if let Some((q, at, text)) = change {
                        inject(&mut f, q, at, text);
                    }
                    for st in &mut f.stages {
                        st.reply = st.reply.replace("\r\n", eol);
                    }
                    for (r, w) in REFERENCE_FRAGMENTS {
                        let p = profile(name);
                        let mut s = ObservationSession::for_profile(&p);
                        s.enable_initial_retry();
                        let (s, tx) = drive_reference!(s, &f.stages, r, w);
                        let context = format!("{fw}/{name} {change:?} {r}/{w} {eol:?}");
                        assert_eq!(s.failure(), None, "{context}");
                        assert_eq!(tx, expected_tx, "{context}");
                        let mut wire_expected = expected.clone();
                        wire_expected.double_crlf = eol == "\r\r\n";
                        assert_eq!(s.finish(7, 42).unwrap(), wire_expected, "{context}");
                        cases += 1;
                    }
                }
            }
        }
    }
    assert_eq!(cases, 1008);
}

#[test]
fn feedback804_powered_rechecks_keep_the_same_proof() {
    for fw in REFERENCE_FIRMWARES {
        let previous = reference_observation(fw);
        let clean = reference_fixture(fw, true);
        let run = |f: &Fixture| {
            let (s, tx) = drive_reference!(
                PoweredObservationSession::recheck(&previous),
                f.stages.iter().skip(1),
                7,
                1
            );
            (s.finish(7, 43).unwrap(), tx)
        };
        let expected = run(&clean);
        for i in 1..clean.stages.len() {
            let mut f = clean.clone();
            f.stages[i].reply.insert_str(0, NOTICE);
            assert_eq!(run(&f), expected, "{fw} {i}");
        }
    }
}

#[test]
fn feedback804_never_consumes_an_unwritten_or_partially_written_query() {
    for fw in REFERENCE_FIRMWARES {
        let f = reference_fixture(fw, false);
        for i in 1..f.stages.len() - 1 {
            for n in 0..f.stages[i].query.len() {
                let (mut s, _) = drive_reference!(
                    ObservationSession::for_profile(&profile("auto")),
                    &f.stages[..i],
                    7,
                    1
                );
                if n > 0 {
                    s.written(n).unwrap();
                }
                s.feed(f.stages[i].reply.as_bytes());
                assert!(s.failure().is_some(), "{fw} stage {i} written {n}");
            }
        }
    }
}

#[test]
fn feedback804_partial_lines_cannot_cross_the_write_boundary() {
    let f = fixture("1.1h");
    for i in 1..f.stages.len() {
        let (mut s, _) = drive_reference!(ObservationSession::initial(), &f.stages[..i], 512, 8);
        let line = f.stages[i].reply.as_bytes();
        s.feed(&line[..2]);
        assert!(s.next_write().is_none(), "stage {i}");
        s.feed(&line[2..]);
        if f.stages[i].query == "?" {
            assert!(!s.is_complete());
            assert_eq!(s.next_write(), Some(b"?".as_slice()));
        } else {
            assert!(s.failure().is_some());
        }
    }
}

#[test]
fn feedback804_faults_and_ambiguous_frames_never_supply_facts() {
    for fw in REFERENCE_FIRMWARES {
        let f = reference_fixture(fw, false);
        for i in 1..f.stages.len() {
            for msg in [
                "[MSG:ERR: fault]",
                "[MSG:WARN: hot]",
                "[MSG:Warning: hot]",
                "[MSG:Error: failed]",
                "[MSG:Reset to continue]",
                "[MSG:INFO: ALARM:1]",
                "[MSG:Motor fault]",
                "[MSG:broken",
                "[MSG:a[b]]",
                "[MSG:]",
                "[MSG:INFO: ok]ok",
                "[MSG:info][MSG:x]",
                "[MSG:ok]",
                "[MSG:UNKNOWN: x]",
                "[MSG:ERR: xyz]",
                "ALARM:1",
                "error:2",
                "<Idle|MPos:0,0,0><Alarm|MPos:0,0,0>",
                "<Run|MPos:0,0,0>",
            ] {
                let mut bad = f.clone();
                bad.stages[i].reply.insert_str(0, &format!("{msg}\r\n"));
                let (s, _) = drive_reference!(
                    ObservationSession::for_profile(&profile("auto")),
                    &bad.stages,
                    1,
                    1
                );
                assert!(s.failure().is_some(), "{fw} {i} {msg}");
            }
        }
    }
}

#[test]
fn feedback804_bad_settings_still_block_with_interleaved_notices() {
    for record in [
        "$999=NaN",
        "$999=inf",
        "$999=1e999",
        "$x=1",
        "$30=1000",
        "$32=0",
        "$13",
        "$1000=x",
        "$+44=0",
        "[VER:1.1h:]",
        "[FOO:test]",
        "[GC:G54]",
        "$$",
        "ok",
        "<Alarm|MPos:0,0,0>",
    ] {
        for prefix in ["", NOTICE] {
            let mut f = fixture("1.1h");
            inject(&mut f, "$$\n", "$22=", &format!("{prefix}{record}\r\n"));
            assert!(replay(&f, 7, 1).failure().is_some(), "{record}");
        }
    }
}

#[test]
fn feedback804_neither_an_ack_nor_an_identity_can_come_from_a_message() {
    let mut f = fixture("1.1h");
    f.stages[1].reply = "[MSG:INFO: FluidNC grblHAL]\nok\n".into();
    assert!(replay(&f, 1, 1).failure().is_some());
    let mut f = fixture("1.1h");
    f.stages.truncate(3);
    f.stages[2].reply = f.stages[2].reply.replace("ok\r\n", NOTICE);
    let s = replay(&f, 1, 1);
    assert_eq!(s.failure(), None);
    assert_eq!(s.current_kind(), ObservationKind::Settings);
    assert!(s.next_write().is_none() && !s.is_complete());
}

#[test]
fn feedback804_terminal_state_requires_an_entire_safe_tail() {
    for suffix in [
        "ALARM:1\n",
        "error:2\n",
        "<Run|MPos:0,0,0>\n",
        "[MSG:ERR: offline]\n",
        "ok\n",
        "[GC:G54]\n",
        "ALARM:",
        "[MSG:incomplete",
        "Grbl 1.1h ['$' for help]\n",
    ] {
        for size in [1, 7, 512] {
            let mut f = fixture("1.1h");
            f.stages.last_mut().unwrap().reply.push_str(suffix);
            let s = replay(&f, size, 1);
            assert!(!s.is_complete(), "{size} {suffix}");
            assert!(s.finish(7, 42).is_err());
        }
    }
}

#[test]
fn feedback804_unknown_records_and_malformed_status_are_not_evidence() {
    for (i, msg) in [
        (1, "[GC:G54]"),
        (1, "[UNKNOWN:property]"),
        (4, "[OPT:V,15,128]"),
        (4, "[FOO:test]"),
        (5, "<Idle|MPos:nan,0,0>"),
        (5, "<Idle:7|MPos:0,0,0>"),
        (5, "<Idle|bad>"),
        (5, "error:2"),
        (5, "[UNKNOWN:note]"),
        (5, "ok"),
    ] {
        let mut f = fixture("1.1h");
        if msg.starts_with('<') {
            f.stages[i].reply = format!("{msg}\n");
        } else {
            f.stages[i].reply.insert_str(0, &format!("{msg}\n"));
        }
        assert!(replay(&f, 1, 1).failure().is_some(), "{msg}");
    }
}

#[test]
fn feedback804_normal_boot_lock_is_not_a_permission_to_run() {
    let mut f = fixture("1.1h");
    f.stages[0].reply.push_str("[MSG:'$H'|'$X' to unlock]\r\n");
    let mut s = ObservationSession::for_profile(&profile("auto"));
    s.enable_initial_retry();
    let mut alarm = f.clone();
    alarm.stages.last_mut().unwrap().reply = "<Alarm|MPos:0,0,0>\r\n".into();
    let obs = replay_from(s.clone(), &alarm, 1, 1).finish(7, 42).unwrap();
    assert_eq!(obs.controller_state, ObservedControllerState::Alarm);
    let s = replay_from(s, &f, 1, 1);
    assert!(s.finish(7, 42).is_err());
}

#[test]
fn feedback804_alarm_after_clean_status_across_reads_is_not_lost() {
    for fw in REFERENCE_FIRMWARES {
        let previous = reference_observation(fw);
        let f = reference_fixture(fw, true);
        let (mut s, _) = drive_reference!(
            PoweredObservationSession::recheck(&previous),
            f.stages.iter().skip(1),
            512,
            8
        );
        assert!(s.is_complete());
        s.feed(b"ALARM:1\r\n");
        assert!(s.finish(7, 43).is_err(), "{fw}");
    }
}

#[test]
fn feedback804_ambiguous_free_text_does_not_authorize_continuation() {
    for msg in [
        "[MSG:Laser overheated]",
        "[MSG:Unsafe state]",
        "[MSG:Bad condition]",
        "[MSG:State=Unsafe]",
        "[MSG:INFO: fault detected]",
        "[MSG:INFO: panic]",
        "[MSG:INFO: warning]",
        "[MSG:INFO: ]",
        "[MSG:INFO: temperature too high]",
        "[MSG:INFO: Reset required]",
        "[MSG:WARN: hot]",
    ] {
        let mut f = fixture("1.1h");
        inject(&mut f, "$$\n", "$22=", &format!("{msg}\r\n"));
        assert!(replay(&f, 7, 1).failure().is_some(), "{msg}");
    }
}

#[test]
fn feedback804_foreign_metadata_cannot_change_a_dialect_or_supply_an_offset() {
    for (q, at, line) in [
        ("$I\n", "ok", "[CLUSTER:16]"),
        ("$I\n", "ok", "[DRIVER:Simulator]"),
        ("$I\n", "ok", "[SIGNALS:D]"),
        ("$#\n", "[G54:", "[G59.2:1,2,3]"),
        ("$#\n", "[G54:", "[G55:broken]"),
        ("$#\n", "[G54:", "[PRB:ok]"),
        ("$#\n", "[G54:", "[TLO:0][TLO:0]"),
    ] {
        let mut f = fixture("1.1h");
        inject(&mut f, q, at, &format!("{line}\r\n"));
        assert!(replay(&f, 7, 1).failure().is_some(), "{line}");
    }
}

#[test]
fn feedback804_invalid_bytes_do_not_expose_message_text_in_failures() {
    let mut f = fixture("1.1h");
    inject(&mut f, "$$\n", "$22=", "[MSG:secret\t]\r\n");
    let reason = replay(&f, 7, 1).failure().unwrap().to_string();
    assert!(!reason.contains("73 65 63 72 65 74"), "{reason}");
    assert!(!reason.contains("secret"));
}

#[test]
fn feedback804_ack_and_message_splits_preserve_settings_and_status_order() {
    let baseline = reference_observation("1.1h");
    for q in ["$I\n", "$$\n", "$G\n", "$#\n", "?"] {
        let mut f = fixture("1.1h");
        inject(&mut f, q, "", "[MSG:INFO: Network]\r\n");
        let (s, tx) = drive_reference!(ObservationSession::initial(), &f.stages, 1, 1);
        assert_eq!(s.finish(7, 42).unwrap(), baseline);
        assert_eq!(tx, ["", "$I\n", "$$\n", "$G\n", "$#\n", "?"]);
    }
}

#[test]
fn feedback804_startup_poll_is_not_the_final_coordinate_proof() {
    let mut f = initial_fixture("falcon");
    f.stages[2].reply = "<Idle|MPos:0,0,0|WCO:nan,0,0>\r\n".into();
    let mut start = ObservationSession::for_profile(&profile("auto"));
    start.enable_initial_retry();
    let s = replay_from(start.clone(), &f, 1, 1);
    assert_eq!(s.finish(7, 42).unwrap(), reference_observation("falcon"));
    f.stages.last_mut().unwrap().reply = f.stages[2].reply.clone();
    assert!(replay_from(start, &f, 1, 1).finish(7, 42).is_err());
}

#[test]
fn feedback804_unknown_identity_and_ambiguous_boot_text_are_not_automatically_supported() {
    for record in [
        "[FIRMWARE:other]",
        "[FIRMWARE:grblHAL-lookalike]",
        "[MSG: Bad condition]",
        "[MSG: Unidentified malfunction]",
        "[MSG:INFO: ALARM:7]",
    ] {
        let mut f = fixture("1.1h");
        inject(&mut f, "$I\n", "ok", &format!("{record}\r\n"));
        let s = replay_from(ObservationSession::for_profile(&profile("auto")), &f, 1, 1);
        assert!(s.failure().is_some(), "{record}");
    }
}

#[test]
fn feedback804_typed_metadata_is_not_firmware_evidence() {
    for record in [
        "[MSG:INFO: documentation mentions FluidNC and grblHAL]",
        "[MSG:Machine: grblHAL]",
        "[MSG:Board=FluidNC]",
    ] {
        let mut f = fixture("1.1h");
        inject(&mut f, "$I\n", "ok", &format!("{record}\r\n"));
        let s = replay_from(ObservationSession::for_profile(&profile("auto")), &f, 1, 1);
        assert_eq!(s.finish(7, 42).unwrap(), reference_observation("1.1h"));
    }
}

#[test]
fn nova825_notices_leave_all_grbl_proofs_and_writes_unchanged() {
    for fw in REFERENCE_FIRMWARES {
        let expected = reference_observation(fw);
        let clean = initial_fixture(fw);
        let queries: Vec<_> = clean.stages.iter().map(|s| s.query.clone()).collect();
        for key in ["auto", reference_key(fw)] {
            for (r, w) in REFERENCE_FRAGMENTS {
                for eol in ["\r", "\n", "\r\n"] {
                    let mut f = clean.clone();
                    for stage in &mut f.stages {
                        stage
                            .reply
                            .insert_str(0, &format!("FF LD 0{eol}FF AL M2 0{eol}"));
                    }
                    let mut start = ObservationSession::for_profile(&profile(key));
                    start.enable_initial_retry();
                    let (s, tx) = drive_reference!(start, &f.stages, r, w);
                    assert_eq!(s.failure(), None, "{fw}/{key}");
                    assert_eq!(tx, queries);
                    assert_eq!(s.finish(7, 42).unwrap(), expected);
                }
            }
        }
    }
}

#[test]
fn nova825_an_alarm_names_the_failed_query_and_cannot_be_cleared_by_ok() {
    for fw in REFERENCE_FIRMWARES {
        for query in ["$I\n", "$$\n", "$G\n", "$#\n", "?"] {
            let mut f = initial_fixture(fw);
            let stage = f.stages.iter_mut().find(|s| s.query == query).unwrap();
            stage
                .reply
                .insert_str(0, "FF AL L2 1\r\nFF AL L2 0\r\nok\r\n");
            let mut start = ObservationSession::for_profile(&profile("auto"));
            start.enable_initial_retry();
            let (s, tx) = drive_reference!(start, &f.stages, 1, 1);
            let detail = s.failure().unwrap().to_string();
            assert!(
                detail.contains("TOOCAA") && detail.contains(query.trim()) && detail.contains("L2"),
                "{fw}/{query} {detail}"
            );
            assert_eq!(tx.last().unwrap(), query);
            assert!(s.finish(7, 42).is_err());
        }
    }
}

#[test]
fn nova825_extension_is_not_reset_noise_or_permission_to_write() {
    for record in [
        "FF LD 1",
        "FF ER 0",
        "FF AL L5 1",
        "FF AL X9 0",
        "FF F1 TEST",
        "FF F2",
        "FF AL L2 0ok",
        "FF LD 0\u{07}",
        &format!("FF AL {}", "x".repeat(513)),
    ] {
        let mut s = ObservationSession::initial().after_reset();
        s.feed(format!("{record}\r\nGrbl 1.1h ['$' for help]\r\n").as_bytes());
        assert!(
            s.failure().is_some() && s.next_write().is_none(),
            "{record}"
        );
    }
    let mut s = ObservationSession::initial();
    s.feed(b"Grbl 1.1h ['$' for help]\r\n");
    s.written(1).unwrap();
    s.feed(b"FF LD 0\r\n");
    assert_eq!(s.failure(), None);
    assert_eq!(s.next_write(), Some(&b"I\n"[..]));
    s.feed(b"ok\r\n");
    assert!(s.failure().is_some());
}

#[test]
fn nova825_metadata_stays_private_and_never_substitutes_for_grbl() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    let identity = STANDARD.encode(br#"{"data":{"toocaaNova":{"version":"1.0","SN":"lab-123"}}}"#);
    let mut f = initial_fixture("1.1h");
    inject(&mut f, "$I\n", "[VER:", &format!("FF F1 {identity}\r\n"));
    let s = replay_from(ObservationSession::initial(), &f, 1, 1);
    assert_eq!(s.finish(7, 42).unwrap(), reference_observation("1.1h"));
    let mut s = ObservationSession::recheck(&reference_observation("1.1h"));
    s.written(3).unwrap();
    s.feed(format!("FF F1 {identity}\nok\n").as_bytes());
    assert!(s.failure().is_some());
    for (tag, payload, expected) in [
        ("F2", r#"{"alarm":"L2","coverPlateState":0}"#, "L2"),
        ("F2", r#"{"alarm":"NONE","coverPlateState":1}"#, "LD"),
        ("F2", r#"{"alarm":"NONE","inetractMode":5}"#, "lock"),
        ("F2", r#"{"alarm":"NONE"}"#, "F2"),
        ("F2", r#"{"alarm":"L2","alarm":"NONE"}"#, "F2"),
        (
            "F1",
            r#"{"data":{"toocaaNova":{"version":"a","version":"b"}}}"#,
            "F1",
        ),
        (
            "F1",
            r#"{"data":{"toocaaNova":{"version":"1"}},"alarm":"M1"}"#,
            "F1",
        ),
        ("F1", r#"{"data":{}}"#, "F1"),
    ] {
        let mut s = ObservationSession::recheck(&reference_observation("1.1h"));
        s.written(3).unwrap();
        let data = STANDARD.encode(payload);
        s.feed(format!("FF {tag} {data}\nok\n").as_bytes());
        let detail = s.failure().unwrap().to_string();
        assert!(
            detail.contains(expected) && !detail.contains(&data),
            "{detail}"
        );
    }
}

#[test]
fn nova825_busy_status_cannot_hide_a_trailing_interlock_during_handoff() {
    // A busy status normally permits a later automatic, read-only recheck.
    for tail in ["FF LD 1\r\n", "ok\r\nFF AL L2 1\r\n", "FF AL L", "F"] {
        let mut s = ObservationSession::initial();
        s.feed(format!("<Run|MPos:0,0,0>\r\n{tail}").as_bytes());
        assert!(
            matches!(s.failure(), Some(ReadinessBlocker::Toocaa { .. })),
            "{:?} {tail}",
            s.failure()
        );
        assert!(s.next_write().is_none());
    }
}

#[test]
fn nova825_metadata_arrays_cannot_masquerade_as_device_identity() {
    use base64::{engine::general_purpose::STANDARD, Engine};
    for json in [
        r#"[[["1","lab"]]]"#,
        r#"{"data":{"toocaaNova":["1","lab"]}}"#,
    ] {
        let data = STANDARD.encode(json);
        let mut s = ObservationSession::initial();
        s.feed(format!("FF F1 {data}\n").as_bytes());
        assert!(s.failure().is_some(), "{json}");
    }
}
