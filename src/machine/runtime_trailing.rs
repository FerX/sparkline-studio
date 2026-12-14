//! Reads what a faulted controller prints next, so the wire journal keeps it.
use super::{communication, MachineTransport, TransportPoll, WorkerControls};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(1);
const SILENCE: Duration = Duration::from_millis(250);

/// Owns the transport of a connected worker. When that worker ends on a
/// published fault it keeps reading, briefly and without writing, before the
/// transport is released.
pub(super) struct TrailingText<T: MachineTransport> {
    inner: T,
    faulted: Arc<AtomicBool>,
    owner_closed: Arc<AtomicBool>,
    communication: communication::Watch,
}

impl<T: MachineTransport> TrailingText<T> {
    pub(super) fn new(inner: T, faulted: Arc<AtomicBool>, controls: &WorkerControls) -> Self {
        Self {
            inner,
            faulted,
            owner_closed: controls.owner_closed.clone(),
            communication: controls.communication.clone(),
        }
    }

    fn released(&self) -> bool {
        self.owner_closed.load(Ordering::Acquire)
            || self.communication.disconnect_requested()
            || self.communication.failure().is_some()
    }
}

impl<T: MachineTransport> MachineTransport for TrailingText<T> {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        self.inner.write(bytes)
    }

    fn read(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, String> {
        self.inner.read(bytes)
    }

    fn write_with_cause(&mut self, bytes: &[u8]) -> Result<usize, super::Cause> {
        self.inner.write_with_cause(bytes)
    }

    fn read_with_cause(&mut self, bytes: &mut [u8]) -> Result<TransportPoll, super::Cause> {
        self.inner.read_with_cause(bytes)
    }
}

impl<T: MachineTransport> Drop for TrailingText<T> {
    fn drop(&mut self) {
        if !self.faulted.load(Ordering::Acquire) {
            return;
        }
        let started = Instant::now();
        let mut heard = started;
        let mut bytes = [0_u8; 256];
        while started.elapsed() < LIMIT && heard.elapsed() < SILENCE && !self.released() {
            match self.inner.read_with_cause(&mut bytes) {
                Ok(TransportPoll::Read(count)) if count > 0 => heard = Instant::now(),
                Ok(TransportPoll::Read(_) | TransportPoll::NoData) => {
                    thread::sleep(Duration::from_millis(3));
                }
                Ok(TransportPoll::Disconnected) | Err(_) => break,
            }
        }
    }
}
