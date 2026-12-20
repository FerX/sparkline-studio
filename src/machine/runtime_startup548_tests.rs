//! Independent delayed-boot transcript through the actual initial driver.
use super::*;
use std::{collections::BTreeMap, sync::Mutex};
struct DelayedBoot {
    started: Instant,
    banner: bool,
    build_reply_at: Duration,
    input: Vec<u8>,
    output: VecDeque<u8>,
    replies: BTreeMap<Vec<u8>, Vec<u8>>,
    wire: Arc<Mutex<Vec<u8>>>,
}
impl MachineTransport for DelayedBoot {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let count = bytes.len().min(2);
        self.wire.lock().unwrap().extend_from_slice(&bytes[..count]);
        for &byte in &bytes[..count] {
            if !self.banner {
                continue;
            } // bootloader loses the first probe
            if byte == b'?' {
                self.output.extend(&self.replies[b"?".as_slice()]);
            } else {
                self.input.push(byte);
                if byte == b'\n' {
                    let reply = self
                        .replies
                        .get(&self.input)
                        .ok_or("Unexpected startup query")?;
                    self.output.extend(reply);
                    self.input.clear();
                }
            }
        }
        Ok(count)
    }
    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        if !self.banner && self.started.elapsed() >= Duration::from_millis(1_200) {
            self.banner = true;
            self.output.extend(b"Grbl 1.1h ['$' for help]\r\n");
        }
        if self.output.front() == Some(&b'[') && self.started.elapsed() < self.build_reply_at {
            return Ok(TransportPoll::NoData);
        }
        let n = bytes.len().min(self.output.len()).min(7);
        for dest in &mut bytes[..n] {
            *dest = self.output.pop_front().unwrap();
        }
        Ok(if n == 0 {
            TransportPoll::NoData
        } else {
            TransportPoll::Read(n)
        })
    }
}
fn fixture() -> (MachineProfile, DelayedBoot, Arc<Mutex<Vec<u8>>>) {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/fixtures/firmware/grbl-1.1h.json")).unwrap();
    let replies = fixture["stages"]
        .as_array()
        .unwrap()
        .iter()
        .skip(1)
        .map(|s| {
            (
                s["query"].as_str().unwrap().as_bytes().to_vec(),
                s["reply"].as_str().unwrap().as_bytes().to_vec(),
            )
        })
        .collect();
    let wire = Arc::new(Mutex::new(vec![]));
    let profile: MachineProfile = serde_json::from_str(r#"{"id":"slowboot","name":"Slow boot fixture","serial_port":"virtual://fixture","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"}"#).unwrap();
    let transport = DelayedBoot {
        started: Instant::now(),
        banner: false,
        build_reply_at: Duration::ZERO,
        input: vec![],
        output: VecDeque::new(),
        replies,
        wire: wire.clone(),
    };
    (profile, transport, wire)
}
#[test]
fn communication548_initial_late_boot_recovers_once_but_recheck_cannot_retry() {
    for purpose in [
        ObservationPurpose::Initial(&|_| {}),
        ObservationPurpose::Recheck,
        ObservationPurpose::StopRecovery,
    ] {
        let (profile, mut transport, wire) = fixture();
        let (_tx, commands) = mpsc::sync_channel(8);
        let controls = WorkerControls::default();
        let result = drive_observation_for(
            ObservationSession::for_profile(&profile),
            &mut transport,
            &commands,
            9,
            &Instant::now(),
            &controls,
            purpose,
        );
        let wire = wire.lock().unwrap().clone();
        let probes = wire.windows(3).filter(|p| *p == b"$I\n").count();
        if matches!(purpose, ObservationPurpose::Initial(_)) {
            let observation = result.unwrap_or_else(|_| panic!("late initial boot refused"));
            assert_eq!(
                observation
                    .detected_firmware()
                    .map(crate::machine::ControllerDialect::key),
                Some("1.1h")
            );
            assert_eq!(probes, 2);
            assert!(wire.ends_with(b"?"));
        } else {
            assert!(result.is_err());
            assert_eq!(probes, 1);
        }
        assert!(!wire.contains(&0x18));
    }
}
#[test]
fn communication548_initial_wait_is_cancellable_without_reset_or_replay() {
    let (profile, mut transport, wire) = fixture();
    let (tx, commands) = mpsc::sync_channel(8);
    tx.try_send(Command::Disconnect).unwrap();
    let result = drive_observation_for(
        ObservationSession::for_profile(&profile),
        &mut transport,
        &commands,
        9,
        &Instant::now(),
        &WorkerControls::default(),
        ObservationPurpose::Initial(&|_| {}),
    );
    assert!(matches!(result, Err(ObservationFailure::Cancelled(_))));
    assert!(wire.lock().unwrap().is_empty());
}

#[test]
fn communication548_valid_initial_banner_allows_build_after_three_seconds() {
    let (profile, mut transport, _) = fixture();
    transport.build_reply_at = Duration::from_millis(3_200);
    let (_tx, commands) = mpsc::sync_channel(8);
    let clock = Instant::now();
    let result = drive_observation_for(
        ObservationSession::for_profile(&profile),
        &mut transport,
        &commands,
        9,
        &clock,
        &WorkerControls::default(),
        ObservationPurpose::Initial(&|_| {}),
    );
    assert!(result.is_ok());
    assert!(clock.elapsed() >= Duration::from_secs(3));
    assert!(clock.elapsed() < Duration::from_secs(8));
}

#[test]
fn feedback804_driver_drains_fragments_and_waits_for_a_solicited_idle() {
    for (query, tail) in [
        ("$I\n", "[MSG:INFO: Network]\r\n"),
        ("$#\n", "<Idle|MPos:0,0,0>\r\n"),
        ("?", "ALARM:1\r\n"),
        ("?", "[MSG:INFO: ready]\r\nALARM:1\r\n"),
    ] {
        let (p, mut t, wire) = fixture();
        t.banner = true;
        t.output.extend(b"Grbl 1.1h ['$' for help]\r\n");
        t.replies
            .get_mut(query.as_bytes())
            .unwrap()
            .extend(tail.as_bytes());
        let (_tx, commands) = mpsc::sync_channel(8);
        let result = drive_observation_for(
            ObservationSession::for_profile(&p),
            &mut t,
            &commands,
            9,
            &Instant::now(),
            &WorkerControls::default(),
            ObservationPurpose::Initial(&|_| {}),
        );
        assert_eq!(result.is_err(), query == "?", "{tail}");
        assert_eq!(&*wire.lock().unwrap(), b"$I\n$$\n$G\n$#\n?");
    }
}

#[test]
fn feedback804_recheck_never_uses_an_already_queued_build_reply() {
    let (p, mut t, wire) = fixture();
    t.banner = true;
    t.output.extend(&t.replies[b"$I\n".as_slice()]);
    let (_tx, commands) = mpsc::sync_channel(8);
    let mut observation = ObservationSession::for_profile(&p);
    observation.probe_running_controller();
    let result = drive_observation_for(
        observation,
        &mut t,
        &commands,
        9,
        &Instant::now(),
        &WorkerControls::default(),
        ObservationPurpose::Recheck,
    );
    assert!(result.is_err());
    assert!(wire.lock().unwrap().is_empty());
}
