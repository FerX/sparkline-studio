//! Typed jog actor used by the machine runtime.

use super::*;

const IO_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_STATUS_RECORD: usize = 512;

pub(super) struct JogWorkerResult {
    pub(super) session: GrblSession,
    pub(super) cancelled: bool,
}

#[derive(Debug)]
pub(super) struct JogFailure {
    pub(super) message: Cause,
    pub(super) uncertain: bool,
}

/// Executes exactly one admitted `$J=` command. The generic execution stop/reset
/// path is deliberately not used: a confirmed Jog is cancelled only with 0x85.
pub(super) fn perform_jog<T: MachineTransport>(
    admitted: (JogAdmission, u64),
    transport: &mut T,
    proof: &ConnectionProof,
    commands: &mpsc::Receiver<Command>,
    events: &status_events::Sender,
    clock: &Instant,
    controls: &WorkerControls,
) -> Result<JogWorkerResult, JogFailure> {
    let (admission, request) = admitted;
    if pre_motion_cancelled(commands, controls)? {
        let session = fresh_session(transport, proof, commands, clock, controls, false)?;
        return Ok(JogWorkerResult {
            session,
            cancelled: true,
        });
    }

    let mut session = fresh_session(transport, proof, commands, clock, controls, false)?;
    let coordinates = session.latest_coordinates().ok_or_else(|| JogFailure {
        message: "Controller did not provide a coherent idle position for Jog".into(),
        uncertain: false,
    })?;
    controls
        .plane
        .check(coordinates.wco_mm)
        .map_err(|message| JogFailure {
            message: message.into(),
            uncertain: false,
        })?;
    admission
        .validate_current(
            &proof.profile,
            proof.connection_epoch,
            coordinates,
            clock.elapsed().as_millis() as u64,
        )
        .map_err(|message| JogFailure {
            message: message.into(),
            uncertain: false,
        })?;
    if pre_motion_cancelled(commands, controls)? {
        return Ok(JogWorkerResult {
            session,
            cancelled: true,
        });
    }

    let plan_id = admission.snapshot().plan_id.clone();
    let timeout = jog_timeout(&admission)?;
    let target =
        crate::machine::quantize_frame_point(admission.target_mm()).map_err(|message| {
            JogFailure {
                message: message.into(),
                uncertain: false,
            }
        })?;
    session
        .start_coordinate_operation(
            admission.into_snapshot().with_jog_end(target, coordinates),
            clock.elapsed().as_millis() as u64,
            &controls.cancel_start,
        )
        .map_err(|message| JogFailure {
            message: message.into(),
            uncertain: false,
        })?;

    let mut tracked = TrackingTransport::new(transport);
    let started = Instant::now();
    let mut observed_jog = false;
    let mut published_position = None;
    let mut cancel_pending = false;

    loop {
        if controls.owner_closed.load(Ordering::Acquire) {
            best_effort_cancel(&mut tracked, controls);
            return Err(JogFailure {
                message: "Connection owner closed during Jog; no automatic replay".into(),
                uncertain: tracked.jog_bytes_written,
            });
        }
        while let Ok(command) = controls.communication.try_command(commands) {
            match command {
                Command::CancelJog => cancel_pending = true,
                Command::RefreshStatus => {}
                Command::ClearConsole => session.clear_diagnostic_records(),
                Command::Disconnect => {
                    best_effort_cancel(&mut tracked, controls);
                    return Err(JogFailure {
                        message: "Connection closed during Jog; no automatic replay".into(),
                        uncertain: tracked.jog_bytes_written,
                    });
                }
                _ => {
                    best_effort_cancel(&mut tracked, controls);
                    return Err(JogFailure {
                        message: "Jog was interrupted by another machine command".into(),
                        uncertain: tracked.jog_bytes_written,
                    });
                }
            }
        }

        session
            .poll_transport(&mut tracked, clock.elapsed().as_millis() as u64)
            .map_err(|message| {
                best_effort_cancel(&mut tracked, controls);
                JogFailure {
                    message,
                    uncertain: tracked.jog_bytes_written,
                }
            })?;

        observed_jog |= tracked.last_state.as_deref() == Some("Jog");
        let position_sequence = session
            .latest_coordinates()
            .map(|position| position.sequence);
        if tracked.jog_bytes_written
            && session.state() == SessionState::Running
            && position_sequence != published_position
        {
            let mut update = status(
                &session,
                Some(plan_id.clone()),
                "Jogging…",
                Some(proof.observation.clone()),
            );
            update.state = if observed_jog {
                RuntimeState::Jogging
            } else {
                RuntimeState::JogStarting
            };
            update.jog_request = Some(request);
            let _ = events.send(update);
            published_position = position_sequence;
        }

        if cancel_pending && !tracked.jog_bytes_written {
            return Ok(JogWorkerResult {
                session,
                cancelled: true,
            });
        }
        if cancel_pending
            && observed_jog
            && session.progress().acknowledged_lines == 1
            && session.response_boundary()
            && tracked.response_boundary()
        {
            write_jog_cancel(&mut tracked, controls)?;
            drop(tracked);
            let session = fresh_session(transport, proof, commands, clock, controls, true)?;
            return Ok(JogWorkerResult {
                session,
                cancelled: true,
            });
        }

        if session.state() == SessionState::Complete {
            if !session
                .latest_coordinates()
                .is_some_and(|coordinates| coordinates.idle)
            {
                return Err(JogFailure {
                    message: "Jog completed without a fresh idle position".into(),
                    uncertain: true,
                });
            }
            return Ok(JogWorkerResult {
                session,
                cancelled: false,
            });
        }
        if matches!(
            session.state(),
            SessionState::Alarm
                | SessionState::Error
                | SessionState::Uncertain
                | SessionState::Disconnected
        ) {
            best_effort_cancel(&mut tracked, controls);
            return Err(JogFailure {
                message: session
                    .fault_cause()
                    .unwrap_or_else(|| "Jog did not complete safely".into()),
                uncertain: tracked.jog_bytes_written,
            });
        }
        if started.elapsed() > timeout {
            best_effort_cancel(&mut tracked, controls);
            return Err(JogFailure {
                message: "Jog completion timed out; reconnect and inspect the controller".into(),
                uncertain: tracked.jog_bytes_written,
            });
        }

        thread::sleep(Duration::from_millis(3));
    }
}

fn pre_motion_cancelled(
    commands: &mpsc::Receiver<Command>,
    controls: &WorkerControls,
) -> Result<bool, JogFailure> {
    while let Ok(command) = controls.communication.try_command(commands) {
        match command {
            Command::CancelJog => return Ok(true),
            Command::RefreshStatus | Command::ClearConsole => {}
            Command::Disconnect => {
                return Err(JogFailure {
                    message: "Connection closed before Jog".into(),
                    uncertain: false,
                })
            }
            _ => {
                return Err(JogFailure {
                    message: "Jog was replaced by another machine command".into(),
                    uncertain: false,
                })
            }
        }
    }
    Ok(false)
}

fn fresh_session<T: MachineTransport>(
    transport: &mut T,
    proof: &ConnectionProof,
    commands: &mpsc::Receiver<Command>,
    clock: &Instant,
    controls: &WorkerControls,
    after_cancel: bool,
) -> Result<GrblSession, JogFailure> {
    let mut session =
        GrblSession::new(proof.profile.clone(), 5_000).map_err(|message| JogFailure {
            message: message.into(),
            uncertain: after_cancel,
        })?;
    session
        .seed_controller_observation(&proof.observation)
        .map_err(|message| JogFailure {
            message: message.into(),
            uncertain: after_cancel,
        })?;
    let deadline = Instant::now() + Duration::from_secs(8);
    for _ in 0..256 {
        if controls.owner_closed.load(Ordering::Acquire) {
            return Err(JogFailure {
                message: "Connection owner closed while reading the Jog position".into(),
                uncertain: after_cancel,
            });
        }
        while let Ok(command) = controls.communication.try_command(commands) {
            match command {
                Command::CancelJog | Command::RefreshStatus | Command::ClearConsole
                    if after_cancel => {}
                Command::RefreshStatus | Command::ClearConsole => {}
                _ => {
                    return Err(JogFailure {
                        message: "Jog position read was interrupted".into(),
                        uncertain: after_cancel,
                    })
                }
            }
        }
        let baseline = session.diagnostic_records().len();
        session
            .request_diagnostic_status()
            .map_err(|message| JogFailure {
                message: message.into(),
                uncertain: after_cancel,
            })?;
        loop {
            if controls.owner_closed.load(Ordering::Acquire) || Instant::now() >= deadline {
                return Err(JogFailure {
                    message: "Timed out reading a fresh idle position after Jog".into(),
                    uncertain: after_cancel,
                });
            }
            session
                .poll_transport(transport, clock.elapsed().as_millis() as u64)
                .map_err(|message| JogFailure {
                    message,
                    uncertain: after_cancel,
                })?;
            if matches!(
                session.state(),
                SessionState::Alarm
                    | SessionState::Error
                    | SessionState::Uncertain
                    | SessionState::Disconnected
            ) {
                return Err(JogFailure {
                    message: session
                        .fault_cause()
                        .unwrap_or_else(|| "Controller is unavailable after Jog".into()),
                    uncertain: after_cancel,
                });
            }
            if session.response_boundary() && session.diagnostic_records().len() > baseline {
                break;
            }
            thread::sleep(Duration::from_millis(3));
        }
        if session
            .latest_coordinates()
            .is_some_and(|coordinates| coordinates.idle)
        {
            return Ok(session);
        }
    }
    Err(JogFailure {
        message: "Controller did not provide a coherent idle work offset after Jog".into(),
        uncertain: after_cancel,
    })
}

fn jog_timeout(admission: &JogAdmission) -> Result<Duration, JogFailure> {
    let source = admission
        .snapshot()
        .program
        .memory_bytes()
        .ok_or_else(|| JogFailure {
            message: "Jog command is not retained in memory".into(),
            uncertain: false,
        })?;
    let text = std::str::from_utf8(source).map_err(|_| JogFailure {
        message: "Jog command is not ASCII".into(),
        uncertain: false,
    })?;
    let feed = text
        .split_ascii_whitespace()
        .find_map(|word| word.strip_prefix('F'))
        .and_then(|value| value.trim_end_matches('\n').parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value > 0.0)
        .ok_or_else(|| JogFailure {
            message: "Jog command has no valid feed rate".into(),
            uncertain: false,
        })?;
    let current = admission.coordinates().work_mm;
    let target = admission.target_mm();
    let distance = (target[0] - current[0])
        .abs()
        .max((target[1] - current[1]).abs());
    Ok(Duration::from_secs_f64(
        (distance / feed * 60.0 + 15.0).clamp(15.0, 10_000.0),
    ))
}

fn write_jog_cancel<T: MachineTransport>(
    transport: &mut TrackingTransport<'_, T>,
    controls: &WorkerControls,
) -> Result<(), JogFailure> {
    let _permit = controls
        .communication
        .permit_abort(communication::AbortKind::JogCancel);
    let started = Instant::now();
    loop {
        match transport.write_with_cause(&[0x85]) {
            Ok(1) => return Ok(()),
            Ok(0) if started.elapsed() <= IO_TIMEOUT => thread::sleep(Duration::from_millis(3)),
            Ok(0) => {
                return Err(JogFailure {
                    message: "Timed out writing Jog cancel".into(),
                    uncertain: true,
                })
            }
            Ok(_) => {
                return Err(JogFailure {
                    message: "Transport returned an invalid Jog-cancel write count".into(),
                    uncertain: true,
                })
            }
            Err(message) => {
                return Err(JogFailure {
                    message,
                    uncertain: true,
                })
            }
        }
    }
}

fn best_effort_cancel<T: MachineTransport>(
    transport: &mut TrackingTransport<'_, T>,
    controls: &WorkerControls,
) {
    if transport.jog_bytes_written {
        let _permit = controls
            .communication
            .permit_abort(communication::AbortKind::JogCancel);
        let _ = transport.write(&[0x85]);
    }
}

struct TrackingTransport<'a, T> {
    inner: &'a mut T,
    record: Vec<u8>,
    last_state: Option<String>,
    jog_bytes_written: bool,
}

impl<'a, T> TrackingTransport<'a, T> {
    fn new(inner: &'a mut T) -> Self {
        Self {
            inner,
            record: Vec::new(),
            last_state: None,
            jog_bytes_written: false,
        }
    }

    fn response_boundary(&self) -> bool {
        self.record.is_empty()
    }

    fn observe(&mut self, bytes: &[u8]) {
        for byte in bytes {
            if matches!(*byte, b'\r' | b'\n') {
                if let Ok(record) = std::str::from_utf8(&self.record) {
                    if let Some(state) = record
                        .strip_prefix('<')
                        .and_then(|record| record.strip_suffix('>'))
                        .and_then(|record| record.split('|').next())
                    {
                        self.last_state = Some(state.split(':').next().unwrap_or(state).into());
                    }
                }
                self.record.clear();
            } else if self.record.len() < MAX_STATUS_RECORD {
                self.record.push(*byte);
            } else {
                self.record.clear();
            }
        }
    }
}

impl<T: MachineTransport> MachineTransport for TrackingTransport<'_, T> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        self.write_with_cause(bytes).map_err(|cause| cause.text)
    }
    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        self.read_with_cause(buffer).map_err(|cause| cause.text)
    }
    fn write_with_cause(&mut self, bytes: &[u8]) -> Result<usize, Cause> {
        let count = self.inner.write_with_cause(bytes)?;
        if count > bytes.len() {
            return Err("Transport returned an invalid write count".into());
        }
        self.jog_bytes_written |= bytes[..count]
            .iter()
            .any(|byte| !matches!(*byte, b'?' | 0x85));
        Ok(count)
    }

    fn read_with_cause(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, Cause> {
        let result = self.inner.read_with_cause(buffer)?;
        if let TransportPoll::Read(count) = result {
            if count > buffer.len() {
                return Err("Transport returned an invalid read count".into());
            }
            self.observe(&buffer[..count]);
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{build_incremental_jog, CoordinateMode, HomingAssumption, OriginCorner};

    struct MposOnly {
        inner: VirtualController,
        pending: VecDeque<u8>,
        record: Vec<u8>,
        written: Arc<std::sync::Mutex<Vec<u8>>>,
    }

    impl MachineTransport for MposOnly {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            let count = self.inner.write(bytes)?;
            self.written
                .lock()
                .unwrap()
                .extend_from_slice(&bytes[..count]);
            Ok(count)
        }

        fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
            if self.pending.is_empty() {
                let mut source = [0; 512];
                match self.inner.read(&mut source)? {
                    TransportPoll::Read(count) => {
                        self.record.extend(&source[..count]);
                        if !self.record.ends_with(b"\n") {
                            return Ok(TransportPoll::NoData);
                        }
                        let text = std::str::from_utf8(&self.record).unwrap();
                        if let Some(status) = text.strip_prefix('<') {
                            let state = status.split('|').next().unwrap();
                            let work = text
                                .split('|')
                                .find_map(|f| f.strip_prefix("WPos:"))
                                .unwrap();
                            let xy = work
                                .split(',')
                                .take(2)
                                .map(|n| n.parse::<f64>().unwrap())
                                .collect::<Vec<_>>();
                            self.pending.extend(
                                format!(
                                    "<{state}|MPos:{:.3},{:.3},0|FS:0,0>\r\n",
                                    xy[0] + self.inner.work_offset[0],
                                    xy[1] + self.inner.work_offset[1]
                                )
                                .bytes(),
                            );
                        } else {
                            self.pending.extend(&self.record);
                        }
                        self.record.clear();
                    }
                    other => return Ok(other),
                }
            }
            let count = buffer.len().min(self.pending.len()).min(7);
            for byte in &mut buffer[..count] {
                *byte = self.pending.pop_front().unwrap();
            }
            Ok(TransportPoll::Read(count))
        }
    }

    #[test]
    fn recovery335_mpos_only_jog_reuses_parameter_basis_and_recovers_without_reconnect() {
        let written = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut inner = VirtualController::new();
        inner.work_offset = [5., 7.];
        let profile = profile();
        let mut runtime = RuntimeHandle::connect(
            profile.clone(),
            MposOnly {
                inner,
                pending: VecDeque::new(),
                record: Vec::new(),
                written: written.clone(),
            },
        )
        .unwrap();
        let wait = |runtime: &mut RuntimeHandle| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let status = runtime.poll().clone();
                assert!(
                    !matches!(status.state, RuntimeState::Uncertain | RuntimeState::Error),
                    "{}",
                    status.message
                );
                if matches!(status.state, RuntimeState::Ready | RuntimeState::Complete)
                    && status.coordinates.is_some()
                {
                    return status;
                }
                assert!(Instant::now() < deadline, "{}", status.message);
                thread::sleep(Duration::from_millis(2));
            }
        };
        let mut current = wait(&mut runtime).coordinates.unwrap().work_mm;
        for cancel in [false, true, false] {
            let snapshot = build_incremental_jog(&profile, current, [5., 0.], 1000.).unwrap();
            let began = Instant::now();
            runtime.start_jog(&profile, snapshot.clone()).unwrap();
            assert!(runtime.start_jog(&profile, snapshot).is_err());
            if cancel {
                runtime.cancel_jog().unwrap();
            }
            let result = wait(&mut runtime);
            assert!(began.elapsed() < Duration::from_secs(2));
            let observed = result.coordinates.unwrap();
            assert!(observed.idle);
            assert_eq!(observed.wco_mm, [5., 7.]);
            if !cancel {
                assert!((observed.work_mm[0] - current[0] - 5.).abs() < 0.001);
            }
            current = observed.work_mm;
        }
        let wire = written.lock().unwrap();
        assert_eq!(wire.windows(3).filter(|w| *w == b"$J=").count(), 2);
        assert!(!wire.iter().any(|b| matches!(b, b'!' | b'~' | 0x18)));
        runtime.disconnect().unwrap();
    }

    #[derive(Default)]
    struct RecordingTransport {
        writes: Vec<u8>,
        zero_writes: usize,
    }

    impl MachineTransport for RecordingTransport {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            if self.zero_writes > 0 {
                self.zero_writes -= 1;
                return Ok(0);
            }
            let count = bytes.len().min(1);
            self.writes.extend_from_slice(&bytes[..count]);
            Ok(count)
        }

        fn read(&mut self, _buffer: &mut [u8]) -> Result<TransportPoll, String> {
            Ok(TransportPoll::NoData)
        }
    }

    fn profile() -> MachineProfile {
        MachineProfile {
            id: "virtual".into(),
            name: "Virtual GRBL".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115_200,
            workspace_mm: [400.0, 300.0],
            s_max: 1_000,
            version_prefix: "1.1h".into(),
            coordinate_mode: CoordinateMode::DeclaredBounds,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        }
    }

    fn coordinates() -> CoordinateObservation {
        CoordinateObservation {
            work_mm: [20.0, 30.0],
            machine_mm: [25.0, 37.0],
            wco_mm: [5.0, 7.0],
            observed_ms: 100,
            basis_revision: 3,
            sequence: 7,
            idle: true,
        }
    }

    #[test]
    fn tracker_only_admits_a_complete_jog_status_record() {
        let mut transport = RecordingTransport::default();
        let mut tracked = TrackingTransport::new(&mut transport);
        tracked.observe(b"<Jo");
        assert_eq!(tracked.last_state, None);
        assert!(!tracked.response_boundary());
        tracked.observe(b"g|WPos:20,30,0|WCO:5,7,0>\r");
        assert_eq!(tracked.last_state.as_deref(), Some("Jog"));
        assert!(tracked.response_boundary());
    }

    #[test]
    fn successful_and_best_effort_cancel_each_accept_exactly_one_realtime_byte() {
        let mut transport = RecordingTransport {
            zero_writes: 1,
            ..RecordingTransport::default()
        };
        {
            let mut tracked = TrackingTransport::new(&mut transport);
            tracked.jog_bytes_written = true;
            write_jog_cancel(&mut tracked, &WorkerControls::default()).unwrap();
        }
        assert_eq!(transport.writes, vec![0x85]);

        let mut fallback = RecordingTransport::default();
        {
            let mut tracked = TrackingTransport::new(&mut fallback);
            best_effort_cancel(&mut tracked, &WorkerControls::default());
            assert!(tracked.inner.writes.is_empty());
            tracked.jog_bytes_written = true;
            best_effort_cancel(&mut tracked, &WorkerControls::default());
        }
        assert_eq!(fallback.writes, vec![0x85]);
    }

    #[test]
    fn timeout_is_derived_from_the_admitted_distance_and_feed() {
        let profile = profile();
        let coordinates = coordinates();
        let snapshot =
            build_incremental_jog(&profile, coordinates.work_mm, [100.0, 0.0], 60.0).unwrap();
        let admission = JogAdmission::capture(&profile, 4, coordinates, 101, snapshot).unwrap();
        assert_eq!(jog_timeout(&admission).unwrap(), Duration::from_secs(115));
    }
}
