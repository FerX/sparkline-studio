//! Pure classification of controller text that answers no command.

/// Fragments of a `[MSG:...]` record that report a fault or lost controller state.
const CRITICAL: [&str; 15] = [
    "to continue",
    "unlock",
    "alarm",
    "error",
    "err:",
    "fatal",
    "critical",
    "fail",
    "door",
    "limit",
    "sleep",
    "emergency",
    "e-stop",
    "estop",
    "defaults",
];

/// How many unusable records one controller restart may produce.
const RESIDUE_LIMIT: u8 = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Message {
    /// Text for the operator. It proves nothing and changes nothing.
    Informational,
    /// The record keeps the meaning of an unrecognised response during work.
    Critical,
}

/// `None` for anything that is not one well-formed feedback message.
pub(super) fn message(record: &str) -> Option<Message> {
    let text = record.strip_prefix("[MSG:")?.strip_suffix(']')?;
    if text.contains(['[', ']']) {
        return None;
    }
    let text = text.to_ascii_lowercase();
    Some(if CRITICAL.iter().any(|word| text.contains(word)) {
        Message::Critical
    } else {
        Message::Informational
    })
}

/// Free text that names a fault keeps the meaning of an unrecognised response.
pub(super) fn critical_text(record: &str) -> bool {
    let text = record.to_ascii_lowercase();
    CRITICAL.iter().any(|word| text.contains(word))
}

/// How many damaged status reports may arrive with no valid one in between.
pub(super) const DAMAGED_STATUS_LIMIT: u8 = 8;

/// A status report that lost its tail on the wire: it opens with `<`, never
/// closes, and holds nothing but status text. `Some(true)` when the next
/// acknowledgement ran into it, which is the only text allowed after the report.
pub(super) fn damaged_status(record: &str) -> Option<bool> {
    let report = record.strip_prefix('<')?;
    let (report, acknowledged) = match report.strip_suffix("ok") {
        Some(report) => (report, true),
        None => (report, false),
    };
    let (state, _) = report.split_once('|')?;
    let state = state.split(':').next().unwrap_or("");
    (matches!(state, "Idle" | "Run" | "Hold" | "Jog" | "Home" | "Check")
        && report
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"|:,.+-".contains(&byte))
        && !critical_text(report))
    .then_some(acknowledged)
}

/// Bounded allowance for what a board prints while it restarts.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Residue(u8);

impl Residue {
    /// `false` once the controller has sent more than a restart can explain.
    pub(super) fn admit(&mut self) -> bool {
        let admitted = self.0 < RESIDUE_LIMIT;
        self.0 = self.0.saturating_add(1);
        admitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status732_only_a_truncated_report_with_at_most_one_trailing_ok_is_damaged() {
        // The first record is the one a Falcon sent in report 731-1796158771488.
        for (record, acknowledged) in [
            (
                "<Run|MPos:54.588,98.463,0.000|Bf:95,65500|FS:2837,0|Ov:100,100,1ok",
                true,
            ),
            ("<Run|MPos:54.588,98.463,0.000|Bf:95,65500", false),
            ("<Hold:0|WPos:-1.000,+2.000,0.000|FS:0,0ok", true),
            ("<Idle|", false),
        ] {
            assert_eq!(damaged_status(record), Some(acknowledged), "{record}");
        }
        for record in [
            "<Run|MPos:1.000,2.000,0.000|FS:0,0>",
            "<Run|MPos:1.000,2.000,0.000|FS:0,0>ok",
            "<Run|MPos:1.000,2.000,0.0error:9",
            "<Run|MPos:1.000,2.000,0.0ALARM:1",
            "<Run|MPos:1.000,2.000,0.0[MSG:Pgm End]",
            "<Run|MPos:1.000,2.000 0.0ok",
            "<Run|MPos:1.000<Run|MPos:1.000ok",
            "<Alarm|MPos:1.000,2.000,0.0ok",
            "<Door:1|MPos:1.000ok",
            "<Sleep|MPos:1.000",
            "<Running|MPos:1.000ok",
            "<Run",
            "<ok",
            "Run|MPos:1.000ok",
            "ok",
        ] {
            assert_eq!(damaged_status(record), None, "{record}");
        }
    }

    #[test]
    fn documented_messages_keep_their_meaning() {
        for record in [
            "[MSG:]",
            "[MSG:Pgm End]",
            "[MSG:Enabled]",
            "[MSG:Disabled]",
            "[MSG:Restoring spindle]",
            "[MSG:INFO: Restoring spindle]",
            "[MSG:INFO: Program End]",
            "[MSG:Using cpu_map...esp32-s3]",
        ] {
            assert_eq!(message(record), Some(Message::Informational), "{record}");
        }
        for record in [
            "[MSG:Reset to continue]",
            "[MSG:'$H'|'$X' to unlock]",
            "[MSG:Caution: Unlocked]",
            "[MSG:Check Door]",
            "[MSG:Check Limits]",
            "[MSG:Sleeping]",
            "[MSG:Restoring defaults]",
            "[MSG:ERR: Motor fault]",
        ] {
            assert_eq!(message(record), Some(Message::Critical), "{record}");
        }
        for record in ["ok", "[MSG:a [b]]", "[MSG:open", "[VER:1.1h:]"] {
            assert_eq!(message(record), None, "{record}");
        }
    }

    #[test]
    fn residue_is_finite() {
        let mut residue = Residue::default();
        assert!((0..RESIDUE_LIMIT).all(|_| residue.admit()));
        assert!(!residue.admit() && !residue.admit());
    }
}

/// Only diagnostic copies pass through this filter. Keep framing and byte
/// offsets intact, even if a message spans reads or an intervening TX.
#[derive(Default)]
pub(super) struct FeedbackMask {
    matched: usize,
    extension: super::toocaa::Redaction,
}

impl FeedbackMask {
    pub(super) fn redact(&mut self, data: &mut [u8]) -> usize {
        const PREFIX: &[u8] = b"[MSG:";
        let mut count = 0;
        for byte in data {
            if matches!(*byte, b'\r' | b'\n') {
                *self = Self::default();
            } else if self.extension.redact(*byte) {
                *byte = b'*';
                count += 1;
            } else if self.matched == PREFIX.len() {
                if *byte != b']' {
                    *byte = b'*';
                    count += 1;
                }
            } else if *byte == PREFIX[self.matched] {
                self.matched += 1;
            } else {
                self.matched = usize::from(*byte == b'[');
            }
        }
        count
    }
}
