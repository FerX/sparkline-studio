//! Test-only parametric controller model with seeded timing.
//!
//! Identity and offsets follow the Falcon CV50-Pro reports. The WCO cadence is
//! the status-report counter of GRBL 1.1f `report.c`. Reply delay, empty-read
//! blocking and fragment size are parameters, because in-memory transports
//! otherwise hide every timing-dependent host defect. No port is opened.

mod tests;

use super::{MachineTransport, TransportPoll};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

const WCO_REFRESH_BUSY: u8 = 30;
const WCO_REFRESH_IDLE: u8 = 10;
const TERMINATOR: &[u8] = b"\r\r\n";
const IDENTITY: [&str; 4] = [
    "[VER:1.1f.20220810:]",
    "[OPT:VHL,127,65536]",
    "[software versions: CV50-Pro-MASTER-Release V1.0.0 20231204-1353]",
    "ok",
];
const SETTINGS: [&str; 10] = [
    "$13=0", "$22=1", "$30=1000", "$31=0", "$32=1", "$100=80", "$101=80", "$130=400", "$131=415",
    "ok",
];
const PARSER: [&str; 2] = ["[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]", "ok"];
const OFFSETS: [&str; 12] = [
    "[G54:-nan,0.008,0]",
    "[G55:-nan,0,0]",
    "[G56:-nan,0,0]",
    "[G57:-nan,0,0]",
    "[G58:-nan,0,0]",
    "[G59:-nan,0,0]",
    "[G28:-nan,0,0]",
    "[G30:-nan,0,0]",
    "[G92:0,0,0]",
    "[TLO:0]",
    "[PRB:0,0,0:0]",
    "ok",
];
const STARTUP_BLOCKS: [&str; 3] = ["$N0=", "$N1=", "ok"];

#[derive(Clone, Debug)]
pub(super) struct ModelConfig {
    pub seed: u64,
    /// Boot banner delay after the open; earlier host bytes are lost. `None`
    /// models a controller that was already running.
    pub boot: Option<Duration>,
    /// Delay of each reply line, plus a seeded extra up to `jitter`.
    pub latency: Duration,
    pub jitter: Duration,
    /// How long a read without data blocks, like the serial read timeout.
    pub read_block: Duration,
    pub max_read: usize,
    /// Initial phase of the firmware WCO counter; 0 reports WCO at once.
    pub wco_counter: u8,
    /// How long one motion line keeps the controller in Run.
    pub motion: Duration,
    /// GRBL refreshes WCO after `G92.1`. `false` models a fork that does not,
    /// which leaves the confirmation after the modal prologue to the counter.
    pub g92_1_refreshes_wco: bool,
    /// Lines printed after a soft reset. The Falcon default starts with the
    /// message recorded in report 707; the banner after it is assumed.
    pub reset_reply: &'static [&'static str],
    /// `false` models a reset that has no effect on a held controller.
    pub reset_releases_hold: bool,
}

const FALCON_RESET: [&str; 3] = [
    "[MSG:Using cpu_map...esp32-s3]",
    "",
    "Grbl 1.1f ['$' for help]",
];

impl ModelConfig {
    pub(super) fn falcon(seed: u64) -> Self {
        Self {
            seed,
            boot: None,
            latency: Duration::ZERO,
            jitter: Duration::ZERO,
            read_block: Duration::from_millis(5),
            max_read: 512,
            wco_counter: 0,
            motion: Duration::from_millis(40),
            g92_1_refreshes_wco: true,
            reset_reply: &FALCON_RESET,
            reset_releases_hold: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ModelEvent {
    Command(Vec<u8>),
    Status { busy: bool, wco: bool },
}

/// State shared with the test: the live counter and what the host did.
#[derive(Debug, Default)]
pub(super) struct ModelShared {
    pub wco_counter: u8,
    pub events: Vec<ModelEvent>,
    /// Commands the model does not implement. They get no reply.
    pub unsupported: Vec<String>,
    pub lost_before_boot: usize,
    /// While set the controller receives bytes but answers nothing.
    pub mute: bool,
}

pub(super) struct FirmwareModel {
    config: ModelConfig,
    random: u64,
    opened: Option<Instant>,
    line: Vec<u8>,
    due: VecDeque<(Instant, Vec<u8>)>,
    pending: VecDeque<u8>,
    busy_until: Option<Instant>,
    held: bool,
    machine_mm: [f64; 2],
    shared: Arc<Mutex<ModelShared>>,
}

impl FirmwareModel {
    pub(super) fn new(config: ModelConfig) -> (Self, Arc<Mutex<ModelShared>>) {
        let shared = Arc::new(Mutex::new(ModelShared {
            wco_counter: config.wco_counter,
            ..ModelShared::default()
        }));
        (
            Self {
                random: config.seed,
                config,
                opened: None,
                line: Vec::new(),
                due: VecDeque::new(),
                pending: VecDeque::new(),
                busy_until: None,
                held: false,
                machine_mm: [0.0; 2],
                shared: shared.clone(),
            },
            shared,
        )
    }

    /// SplitMix64: deterministic for a seed, no dependency.
    fn next_random(&mut self) -> u64 {
        self.random = self.random.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.random;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn open(&mut self, now: Instant) -> Instant {
        if let Some(opened) = self.opened {
            return opened;
        }
        self.opened = Some(now);
        if let Some(boot) = self.config.boot {
            for line in ["", "Grbl 1.1f ['$' for help]"] {
                let mut bytes = line.as_bytes().to_vec();
                bytes.extend_from_slice(TERMINATOR);
                self.due.push_back((now + boot, bytes));
            }
        }
        now
    }

    fn reply(&mut self, now: Instant, lines: &[&str]) {
        for line in lines {
            let jitter = self.config.jitter.as_micros() as u64;
            let extra = if jitter == 0 {
                0
            } else {
                self.next_random() % (jitter + 1)
            };
            let wanted = now + self.config.latency + Duration::from_micros(extra);
            // One serial stream: a later line never overtakes an earlier one.
            let at = self
                .due
                .back()
                .map_or(wanted, |(last, _)| wanted.max(*last));
            let mut bytes = line.as_bytes().to_vec();
            bytes.extend_from_slice(TERMINATOR);
            self.due.push_back((at, bytes));
        }
    }

    fn busy(&self, now: Instant) -> bool {
        self.busy_until.is_some_and(|until| now < until)
    }

    /// `report_realtime_status` of GRBL 1.1f, WCO field only.
    fn status(&mut self, now: Instant) {
        let busy = self.busy(now);
        let mut report = format!(
            "<{}|MPos:{:.3},{:.3},0.000|Bf:127,65535|FS:0,0",
            if self.held {
                "Hold:0"
            } else if busy {
                "Run"
            } else {
                "Idle"
            },
            self.machine_mm[0],
            self.machine_mm[1]
        );
        {
            let mut shared = self
                .shared
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let wco = shared.wco_counter == 0;
            if wco {
                shared.wco_counter = if busy {
                    WCO_REFRESH_BUSY - 1
                } else {
                    WCO_REFRESH_IDLE - 1
                };
                report.push_str("|WCO:0.000,0.000,0.000");
            } else {
                shared.wco_counter -= 1;
            }
            shared.events.push(ModelEvent::Status { busy, wco });
        }
        report.push('>');
        self.reply(now, &[&report]);
    }

    fn flag_wco_change(&self) {
        self.shared
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .wco_counter = 0;
    }

    fn execute(&mut self, now: Instant, line: &[u8]) {
        let text = String::from_utf8_lossy(line).trim().to_string();
        let lines: &[&str] = match text.as_str() {
            "$I" => &IDENTITY,
            "$$" => &SETTINGS,
            "$G" => &PARSER,
            "$#" => &OFFSETS,
            "$N" => &STARTUP_BLOCKS,
            _ if text.starts_with('$') => {
                self.shared
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .unsupported
                    .push(text);
                return;
            }
            _ => {
                let words: Vec<&str> = text.split_whitespace().collect();
                // `system_flag_wco_change` callers in gcode.c that this host can reach.
                let refresh = self.config.g92_1_refreshes_wco;
                if words.iter().any(|word| {
                    matches!(*word, "G92" | "G10" | "M2" | "M30") || (refresh && *word == "G92.1")
                }) {
                    self.flag_wco_change();
                }
                if matches!(words.first(), Some(&"G0" | &"G1")) {
                    for word in &words[1..] {
                        let axis = match word.as_bytes().first() {
                            Some(b'X') => 0,
                            Some(b'Y') => 1,
                            _ => continue,
                        };
                        if let Ok(value) = word[1..].parse() {
                            self.machine_mm[axis] = value;
                        }
                    }
                    let from = self.busy_until.map_or(now, |until| until.max(now));
                    self.busy_until = Some(from + self.config.motion);
                }
                &["ok"]
            }
        };
        self.reply(now, lines);
    }
}

impl MachineTransport for FirmwareModel {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        let now = Instant::now();
        let opened = self.open(now);
        for &byte in bytes {
            let command = if matches!(byte, b'?' | b'!' | b'~' | 0x18) || byte >= 0x80 {
                vec![byte]
            } else {
                self.line.push(byte);
                if byte != b'\n' {
                    continue;
                }
                std::mem::take(&mut self.line)
            };
            let booting = self.config.boot.is_some_and(|boot| now < opened + boot);
            {
                let mut shared = self
                    .shared
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if booting {
                    shared.lost_before_boot += 1;
                    continue;
                }
                shared.events.push(ModelEvent::Command(command.clone()));
                if shared.mute {
                    continue;
                }
            }
            match command.as_slice() {
                b"?" => self.status(now),
                b"!" => self.held = true,
                [0x18] => {
                    self.due.clear();
                    if self.config.reset_releases_hold {
                        self.held = false;
                        self.busy_until = None;
                    }
                    self.flag_wco_change();
                    let lines = self.config.reset_reply;
                    self.reply(now, lines);
                }
                [_] => {}
                line => self.execute(now, line),
            }
        }
        Ok(bytes.len())
    }

    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        let mut now = Instant::now();
        self.open(now);
        if self.pending.is_empty() {
            let next = self.due.front().map(|(at, _)| *at);
            if next.is_none_or(|at| at > now) && !self.config.read_block.is_zero() {
                let wait = next.map_or(self.config.read_block, |at| {
                    at.duration_since(now).min(self.config.read_block)
                });
                thread::sleep(wait);
                now = Instant::now();
            }
            while self.due.front().is_some_and(|(at, _)| *at <= now) {
                let (_, bytes) = self.due.pop_front().expect("front was checked");
                self.pending.extend(bytes);
            }
        }
        let count = self
            .pending
            .len()
            .min(buffer.len())
            .min(self.config.max_read.max(1));
        for (slot, byte) in buffer.iter_mut().zip(self.pending.drain(..count)) {
            *slot = byte;
        }
        Ok(if count == 0 {
            TransportPoll::NoData
        } else {
            TransportPoll::Read(count)
        })
    }
}
