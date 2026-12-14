//! Read-only reacquisition after an explicitly requested, confirmed-hold reset.

use super::*;

pub(super) enum RecoveryCheckpoint {
    Stop(Option<CoordinateObservation>),
    Fault(CoordinateObservation),
}

pub(super) fn recover<T: MachineTransport>(
    transport: &mut T,
    commands: &mpsc::Receiver<Command>,
    clock: &Instant,
    controls: &WorkerControls,
    proof: &ConnectionProof,
    checkpoint: RecoveryCheckpoint,
) -> Result<(ControllerObservation, GrblSession), String> {
    let (held, reader, kind) = match checkpoint {
        RecoveryCheckpoint::Stop(held) => (
            held,
            ObservationSession::recheck(&proof.observation).after_reset(),
            "Stop",
        ),
        RecoveryCheckpoint::Fault(held) => (
            Some(held),
            ObservationSession::for_profile(&proof.profile).after_reset(),
            "Fault",
        ),
    };
    let held = held.ok_or_else(|| {
        format!("{kind} could not retain a coherent held position; inspect the controller")
    })?;
    let verified = drive_observation_for(
        reader,
        transport,
        commands,
        proof.connection_epoch,
        clock,
        controls,
        ObservationPurpose::StopRecovery,
    )
    .map_err(|failure| {
        format!(
            "{kind} recovery could not verify the controller: {}",
            failure_detail(failure)
        )
    })?;
    let blockers = verified.blockers(&proof.profile, proof.connection_epoch);
    if !blockers.is_empty() {
        return Err(format!(
            "{kind} recovery is blocked: {}",
            blockers
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    if verified.build != proof.observation.build {
        return Err(format!(
            "Controller identity changed during {kind} recovery"
        ));
    }
    if !verified.parser.modes.iter().any(|mode| mode == "S0") {
        return Err(format!(
            "Controller did not confirm output off after {kind}"
        ));
    }
    let mut session = GrblSession::new(proof.profile.clone(), 5_000)?;
    session.seed_current_controller_observation(&verified)?;
    let baseline = session.latest_work_position().map(|value| value.1);
    session.request_status()?;
    finish_pending_status(&mut session, transport, commands, baseline, clock, controls).map_err(
        |failure| {
            format!(
                "{kind} recovery could not read fresh position: {}",
                failure_detail(failure)
            )
        },
    )?;
    let current = session
        .latest_coordinates()
        .filter(|coordinates| coordinates.idle)
        .ok_or_else(|| {
            format!("Controller did not confirm a coherent idle position after {kind}")
        })?;
    let tolerance_um = verified.settings.frame_position_tolerance_um();
    if (0..2).any(|axis| {
        (current.machine_mm[axis] - held.machine_mm[axis]).abs()
            > f64::from(tolerance_um[axis].max(1)) / 1000.0 + 1.0e-9
    }) {
        return Err(format!(
            "Machine position changed during {kind} recovery; inspect the controller"
        ));
    }
    Ok((verified, session))
}

fn failure_detail(failure: ObservationFailure) -> String {
    match failure {
        ObservationFailure::Blocker(blocker) => blocker.to_string(),
        ObservationFailure::Cancelled(message) => message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct StopProbe {
        controller: VirtualController,
        written: Arc<Mutex<Vec<u8>>>,
        change_position_after_reset: bool,
    }

    impl MachineTransport for StopProbe {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            let count = self.controller.write(bytes)?;
            self.written
                .lock()
                .unwrap()
                .extend_from_slice(&bytes[..count]);
            if bytes[..count].contains(&0x18) && self.change_position_after_reset {
                self.controller.work_position[0] += 1.;
            }
            Ok(count)
        }

        fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
            self.controller.read(buffer)
        }
    }

    fn profile() -> MachineProfile {
        MachineProfile {
            id: "stop335".into(),
            name: "Virtual stop335".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115_200,
            workspace_mm: [400., 400.],
            s_max: 1000,
            version_prefix: "1.1h".into(),
            coordinate_mode: super::super::super::CoordinateMode::DeclaredBounds,
            origin: super::super::super::OriginCorner::LowerLeft,
            homing: super::super::super::HomingAssumption::Manual,
            control_lines: Default::default(),
        }
    }

    fn wait(
        runtime: &mut RuntimeHandle,
        predicate: impl Fn(&RuntimeStatus) -> bool,
    ) -> RuntimeStatus {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = runtime.poll().clone();
            if predicate(&status) {
                return status;
            }
            assert!(
                !matches!(status.state, RuntimeState::Uncertain | RuntimeState::Error),
                "{}",
                status.message
            );
            assert!(
                Instant::now() < deadline,
                "{:?}: {}",
                status.state,
                status.message
            );
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn recovery335_stop_from_running_pending_hold_and_holding_reacquires_without_replay() {
        for mode in 0..3 {
            let written = Arc::new(Mutex::new(Vec::new()));
            let mut controller = VirtualController::new();
            controller.motion_delay = Duration::from_secs(3);
            let mut runtime = RuntimeHandle::connect(
                profile(),
                StopProbe {
                    controller,
                    written: written.clone(),
                    change_position_after_reset: false,
                },
            )
            .unwrap();
            wait(&mut runtime, |s| {
                s.state == RuntimeState::Ready && s.coordinates.is_some()
            });
            let program = ExecutionSnapshot::from_bytes(Arc::new(
                b"G1 X50 Y0 F1000\nG1 X50 Y50 F1000\n".to_vec(),
            ))
            .unwrap();
            let baseline = written.lock().unwrap().len();
            runtime.start(program).unwrap();
            wait(&mut runtime, |s| {
                s.state == RuntimeState::Running && s.progress.acknowledged_lines == 2
            });
            if mode > 0 {
                runtime.hold().unwrap();
            }
            if mode == 2 {
                wait(&mut runtime, |s| s.state == RuntimeState::Holding);
            }
            runtime.stop().unwrap();
            runtime.stop().unwrap();
            let recovered = wait(&mut runtime, |s| s.state == RuntimeState::Ready);
            assert!(recovered.coordinates.unwrap().idle);
            assert!(recovered.plan_id.is_none());
            assert_eq!(recovered.message, "Execution cancelled; controller ready");
            let wire = written.lock().unwrap()[baseline..].to_vec();
            assert_eq!(wire.iter().filter(|&&b| b == 0x18).count(), 1);
            assert_eq!(wire.windows(2).filter(|w| *w == b"G1").count(), 2);
            assert!(!wire.contains(&b'~'));
            assert!(!wire.windows(2).any(|w| w == b"$X" || w == b"$H"));
            let current = recovered.work_position_mm.unwrap();
            let jog =
                super::super::super::build_incremental_jog(&profile(), current, [1., 0.], 1000.)
                    .unwrap();
            runtime.start_jog(&profile(), jog).unwrap();
            wait(&mut runtime, |s| s.state == RuntimeState::Complete);
            runtime.disconnect().unwrap();
        }
    }

    #[test]
    fn recovery335_stop_recovery_keeps_real_position_changes_blocked() {
        let written = Arc::new(Mutex::new(Vec::new()));
        let mut controller = VirtualController::new();
        controller.motion_delay = Duration::from_secs(3);
        let mut runtime = RuntimeHandle::connect(
            profile(),
            StopProbe {
                controller,
                written: written.clone(),
                change_position_after_reset: true,
            },
        )
        .unwrap();
        wait(&mut runtime, |s| {
            s.state == RuntimeState::Ready && s.coordinates.is_some()
        });
        runtime
            .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X50 Y0 F1000\n".to_vec())).unwrap())
            .unwrap();
        wait(&mut runtime, |s| {
            s.state == RuntimeState::Running && s.progress.acknowledged_lines == 1
        });
        runtime.stop().unwrap();
        let failed = wait(&mut runtime, |s| s.state == RuntimeState::Uncertain);
        assert!(failed
            .message
            .contains("Machine position changed during Stop recovery"));
        assert!(failed.coordinates.is_none());
        assert!(runtime.origin_admission(&profile()).is_err());
        assert_eq!(
            written
                .lock()
                .unwrap()
                .iter()
                .filter(|&&b| b == 0x18)
                .count(),
            1
        );
    }
}
