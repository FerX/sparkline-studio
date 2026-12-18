//! Per-device actions. No executable configuration is read from a document.
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc, Arc, Mutex,
};
use std::time::Duration;
mod action;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[repr(u8)]
pub enum Air {
    #[default]
    Disabled,
    M8,
    M7,
    External,
}

impl Air {
    pub fn is_native(self) -> bool {
        matches!(self, Self::M7 | Self::M8)
    }
    pub fn command(self, on: bool) -> &'static [u8] {
        match (self, on) {
            (Self::M8, true) => b"M8\n",
            (Self::M7, true) => b"M7\n",
            (Self::M7 | Self::M8, false) => b"M9\n",
            (Self::External, true) => b"(SL air on)\n",
            (Self::External, false) => b"(SL air off)\n",
            (Self::Disabled, _) => b"",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    Start,
    AirOn,
    AirOff,
    Paused,
    Resumed,
    Completed,
    Stopped,
    Error,
    Disconnected,
}
impl Event {
    pub const ALL: [Self; 9] = [
        Self::Start,
        Self::AirOn,
        Self::AirOff,
        Self::Paused,
        Self::Resumed,
        Self::Completed,
        Self::Stopped,
        Self::Error,
        Self::Disconnected,
    ];
    pub fn can_wait(self) -> bool {
        matches!(self, Self::Start | Self::AirOn | Self::AirOff)
    }
    pub fn air(self) -> bool {
        matches!(self, Self::AirOn | Self::AirOff)
    }
    pub fn key(self) -> &'static str {
        match self {
            Self::Start => "auto.start",
            Self::AirOn => "auto.on",
            Self::AirOff => "auto.off",
            Self::Paused => "auto.pause",
            Self::Resumed => "auto.resume",
            Self::Completed => "auto.done",
            Self::Stopped => "auto.stop",
            Self::Error => "auto.error",
            Self::Disconnected => "auto.disconnect",
        }
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Async,
    Wait,
    Required,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    #[default]
    Get,
    Post,
    Script,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hook {
    pub event: Event,
    pub mode: Mode,
    pub action: Action,
    pub target: String,
    pub timeout_s: u32,
    pub delay_ms: u32,
    pub field: String,
    pub expected: String,
}
impl Hook {
    pub fn new(event: Event) -> Self {
        Self {
            event,
            mode: Mode::Async,
            action: Action::Get,
            target: String::new(),
            timeout_s: 5,
            delay_ms: 0,
            field: String::new(),
            expected: String::new(),
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub air: Air,
    #[serde(default)]
    pub whole_job: bool,
    pub hooks: Vec<Hook>,
}
/// Only the output policy belongs in the plan. Hooks never leave local settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AirPlan {
    pub output: Air,
    pub whole_job: bool,
}
impl Settings {
    pub fn air_plan(&self) -> AirPlan {
        AirPlan {
            output: self.air,
            whole_job: self.whole_job && self.air != Air::Disabled,
        }
    }

    pub fn hook(&self, event: Event) -> Option<&Hook> {
        self.hooks.iter().find(|h| h.event == event)
    }
    pub fn validate(&self) -> Result<(), String> {
        for (i, h) in self.hooks.iter().enumerate() {
            if self.hooks[..i].iter().any(|other| other.event == h.event) {
                return Err("Use one action per event".into());
            }
            h.validate()?;
        }
        if self.air == Air::External
            && [Event::AirOn, Event::AirOff]
                .iter()
                .any(|&e| self.hook(e).is_none_or(|h| h.mode != Mode::Required))
        {
            return Err("External Air Assist requires confirmed On and Off actions".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub waiting: Option<Event>,
    pub failed: Option<Event>,
    pub warning: Option<Event>,
    pub unknown_air: bool,
    pub interrupted_off_confirmed: bool,
    pub done: bool,
}

#[derive(Default, Debug)]
struct Control {
    status: Mutex<Status>,
    retry: AtomicBool,
    cancel: AtomicBool,
    finished: Mutex<Option<Event>>,
    queued: AtomicUsize,
    admitted: AtomicBool,
}
impl Control {
    fn update(&self, f: impl FnOnce(&mut Status)) {
        f(&mut self.status.lock().unwrap());
    }
    fn perform(&self, hook: &Hook, terminal: bool) -> bool {
        let required = hook.mode == Mode::Required && !terminal;
        let uncancelled = AtomicBool::new(false);
        let cancel = if terminal { &uncancelled } else { &self.cancel };
        let mut confirmed = false;
        while !cancel.load(Ordering::Acquire) {
            if hook.execute(cancel).is_ok() {
                confirmed = true;
                break;
            }
            if !required {
                self.update(|s| s.warning = Some(hook.event));
                break;
            }
            self.update(|s| s.failed = Some(hook.event));
            while !cancel.load(Ordering::Acquire) && !self.retry.swap(false, Ordering::AcqRel) {
                std::thread::sleep(Duration::from_millis(20));
            }
            self.update(|s| s.failed = None);
        }
        if hook.mode != Mode::Async {
            self.update(|s| s.waiting = None);
        }
        confirmed
    }

    fn worker(&self, settings: Settings, rx: mpsc::Receiver<Event>, prior_air: bool) {
        let mut may_be_on = false;
        let external = settings.air == Air::External;
        let mut confirmed_off = false;
        while let Ok(event) = rx.recv() {
            self.queued.fetch_sub(1, Ordering::AcqRel);
            if !self.cancel.load(Ordering::Acquire) {
                if let Some(hook) = settings.hook(event) {
                    // Even a timeout can follow a successful relay switch.
                    if external && event == Event::AirOn {
                        may_be_on = true;
                        confirmed_off = false;
                    }
                    if self.perform(hook, false) && external && event == Event::AirOff {
                        may_be_on = false;
                        confirmed_off = true;
                    }
                }
            }
        }
        let terminal = *self.finished.lock().unwrap();
        // This worker owns the immutable actions for the interrupted session.
        // Drain any in-flight On first. Never block the serial actor or retry
        // automatically. A dropped connection can close the queue without a
        // terminal event, even after the relay already switched.
        if external && terminal != Some(Event::Completed) {
            // Building a snapshot is not admission. Leave manual air alone
            // if the runtime refused the job before sending Start.
            may_be_on |= prior_air && !confirmed_off && self.admitted.load(Ordering::Acquire);
            if may_be_on {
                confirmed_off = settings
                    .hook(Event::AirOff)
                    .is_some_and(|off| self.perform(off, true));
            }
            self.update(|status| {
                status.interrupted_off_confirmed = confirmed_off;
                status.unknown_air = may_be_on && !confirmed_off;
            });
        }
        if let Some(hook) = terminal.and_then(|event| settings.hook(event)) {
            self.perform(hook, true);
        }
        self.update(|s| {
            s.done = true;
            s.failed = None;
            s.waiting = None;
        });
    }
}

// The monitor does not own the queue. An abandoned Start command must not
// leave an idle worker alive or prevent the next admission.
#[derive(Clone, Debug)]
pub struct Monitor(Arc<Control>);
impl Monitor {
    pub fn status(&self) -> Status {
        *self.0.status.lock().unwrap()
    }
    pub fn retry(&self) {
        self.0.update(|status| {
            if status.failed.take().is_some() {
                self.0.retry.store(true, Ordering::Release);
            }
        });
    }
    pub fn cancel_test(&self) {
        self.0.cancel.store(true, Ordering::Release);
    }
}

#[derive(Debug)]
struct Queue {
    tx: Mutex<Option<mpsc::SyncSender<Event>>>,
    control: Arc<Control>,
}
impl Drop for Queue {
    fn drop(&mut self) {
        if self.control.finished.lock().unwrap().is_none() {
            self.control.cancel.store(true, Ordering::Release);
        }
    }
}

/// One bounded FIFO per admitted job. A gate is set before enqueueing, and only
/// its worker can release it. Real-time writes never consult this gate.
#[derive(Clone, Debug)]
pub struct Run {
    control: Arc<Control>,
    queue: Arc<Queue>,
    rules: Vec<(Event, Mode)>,
    pub air: Air,
    pub(crate) initial_air_off: bool,
}
impl Run {
    pub fn new(settings: Settings) -> Result<Self, String> {
        Self::with_prior_air(settings, false)
    }

    pub(crate) fn with_prior_air(settings: Settings, prior_air: bool) -> Result<Self, String> {
        settings.validate()?;
        let (sender, rx) = mpsc::sync_channel(32);
        let control = Arc::new(Control::default());
        let worker = control.clone();
        let rules = settings.hooks.iter().map(|h| (h.event, h.mode)).collect();
        let air = settings.air;
        std::thread::Builder::new()
            .name("machine-actions".into())
            .spawn(move || worker.worker(settings, rx, prior_air))
            .map_err(|_| "Cannot start machine actions")?;
        Ok(Self {
            queue: Arc::new(Queue {
                tx: Mutex::new(Some(sender)),
                control: control.clone(),
            }),
            control,
            rules,
            air,
            initial_air_off: false,
        })
    }
    pub fn status(&self) -> Status {
        *self.control.status.lock().unwrap()
    }
    pub fn monitor(&self) -> Monitor {
        Monitor(self.control.clone())
    }
    pub fn has(&self, event: Event) -> bool {
        self.rules.iter().any(|(e, _)| *e == event)
    }
    pub fn send(&self, event: Event) {
        if event == Event::Start {
            self.control.admitted.store(true, Ordering::Release);
        }
        let Some((_, mode)) = self.rules.iter().find(|(e, _)| *e == event) else {
            return;
        };
        let gate = *mode != Mode::Async;
        if gate {
            self.control.update(|s| s.waiting = Some(event));
        }
        // Reserve the last slot for the single outstanding wait. Slow
        // notifications may be dropped with a visible warning, never a gate.
        let depth = self.control.queued.fetch_add(1, Ordering::AcqRel);
        if (!gate && depth >= 31)
            || self
                .queue
                .tx
                .lock()
                .unwrap()
                .as_ref()
                .is_none_or(|tx| tx.try_send(event).is_err())
        {
            self.control.queued.fetch_sub(1, Ordering::AcqRel);
            self.control.update(|s| {
                if *mode == Mode::Required {
                    s.failed = Some(event);
                } else {
                    s.warning = Some(event);
                    if gate {
                        s.waiting = None;
                    }
                }
            });
        }
    }
    pub fn finish(&self, event: Event) {
        if event != Event::Completed {
            self.control.cancel.store(true, Ordering::Release);
            self.control.update(|s| {
                s.unknown_air = self.air.is_native();
                s.failed = None;
                s.waiting = None;
            });
        }
        *self.control.finished.lock().unwrap() = Some(event);
        self.queue.tx.lock().unwrap().take();
    }
}
impl Run {
    pub fn test(mut hook: Hook) -> Result<Monitor, String> {
        hook.mode = Mode::Async;
        let event = hook.event;
        let run = Self::new(Settings {
            hooks: vec![hook],
            air: Air::Disabled,
            whole_job: false,
        })?;
        if event != Event::Completed {
            run.send(event);
        }
        // The test fires exactly once, including a completion notification.
        run.finish(Event::Completed);
        Ok(run.monitor())
    }
}

#[cfg(test)]
mod tests;
