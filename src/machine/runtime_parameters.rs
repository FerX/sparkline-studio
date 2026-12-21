//! Exclusive settings transactions on the existing serial owner.
use super::*;
use crate::machine::parameters::{equal, Prepared, Snapshot, Transfer};
use std::cell::RefCell;

pub(super) struct Request {
    epoch: u64,
    change: Option<Prepared>,
    transfer: Arc<Transfer>,
    reply: mpsc::Sender<Result<Snapshot, String>>,
}
impl RuntimeHandle {
    pub(crate) fn parameters(
        &self,
        change: Option<Prepared>,
    ) -> Result<crate::machine::parameters::Pending, String> {
        self.controls
            .require_admission()
            .map_err(|_| "grbl.offline")?;
        if !matches!(
            self.status.state,
            RuntimeState::Ready | RuntimeState::Complete | RuntimeState::NotReady
        ) {
            return Err("grbl.busy".into());
        }
        let observation = self.status.observation.as_ref().ok_or("grbl.offline")?;
        if change.is_some() && !observation.supports_parameter_writes(&self.profile) {
            return Err("grbl.stale".into());
        }
        let epoch = observation.connection_epoch;
        let (reply, rx) = mpsc::channel();
        let transfer = Arc::new(Transfer::default());
        let request = Request {
            epoch,
            change,
            transfer: transfer.clone(),
            reply,
        };
        self.tx
            .try_send(Command::Parameters(Box::new(request)))
            .map_err(|_| "grbl.busy")?;
        Ok(crate::machine::parameters::Pending { rx, transfer })
    }
}
impl Request {
    pub(super) fn can_wait(&self) -> bool {
        self.change.is_none() && !self.transfer.cancelled()
    }
    pub(super) fn refuse(&self) {
        let _ = self.reply.send(Err("grbl.busy".into()));
    }
    /// Return true when the old connection must be retired. A failed transfer
    /// must never return partial input, stale coordinates or queued motion to run().
    #[allow(clippy::too_many_arguments)]
    pub(super) fn execute<T: MachineTransport>(
        &self,
        transport: &mut T,
        commands: &mpsc::Receiver<Command>,
        events: &status_events::Sender,
        clock: &Instant,
        controls: &WorkerControls,
        profile: &MachineProfile,
        old: &ControllerObservation,
    ) -> bool {
        if old.connection_epoch != self.epoch || self.transfer.cancelled() {
            self.refuse();
            return false;
        }
        if self
            .change
            .as_ref()
            .is_some_and(|edit| !edit.applies_to(profile, old))
        {
            let _ = self.reply.send(Err("grbl.stale".into()));
            return false;
        }
        let read = |port: &mut T| -> Result<Snapshot, String> {
            let values = RefCell::default();
            let obs = drive_observation_for(
                ObservationSession::recheck(old),
                port,
                commands,
                self.epoch,
                clock,
                controls,
                ObservationPurpose::Parameters(&values),
            )
            .map_err(|_| "grbl.read_error")?;
            if obs.build != old.build || obs.controller_state != ObservedControllerState::Idle {
                return Err("grbl.stale".into());
            }
            Ok(Snapshot::from_read(profile, &obs, values.into_inner()))
        };
        let mut close = false;
        let result = (|| {
            let fresh = read(transport).inspect_err(|_| close = true)?;
            let Some(change) = self.change.as_ref() else {
                return Ok(fresh);
            };
            let (draft, ids) = change.checked(&fresh)?;
            let aborted = || {
                self.transfer.cancelled()
                    || controls.owner_closed.load(Ordering::Acquire)
                    || controls.communication.disconnect_requested()
                    || controls.stop_requested.load(Ordering::Acquire)
                    || controls.communication.failure().is_some()
                    || commands.try_recv().is_ok()
            };
            if aborted() {
                return Err("grbl.cancelled".into());
            }
            close = true;
            for &id in ids {
                if aborted() {
                    return Err("grbl.interrupted".into());
                }
                let value = draft[&id].parse::<f64>().map_err(|_| "grbl.invalid_file")?;
                let line = format!("${id}={value}\n");
                send_one(transport, line.as_bytes(), &aborted)
                    .map_err(|reason| format!("{reason} ${id}"))?;
                self.transfer.acknowledged.fetch_add(1, Ordering::Release);
            }
            if aborted() {
                return Err("grbl.interrupted".into());
            }
            let verified = read(transport).map_err(|_| "grbl.unverified")?;
            if verified.values.len() != draft.len()
                || draft.iter().any(|(id, v)| {
                    verified
                        .values
                        .get(id)
                        .is_none_or(|observed| !equal(observed, v))
                })
            {
                return Err("grbl.unverified".into());
            }
            Ok(verified)
        })();
        if close {
            let mut end = initial_connection_status(ConnectionPhase::Settings);
            end.state = RuntimeState::Disconnected;
            end.message = "Controller configuration session ended".into();
            let _ = events.send(end);
        }
        let _ = self.reply.send(result);
        close
    }
}
/// GRBL disables receive interrupts during EEPROM writes. Accept a single
/// complete acknowledgement, with no unsolicited records or partial replay.
fn send_one<T: MachineTransport>(
    port: &mut T,
    line: &[u8],
    aborted: &impl Fn() -> bool,
) -> Result<(), &'static str> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut buffer = [0; 128];
    let mut reply = Vec::new();
    if !matches!(
        port.read(&mut buffer),
        Ok(TransportPoll::NoData | TransportPoll::Read(0))
    ) {
        return Err("grbl.unexpected");
    }
    if aborted() {
        return Err("grbl.interrupted");
    }
    // Finish the exact suffix on short writes. A later cancellation is
    // observed at the next record boundary, never by replaying the prefix.
    let mut remaining = line;
    while !remaining.is_empty() {
        if Instant::now() >= deadline {
            return Err("grbl.interrupted");
        }
        match port.write(remaining) {
            Ok(0) => thread::sleep(Duration::from_millis(3)),
            Ok(n) if n <= remaining.len() => remaining = &remaining[n..],
            _ => return Err("grbl.interrupted"),
        }
    }
    loop {
        if aborted() || Instant::now() >= deadline {
            return Err("grbl.interrupted");
        }
        match port.read(&mut buffer) {
            Ok(TransportPoll::NoData | TransportPoll::Read(0)) => {
                thread::sleep(Duration::from_millis(3))
            }
            Ok(TransportPoll::Read(n)) if n <= buffer.len() && reply.len() + n <= 128 => {
                reply.extend_from_slice(&buffer[..n]);
                if reply.contains(&b'\n') {
                    return match reply.as_slice() {
                        b"ok\n" | b"ok\r\n" => Ok(()),
                        r if r.starts_with(b"error:") => Err("grbl.rejected"),
                        _ => Err("grbl.unexpected"),
                    };
                }
            }
            _ => return Err("grbl.interrupted"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Probe {
        reply: Option<Vec<u8>>,
        sent: Vec<u8>,
    }
    impl MachineTransport for Probe {
        fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
            self.sent.push(bytes[0]);
            Ok(1)
        }
        fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
            if self.sent.ends_with(b"\n") {
                if let Some(reply) = self.reply.take() {
                    buffer[..reply.len()].copy_from_slice(&reply);
                    return Ok(TransportPoll::Read(reply.len()));
                }
                return Ok(TransportPoll::Disconnected);
            }
            Ok(TransportPoll::NoData)
        }
    }
    #[test]
    fn grbl799_partial_writes_never_replay_or_accept_unexpected_ack() {
        for (reply, expected) in [
            (Some(b"ok\r\n".to_vec()), Ok(())),
            (Some(b"ok\nok\n".to_vec()), Err("grbl.unexpected")),
            (Some(b"error:3\n".to_vec()), Err("grbl.rejected")),
            (None, Err("grbl.interrupted")),
        ] {
            let mut probe = Probe {
                reply,
                sent: vec![],
            };
            let line = b"$110=1250.125\n";
            assert_eq!(send_one(&mut probe, line, &|| false), expected);
            assert_eq!(probe.sent, line);
        }
        let mut probe = Probe {
            reply: None,
            sent: vec![],
        };
        assert_eq!(
            send_one(&mut probe, b"$3=2\n", &|| true),
            Err("grbl.interrupted")
        );
        assert!(probe.sent.is_empty());
    }
}
