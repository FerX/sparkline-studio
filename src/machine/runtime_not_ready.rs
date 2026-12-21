//! Connected but not ready: the port stays open while readiness blockers hold.
//! Configuration has a separate, reviewed admission. Motion remains blocked.

use super::*;

/// Recheck interval while the only blocker is a controller that is not idle.
const AUTOMATIC_RECHECK: Duration = Duration::from_secs(3);

fn not_ready_status(
    observation: Option<ControllerObservation>,
    blockers: Vec<ReadinessBlocker>,
) -> RuntimeStatus {
    let message = blockers
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ");
    RuntimeStatus {
        state: RuntimeState::NotReady,
        progress: empty_progress(),
        message,
        plan_id: None,
        work_position_mm: None,
        position_observed_ms: None,
        coordinates: None,
        origin_request: None,
        jog_request: None,
        console_records: vec![],
        observation,
        readiness_blockers: blockers,
        home_admission: None,
        interruption: None,
        fault_recovery: None,
        activity: None,
        controller_code: None,
        communication_issue: None,
    }
}

fn clears_by_itself(blockers: &[ReadinessBlocker]) -> bool {
    blockers
        .iter()
        .all(|blocker| matches!(blocker, ReadinessBlocker::NotIdle { .. }))
}

/// What is known of a controller that answered but may not be used yet. A
/// controller that was busy never completed its first observation.
pub(super) struct NotReady {
    pub(super) connection_epoch: u64,
    pub(super) profile: MachineProfile,
    pub(super) observation: Option<ControllerObservation>,
    pub(super) blockers: Vec<ReadinessBlocker>,
}

pub(super) fn run_not_ready<T: MachineTransport>(
    mut transport: T,
    commands: mpsc::Receiver<Command>,
    events: status_events::Sender,
    clock: Instant,
    known: NotReady,
    controls: WorkerControls,
) {
    let NotReady {
        connection_epoch,
        profile,
        mut observation,
        mut blockers,
    } = known;
    let _ = events.send(not_ready_status(observation.clone(), blockers.clone()));
    let mut checked = Instant::now();
    let mut input = crate::machine::toocaa::PassiveInput::default();
    let mut bytes = [0_u8; 512];
    loop {
        if controls.owner_closed.load(Ordering::Acquire) {
            return;
        }
        let command = if controls.communication.disconnect_request()
            == communication::DisconnectRequest::Confirmed
        {
            Ok(Command::Disconnect)
        } else {
            commands.recv_timeout(Duration::from_millis(20))
        };
        let mut recheck = clears_by_itself(&blockers) && checked.elapsed() >= AUTOMATIC_RECHECK;
        let mut parameters = None;
        match command {
            Ok(Command::Disconnect) => {
                controls.communication.confirm_disconnect();
                let mut status = not_ready_status(observation.clone(), vec![]);
                status.state = RuntimeState::Disconnected;
                status.message = "Disconnected".into();
                let _ = events.send(status);
                return;
            }
            Ok(Command::Parameters(request)) => parameters = Some(request),
            Ok(Command::RefreshStatus) => recheck = true,
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
            // Every other command is consumed without any device write.
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
        // Drain pending input before a parameter request or automatic recheck.
        // Unsolicited text never supplies a positive readiness fact.
        let mut drained = false;
        let mut lost = None;
        for _ in 0..16 {
            match transport.read_with_cause(&mut bytes) {
                Ok(TransportPoll::Read(count)) if count > 0 && count <= bytes.len() => {
                    if let Err(fault) = input.feed(&bytes[..count]) {
                        lost = Some(ReadinessBlocker::Toocaa { query: None, fault });
                        break;
                    }
                }
                Ok(TransportPoll::NoData | TransportPoll::Read(0)) => {
                    drained = true;
                    break;
                }
                Ok(TransportPoll::Disconnected | TransportPoll::Read(_)) => {
                    lost = Some(ReadinessBlocker::StaleConnection);
                    break;
                }
                Err(cause) => {
                    lost = Some(ReadinessBlocker::from_poll_error(
                        ObservationKind::Status,
                        cause,
                    ));
                    break;
                }
            }
        }
        if let Some(blocker) = lost {
            send_observation_failure(&events, ObservationFailure::Blocker(blocker), observation);
            return;
        }
        if let Some(request) = parameters {
            if let Some(obs) = observation.as_ref().filter(|_| drained && !input.partial()) {
                if request.execute(
                    &mut transport,
                    &commands,
                    &events,
                    &clock,
                    &controls,
                    &profile,
                    obs,
                ) {
                    return;
                }
            } else {
                request.refuse();
            }
            continue;
        }
        if !drained || input.partial() || !recheck {
            continue;
        }
        checked = Instant::now();
        let session = observation.as_ref().map_or_else(
            || ObservationSession::for_profile(&profile),
            ObservationSession::recheck,
        );
        let refreshed = match drive_observation(
            session,
            &mut transport,
            &commands,
            connection_epoch,
            &clock,
            &controls,
        ) {
            Ok(refreshed) => refreshed,
            // Another command interrupted the reading; nothing was decided.
            Err(ObservationFailure::Cancelled(_))
                if !controls.owner_closed.load(Ordering::Acquire)
                    && !controls.communication.disconnect_requested() =>
            {
                continue;
            }
            // Still busy: the controller answered, so the port stays open.
            Err(ObservationFailure::Blocker(blocker @ ReadinessBlocker::NotIdle { .. })) => {
                blockers = vec![blocker];
                let _ = events.send(not_ready_status(observation.clone(), blockers.clone()));
                continue;
            }
            Err(failure) => {
                send_observation_failure(&events, failure, observation);
                return;
            }
        };
        if refreshed.controller_state == ObservedControllerState::Alarm {
            match refreshed.home_admission(&profile, connection_epoch) {
                Ok(admission) => {
                    let proof = ConnectionProof {
                        connection_epoch,
                        profile,
                        observation: refreshed,
                    };
                    run_needs_home(
                        transport, commands, events, clock, proof, admission, controls,
                    );
                    return;
                }
                Err(found) => {
                    blockers = found;
                    observation = Some(refreshed);
                    let _ = events.send(not_ready_status(observation.clone(), blockers.clone()));
                    continue;
                }
            }
        }
        blockers = refreshed.blockers(&profile, connection_epoch);
        if blockers.is_empty() {
            let session = GrblSession::new(profile.clone(), 5_000).unwrap();
            let transport = trailing::TrailingText::new(transport, events.fault_latch(), &controls);
            let proof = ConnectionProof {
                connection_epoch,
                profile,
                observation: refreshed,
            };
            run(session, transport, commands, events, clock, proof, controls);
            return;
        }
        observation = Some(refreshed);
        let _ = events.send(not_ready_status(observation.clone(), blockers.clone()));
    }
}
