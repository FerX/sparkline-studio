//! Fault recovery never resumes an interrupted program or reopens a transport.
use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FaultRecovery {
    Checking,
    Verified,
    Unavailable(FaultRecoveryBlocker),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FaultRecoveryBlocker {
    PositionUnproven,
    ResetUnconfirmed,
    VerificationFailed(String),
}

pub(super) enum FaultReset {
    NotRequired,
    Transmitted,
    Failed,
}

pub(super) fn recover<T: MachineTransport>(
    transport: &mut T,
    commands: &mpsc::Receiver<Command>,
    clock: &Instant,
    controls: &WorkerControls,
    proof: &ConnectionProof,
    held: CoordinateObservation,
) -> Result<(ControllerObservation, GrblSession), String> {
    // The Stop verifier already owns full identity, Idle/output-off and fresh
    // position acquisition. Fault recovery additionally retains settings/basis.
    let (verified, session) = stop_worker::recover(
        transport,
        commands,
        clock,
        controls,
        proof,
        stop_worker::RecoveryCheckpoint::Fault(held),
    )?;
    if verified.settings != proof.observation.settings {
        return Err("Controller settings changed during fault verification".into());
    }
    let current = session
        .latest_coordinates()
        .ok_or("Fresh fault position is missing")?;
    if (0..2).any(|axis| (current.wco_mm[axis] - held.wco_mm[axis]).abs() > 1.0e-6) {
        return Err("Coordinate offsets changed during fault verification".into());
    }
    Ok((verified, session))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Clone, Copy, Debug)]
    enum Mutation {
        None,
        Position,
        Offset,
        Settings,
        ResetFailure,
        Silent,
        Identity,
        Output,
    }
    struct Probe {
        controller: VirtualController,
        trigger: Arc<AtomicBool>,
        wire: Arc<Mutex<Vec<u8>>>,
        mutation: Mutation,
        after_reset: bool,
    }
    impl MachineTransport for Probe {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            if bytes.contains(&0x18) && matches!(self.mutation, Mutation::ResetFailure) {
                return Err("Synthetic reset write failure".into());
            }
            let count = self.controller.write(bytes)?;
            self.wire.lock().unwrap().extend_from_slice(&bytes[..count]);
            if bytes[..count].contains(&0x18) {
                self.after_reset = true;
                match self.mutation {
                    Mutation::Position => self.controller.work_position[0] += 1.,
                    Mutation::Offset => self.controller.work_offset[0] += 1.,
                    Mutation::Settings => self.controller.s_max = 999,
                    _ => {}
                }
            }
            if self.after_reset {
                for record in &mut self.controller.reads {
                    let (needle, replacement) = match self.mutation {
                        Mutation::Identity => ("20261025", "20261026"),
                        Mutation::Output => ("M5", "M4"),
                        _ => continue,
                    };
                    *record = String::from_utf8(record.clone())
                        .unwrap()
                        .replace(needle, replacement)
                        .into_bytes();
                }
            }
            Ok(count)
        }
        fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
            if self.trigger.swap(false, Ordering::AcqRel) {
                let record = b"[MSG:ERR: unexpected456]\n";
                buffer[..record.len()].copy_from_slice(record);
                return Ok(TransportPoll::Read(record.len()));
            }
            if self.after_reset && matches!(self.mutation, Mutation::Silent) {
                return Ok(TransportPoll::NoData);
            }
            self.controller.read(buffer)
        }
    }
    fn profile() -> MachineProfile {
        MachineProfile {
            id: "recovery456".into(),
            name: "Virtual fault456".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115_200,
            workspace_mm: [400.; 2],
            s_max: 1000,
            version_prefix: "1.1h".into(),
            coordinate_mode: crate::machine::CoordinateMode::DeclaredBounds,
            origin: crate::machine::OriginCorner::LowerLeft,
            homing: crate::machine::HomingAssumption::Manual,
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
                Instant::now() < deadline,
                "{:?}: {} {:?}",
                status.state,
                status.message,
                status.fault_recovery
            );
            thread::sleep(Duration::from_millis(2));
        }
    }
    fn setup(mutation: Mutation) -> (RuntimeHandle, Arc<AtomicBool>, Arc<Mutex<Vec<u8>>>) {
        let trigger = Arc::new(AtomicBool::new(false));
        let wire = Arc::new(Mutex::new(Vec::new()));
        let mut controller = VirtualController::new();
        controller.motion_delay = Duration::from_secs(3);
        let mut runtime = RuntimeHandle::connect(
            profile(),
            Probe {
                controller,
                trigger: trigger.clone(),
                wire: wire.clone(),
                mutation,
                after_reset: false,
            },
        )
        .unwrap();
        wait(&mut runtime, |s| {
            s.state == RuntimeState::Ready && s.coordinates.is_some()
        });
        runtime
            .start(
                ExecutionSnapshot::from_bytes(Arc::new(b"M4 S0\nG1 X50 Y0 F1000 S200\n".to_vec()))
                    .unwrap(),
            )
            .unwrap();
        wait(&mut runtime, |s| {
            s.state == RuntimeState::Running && s.progress.acknowledged_lines == 2
        });
        (runtime, trigger, wire)
    }
    #[test]
    fn recovery456_confirmed_hold_recovers_connection_and_discards_job_without_replay() {
        let (mut runtime, trigger, wire) = setup(Mutation::None);
        runtime.hold().unwrap();
        let held = wait(&mut runtime, |s| {
            s.state == RuntimeState::Holding && s.coordinates.is_some()
        });
        let baseline = wire.lock().unwrap().len();
        trigger.store(true, Ordering::Release);
        let recovered = wait(&mut runtime, |s| {
            s.fault_recovery == Some(FaultRecovery::Verified)
        });
        assert_eq!(recovered.state, RuntimeState::Ready);
        assert!(recovered.plan_id.is_none());
        assert!(recovered.coordinates.unwrap().idle);
        assert_eq!(
            recovered.coordinates.unwrap().machine_mm,
            held.coordinates.unwrap().machine_mm
        );
        assert_ne!(
            recovered.observation.unwrap().connection_epoch,
            held.observation.unwrap().connection_epoch
        );
        assert!(recovered.message.contains("[MSG:ERR: unexpected456]"));
        let bytes = wire.lock().unwrap()[baseline..].to_vec();
        assert_eq!(bytes.iter().filter(|&&b| b == 0x18).count(), 1);
        assert!(!bytes.contains(&b'~'));
        for command in [b"G1".as_slice(), b"M4", b"$H", b"$X"] {
            assert!(!bytes.windows(command.len()).any(|w| w == command));
        }
        assert!(runtime.resume().is_ok()); // queued command must still be refused by the actor
        thread::sleep(Duration::from_millis(30));
        assert!(!wire.lock().unwrap()[baseline..].contains(&b'~'));
    }
    #[test]
    fn recovery456_moving_fault_never_automatically_reacquires_or_replays() {
        let (mut runtime, trigger, wire) = setup(Mutation::None);
        let baseline = wire.lock().unwrap().len();
        trigger.store(true, Ordering::Release);
        // The worker publishes Uncertain before it knows the reset result.
        let failed = wait(&mut runtime, |s| {
            s.state == RuntimeState::Uncertain && s.fault_recovery.is_some()
        });
        assert_eq!(
            failed.fault_recovery,
            Some(FaultRecovery::Unavailable(
                FaultRecoveryBlocker::PositionUnproven
            ))
        );
        assert!(failed.coordinates.is_none());
        let bytes = wire.lock().unwrap()[baseline..].to_vec();
        assert_eq!(bytes.iter().filter(|&&b| b == 0x18).count(), 1);
        assert!(!bytes.contains(&b'$'));
    }
    #[test]
    fn recovery456_changed_position_offsets_settings_reset_failure_and_silence_stay_blocked() {
        for mutation in [
            Mutation::Position,
            Mutation::Offset,
            Mutation::Settings,
            Mutation::ResetFailure,
            Mutation::Silent,
            Mutation::Identity,
            Mutation::Output,
        ] {
            let (mut runtime, trigger, wire) = setup(mutation);
            runtime.hold().unwrap();
            wait(&mut runtime, |s| {
                s.state == RuntimeState::Holding && s.coordinates.is_some()
            });
            let baseline = wire.lock().unwrap().len();
            trigger.store(true, Ordering::Release);
            // An initial557 publication preserves the cause before reset returns.
            let failed = wait(&mut runtime, |s| {
                s.state == RuntimeState::Uncertain && s.fault_recovery.is_some()
            });
            assert!(matches!(
                failed.fault_recovery,
                Some(FaultRecovery::Unavailable(_))
            ));
            assert!(failed.coordinates.is_none());
            assert!(runtime.origin_admission(&profile()).is_err());
            let bytes = wire.lock().unwrap()[baseline..].to_vec();
            assert!(bytes.iter().filter(|&&b| b == 0x18).count() <= 1);
            assert!(!bytes.contains(&b'~'));
        }
    }
    #[test]
    fn recovery456_real_resume_feedback_preserves_running_then_stop_recovery() {
        let (mut runtime, _, wire) = setup(Mutation::None);
        runtime.hold().unwrap();
        wait(&mut runtime, |s| s.state == RuntimeState::Holding);
        runtime.resume().unwrap();
        let resumed = wait(&mut runtime, |s| {
            s.console_records
                .iter()
                .any(|line| line.contains("[MSG:Restoring spindle]"))
        });
        assert_eq!(resumed.state, RuntimeState::Running);
        assert_eq!(resumed.progress.acknowledged_lines, 2);
        assert!(!wire.lock().unwrap().contains(&0x18));
        runtime.stop().unwrap();
        wait(&mut runtime, |s| s.state == RuntimeState::Ready);
        assert_eq!(
            wire.lock().unwrap().iter().filter(|&&b| b == 0x18).count(),
            1
        );
    }
    #[test]
    fn recovery456_owner_close_cancels_readonly_verification() {
        let (mut runtime, trigger, wire) = setup(Mutation::Silent);
        runtime.hold().unwrap();
        wait(&mut runtime, |s| s.state == RuntimeState::Holding);
        trigger.store(true, Ordering::Release);
        wait(&mut runtime, |s| {
            s.fault_recovery == Some(FaultRecovery::Checking)
        });
        drop(runtime);
        thread::sleep(Duration::from_millis(50));
        let before = wire.lock().unwrap().len();
        thread::sleep(Duration::from_millis(50));
        assert_eq!(wire.lock().unwrap().len(), before);
        assert_eq!(
            wire.lock().unwrap().iter().filter(|&&b| b == 0x18).count(),
            1
        );
    }
    #[test]
    fn recovery456_cable_loss_is_visible_when_idle_and_uncertain_when_running() {
        struct Cable {
            controller: VirtualController,
            unplugged: Arc<AtomicBool>,
        }
        impl MachineTransport for Cable {
            fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
                if self.unplugged.load(Ordering::Acquire) {
                    return Err("Synthetic USB cable removed".into());
                }
                self.controller.write(bytes)
            }
            fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
                if self.unplugged.load(Ordering::Acquire) {
                    return Ok(TransportPoll::Disconnected);
                }
                self.controller.read(buffer)
            }
        }
        for active in [false, true] {
            let unplugged = Arc::new(AtomicBool::new(false));
            let mut controller = VirtualController::new();
            controller.motion_delay = Duration::from_secs(3);
            let mut runtime = RuntimeHandle::connect(
                profile(),
                Cable {
                    controller,
                    unplugged: unplugged.clone(),
                },
            )
            .unwrap();
            wait(&mut runtime, |s| {
                s.state == RuntimeState::Ready && s.coordinates.is_some()
            });
            assert!(runtime.connection_alive());
            if active {
                runtime
                    .start(
                        ExecutionSnapshot::from_bytes(Arc::new(b"G1 X50 F1000 S0\n".to_vec()))
                            .unwrap(),
                    )
                    .unwrap();
                wait(&mut runtime, |s| {
                    s.state == RuntimeState::Running && s.progress.acknowledged_lines == 1
                });
            }
            unplugged.store(true, Ordering::Release);
            let lost = wait(&mut runtime, |s| {
                matches!(
                    s.state,
                    RuntimeState::Disconnected | RuntimeState::Uncertain
                )
            });
            assert_eq!(
                lost.state,
                if active {
                    RuntimeState::Uncertain
                } else {
                    RuntimeState::Disconnected
                }
            );
            assert!(lost.coordinates.is_none());
            let deadline = Instant::now() + Duration::from_secs(1);
            while runtime.connection_alive() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(2));
                runtime.poll();
            }
            assert!(runtime
                .start(ExecutionSnapshot::from_bytes(Arc::new(b"G1 X1 S0\n".to_vec())).unwrap())
                .is_err());
        }
    }
}
