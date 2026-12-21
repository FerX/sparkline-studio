//! Passive notifications understood by TOOCAA Studio. No probes, identity
//! binding, GRBL replies or automatic recovery originate from these records.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Alarm(&'static str),
    CoverOpen,
    ChildLock,
    Exception(u8),
    Identity,
    Status,
    Invalid,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TOOCAA ")?;
        match self {
            Self::Alarm(code) => write!(f, "controller alarm {code}"),
            Self::CoverOpen => f.write_str("cover open (LD)"),
            Self::ChildLock => f.write_str("child lock active"),
            Self::Exception(code) => write!(f, "FF ER {code}: device exception"),
            Self::Identity => f.write_str("FF F1: unverified device information"),
            Self::Status => f.write_str("FF F2: unverified device status"),
            Self::Invalid => f.write_str("FF: unrecognized or damaged notification"),
        }
    }
}

pub(super) enum Event {
    Notice(&'static str),
    Block(Fault),
}

/// Also reserve incomplete and malformed FF records before reset/idle noise
/// handling. Only an exact, case-sensitive record may become a notice.
pub(super) fn prefix(bytes: &[u8]) -> bool {
    bytes
        .trim_ascii_start()
        .get(..2)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"FF"))
}

pub(super) fn pending(bytes: &[u8]) -> bool {
    let line = bytes.trim_ascii_start();
    line.eq_ignore_ascii_case(b"F") || prefix(line)
}

fn alarm(code: &str) -> Option<&'static str> {
    ["M1", "M2", "L1", "L2", "L3", "L4", "L5", "L6", "L7"]
        .into_iter()
        .find(|&v| v == code)
}

pub(super) fn classify(line: &str) -> Option<Event> {
    use Event::{Block, Notice};
    if !prefix(line.as_bytes()) {
        return None;
    }
    Some(match line {
        "FF LD 0" => Notice("TOOCAA FF LD: cover closed"),
        "FF LD 1" => Block(Fault::CoverOpen),
        _ if line.starts_with("FF AL ") => match line[6..]
            .split_once(' ')
            .and_then(|(code, value)| Some((alarm(code)?, value)))
        {
            Some((code, "1")) => Block(Fault::Alarm(code)),
            Some((_, "0")) => Notice("TOOCAA FF AL: alarm clear notification"),
            _ => Block(Fault::Invalid),
        },
        _ if line.starts_with("FF ER ") => match line[6..].parse::<u8>() {
            Ok(code) if line[6..] != code.to_string() => Block(Fault::Invalid),
            Ok(3) => Block(Fault::ChildLock),
            Ok(code) => Block(Fault::Exception(code)),
            Err(_) => Block(Fault::Invalid),
        },
        _ if line.starts_with("FF F1 ") => {
            if valid_identity(&line[6..]) {
                Notice("TOOCAA FF F1: device information withheld")
            } else {
                Block(Fault::Identity)
            }
        }
        _ if line.starts_with("FF F2 ") => Block(status(&line[6..]).unwrap_or(Fault::Status)),
        _ => Block(Fault::Invalid),
    })
}

// Deliberately small subset of F1, within the existing GRBL line budget.
// Reject duplicates, extra properties and ambiguous envelopes. Never bind a
// device, retain serial numbers or alter power/travel from device metadata.
fn valid_identity(encoded: &str) -> bool {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Envelope {
        data: Data,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Data {
        #[serde(rename = "toocaaNova")]
        nova: Identity,
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Identity {
        version: String,
        #[serde(rename = "SN")]
        serial: String,
    }
    let Ok(data) = STANDARD.decode(encoded) else {
        return false;
    };
    // Serde structs also accept positional arrays. Enforce object nesting
    // explicitly, then use the typed decoder to reject duplicate keys.
    if !serde_json::from_slice::<serde_json::Value>(&data).is_ok_and(|value| {
        value
            .pointer("/data/toocaaNova")
            .is_some_and(serde_json::Value::is_object)
    }) {
        return false;
    }
    let Ok(response) = serde_json::from_slice::<Envelope>(&data) else {
        return false;
    };
    let identity = response.data.nova;
    [&identity.version, &identity.serial].iter().all(|value| {
        (1..=64).contains(&value.len())
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
    })
}

// Only extract *blocking* evidence. In particular NONE does not establish
// safe output, the absence of other interlocks, or a fresh GRBL status.
fn status(encoded: &str) -> Option<Fault> {
    #[derive(Deserialize)]
    struct Status {
        alarm: Option<String>,
        #[serde(rename = "coverPlateState")]
        cover: Option<u8>,
        #[serde(rename = "inetractMode")]
        mode: Option<u8>,
    }
    let data = STANDARD.decode(encoded).ok()?;
    let status: Status = serde_json::from_slice(&data).ok()?;
    if let Some(code) = status.alarm.as_deref().and_then(alarm) {
        Some(Fault::Alarm(code))
    } else if status.cover == Some(1) {
        Some(Fault::CoverOpen)
    } else if status.mode == Some(5) {
        Some(Fault::ChildLock)
    } else {
        None
    }
}

/// A controller that was busy may be polled again. Do not lose an interlock
/// in bytes the not-ready owner drains between observations.
#[derive(Default)]
pub(super) struct PassiveInput {
    line: Vec<u8>,
    skipping: bool,
}

impl PassiveInput {
    pub(super) fn partial(&self) -> bool {
        pending(&self.line)
    }

    pub(super) fn feed(&mut self, bytes: &[u8]) -> Result<(), Fault> {
        for &byte in bytes {
            if matches!(byte, b'\r' | b'\n') {
                self.skipping = false;
                if prefix(&self.line) {
                    let line = std::str::from_utf8(&self.line).map_err(|_| Fault::Invalid)?;
                    if let Some(Event::Block(fault)) = classify(line) {
                        return Err(fault);
                    }
                }
                self.line.clear();
            } else if !self.skipping {
                if self.line.len() >= 512 || !(32..=126).contains(&byte) {
                    if self.partial() {
                        return Err(Fault::Invalid);
                    }
                    self.skipping = true;
                    self.line.clear();
                } else {
                    self.line.push(byte);
                }
            }
        }
        Ok(())
    }
}

/// Streaming copy filter. Only the fixed-width event codes are useful in
/// plain text. F1, F2 and unknown extensions can carry device or network data.
#[derive(Default)]
pub(super) struct Redaction {
    header: [u8; 6],
    len: usize,
}

impl Redaction {
    pub(super) fn redact(&mut self, byte: u8) -> bool {
        if self.len == 0 && byte.is_ascii_whitespace() {
            return false;
        }
        let offset = self.len;
        self.len = self.len.saturating_add(1);
        if offset < self.header.len() {
            self.header[offset] = byte;
        }
        if offset < 2 || !self.header[..2].eq_ignore_ascii_case(b"FF") {
            return false;
        }
        match offset {
            2 => byte != b' ',
            3 => !matches!(byte, b'F' | b'A' | b'L' | b'E'),
            4 => !matches!(&self.header[3..5], b"F1" | b"F2" | b"AL" | b"LD" | b"ER"),
            5 => byte != b' ',
            _ => !match &self.header {
                b"FF AL " => match offset {
                    6 => matches!(byte, b'M' | b'L'),
                    7 => byte.is_ascii_digit(),
                    8 => byte == b' ',
                    9 => matches!(byte, b'0' | b'1'),
                    _ => false,
                },
                b"FF LD " => offset == 6 && matches!(byte, b'0' | b'1'),
                b"FF ER " => offset < 9 && byte.is_ascii_digit(),
                _ => false,
            },
        }
    }
}
