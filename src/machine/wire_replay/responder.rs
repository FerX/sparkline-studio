//! Per-command replies derived from the read-only part of a recorded session.
//!
//! Attribution follows the GRBL line protocol: status reports answer `?`, every
//! other line belongs to the oldest unanswered line command until `ok` or `error`.
//! Nothing is synthesized: a command the recording never answered gets no reply.

use super::{show, Event, ReplayLog, MAX_UNRECORDED};
use crate::machine::wire_journal::WireEvent;
use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};

/// The queries the connection observation sends. The first other line ends the
/// read-only part, so cycled status replies come from a machine at rest.
const READ_ONLY: [&[u8]; 7] = [b"$I", b"$$", b"$G", b"$#", b"$N", b"$CD", b"$SPINDLESH"];
const STATUS: &[u8] = b"?";

type Timed = (Duration, Vec<u8>);

pub(super) fn is_realtime(byte: u8) -> bool {
    matches!(byte, b'!' | b'~' | 0x18) || byte >= 0x80
}

struct Sent {
    key: Vec<u8>,
    at_ms: u64,
    lines: Vec<(u64, Vec<u8>)>,
}

pub(super) struct Responder {
    /// Lines the controller emits by itself after the open, timed from the open.
    preamble: VecDeque<Timed>,
    /// Recorded boot banner time; earlier host commands are lost, as on the device.
    boot: Duration,
    replies: BTreeMap<Vec<u8>, Vec<Vec<Timed>>>,
    cursors: BTreeMap<Vec<u8>, usize>,
    line: Vec<u8>,
    due: Vec<(Instant, u64, Vec<u8>)>,
    sequence: u64,
}

impl Responder {
    pub(super) fn new(opened_ms: u64, events: &[Event], log: &mut ReplayLog) -> Self {
        let mut sent: Vec<Option<Sent>> = Vec::new();
        let mut waiting_lines = VecDeque::new();
        let mut waiting_status = VecDeque::new();
        let mut preamble: Vec<(u64, Vec<u8>)> = Vec::new();
        let mut boot_ms = opened_ms;
        let mut answered = 0_usize;
        let mut tx_line = Vec::new();
        let mut rx_line = Vec::new();
        'events: for event in events {
            match event.kind {
                WireEvent::Tx => {
                    for &byte in &event.bytes {
                        let key = if byte == b'?' {
                            STATUS.to_vec()
                        } else if is_realtime(byte) {
                            break 'events;
                        } else {
                            tx_line.push(byte);
                            if byte != b'\n' {
                                continue;
                            }
                            let key = std::mem::take(&mut tx_line).trim_ascii().to_vec();
                            if !READ_ONLY.contains(&key.as_slice()) {
                                break 'events;
                            }
                            key
                        };
                        if key == STATUS {
                            waiting_status.push_back(sent.len());
                        } else {
                            waiting_lines.push_back(sent.len());
                        }
                        sent.push(Some(Sent {
                            key,
                            at_ms: event.elapsed_ms,
                            lines: Vec::new(),
                        }));
                    }
                }
                WireEvent::Rx => {
                    for &byte in &event.bytes {
                        rx_line.push(byte);
                        if byte != b'\n' {
                            continue;
                        }
                        let line = std::mem::take(&mut rx_line);
                        let text = line.trim_ascii();
                        if text.len() >= 4 && text[..4].eq_ignore_ascii_case(b"grbl") {
                            // A banner voids whatever the controller had not answered yet.
                            let lost: Vec<usize> = waiting_lines
                                .drain(..)
                                .chain(waiting_status.drain(..))
                                .collect();
                            if answered == 0 {
                                for index in lost {
                                    if let Some(lost) = sent[index].take() {
                                        preamble.extend(lost.lines);
                                    }
                                }
                                preamble.push((event.elapsed_ms, line));
                                boot_ms = event.elapsed_ms;
                            } else {
                                log.unattributed_lines += 1;
                            }
                            continue;
                        }
                        // Only a status report or a terminated reply proves the
                        // controller was answering; boot noise proves nothing.
                        let (target, completes) = if text.starts_with(b"<") {
                            (waiting_status.pop_front(), true)
                        } else if text == b"ok" || text.starts_with(b"error:") {
                            (waiting_lines.pop_front(), true)
                        } else {
                            (waiting_lines.front().copied(), false)
                        };
                        match target.and_then(|index| sent[index].as_mut()) {
                            Some(command) => {
                                command.lines.push((event.elapsed_ms, line));
                                answered += usize::from(completes);
                            }
                            None if answered == 0 && !text.starts_with(b"<") => {
                                preamble.push((event.elapsed_ms, line));
                            }
                            None => log.unattributed_lines += 1,
                        }
                    }
                }
                WireEvent::Disconnected | WireEvent::ReadFailed | WireEvent::WriteFailed => {
                    log.exact_fallback = true;
                }
                _ => {}
            }
        }
        // A delayed alarm or a split record has no safe command to attach
        // it to. Cycling it with status would also repeat it indefinitely.
        log.partial_record |= !rx_line.is_empty() || !tx_line.is_empty();
        log.exact_fallback |= log.unattributed_lines != 0 || log.partial_record;
        preamble.sort_by_key(|(at_ms, _)| *at_ms);
        let mut replies = BTreeMap::<Vec<u8>, Vec<Vec<Timed>>>::new();
        for command in sent.into_iter().flatten() {
            let lines = command
                .lines
                .into_iter()
                .map(|(at_ms, line)| {
                    (
                        Duration::from_millis(at_ms.saturating_sub(command.at_ms)),
                        line,
                    )
                })
                .collect();
            replies.entry(command.key).or_default().push(lines);
        }
        Self {
            preamble: preamble
                .into_iter()
                .map(|(at_ms, line)| (Duration::from_millis(at_ms.saturating_sub(opened_ms)), line))
                .collect(),
            boot: Duration::from_millis(boot_ms.saturating_sub(opened_ms)),
            replies,
            cursors: BTreeMap::new(),
            line: Vec::new(),
            due: Vec::new(),
            sequence: 0,
        }
    }

    pub(super) fn pending_input(&self) -> bool {
        !self.preamble.is_empty()
            || !self.due.is_empty()
            || self
                .replies
                .iter()
                .any(|(key, replies)| self.cursors.get(key).copied().unwrap_or(0) < replies.len())
    }

    pub(super) fn accept(
        &mut self,
        bytes: &[u8],
        opened: Instant,
        now: Instant,
        log: &mut ReplayLog,
    ) {
        for &byte in bytes {
            let key = if byte == b'?' {
                STATUS.to_vec()
            } else if is_realtime(byte) {
                vec![byte]
            } else {
                self.line.push(byte);
                if byte != b'\n' {
                    continue;
                }
                std::mem::take(&mut self.line).trim_ascii().to_vec()
            };
            if now.duration_since(opened) < self.boot {
                log.lost_before_boot += 1;
                continue;
            }
            let Some(recorded) = self.replies.get(&key).filter(|list| !list.is_empty()) else {
                let text = show(&key);
                if !log.unrecorded.contains(&text) && log.unrecorded.len() < MAX_UNRECORDED {
                    log.unrecorded.push(text);
                }
                continue;
            };
            let cursor = self.cursors.entry(key.clone()).or_default();
            let index = if key == STATUS {
                *cursor % recorded.len()
            } else {
                (*cursor).min(recorded.len() - 1)
            };
            *cursor += 1;
            for (delay, line) in &recorded[index] {
                self.sequence += 1;
                self.due.push((now + *delay, self.sequence, line.clone()));
            }
        }
    }

    pub(super) fn take_due(&mut self, opened: Instant, now: Instant) -> Option<Vec<u8>> {
        if self
            .preamble
            .front()
            .is_some_and(|(delay, _)| now >= opened + *delay)
        {
            return self.preamble.pop_front().map(|(_, line)| line);
        }
        let index = self
            .due
            .iter()
            .enumerate()
            .filter(|(_, (at, ..))| *at <= now)
            .min_by_key(|(_, (at, sequence, _))| (*at, *sequence))
            .map(|(index, _)| index)?;
        Some(self.due.remove(index).2)
    }
}
