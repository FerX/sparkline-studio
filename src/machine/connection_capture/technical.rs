//! Keep raw input private until all fragments of a field can be masked together.
use super::MAX_BYTES;
#[derive(Default)]
pub(super) struct Trace {
    rx: Vec<u8>,
    tx: Vec<u8>,
    blocks: Vec<(u64, &'static str, usize)>,
    dropped: usize,
}

impl Trace {
    pub(super) fn append(&mut self, ms: u64, direction: &'static str, bytes: &[u8]) {
        let available = MAX_BYTES - self.rx.len() - self.tx.len();
        if self.blocks.len() >= 4096 || self.dropped > 0 {
            self.dropped += bytes.len();
            return;
        }
        let count = bytes.len().min(available);
        self.dropped += bytes.len() - count;
        if count > 0 {
            self.blocks.push((ms, direction, count));
            (if direction == "rx" {
                &mut self.rx
            } else {
                &mut self.tx
            })
            .extend_from_slice(&bytes[..count]);
        }
    }

    pub(super) fn probe_identity(&self) -> Option<(String, String)> {
        if self.dropped != 0 {
            return None;
        }
        let mut version = None;
        let mut options = None;
        for row in self.rx.split(|b| matches!(*b, b'\r' | b'\n')) {
            let Ok(row) = std::str::from_utf8(row) else {
                continue;
            };
            if let Some(v) = row
                .strip_prefix("[VER:")
                .and_then(|v| v.strip_suffix(']'))
                .and_then(|v| v.split(':').next())
            {
                if !super::super::observation::probe_version(v)
                    || version.replace(v.to_owned()).is_some()
                {
                    return None;
                }
            }
            if let Some(v) = row.strip_prefix("[OPT:").and_then(|v| v.strip_suffix(']')) {
                if v.is_empty()
                    || v.len() > 32
                    || !v.bytes().all(|b| b.is_ascii_alphabetic())
                    || options.replace(v.to_owned()).is_some()
                {
                    return None;
                }
            }
        }
        Some((version?, options?))
    }
    pub(super) fn export(&self) -> serde_json::Value {
        let mut rx = self.rx.clone();
        for line in rx.split_mut(|b| matches!(b, b'\r' | b'\n')) {
            mask(line);
        }
        let mut reads = &rx[..];
        let mut writes = &self.tx[..];
        let blocks: Vec<_> = self
            .blocks
            .iter()
            .map(|&(ms, direction, count)| {
                let stream = if direction == "rx" {
                    &mut reads
                } else {
                    &mut writes
                };
                let (block, rest) = stream.split_at(count);
                *stream = rest;
                let hex: String = block.iter().map(|b| format!("{b:02x}")).collect();
                (ms, direction, hex)
            })
            .collect();
        serde_json::json!({"blocks":blocks,"columns":["elapsed_ms","direction","hex"],"rx_text":String::from_utf8_lossy(&rx),"dropped":self.dropped,
          "masked":rx.iter().zip(&self.rx).filter(|(a,b)|a!=b).count()})
    }
}

fn mask(line: &mut [u8]) {
    let mut ff = crate::machine::toocaa::Redaction::default();
    for b in line.iter_mut() {
        if ff.redact(*b) {
            *b = b'*';
        }
    }
    let lower = line.to_ascii_lowercase();
    let contains = |key: &[u8]| lower.windows(key.len()).any(|s| s == key);
    // Only keep the public numeric IP suffix of a recognized MKS record.
    if lower.starts_with(b"[msg:mode=ap:ssdi=") || lower.starts_with(b"[msg:mode=ap:ssid=") {
        let start = b"[msg:mode=ap:ssdi=".len();
        let ip = lower
            .windows(4)
            .rposition(|w| w == b":ip:")
            .or_else(|| lower.windows(4).rposition(|w| w == b":ip="));
        let mac = lower.windows(5).rposition(|w| w == b":mac=");
        if let (Some(i), Some(m)) = (ip, mac) {
            if i >= start
                && i + 4 <= m
                && std::str::from_utf8(&line[i + 4..m])
                    .is_ok_and(|s| s.parse::<std::net::Ipv4Addr>().is_ok())
            {
                line[start..i].fill(b'*');
                line[m + 5..].fill(b'*');
                if lower.ends_with(b"]") {
                    *line.last_mut().unwrap() = b']';
                }
                return;
            }
        }
    }
    // FluidNC reports the transport type in its banner, not an SSID.
    let transport_marker = lower.starts_with(b"grbl ")
        && lower.ends_with(b" (wifi) '$' for help]")
        && lower.windows(4).filter(|w| *w == b"wifi").count() == 1;
    if (contains(b"wifi") && !transport_marker)
        || [
            "ssid",
            "ssdi",
            "wi-fi",
            "password",
            "passwd",
            "pwd",
            "pass=",
            "pass:",
            "token",
            "secret",
            "auth",
            "psk",
            "api_key",
            "apikey",
            "api-key",
            "credential",
            "mac=",
            "mac:",
            "mac ",
            "mac_address",
            "network=",
        ]
        .iter()
        .any(|k| contains(k.as_bytes()))
    {
        line.fill(b'*');
        if lower.starts_with(b"[msg:") {
            line[..5].copy_from_slice(b"[MSG:");
            if lower.ends_with(b"]") {
                *line.last_mut().unwrap() = b']';
            }
        }
        return;
    }
    for i in 0..lower.len() {
        for (len, group) in [(17, 3), (14, 5), (12, 13)] {
            if let Some(part) = lower.get(i..i + len) {
                if part.iter().enumerate().all(|(n, b)| {
                    if (n + 1) % group == 0 {
                        matches!(b, b':' | b'-' | b'.')
                    } else {
                        b.is_ascii_hexdigit()
                    }
                }) {
                    line[i..i + len].fill(b'*');
                }
            }
        }
    }
}
