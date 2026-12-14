//! Controller code read from the record that carried it, kept with the raw
//! cause text it belongs to. Presentation evidence only: it never changes
//! controller state, admission or fault handling.
use std::num::NonZeroU8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommunicationIssue {
    Port(super::PortError),
    PortOwned,
    DriverStalled,
    ObservationTimeout(super::ObservationKind),
    LinkLost,
    WorkerEnded,
    ResponseTimeout,
    AcknowledgementTimeout,
    ControllerRestarted,
    UnrecognizedResponse,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ControllerCode {
    Alarm(NonZeroU8),
    Error(NonZeroU8),
}

impl ControllerCode {
    /// Strict: the whole response record is `ALARM:n` or `error:n` with a
    /// canonical decimal `n` in 1..=255. Text around or after the code, such as
    /// a suffix imitating the runtime's own notes, yields no code.
    pub fn from_record(record: &str) -> Option<Self> {
        let (alarm, digits) = if let Some(digits) = record.strip_prefix("ALARM:") {
            (true, digits)
        } else {
            (false, record.strip_prefix("error:")?)
        };
        let number: NonZeroU8 = digits.parse().ok()?;
        (digits == number.to_string()).then_some(if alarm {
            Self::Alarm(number)
        } else {
            Self::Error(number)
        })
    }

    pub fn number(self) -> u8 {
        match self {
            Self::Alarm(number) | Self::Error(number) => number.get(),
        }
    }

    pub fn is_alarm(self) -> bool {
        matches!(self, Self::Alarm(_))
    }

    /// The record form, `ALARM:n` or `error:n`.
    pub fn record(self) -> String {
        format!(
            "{}:{}",
            if self.is_alarm() { "ALARM" } else { "error" },
            self.number()
        )
    }
}

/// Raw cause text together with the code read from the same record, if any.
/// Building one from plain text never invents a code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cause {
    pub(crate) text: String,
    pub(crate) code: Option<ControllerCode>,
    pub(crate) communication_issue: Option<CommunicationIssue>,
}

impl Cause {
    pub(super) fn communication(text: String, issue: CommunicationIssue) -> Self {
        Self {
            text,
            code: None,
            communication_issue: Some(issue),
        }
    }

    pub(crate) fn port(text: String, error: super::PortError) -> Self {
        Self::communication(text, CommunicationIssue::Port(error))
    }
}

impl From<String> for Cause {
    fn from(text: String) -> Self {
        Self {
            text,
            code: None,
            communication_issue: None,
        }
    }
}

impl From<&str> for Cause {
    fn from(text: &str) -> Self {
        Self::from(text.to_owned())
    }
}

impl From<super::ReadinessBlocker> for Cause {
    fn from(blocker: super::ReadinessBlocker) -> Self {
        Self {
            text: blocker.to_string(),
            code: None,
            communication_issue: blocker.communication_issue(),
        }
    }
}

impl std::fmt::Display for Cause {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.text)
    }
}

/// Anything publishable as a status message. Only `Cause` can carry a code, so
/// a code and its text always come from the same value.
pub(crate) trait StatusText {
    fn text(&self) -> &str;
    fn code(&self) -> Option<ControllerCode> {
        None
    }
    fn communication_issue(&self) -> Option<CommunicationIssue> {
        None
    }
}

impl StatusText for str {
    fn text(&self) -> &str {
        self
    }
}

impl StatusText for String {
    fn text(&self) -> &str {
        self
    }
}

impl StatusText for Cause {
    fn text(&self) -> &str {
        &self.text
    }
    fn code(&self) -> Option<ControllerCode> {
        self.code
    }
    fn communication_issue(&self) -> Option<CommunicationIssue> {
        self.communication_issue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_canonical_record_yields_a_code() {
        let code = |n: u8| NonZeroU8::new(n).unwrap();
        for (record, expected) in [
            ("error:1", ControllerCode::Error(code(1))),
            ("error:20", ControllerCode::Error(code(20))),
            ("error:255", ControllerCode::Error(code(255))),
            ("ALARM:1", ControllerCode::Alarm(code(1))),
            ("ALARM:10", ControllerCode::Alarm(code(10))),
        ] {
            assert_eq!(ControllerCode::from_record(record), Some(expected));
            assert_eq!(expected.record(), record);
        }
        for record in [
            "error:0",
            "error:256",
            "error:020",
            "error:+20",
            "error:２０",
            "error:20 ",
            "error:20\n",
            "error:",
            "ALARM:-1",
            "alarm:1",
            "Error:20",
            "error:20 extra",
            "note error:20",
            "[MSG:error:20]",
            "ALARM:1; arbitrary",
            "error:20; Fault reset byte transmitted; physical stop remains unverified",
            "ALARM:1; Fault reset could not be transmitted: driver text",
            "Controller rejected command: error:20",
            "Home failed: ALARM:8",
        ] {
            assert_eq!(ControllerCode::from_record(record), None, "{record:?}");
        }
    }

    #[test]
    fn plain_text_never_carries_a_code() {
        for cause in [
            Cause::from("Controller rejected command: error:20"),
            Cause::from(String::from("ALARM:1")),
        ] {
            assert_eq!(cause.code, None);
            assert_eq!(StatusText::code(&cause), None);
        }
        assert_eq!(StatusText::code("ALARM:1"), None);
    }
}
