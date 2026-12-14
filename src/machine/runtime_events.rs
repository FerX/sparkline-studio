//! Bounded latest-status publication. A slow UI never blocks on queue capacity.
//! Retain one independent outcome for each typed origin/jog operation, so an idle
//! refresh cannot overwrite the result the UI is awaiting.
use super::RuntimeState;
use super::RuntimeStatus;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};

#[derive(Default)]
struct State {
    slots: [Option<(u64, RuntimeStatus)>; 3],
    sequence: u64,
    closed: bool,
}
pub(super) struct Sender(Arc<Mutex<State>>, Arc<AtomicBool>);
pub(super) struct Receiver(Arc<Mutex<State>>);

pub(super) fn channel() -> (Sender, Receiver) {
    let state = Arc::new(Mutex::new(State::default()));
    (Sender(state.clone(), Arc::default()), Receiver(state))
}
impl Sender {
    /// Set while the latest published state is a fault.
    pub(super) fn fault_latch(&self) -> Arc<AtomicBool> {
        self.1.clone()
    }

    pub(super) fn send(&self, status: RuntimeStatus) -> Result<(), ()> {
        self.1.store(
            matches!(
                status.state,
                RuntimeState::Error | RuntimeState::Uncertain | RuntimeState::Alarm
            ),
            Ordering::Release,
        );
        let mut state = self.0.lock().map_err(|_| ())?;
        let slot = if status.origin_request.is_some() {
            1
        } else if status.jog_request.is_some() {
            2
        } else {
            0
        };
        state.sequence = state.sequence.wrapping_add(1);
        let sequence = state.sequence;
        state.slots[slot] = Some((sequence, status));
        Ok(())
    }
}
impl Drop for Sender {
    fn drop(&mut self) {
        if let Ok(mut state) = self.0.lock() {
            state.closed = true;
        }
    }
}
impl Receiver {
    pub(super) fn is_closed(&self) -> bool {
        self.0.lock().map_or(true, |state| state.closed)
    }
    pub(super) fn try_recv(&self) -> Result<RuntimeStatus, mpsc::TryRecvError> {
        let mut state = self
            .0
            .lock()
            .map_err(|_| mpsc::TryRecvError::Disconnected)?;
        if let Some(index) = state
            .slots
            .iter()
            .enumerate()
            .filter_map(|(i, value)| value.as_ref().map(|(sequence, _)| (i, *sequence)))
            .min_by_key(|(_, sequence)| *sequence)
            .map(|(i, _)| i)
        {
            return Ok(state.slots[index].take().unwrap().1);
        }
        Err(if state.closed {
            mpsc::TryRecvError::Disconnected
        } else {
            mpsc::TryRecvError::Empty
        })
    }
    #[cfg(test)]
    pub(super) fn try_iter(&self) -> impl Iterator<Item = RuntimeStatus> + '_ {
        std::iter::from_fn(|| self.try_recv().ok())
    }
}
