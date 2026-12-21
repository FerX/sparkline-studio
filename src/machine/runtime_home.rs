//! Reviewed Home actor; retains the existing admission and cancellation protocol.

use super::*;

#[cfg(test)]
#[path = "runtime_home_write_tests.rs"]
mod write_tests;

fn needs_home_status(
    observation: ControllerObservation,
    admission: HomeAdmission,
    message: &str,
) -> RuntimeStatus {
    RuntimeStatus {
        state: RuntimeState::NeedsHome,
        progress: empty_progress(),
        message: message.into(),
        plan_id: None,
        work_position_mm: None,
        position_observed_ms: None,
        coordinates: None,
        origin_request: None,
        jog_request: None,
        console_records: vec![],
        observation: Some(observation),
        readiness_blockers: vec![],
        home_admission: Some(admission),
        interruption: None,
        fault_recovery: None,
        activity: None,
        controller_code: None,
        communication_issue: None,
    }
}

pub(super) fn run_needs_home<T: MachineTransport>(
    mut transport: T,
    commands: mpsc::Receiver<Command>,
    events: status_events::Sender,
    clock: Instant,
    proof: ConnectionProof,
    admission: HomeAdmission,
    controls: WorkerControls,
) {
    let _ = events.send(needs_home_status(
        proof.observation.clone(),
        admission.clone(),
        "Controller startup lock requires reviewed Home",
    ));
    loop {
        if controls.owner_closed.load(Ordering::Acquire) {
            return;
        }
        let command = if controls.communication.disconnect_request()
            == communication::DisconnectRequest::Confirmed
        {
            Ok(Command::Disconnect)
        } else {
            commands.recv_timeout(Duration::from_millis(25))
        };
        match command {
            Ok(Command::Home(request)) => {
                match perform_home(
                    &mut transport,
                    &commands,
                    &events,
                    &clock,
                    &proof,
                    &request,
                    &controls,
                ) {
                    Ok(observation) => {
                        run(
                            GrblSession::new(proof.profile.clone(), 5_000).unwrap(),
                            transport,
                            commands,
                            events,
                            clock,
                            ConnectionProof {
                                observation,
                                ..proof
                            },
                            controls,
                        );
                        return;
                    }
                    Err(HomeFailure::CancelledBeforeMotion(message)) => {
                        let _ = events.send(needs_home_status(
                            proof.observation.clone(),
                            admission.clone(),
                            &message,
                        ));
                    }
                    Err(HomeFailure::Terminal(state, message)) => {
                        let _ = events.send(RuntimeStatus {
                            state,
                            progress: empty_progress(),
                            activity: None,
                            controller_code: message.code,
                            communication_issue: message.communication_issue,
                            message: message.text,
                            plan_id: None,
                            work_position_mm: None,
                            position_observed_ms: None,
                            coordinates: None,
                            origin_request: None,
                            jog_request: None,
                            console_records: vec![],
                            observation: Some(proof.observation.clone()),
                            readiness_blockers: vec![],
                            home_admission: None,
                            interruption: None,
                            fault_recovery: None,
                        });
                        return;
                    }
                }
            }
            Ok(Command::Disconnect) => {
                controls.communication.confirm_disconnect();
                let _ = events.send(RuntimeStatus {
                    state: RuntimeState::Disconnected,
                    progress: empty_progress(),
                    message: "Disconnected".into(),
                    plan_id: None,
                    work_position_mm: None,
                    position_observed_ms: None,
                    coordinates: None,
                    origin_request: None,
                    jog_request: None,
                    console_records: vec![],
                    observation: Some(proof.observation.clone()),
                    readiness_blockers: vec![],
                    home_admission: None,
                    interruption: None,
                    fault_recovery: None,
                    activity: None,
                    controller_code: None,
                    communication_issue: None,
                });
                return;
            }
            Ok(_) => {
                let _ = events.send(needs_home_status(
                    proof.observation.clone(),
                    admission.clone(),
                    "Home must be reviewed before this controller can be used",
                ));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

pub(super) enum HomeFailure {
    CancelledBeforeMotion(String),
    Terminal(RuntimeState, Cause),
}

impl HomeFailure {
    fn into_text(self) -> String {
        match self {
            Self::CancelledBeforeMotion(detail) => detail,
            Self::Terminal(_, cause) => cause.text,
        }
    }
}

pub(super) fn perform_home<T: MachineTransport>(
    transport: &mut T,
    commands: &mpsc::Receiver<Command>,
    events: &status_events::Sender,
    clock: &Instant,
    proof: &ConnectionProof,
    requested: &HomeAdmission,
    controls: &WorkerControls,
) -> Result<ControllerObservation, HomeFailure> {
    if requested.connection_epoch != proof.connection_epoch
        || requested.profile_id != proof.profile.id
    {
        return Err(HomeFailure::CancelledBeforeMotion(
            "Device or connection changed; review Home again".into(),
        ));
    }
    let _ = events.send(RuntimeStatus {
        state: RuntimeState::Observing,
        progress: empty_progress(),
        message: "Rechecking controller settings before Home…".into(),
        plan_id: None,
        work_position_mm: None,
        position_observed_ms: None,
        coordinates: None,
        origin_request: None,
        jog_request: None,
        console_records: vec![],
        observation: Some(proof.observation.clone()),
        readiness_blockers: vec![],
        home_admission: None,
        interruption: None,
        fault_recovery: None,
        activity: None,
        controller_code: None,
        communication_issue: None,
    });
    let refreshed = drive_observation(
        ObservationSession::recheck(&proof.observation),
        transport,
        commands,
        proof.connection_epoch,
        clock,
        controls,
    )
    .map_err(|failure| match failure {
        ObservationFailure::Cancelled(message) => HomeFailure::CancelledBeforeMotion(message),
        ObservationFailure::Blocker(blocker) => {
            HomeFailure::Terminal(RuntimeState::Error, blocker.into())
        }
    })?;
    if refreshed.controller_state != requested.observed_state {
        return Err(HomeFailure::CancelledBeforeMotion(
            "Controller state changed; review Home again".into(),
        ));
    }
    refreshed
        .home_admission(&proof.profile, proof.connection_epoch)
        .map_err(|blockers| {
            HomeFailure::CancelledBeforeMotion(
                blockers
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join("; "),
            )
        })?;

    write_home_command(transport, commands, controls)?;
    let _ = events.send(RuntimeStatus {
        state: RuntimeState::Homing,
        progress: empty_progress(),
        message: "Controller homing cycle is running…".into(),
        plan_id: None,
        work_position_mm: None,
        position_observed_ms: None,
        coordinates: None,
        origin_request: None,
        jog_request: None,
        console_records: vec![],
        observation: Some(refreshed.clone()),
        readiness_blockers: vec![],
        home_admission: None,
        interruption: None,
        fault_recovery: None,
        activity: None,
        controller_code: None,
        communication_issue: None,
    });
    wait_home_completion(transport, commands, controls)?;

    let verified = drive_observation(
        ObservationSession::recheck(&refreshed),
        transport,
        commands,
        proof.connection_epoch,
        clock,
        controls,
    )
    .map_err(|failure| HomeFailure::Terminal(RuntimeState::Uncertain, failure.into()))?;
    let blockers = verified.blockers(&proof.profile, proof.connection_epoch);
    if blockers.is_empty() {
        Ok(verified)
    } else {
        Err(HomeFailure::Terminal(
            RuntimeState::Uncertain,
            blockers
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
                .into(),
        ))
    }
}

fn write_home_command<T: MachineTransport>(
    transport: &mut T,
    commands: &mpsc::Receiver<Command>,
    controls: &WorkerControls,
) -> Result<(), HomeFailure> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut written = 0;
    while written < b"$H\n".len() {
        if controls.owner_closed.load(Ordering::Acquire) {
            return Err(if written == 0 {
                HomeFailure::CancelledBeforeMotion("Connection owner closed before Home".into())
            } else {
                write_soft_reset(transport, controls)?;
                HomeFailure::Terminal(
                    RuntimeState::Uncertain,
                    "Connection owner closed during Home admission".into(),
                )
            });
        }
        if let Ok(command) = controls.communication.try_command(commands) {
            return match command {
                Command::Disconnect if written == 0 => Err(HomeFailure::CancelledBeforeMotion(
                    "Connection cancelled before Home motion".into(),
                )),
                Command::StopHome | Command::Stop => {
                    if written == 0 {
                        Err(HomeFailure::CancelledBeforeMotion(
                            "Home cancelled before motion".into(),
                        ))
                    } else {
                        write_soft_reset(transport, controls)?;
                        Err(HomeFailure::Terminal(
                            RuntimeState::Uncertain,
                            "Home was aborted; controller position is uncertain".into(),
                        ))
                    }
                }
                _ => {
                    if written > 0 {
                        write_soft_reset(transport, controls)?;
                    }
                    Err(HomeFailure::Terminal(
                        RuntimeState::Uncertain,
                        "Home was interrupted by another command".into(),
                    ))
                }
            };
        }
        if Instant::now() >= deadline {
            let mut message =
                "Home command write timed out; controller position is uncertain".to_owned();
            if written > 0 {
                if let Err(failure) = write_soft_reset(transport, controls) {
                    let detail = failure.into_text();
                    message.push_str("; ");
                    message.push_str(&detail);
                }
            }
            return Err(HomeFailure::Terminal(
                RuntimeState::Uncertain,
                message.into(),
            ));
        }
        match transport.write_with_cause(&b"$H\n"[written..]) {
            Ok(0) => {}
            Ok(count) if count <= b"$H\n".len() - written => written += count,
            Ok(_) => {
                return Err(HomeFailure::Terminal(
                    RuntimeState::Uncertain,
                    "Invalid Home write progress".into(),
                ))
            }
            Err(error) => return Err(HomeFailure::Terminal(RuntimeState::Uncertain, error)),
        }
        thread::sleep(Duration::from_millis(2));
    }
    Ok(())
}

fn write_soft_reset<T: MachineTransport>(
    transport: &mut T,
    controls: &WorkerControls,
) -> Result<(), HomeFailure> {
    let _permit = controls
        .communication
        .permit_abort(communication::AbortKind::Reset);
    match transport.write_with_cause(&[0x18]) {
        Ok(1) => Ok(()),
        Ok(_) => Err(HomeFailure::Terminal(
            RuntimeState::Uncertain,
            "Could not send the Home abort reset".into(),
        )),
        Err(error) => Err(HomeFailure::Terminal(RuntimeState::Uncertain, error)),
    }
}

fn abort_extension<T: MachineTransport>(
    transport: &mut T,
    controls: &WorkerControls,
    fault: crate::machine::ToocaaFault,
) -> HomeFailure {
    let outcome = match write_soft_reset(transport, controls) {
        Ok(()) => "Home abort reset transmitted; physical stop unverified".to_owned(),
        Err(e) => e.into_text(),
    };
    HomeFailure::Terminal(
        RuntimeState::Uncertain,
        format!("{fault} during Home; {outcome}").into(),
    )
}

fn wait_home_completion<T: MachineTransport>(
    transport: &mut T,
    commands: &mpsc::Receiver<Command>,
    controls: &WorkerControls,
) -> Result<(), HomeFailure> {
    let started = Instant::now();
    let mut line = Vec::new();
    let mut acknowledged = false;
    let mut idle = false;
    let mut status_requested = false;
    loop {
        if controls.owner_closed.load(Ordering::Acquire) {
            write_soft_reset(transport, controls)?;
            return Err(HomeFailure::Terminal(
                RuntimeState::Uncertain,
                "Connection owner closed during Home".into(),
            ));
        }
        if started.elapsed() > Duration::from_secs(120) {
            write_soft_reset(transport, controls)?;
            return Err(HomeFailure::Terminal(
                RuntimeState::Uncertain,
                "Home timed out; controller position is uncertain".into(),
            ));
        }
        if let Ok(command) = controls.communication.try_command(commands) {
            return match command {
                Command::StopHome | Command::Stop => {
                    write_soft_reset(transport, controls)?;
                    Err(HomeFailure::Terminal(
                        RuntimeState::Uncertain,
                        "Home was aborted; controller position is uncertain".into(),
                    ))
                }
                Command::Disconnect => {
                    let outcome = match write_soft_reset(transport, controls) {
                        Ok(()) => {
                            "Home abort reset byte transmitted; physical Stop remains unverified"
                                .to_owned()
                        }
                        Err(failure) => {
                            format!("Home abort reset not confirmed: {}", failure.into_text())
                        }
                    };
                    Err(HomeFailure::Terminal(
                        RuntimeState::Uncertain,
                        format!("Connection interrupted during Home; {outcome}").into(),
                    ))
                }
                _ => Err(HomeFailure::Terminal(
                    RuntimeState::Uncertain,
                    "Home was interrupted by another command".into(),
                )),
            };
        }
        if acknowledged && !status_requested && line.is_empty() {
            match transport.write_with_cause(b"?") {
                Ok(1) => status_requested = true,
                Ok(0) => {}
                Ok(_) => unreachable!(),
                Err(error) => return Err(home_communication_failure(transport, controls, error)),
            }
        }
        let mut bytes = [0_u8; 256];
        match transport.read_with_cause(&mut bytes) {
            Ok(TransportPoll::Read(count)) if count <= bytes.len() => {
                for &byte in &bytes[..count] {
                    if matches!(byte, b'\r' | b'\n') {
                        if line.is_empty() {
                            continue;
                        }
                        let record =
                            String::from_utf8(std::mem::take(&mut line)).map_err(|_| {
                                HomeFailure::Terminal(
                                    RuntimeState::Uncertain,
                                    "Home returned non-UTF-8 data".into(),
                                )
                            })?;
                        if let Some(event) = crate::machine::toocaa::classify(&record) {
                            if let crate::machine::toocaa::Event::Block(fault) = event {
                                return Err(abort_extension(transport, controls, fault));
                            }
                            continue;
                        }
                        if record == "ok" {
                            acknowledged = true;
                        } else if record.starts_with("error:") || record.starts_with("ALARM:") {
                            return Err(HomeFailure::Terminal(
                                RuntimeState::Uncertain,
                                Cause {
                                    text: format!("Home failed: {record}"),
                                    code: super::super::ControllerCode::from_record(&record),
                                    communication_issue: None,
                                },
                            ));
                        } else if acknowledged && record.starts_with('<') {
                            idle = record.starts_with("<Idle|") && record.ends_with('>');
                        }
                    } else if line.len() >= 512 || !(32..=126).contains(&byte) {
                        if crate::machine::toocaa::prefix(&line) {
                            return Err(abort_extension(
                                transport,
                                controls,
                                crate::machine::ToocaaFault::Invalid,
                            ));
                        }
                        write_soft_reset(transport, controls)?;
                        return Err(HomeFailure::Terminal(
                            RuntimeState::Uncertain,
                            "Home returned an invalid or oversized record".into(),
                        ));
                    } else {
                        line.push(byte);
                    }
                }
                // A trailing notification can share the last Idle read.
                if idle && line.is_empty() {
                    return Ok(());
                }
            }
            Ok(TransportPoll::Read(_)) => {
                write_soft_reset(transport, controls)?;
                return Err(HomeFailure::Terminal(
                    RuntimeState::Uncertain,
                    "Invalid Home read count".into(),
                ));
            }
            Ok(TransportPoll::NoData) => {}
            Ok(TransportPoll::Disconnected) => {
                return Err(HomeFailure::Terminal(
                    RuntimeState::Uncertain,
                    "Controller disconnected during Home".into(),
                ))
            }
            Err(error) => return Err(home_communication_failure(transport, controls, error)),
        }
        thread::sleep(Duration::from_millis(3));
    }
}

// A late I/O return must not bypass the active-cycle owner-close/Stop abort.
fn home_communication_failure<T: MachineTransport>(
    transport: &mut T,
    controls: &WorkerControls,
    mut message: Cause,
) -> HomeFailure {
    if controls.communication.failure().is_some() {
        if let Err(failure) = write_soft_reset(transport, controls) {
            let detail = failure.into_text();
            message.text.push_str("; Home abort failed: ");
            message.text.push_str(&detail);
        }
    }
    HomeFailure::Terminal(RuntimeState::Uncertain, message)
}
