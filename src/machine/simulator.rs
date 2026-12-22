//! Deterministic in-process transport for the virtual GRBL controller.

use super::{MachineTransport, TransportPoll};
#[cfg(debug_assertions)]
use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

#[cfg(debug_assertions)]
enum VirtualCodeFixturePoint {
    Parser,
    FinalStatus,
}

#[cfg(debug_assertions)]
struct FinalStatusFixture {
    offset_queries: u8,
    status_queries: u8,
    record: &'static [u8],
}

/// Deterministic offline controller. It never opens hardware and is safe for UI tests.
pub(super) struct VirtualController {
    pub(super) reads: VecDeque<Vec<u8>>,
    line: Vec<u8>,
    parameters: super::parameters::Values,
    pub(super) work_position: [f64; 2],
    pub(super) work_offset: [f64; 2],
    dynamic_laser: bool,
    spindle_s: u32,
    pub(super) s_max: u32,
    pub(super) holding: bool,
    jog: Option<([f64; 2], [f64; 2], Instant)>,
    pub(super) home: Option<Instant>,
    pub(super) motion_delay: Duration,
    motion: Option<([f64; 2], [f64; 2], Duration)>,
    motion_tick: Instant,
    motion_queue: VecDeque<[f64; 2]>,
    pub(super) xy_steps_per_mm: Option<[f64; 2]>,
    #[cfg(debug_assertions)]
    pub(super) invalid_offsets: bool,
    #[cfg(debug_assertions)]
    stationary_fixture: bool,
    #[cfg(debug_assertions)]
    nova: Option<&'static [u8]>,
    #[cfg(debug_assertions)]
    incident_fixture_at: Option<Instant>,
    #[cfg(debug_assertions)]
    code_fixture: Option<(u8, &'static [u8])>,
    #[cfg(debug_assertions)]
    final_status_fixture: Option<FinalStatusFixture>,
    #[cfg(debug_assertions)]
    phase_silence: Option<&'static [u8]>,
    #[cfg(debug_assertions)]
    boot_ready_at: Option<Instant>,
    #[cfg(debug_assertions)]
    idle_message_fixture: bool,
}
impl VirtualController {
    pub(super) fn for_connection(s_max: u32) -> Self {
        let mut controller = Self::new();
        controller.s_max = s_max;
        controller.parameters = [
            (0, "10"),
            (1, "25"),
            (2, "0"),
            (3, "0"),
            (4, "0"),
            (5, "0"),
            (6, "0"),
            (10, "1"),
            (11, "0.010"),
            (12, "0.002"),
            (13, "0"),
            (20, "0"),
            (21, "0"),
            (22, "1"),
            (23, "3"),
            (24, "25"),
            (25, "500"),
            (26, "250"),
            (27, "1"),
            (30, "1000"),
            (31, "0"),
            (32, "1"),
            (100, "80"),
            (101, "80"),
            (102, "250"),
            (110, "6000"),
            (111, "6000"),
            (112, "500"),
            (120, "500"),
            (121, "500"),
            (122, "10"),
            (130, "400"),
            (131, "400"),
            (132, "50"),
        ]
        .into_iter()
        .map(|(id, v)| (id, v.into()))
        .collect();
        controller.xy_steps_per_mm = Some([80.; 2]);
        #[cfg(debug_assertions)]
        {
            static PHASE_FIXTURE_USED: AtomicBool = AtomicBool::new(false);
            let silent_query: Option<&'static [u8]> =
                match std::env::var("SPARKLINE_VIRTUAL_PHASE555").as_deref() {
                    Ok("waiting") => Some(b"$I"),
                    Ok("settings") => Some(b"$$"),
                    Ok("state") => Some(b"$G"),
                    _ => None,
                };
            if std::env::args().any(|arg| arg == "--automation-dir")
                && silent_query.is_some()
                && !PHASE_FIXTURE_USED.swap(true, Ordering::AcqRel)
            {
                controller.phase_silence = silent_query;
                if silent_query == Some(b"$I".as_slice()) {
                    controller.reads.clear();
                }
            }
            static CODE_FIXTURE_USED: AtomicBool = AtomicBool::new(false);
            let code: Option<(VirtualCodeFixturePoint, &'static [u8])> =
                match std::env::var("SPARKLINE_VIRTUAL_CODE554").as_deref() {
                    Ok("error20") => Some((VirtualCodeFixturePoint::Parser, b"error:20\r\n")),
                    Ok("alarm1") => Some((VirtualCodeFixturePoint::Parser, b"ALARM:1\r\n")),
                    Ok("start-alarm1") => {
                        Some((VirtualCodeFixturePoint::FinalStatus, b"ALARM:1\r\n"))
                    }
                    _ => None,
                };
            if let Some((point, record)) = code.filter(|_| {
                std::env::args().any(|arg| arg == "--automation-dir")
                    && !CODE_FIXTURE_USED.swap(true, Ordering::AcqRel)
            }) {
                match point {
                    VirtualCodeFixturePoint::FinalStatus => {
                        controller.final_status_fixture = Some(FinalStatusFixture {
                            offset_queries: 0,
                            status_queries: 0,
                            record,
                        })
                    }
                    VirtualCodeFixturePoint::Parser => controller.code_fixture = Some((0, record)),
                }
            }
            static SETTINGS_FIXTURE_USED: AtomicBool = AtomicBool::new(false);
            if std::env::var("SPARKLINE_VIRTUAL_SETTINGS553").as_deref() == Ok("power")
                && std::env::args().any(|arg| arg == "--automation-dir")
                && !SETTINGS_FIXTURE_USED.swap(true, Ordering::AcqRel)
            {
                controller.s_max = 255;
            }
            if std::env::args().any(|arg| arg == "--automation-dir") {
                let scenario = std::env::var("SPARKLINE_VIRTUAL_NOVA");
                controller.stationary_fixture = scenario.as_deref() == Ok("no-motion");
                controller.nova = match scenario.as_deref() {
                    Ok("notices") => Some(b"FF LD 0\r\nFF AL M2 0\r\n"),
                    Ok("cover") => Some(b"FF LD 1\r\n"),
                    Ok("fire") => Some(b"FF AL L2 1\r\n"),
                    Ok("exception") => Some(b"FF ER 2\r\n"),
                    Ok("unknown") => Some(b"FF AL ? 0\r\n"),
                    _ => None,
                };
            }
            controller.invalid_offsets =
                std::env::var("SPARKLINE_VIRTUAL_OFFSETS").as_deref() == Ok("nonfinite");
        }
        controller
    }

    pub(super) fn new() -> Self {
        Self {
            reads: VecDeque::from([b"Grbl 1.1h ['$' for help]\r\n".to_vec()]),
            line: vec![],
            parameters: Default::default(),
            work_position: [0.0, 0.0],
            work_offset: [0.0, 0.0],
            dynamic_laser: false,
            spindle_s: 0,
            s_max: 1000,
            holding: false,
            jog: None,
            home: None,
            motion_delay: Duration::from_millis(
                std::env::var("SPARKLINE_VIRTUAL_MOTION_MS")
                    .ok()
                    .and_then(|value| value.parse::<u64>().ok())
                    .unwrap_or(0)
                    .min(60_000),
            ),
            motion: None,
            motion_tick: Instant::now(),
            motion_queue: VecDeque::new(),
            xy_steps_per_mm: None,
            #[cfg(debug_assertions)]
            invalid_offsets: false,
            #[cfg(debug_assertions)]
            stationary_fixture: false,
            #[cfg(debug_assertions)]
            nova: None,
            #[cfg(debug_assertions)]
            code_fixture: None,
            #[cfg(debug_assertions)]
            final_status_fixture: None,
            #[cfg(debug_assertions)]
            phase_silence: None,
            #[cfg(debug_assertions)]
            incident_fixture_at: {
                static USED: AtomicBool = AtomicBool::new(false);
                (std::env::var("SPARKLINE_VIRTUAL_INCIDENT552").as_deref() == Ok("1")
                    && std::env::args().any(|arg| arg == "--automation-dir")
                    && !USED.swap(true, Ordering::AcqRel))
                .then(|| Instant::now() + Duration::from_secs(8))
            },
            #[cfg(debug_assertions)]
            boot_ready_at: std::env::var("SPARKLINE_VIRTUAL_BOOT_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|ms| (600..=2_000).contains(ms))
                .map(|ms| Instant::now() + Duration::from_millis(ms)),
            #[cfg(debug_assertions)]
            idle_message_fixture: std::env::var("SPARKLINE_VIRTUAL_IDLE_MESSAGES").as_deref()
                == Ok("1"),
        }
    }
}
impl Default for VirtualController {
    fn default() -> Self {
        Self::new()
    }
}
impl MachineTransport for VirtualController {
    fn write(&mut self, bytes: &[u8]) -> Result<usize, String> {
        #[cfg(debug_assertions)]
        if self.boot_ready_at.is_some_and(|at| Instant::now() < at) {
            return Ok(bytes.len());
        }
        let elapsed = self.motion_tick.elapsed();
        self.motion_tick = Instant::now();
        let mut remaining = if self.holding {
            Duration::ZERO
        } else {
            elapsed
        };
        while let Some((start, target, spent)) = self.motion {
            let available = self.motion_delay.saturating_sub(spent);
            let used = remaining.min(available);
            let spent = spent + used;
            remaining = remaining.saturating_sub(used);
            let fraction = (spent.as_secs_f64() / self.motion_delay.as_secs_f64()).min(1.);
            self.work_position =
                std::array::from_fn(|axis| start[axis] + (target[axis] - start[axis]) * fraction);
            self.motion = if fraction >= 1. {
                self.motion_queue
                    .pop_front()
                    .map(|next| (target, next, Duration::ZERO))
            } else {
                Some((start, target, spent))
            };
            if fraction < 1. || remaining.is_zero() {
                break;
            }
        }
        // A bounded simulated planner never starves status or urgent controls.
        if self.motion_queue.len() >= 128
            && bytes
                .first()
                .is_some_and(|byte| !matches!(byte, b'?' | b'!' | b'~' | 0x18 | 0x85))
        {
            return Ok(0);
        }
        if let Some((start, target, began)) = self.jog {
            let fraction = (began.elapsed().as_secs_f64() / 0.8).min(1.);
            self.work_position =
                std::array::from_fn(|axis| start[axis] + (target[axis] - start[axis]) * fraction);
            if fraction >= 1. {
                self.jog = None;
            }
        }
        let count = bytes.len().min(8);
        for &byte in &bytes[..count] {
            match byte {
                b'?' => {
                    #[cfg(debug_assertions)]
                    if let Some(fixture) = self
                        .final_status_fixture
                        .as_mut()
                        .filter(|fixture| fixture.offset_queries == 2)
                    {
                        fixture.status_queries += 1;
                        // The first status completes the Start recheck. The next
                        // is the fresh, read-only position query before admission.
                        if fixture.status_queries == 2 {
                            self.reads.push_back(fixture.record.to_vec());
                            self.final_status_fixture = None;
                            continue;
                        }
                    }
                    #[cfg(debug_assertions)]
                    if self.idle_message_fixture {
                        self.reads
                            .push_back(b"[MSG:INFO: Synthetic idle message]\r\n".to_vec());
                    }
                    self.reads.push_back(
                        format!(
                            "<{}|WPos:{:.3},{:.3},0|WCO:{:.3},{:.3},0|FS:0,{}>\r\n",
                            if self.holding {
                                "Hold:0"
                            } else if self.home.is_some() {
                                "Home"
                            } else if self.jog.is_some() {
                                "Jog"
                            } else if self.motion.is_some() {
                                "Run"
                            } else {
                                "Idle"
                            },
                            self.work_position[0],
                            self.work_position[1],
                            self.work_offset[0],
                            self.work_offset[1],
                            if self.holding { 0 } else { self.spindle_s }
                        )
                        .into_bytes(),
                    );
                }
                0x85 => {
                    self.jog = None;
                }
                b'!' => {
                    self.holding = true;
                    self.reads.push_back(
                        format!(
                            "<Hold:0|WPos:{:.3},{:.3},0|FS:0,0>\r\n",
                            self.work_position[0], self.work_position[1]
                        )
                        .into_bytes(),
                    );
                }
                b'~' => {
                    if self.holding && self.dynamic_laser {
                        self.reads
                            .push_back(b"[MSG:Restoring spindle]\r\n".to_vec());
                    }
                    self.holding = false;
                    self.reads.push_back(
                        format!(
                            "<Run|WPos:{:.3},{:.3},0|FS:0,0>\r\n",
                            self.work_position[0], self.work_position[1]
                        )
                        .into_bytes(),
                    );
                }
                0x18 => {
                    self.motion = None;
                    self.motion_queue.clear();
                    self.dynamic_laser = false;
                    self.spindle_s = 0;
                    self.holding = false;
                    self.jog = None;
                    self.home = None;
                    self.line.clear();
                    self.reads.clear();
                    // Real boards may print informational text around a reset.
                    self.reads
                        .push_back(b"[MSG:Synthetic reset notice]\r\n".to_vec());
                    self.reads
                        .push_back(b"Grbl 1.1h ['$' for help]\r\n".to_vec());
                }
                b'\n' => {
                    #[cfg(debug_assertions)]
                    if self.line == b"$#" {
                        if let Some(fixture) = &mut self.final_status_fixture {
                            fixture.offset_queries = fixture.offset_queries.saturating_add(1);
                        }
                    }
                    if self.line == b"$H" {
                        self.home = Some(Instant::now());
                        self.jog = None;
                        self.dynamic_laser = false;
                        self.spindle_s = 0;
                        self.line.clear();
                        continue;
                    }
                    #[cfg(debug_assertions)]
                    if self.phase_silence == Some(self.line.as_slice()) {
                        self.line.clear();
                        continue;
                    }
                    #[cfg(debug_assertions)]
                    if self.line == b"$G" {
                        let record = self.code_fixture.as_mut().and_then(|(count, record)| {
                            *count += 1;
                            (*count == 2).then_some(*record)
                        });
                        if let Some(record) = record {
                            self.code_fixture = None;
                            self.reads.push_back(record.to_vec());
                            self.line.clear();
                            continue;
                        }
                    }
                    if let Ok(line) = std::str::from_utf8(&self.line) {
                        if line == "M4 S0" {
                            self.dynamic_laser = true;
                            self.spindle_s = 0;
                        } else if line == "M5" {
                            self.dynamic_laser = false;
                            self.spindle_s = 0;
                        } else if line == "S0" {
                            self.spindle_s = 0;
                        }
                        if self.dynamic_laser {
                            if let Some(power) = line
                                .split_whitespace()
                                .find_map(|word| word.strip_prefix('S')?.parse::<u32>().ok())
                            {
                                self.spindle_s = power;
                            }
                        }
                        if line == "G10 L20 P1 X0 Y0" {
                            for axis in 0..2 {
                                self.work_offset[axis] += self.work_position[axis];
                            }
                            self.work_position = [0., 0.];
                        } else if let Some((x, y)) = line
                            .strip_prefix("G10 L2 P1 X")
                            .and_then(|xy| xy.split_once(" Y"))
                        {
                            if let (Ok(x), Ok(y)) = (x.parse::<f64>(), y.parse::<f64>()) {
                                for (axis, value) in [x, y].into_iter().enumerate() {
                                    self.work_position[axis] += self.work_offset[axis] - value;
                                    self.work_offset[axis] = value;
                                }
                            }
                        }
                        if line.starts_with("$J=")
                            || matches!(line.split_whitespace().next(), Some("G0" | "G1"))
                        {
                            let absolute = !line.starts_with("$J=")
                                || line.split_whitespace().any(|word| word == "G90");
                            let mut target = self
                                .motion_queue
                                .back()
                                .copied()
                                .or_else(|| self.motion.map(|(_, target, _)| target))
                                .unwrap_or(self.work_position);
                            for word in line.split_whitespace() {
                                if let Some(value) = word
                                    .strip_prefix('X')
                                    .and_then(|value| value.parse::<f64>().ok())
                                {
                                    target[0] = if absolute { value } else { target[0] + value };
                                }
                                if let Some(value) = word
                                    .strip_prefix('Y')
                                    .and_then(|value| value.parse::<f64>().ok())
                                {
                                    target[1] = if absolute { value } else { target[1] + value };
                                }
                            }
                            if let Some(steps) = self.xy_steps_per_mm {
                                for axis in 0..2 {
                                    target[axis] = ((target[axis] + self.work_offset[axis])
                                        * steps[axis])
                                        .round()
                                        / steps[axis]
                                        - self.work_offset[axis];
                                }
                            }
                            #[cfg(debug_assertions)]
                            if self.stationary_fixture {
                                target = self.work_position;
                            }
                            if line.starts_with("$J=") {
                                self.jog = Some((self.work_position, target, Instant::now()));
                            } else if !self.motion_delay.is_zero() {
                                if self.motion.is_some() {
                                    self.motion_queue.push_back(target);
                                } else if target != self.work_position {
                                    self.motion =
                                        Some((self.work_position, target, Duration::ZERO));
                                }
                            } else {
                                self.work_position = target;
                            }
                        } else {
                            if line == "$#" {
                                let reported_x = self.work_offset[0];
                                #[cfg(debug_assertions)]
                                let reported_x = if self.invalid_offsets {
                                    f64::INFINITY
                                } else {
                                    reported_x
                                };
                                self.reads.push_back(
                                    format!(
                                        "[G54:{:.3},{:.3},0.000]\r\n",
                                        reported_x, self.work_offset[1]
                                    )
                                    .into_bytes(),
                                );
                                self.reads
                                    .push_back(b"[G92:0.000,0.000,0.000]\r\n".to_vec());
                                self.reads.push_back(b"[TLO:0.000]\r\n".to_vec());
                            }
                            if line == "$$" && !self.parameters.is_empty() {
                                #[cfg(debug_assertions)]
                                if let Some(record) = self.nova.take() {
                                    self.reads.push_back(record.to_vec());
                                }
                                self.parameters.insert(30, self.s_max.to_string());
                                for (key, value) in &self.parameters {
                                    self.reads
                                        .push_back(format!("${key}={value}\r\n").into_bytes());
                                }
                            } else if let Some((id, v)) =
                                line.strip_prefix('$').and_then(|s| s.split_once('='))
                            {
                                if let Ok(key) = id.parse::<u32>() {
                                    if let Some(value) = self.parameters.get_mut(&key) {
                                        *value = v.into();
                                        if key == 30 {
                                            self.s_max = v.parse().unwrap_or(self.s_max)
                                        }
                                    }
                                }
                            }
                            let records: &[&str] = match line {
                                "$$" if !self.parameters.is_empty() => &[],
                                "$$" => &[
                                    "$0=10", "$13=0", "$22=1", "$30=1000", "$31=0", "$32=1",
                                    "$100=80", "$101=80",
                                ],
                                "$G" => &["[GC:G0 G54 G17 G21 G90 G94 M5 M9 T0 F0 S0]"],
                                "$#" => &[],
                                #[cfg(debug_assertions)]
                                "$I" if std::env::args().any(|arg| arg == "--automation-dir")
                                    && std::env::var("SPARKLINE_VIRTUAL_NOVA").as_deref()
                                        == Ok("flags-only") =>
                                {
                                    &["[VER:1.3a.202506201830:]", "[OPT:PHBW]"]
                                }
                                #[cfg(debug_assertions)]
                                "$I" if std::env::args().any(|arg| arg == "--automation-dir")
                                    && std::env::var("SPARKLINE_VIRTUAL_COMPAT").as_deref()
                                        == Ok("board") =>
                                {
                                    &[
                                        "[V4.00(8M.H35.20230512)]",
                                        "[VER:1.1h.2023051201:]",
                                        "[OPT:VMPH,63,256]",
                                        "[MSG:Using machine:TTS-20 PRO]",
                                    ]
                                }
                                #[cfg(debug_assertions)]
                                "$I" if std::env::args().any(|arg| arg == "--automation-dir")
                                    && std::env::var("SPARKLINE_VIRTUAL_COMPAT").as_deref()
                                        == Ok("missing") =>
                                {
                                    &[
                                        "[VER:1.1.2022051001:]",
                                        "[OPT:PHSW]",
                                        "[MSG:Using machine:MKS DLC32]",
                                    ]
                                }
                                "$I" => &["[VER:1.1h.20261025:]", "[OPT:V,15,128]"],
                                "$N" => &["$N0=", "$N1="],
                                _ => &[],
                            };
                            for record in records {
                                let record = if record.starts_with("$30=") {
                                    format!("$30={}", self.s_max)
                                } else {
                                    (*record).to_owned()
                                };
                                self.reads.push_back(format!("{record}\r\n").into_bytes());
                            }
                        }
                    }
                    self.line.clear();
                    self.reads.push_back(b"ok\r\n".to_vec());
                }
                other => self.line.push(other),
            }
        }
        Ok(count)
    }
    fn read(&mut self, buffer: &mut [u8]) -> Result<TransportPoll, String> {
        #[cfg(debug_assertions)]
        if self
            .incident_fixture_at
            .is_some_and(|at| Instant::now() >= at)
        {
            return Err("Synthetic virtual controller read failure552".into());
        }
        #[cfg(debug_assertions)]
        if self.boot_ready_at.is_some_and(|at| Instant::now() < at) {
            return Ok(TransportPoll::NoData);
        }
        if self
            .home
            .is_some_and(|started| started.elapsed() >= Duration::from_millis(800))
        {
            self.home = None;
            self.work_position = self.work_offset.map(|value| -value);
            self.reads.push_back(b"ok\r\n".to_vec());
        }
        let Some(mut data) = self.reads.pop_front() else {
            return Ok(TransportPoll::NoData);
        };
        let count = data.len().min(buffer.len()).min(7);
        buffer[..count].copy_from_slice(&data[..count]);
        if count < data.len() {
            data.drain(..count);
            self.reads.push_front(data);
        }
        Ok(TransportPoll::Read(count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_home_ack_waits_for_cycle_and_reset_cancels_pending_completion() {
        let mut controller = VirtualController::new();
        controller.reads.clear();
        assert_eq!(controller.write(b"$H\n").unwrap(), 3);
        assert!(controller.reads.is_empty());
        assert!(controller.home.is_some());
        controller.write(&[0x18]).unwrap();
        assert!(controller.home.is_none());
        assert!(!controller.reads.iter().any(|bytes| bytes == b"ok\r\n"));
    }

    #[test]
    fn virtual_controller_models_dynamic_power_hold_and_reset() {
        fn write_all(controller: &mut VirtualController, mut bytes: &[u8]) {
            while !bytes.is_empty() {
                let count = controller.write(bytes).unwrap();
                assert!(count > 0);
                bytes = &bytes[count..];
            }
        }

        let mut controller = VirtualController::new();
        write_all(&mut controller, b"M4 S0\nG1 X1.000 Y1.000 F1000 S10\n");
        assert!(controller.dynamic_laser);
        assert_eq!(controller.spindle_s, 10);
        write_all(&mut controller, b"!");
        assert!(controller.holding);
        write_all(&mut controller, &[0x18]);
        assert!(!controller.dynamic_laser);
        assert_eq!(controller.spindle_s, 0);
        assert!(!controller.holding);
    }

    #[test]
    fn virtual_controller_tracks_absolute_rapid_finish_after_powered_path() {
        fn write_all(controller: &mut VirtualController, mut bytes: &[u8]) {
            while !bytes.is_empty() {
                let count = controller.write(bytes).unwrap();
                bytes = &bytes[count..];
            }
        }
        let mut controller = VirtualController::new();
        write_all(&mut controller, b"$J=G21 G90 X50 Y60 F1000\n");
        assert!(controller.jog.is_some());
        if let Some((_, _, began)) = &mut controller.jog {
            *began = Instant::now() - Duration::from_secs(1);
        }
        write_all(&mut controller, b"?");
        assert_eq!(controller.work_position, [50., 60.]);
        write_all(
            &mut controller,
            b"G21 G17 G90 G94 G54\nM4 S0\nG1 X50 Y120 F1000 S200\n",
        );
        assert_eq!(controller.work_position, [50., 120.]);
        write_all(&mut controller, b"G0 X50.000 Y60.000 S0\nM5\nS0\n?");
        assert_eq!(controller.work_position, [50., 60.]);
        assert_eq!(controller.spindle_s, 0);
        assert!(!controller.dynamic_laser);
        assert!(controller
            .reads
            .iter()
            .any(|record| record.starts_with(b"<Idle|WPos:50.000,60.000,0|")));
    }

    #[test]
    fn contour334_virtual_motion_preserves_waypoints_hold_and_bounded_backpressure() {
        let mut controller = VirtualController::new();
        controller.motion_delay = Duration::from_secs(100);
        for line in [b"G1 X100 Y0\n".as_slice(), b"G1 X100 Y100\n", b"G1 X0 Y0\n"] {
            let mut offset = 0;
            while offset < line.len() {
                offset += controller.write(&line[offset..]).unwrap();
            }
        }
        assert_eq!(controller.motion_queue.len(), 2);
        controller.motion_tick = Instant::now() - Duration::from_secs(25);
        controller.write(b"?").unwrap();
        assert!((24.0..26.0).contains(&controller.work_position[0]));
        assert_eq!(controller.work_position[1], 0.);
        controller.motion_tick = Instant::now() - Duration::from_secs(100);
        controller.write(b"?").unwrap();
        assert_eq!(controller.work_position[0], 100.);
        assert!((24.0..26.0).contains(&controller.work_position[1]));
        let held = controller.work_position;
        controller.holding = true;
        controller.motion_tick = Instant::now() - Duration::from_secs(50);
        controller.write(b"?").unwrap();
        assert_eq!(controller.work_position, held);
        controller.motion_queue = VecDeque::from(vec![[0., 0.]; 128]);
        assert_eq!(controller.write(b"G1 X1\n").unwrap(), 0);
        assert_eq!(controller.write(b"?").unwrap(), 1);
        controller.write(&[0x18]).unwrap();
        assert!(controller.motion_queue.is_empty());
        assert!(controller.motion.is_none());
    }
}
