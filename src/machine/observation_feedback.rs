//! Classify pushes before interpreting any payload in the current query grammar.
use super::{ExtendedFamily, ObservationKind, ObservationSession, Phase, ReadinessBlocker};
use crate::machine::controller_text::{message, Message};

impl ObservationSession {
    pub(super) fn feedback(&mut self, line: &str) {
        if line == "[MSG:'$H'|'$X' to unlock]" && self.before_identity_after_reset() {
            // A locked controller may still identify itself and report Alarm for Home.
            self.startup_locked = true;
            return;
        }
        match message(line) {
            Some(Message::Informational) if self.informational(&line[5..line.len() - 1]) => {}
            Some(Message::Critical) => {
                self.fail("Controller reported a critical [MSG:] during observation")
            }
            _ => self.fail("Ambiguous or malformed controller [MSG:] during observation"),
        }
    }

    pub(super) fn status_report(&mut self, line: &str) {
        let Some(state) = status_state(line) else {
            self.fail("Malformed controller status during observation");
            return;
        };
        if state == "Idle" && self.partial_g54.is_none() {
            // The startup poll only waits for Home to finish. Its WCO can
            // still be unavailable. Never carry it into the final proof.
            let valid = if self.phase == Phase::StartupStatus {
                let mut positions = line.trim_end_matches('>').split('|').filter_map(|field| {
                    field
                        .strip_prefix("MPos:")
                        .or_else(|| field.strip_prefix("WPos:"))
                });
                positions
                    .next()
                    .is_some_and(|xyz| super::parse_coordinate_triplet(xyz).is_ok())
                    && positions.next().is_none()
            } else {
                crate::machine::coordinates::fresh_idle_wco(line).is_ok()
            };
            if !valid {
                self.fail("Invalid position in controller status");
                return;
            }
        }
        let solicited = self.pending.is_none();
        let startup = self.initial_retry_enabled
            && matches!(
                self.phase,
                Phase::Banner | Phase::Query(ObservationKind::Build)
            );
        match state {
            "Home" if startup => self.startup_home_reported = true,
            "Home" if self.phase == Phase::StartupStatus && solicited => {
                self.home_reply_pending = true;
                self.phase = Phase::StartupHoming;
                self.home_poll_due_ms = None;
            }
            "Home" if matches!(self.phase, Phase::StartupHoming | Phase::StartupStatus) => {}
            "Alarm" if startup => self.startup_locked = true,
            "Idle" | "Alarm" if self.phase == Phase::StartupStatus && solicited => {
                self.startup_locked |= state == "Alarm";
                self.begin_query(ObservationKind::Settings);
            }
            "Idle" if self.phase == Phase::Status && solicited && self.partial_g54.is_some() => {
                self.confirm_partial_g54(line);
            }
            "Idle" | "Alarm"
                if self.phase == Phase::Status && solicited && self.partial_g54.is_none() =>
            {
                self.state = Some(state.into());
                self.phase = Phase::Complete;
            }
            // An unsolicited Idle never satisfies a poll or replaces a latched Alarm.
            "Idle" => {}
            _ => {
                self.failure = Some(ReadinessBlocker::NotIdle {
                    observed: state.into(),
                })
            }
        }
    }
}

fn status_state(line: &str) -> Option<&str> {
    let body = line.strip_prefix('<')?.strip_suffix('>')?;
    if body.contains(['<', '>', '[', ']']) {
        return None;
    }
    let (state, fields) = body.split_once('|')?;
    if fields
        .split('|')
        .any(|f| !matches!(f.split_once(':'), Some((key,_)) if !key.is_empty()))
    {
        return None;
    }
    match state {
        "Idle" | "Alarm" | "Home" | "Run" | "Jog" | "Check" | "Sleep" => Some(state),
        "Hold" | "Hold:0" | "Hold:1" => Some("Hold"),
        "Door" | "Door:0" | "Door:1" | "Door:2" | "Door:3" => Some("Door"),
        _ => None,
    }
}

impl ObservationSession {
    // Only explicit informational envelopes and known non-operational fields.
    // Key/value pairs may contain colons (network addresses). Never parse a
    // value here as firmware identity, an acknowledgement or a capability.
    fn informational(&self, payload: &str) -> bool {
        let text = payload.trim();
        if text.is_empty() || text.contains(['<', '>']) {
            return false;
        }
        let boot_notice = self.before_identity_after_reset()
            && !self.initial_retry_enabled
            && text.ends_with(" notice");
        let lower = text.to_ascii_lowercase();
        if lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| {
                matches!(
                    word,
                    "warn"
                        | "warning"
                        | "fault"
                        | "unsafe"
                        | "abort"
                        | "aborted"
                        | "panic"
                        | "danger"
                        | "overheat"
                        | "overheated"
                        | "stop"
                        | "stopped"
                        | "halt"
                        | "halted"
                        | "err"
                ) || (word == "reset" && !boot_notice)
            })
            || lower.contains("too high")
            || lower.contains("too low")
        {
            return false;
        }
        if boot_notice {
            return true;
        }
        if let Some((tag, body)) = text.split_once(':') {
            if matches!(
                tag,
                "INFO" | "DBG" | "VRB" | "Machine" | "Board" | "Version"
            ) {
                return !body.trim().is_empty();
            }
        }
        if let Some((key, value)) = lower.split_once('=') {
            return matches!(
                key,
                "mode"
                    | "network"
                    | "wifi"
                    | "ip"
                    | "mac"
                    | "ssid"
                    | "hostname"
                    | "board"
                    | "version"
                    | "driver"
            ) && !value.trim().is_empty();
        }
        matches!(
            text,
            "Pgm End" | "Enabled" | "Disabled" | "Restoring spindle"
        ) || text.starts_with("Using ")
    }
}

pub(super) fn bracketed(line: &str) -> Option<&str> {
    let inner = line.strip_prefix('[')?.strip_suffix(']')?;
    (!inner.contains(['[', ']'])).then_some(inner)
}

// An auxiliary board revision is never evidence of GRBL identity or capabilities.
pub(super) fn board_version(line: &str) -> bool {
    let Some((version, board)) = line
        .strip_prefix("[V")
        .and_then(|s| s.strip_suffix(")]"))
        .and_then(|s| s.split_once('('))
    else {
        return false;
    };
    let Some((major, minor)) = version.split_once('.') else {
        return false;
    };
    let mut fields = board.split('.');
    let (Some(memory), Some(hw), Some(date), None) = (
        fields.next().and_then(|s| s.strip_suffix('M')),
        fields.next().and_then(|s| s.strip_prefix('H')),
        fields.next(),
        fields.next(),
    ) else {
        return false;
    };
    date.len() == 8
        && date.bytes().all(|b| b.is_ascii_digit())
        && [major, minor, memory, hw]
            .into_iter()
            .all(|n| (1..=3).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) fn build_metadata(line: &str, family: Option<ExtendedFamily>) -> bool {
    let Some((tag, value)) = bracketed(line).and_then(|v| v.split_once(':')) else {
        return false;
    };
    if value.trim().is_empty() {
        return false;
    }
    match tag {
        "CLUSTER" => family == Some(ExtendedFamily::FluidNc) && value.parse::<u32>().is_ok(),
        "DRIVER" | "DRIVER VERSION" | "SIGNALS" | "NVS STORAGE" => {
            family == Some(ExtendedFamily::GrblHal)
        }
        // Fixed upstream profiles still need the exact subsequent FIRMWARE
        // signature to report an unsupported extended build.
        "AXS" | "NEWOPT" => true,
        _ => false,
    }
}

pub(super) fn offset_metadata(line: &str, hal: bool) -> bool {
    let Some((tag, value)) = bracketed(line).and_then(|v| v.split_once(':')) else {
        return false;
    };
    if tag == "PRB" {
        return value.rsplit_once(':').is_some_and(|(xyz, flag)| {
            matches!(flag, "0" | "1") && super::parse_coordinate_triplet(xyz).is_ok()
        });
    }
    if !(matches!(tag, "G55" | "G56" | "G57" | "G58" | "G59" | "G28" | "G30")
        || hal && matches!(tag, "G59.1" | "G59.2" | "G59.3"))
    {
        return false;
    }
    // Non-selected slots can contain NaN on a CV50. They provide no
    // coordinates. Only G54, G92 and TLO are used by the proof.
    let mut fields = value.split(',');
    (0..3).all(|_| fields.next().is_some_and(|n| n.parse::<f64>().is_ok()))
        && fields.next().is_none()
}
