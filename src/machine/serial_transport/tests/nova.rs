//! Exercise the real transport and observation/session owners on a fresh PTY.
use super::*;

fn connect(scenario: &str) -> (Controller, RuntimeHandle, MachineProfile) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/nova_controller.py");
    let mut child = Controller(
        Command::new("python3")
            .arg("-I")
            .arg(path)
            .args(["--pty", "--scenario", scenario])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut name = String::new();
    BufReader::new(child.0.stdout.as_mut().unwrap())
        .read_line(&mut name)
        .unwrap();
    let port = name.trim();
    let suffix = port
        .strip_prefix("/dev/ttys")
        .or_else(|| port.strip_prefix("/dev/pts/"))
        .unwrap();
    assert!(!suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()));
    let profile = MachineProfile {
        id: "nova-test".into(),
        name: "Synthetic NOVA".into(),
        serial_port: port.into(),
        baud: 115_200,
        workspace_mm: [297., 210.],
        s_max: 1000,
        version_prefix: MachineProfile::AUTOMATIC_FIRMWARE.into(),
        coordinate_mode: CoordinateMode::ManualPositioning,
        origin: OriginCorner::LowerLeft,
        homing: HomingAssumption::Manual,
        control_lines: Default::default(),
    };
    let transport = SerialTransport {
        port: serialport::new(port, 0)
            .timeout(Duration::from_millis(5))
            .open()
            .unwrap(),
        empty_reads: 0,
    };
    (
        child,
        RuntimeHandle::connect(profile.clone(), transport).unwrap(),
        profile,
    )
}

#[test]
#[ignore = "local Python NOVA fixture on a new Unix PTY"]
fn nova_pty() {
    for (case, expected) in [
        ("direct", "Execution complete"),
        ("wrapped-only", "error:20"),
        ("cover", "cover open"),
        ("lock", "child lock"),
        ("alarm", "alarm L2"),
        ("status", "FF F2"),
        ("extended-id", "FF F1"),
        ("flags-only", "Missing GRBL buffer capacities"),
        ("masked-build", "Ambiguous or malformed controller [MSG:]"),
        ("mid-cover", "cover open"),
    ] {
        let (_child, mut runtime, _) = connect(case);
        let deadline = Instant::now() + Duration::from_secs(8);
        let send = matches!(case, "direct" | "wrapped-only" | "mid-cover");
        if send {
            wait_until_ready(&mut runtime, deadline);
            let bytes = b"G1 X1 Y2 F100 S0\nG1 X3 Y4 F100 S0\n";
            runtime
                .start(ExecutionSnapshot::from_bytes(Arc::new(bytes.to_vec())).unwrap())
                .unwrap();
        }
        loop {
            let status = runtime.poll();
            match status.state {
                RuntimeState::Complete => {
                    assert_eq!(case, "direct");
                    assert_eq!(status.work_position_mm, Some([3., 4.]));
                    break;
                }
                RuntimeState::Error
                | RuntimeState::Uncertain
                | RuntimeState::NotReady
                | RuntimeState::Alarm => {
                    assert_ne!(case, "direct", "{status:?}");
                    assert!(
                        status.message.contains(expected),
                        "{case}: {}",
                        status.message
                    );
                    break;
                }
                RuntimeState::Ready if !send => panic!("{case} admitted"),
                _ => (),
            }
            assert!(Instant::now() < deadline, "{case} {status:?}");
            thread::sleep(Duration::from_millis(3));
        }
        eprintln!(
            "{case}: {:?} {}",
            runtime.status().state,
            runtime.status().message
        );
    }
}

// Model a reviewed job with a known endpoint. Acknowledgements alone are insufficient.
#[test]
#[ignore = "local Python NOVA fixture on a new Unix PTY"]
fn nova_pty_stationary_peer() {
    let (_child, mut runtime, _) = connect("no-motion");
    let deadline = Instant::now() + Duration::from_secs(8);
    wait_until_ready(&mut runtime, deadline);
    let bytes = b"G1 X3 Y4 F100 S0\n";
    runtime
        .start(
            ExecutionSnapshot::from_bytes(Arc::new(bytes.to_vec()))
                .unwrap()
                .with_plan_end([3000, 4000]),
        )
        .unwrap();
    loop {
        let status = runtime.poll();
        if matches!(
            status.state,
            RuntimeState::Complete | RuntimeState::Error | RuntimeState::Uncertain
        ) {
            assert_eq!(status.state, RuntimeState::Uncertain, "{status:?}");
            assert!(status.message.contains("position"), "{status:?}");
            assert!(status.coordinates.is_none());
            break;
        }
        assert!(Instant::now() < deadline, "{status:?}");
        thread::sleep(Duration::from_millis(3));
    }
}

#[test]
#[ignore = "local Python NOVA fixture on a new Unix PTY"]
fn nova_pty_manual_jog() {
    for case in ["direct", "no-motion"] {
        let (_child, mut runtime, profile) = connect(case);
        let deadline = Instant::now() + Duration::from_secs(8);
        wait_until_ready(&mut runtime, deadline);
        let jog =
            crate::machine::build_incremental_jog(&profile, [0., 0.], [5., 0.], 1000.).unwrap();
        runtime.start_jog(&profile, jog).unwrap();
        loop {
            let status = runtime.poll();
            if matches!(
                status.state,
                RuntimeState::Ready
                    | RuntimeState::Complete
                    | RuntimeState::Error
                    | RuntimeState::Uncertain
            ) {
                eprintln!(
                    "jog {case}: {:?} {} position {:?}",
                    status.state, status.message, status.work_position_mm
                );
                if case == "direct" {
                    assert!(matches!(
                        status.state,
                        RuntimeState::Ready | RuntimeState::Complete
                    ));
                    assert_eq!(status.work_position_mm, Some([5., 0.]));
                } else {
                    assert_eq!(status.state, RuntimeState::Uncertain);
                    assert!(status.message.contains("position"), "{status:?}");
                    assert!(status.coordinates.is_none());
                    assert!(status.work_position_mm.is_none());
                }
                break;
            }
            assert!(Instant::now() < deadline, "{case} {status:?}");
            thread::sleep(Duration::from_millis(3));
        }
    }
}
