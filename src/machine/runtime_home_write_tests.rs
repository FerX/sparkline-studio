use super::*;

struct HomePort {
    accepted: Vec<u8>,
    prefix: usize,
    stall: bool,
    temporary_zeros: usize,
    reset_accepts: bool,
    reset_attempts: usize,
    cancel_owner: Option<Arc<AtomicBool>>,
    cancel_command: Option<(mpsc::SyncSender<Command>, Command)>,
    progress_delay: Duration,
}

impl HomePort {
    fn new(prefix: usize) -> Self {
        Self {
            accepted: Vec::new(),
            prefix,
            stall: true,
            temporary_zeros: 0,
            reset_accepts: true,
            reset_attempts: 0,
            cancel_owner: None,
            cancel_command: None,
            progress_delay: Duration::ZERO,
        }
    }
}

impl MachineTransport for HomePort {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        if bytes == [0x18] {
            self.reset_attempts += 1;
            if self.reset_accepts {
                self.accepted.push(0x18);
                return Ok(1);
            }
            return Ok(0);
        }
        if self.accepted.len() < self.prefix {
            let count = if self.progress_delay.is_zero() {
                (self.prefix - self.accepted.len()).min(bytes.len())
            } else {
                thread::sleep(self.progress_delay);
                1
            };
            self.accepted.extend_from_slice(&bytes[..count]);
            return Ok(count);
        }
        if self.stall || self.temporary_zeros > 0 {
            self.temporary_zeros = self.temporary_zeros.saturating_sub(1);
            if let Some(owner) = self.cancel_owner.take() {
                owner.store(true, Ordering::Release);
            }
            if let Some((commands, command)) = self.cancel_command.take() {
                commands.send(command).unwrap();
            }
            return Ok(0);
        }
        self.accepted.push(bytes[0]);
        Ok(1)
    }
    fn read(&mut self, _: &mut [u8]) -> Result<TransportPoll, String> {
        panic!("Home command admission does not consume cycle responses")
    }
}

fn guarded_stall(
    prefix: usize,
    reset_accepts: bool,
    progress_delay: Duration,
) -> (HomeFailure, HomePort, Duration) {
    let (_tx, commands) = mpsc::sync_channel(8);
    let controls = WorkerControls::default();
    let cancel = controls.owner_closed.clone();
    let (result_tx, result_rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        let mut port = HomePort::new(prefix);
        port.reset_accepts = reset_accepts;
        port.progress_delay = progress_delay;
        let began = Instant::now();
        let result = write_home_command(&mut port, &commands, &controls);
        result_tx.send((result, port, began.elapsed())).ok();
    });
    let result = result_rx.recv_timeout(Duration::from_secs(5));
    if result.is_err() {
        cancel.store(true, Ordering::Release);
    }
    worker.join().unwrap();
    let (result, port, elapsed) =
        result.unwrap_or_else(|_| panic!("Home write never reached a finite terminal result"));
    match result {
        Err(failure) => (failure, port, elapsed),
        Ok(()) => panic!("stalled Home command falsely accepted"),
    }
}

#[test]
fn home_unsent_and_partial_stalls_have_one_deadline_and_no_command_replay() {
    for prefix in 0..3 {
        let (failure, port, elapsed) = guarded_stall(prefix, true, Duration::ZERO);
        match failure {
            HomeFailure::Terminal(RuntimeState::Uncertain, cause) => {
                let message = cause.text;
                assert!(message.contains("write timed out"), "{message}")
            }
            _ => panic!("Home timeout did not remain Uncertain"),
        }
        assert!(elapsed >= Duration::from_secs(3));
        assert!(elapsed < Duration::from_secs(5));
        assert_eq!(&port.accepted[..prefix], &b"$H\n"[..prefix]);
        assert_eq!(port.reset_attempts, usize::from(prefix > 0));
        assert_eq!(port.accepted.len(), prefix + usize::from(prefix > 0));
        assert!(!port.accepted.contains(&b'\n'));
    }
}

#[test]
fn home_write_timeout_keeps_the_cause_when_the_single_abort_reset_is_unaccepted() {
    let (failure, port, _) = guarded_stall(1, false, Duration::ZERO);
    match failure {
        HomeFailure::Terminal(RuntimeState::Uncertain, cause) => {
            let message = cause.text;
            assert!(message.contains("write timed out"), "{message}");
            assert!(message.contains("abort reset"), "{message}");
        }
        _ => panic!("failed Home abort reset did not remain Uncertain"),
    }
    assert_eq!(port.reset_attempts, 1);
    assert_eq!(port.accepted, b"$");
}

#[test]
fn partial_home_progress_does_not_restart_the_whole_command_budget() {
    let (failure, port, elapsed) = guarded_stall(2, true, Duration::from_millis(1100));
    assert!(matches!(
        failure,
        HomeFailure::Terminal(RuntimeState::Uncertain, _)
    ));
    assert!(elapsed >= Duration::from_secs(3));
    assert!(elapsed < Duration::from_secs(5));
    assert_eq!(port.accepted, b"$H\x18");
    assert_eq!(port.reset_attempts, 1);
}

#[test]
fn finite_zero_byte_home_writes_send_only_the_remaining_suffix() {
    let (_tx, commands) = mpsc::sync_channel(8);
    let mut port = HomePort::new(1);
    port.stall = false;
    port.temporary_zeros = 3;
    assert!(write_home_command(&mut port, &commands, &WorkerControls::default()).is_ok());
    assert_eq!(port.accepted, b"$H\n");
    assert_eq!(port.reset_attempts, 0);
}

#[test]
fn owner_close_and_stop_home_cancel_between_zero_byte_attempts() {
    for prefix in 0..3 {
        for owner_close in [false, true] {
            let (tx, commands) = mpsc::sync_channel(8);
            let controls = WorkerControls::default();
            let mut port = HomePort::new(prefix);
            if owner_close {
                port.cancel_owner = Some(controls.owner_closed.clone());
            } else {
                port.cancel_command = Some((tx, Command::StopHome));
            }
            let began = Instant::now();
            let result = write_home_command(&mut port, &commands, &controls);
            match (prefix, result) {
                (0, Err(HomeFailure::CancelledBeforeMotion(_))) => {}
                (_, Err(HomeFailure::Terminal(RuntimeState::Uncertain, _))) if prefix > 0 => {}
                _ => panic!("Home cancellation changed accepted-byte semantics"),
            }
            assert!(began.elapsed() < Duration::from_secs(1));
            assert_eq!(port.reset_attempts, usize::from(prefix > 0));
            assert_eq!(&port.accepted[..prefix], &b"$H\n"[..prefix]);
        }
    }
}

#[test]
fn disconnect_during_home_admission_remains_terminal_without_resetting_an_unsent_command() {
    for prefix in 0..3 {
        let (tx, commands) = mpsc::sync_channel(8);
        let mut port = HomePort::new(prefix);
        port.cancel_command = Some((tx, Command::Disconnect));
        let result = write_home_command(&mut port, &commands, &WorkerControls::default());
        match (prefix, result) {
            (0, Err(HomeFailure::CancelledBeforeMotion(_))) => {}
            (_, Err(HomeFailure::Terminal(RuntimeState::Uncertain, _))) if prefix > 0 => {}
            _ => panic!("Home disconnect changed accepted-byte semantics"),
        }
        assert_eq!(port.reset_attempts, usize::from(prefix > 0));
        assert_eq!(&port.accepted[..prefix], &b"$H\n"[..prefix]);
    }
}

#[test]
fn nova825_home_never_loses_a_fault_beside_idle() {
    struct Replies(std::collections::VecDeque<&'static [u8]>);
    impl MachineTransport for Replies {
        fn write(&mut self, data: &[u8]) -> Result<usize, String> {
            Ok(data.len())
        }
        fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
            let Some(bytes) = self.0.pop_front() else {
                return Ok(TransportPoll::Disconnected);
            };
            buffer[..bytes.len()].copy_from_slice(bytes);
            Ok(TransportPoll::Read(bytes.len()))
        }
    }
    for chunks in [
        vec![&b"ok\n<Idle|WPos:0,0,0>\nFF LD 1\n"[..]],
        vec![b"ok\nFF E", b"R 3\n<Idle|WPos:0,0,0>\n"],
        vec![b"ok\n<Idle|WPos:0,0,0>\nFF AL", b" M2 1\n"],
    ] {
        let (_tx, commands) = mpsc::sync_channel(2);
        let mut port = Replies(chunks.into());
        let result = wait_home_completion(&mut port, &commands, &WorkerControls::default());
        assert!(
            matches!(result,Err(HomeFailure::Terminal(RuntimeState::Uncertain,cause)) if cause.text.contains("TOOCAA"))
        );
    }
}
