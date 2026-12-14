//! Closed diagnostic projection: never retain provider messages, URLs or headers.
use serde::{Deserialize, Serialize};

/// Ephemeral CLI guidance. No program output, path or request data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliFailure {
    Missing,
    Start,
    Observe,
    ResponseLimit,
    UnsupportedOption,
    CodexAuth,
    ClaudeAuth,
    Authentication,
    Directory,
    Model,
    Signal,
    Exit(i32),
    ReplyLimit,
    ClaudeJson,
    ClaudeFailed,
    ClaudeReply,
    CodexJson,
    CodexTrailing,
    CodexFailed,
    CodexMessage,
    CodexEvent,
    CodexIncomplete,
    CodexEmpty,
}

impl CliFailure {
    /// Preserve the transport's English errors for callers without a UI.
    pub fn message(self) -> String {
        match self {
            Self::Missing => "CLI executable not found. Install it or choose its full path in AI Settings".into(),
            Self::Start => "Could not start the CLI process".into(),
            Self::Observe => "Could not observe the CLI process".into(),
            Self::ResponseLimit => "CLI response exceeded the supported byte limit".into(),
            Self::UnsupportedOption => "The CLI reported an unsupported option. Update it to a compatible version or use a verified custom CLI profile".into(),
            Self::CodexAuth => "Codex reported an authentication error. Run codex login in your terminal, then retry".into(),
            Self::ClaudeAuth => "Claude reported an authentication error. Run claude auth login in your terminal, then retry".into(),
            Self::Authentication => "The CLI reported an authentication error. Complete its own login in your terminal, then retry".into(),
            Self::Directory => "The CLI rejected its working directory. Codex needs a compatible --skip-git-repo-check option for the private chat directory".into(),
            Self::Model => "The CLI reported an unavailable model. Check the model in AI Settings".into(),
            Self::Signal => "CLI exited with a signal. Check its login and selected model in your terminal".into(),
            Self::Exit(code) => format!("CLI exited with {code}. Check its login and selected model in your terminal"),
            Self::ReplyLimit => "CLI reply is too large".into(),
            Self::ClaudeJson => "Claude returned invalid JSON".into(),
            Self::ClaudeFailed => "Claude could not complete this request. Check its login and model".into(),
            Self::ClaudeReply => "Invalid Claude reply".into(),
            Self::CodexJson => "Codex returned invalid event JSON".into(),
            Self::CodexTrailing => "Codex returned data after its completed turn".into(),
            Self::CodexFailed => "Codex did not complete the request".into(),
            Self::CodexMessage => "Codex returned an invalid agent message".into(),
            Self::CodexEvent => "Codex returned an unsupported event".into(),
            Self::CodexIncomplete => "Codex returned an incomplete turn".into(),
            Self::CodexEmpty => "Codex returned no final agent message".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureKind {
    Authentication,
    Permission,
    Model,
    Quota,
    RateLimit,
    InvalidRequest,
    Server,
    Http,
    Dns,
    Tls,
    Timeout,
    Connection,
    Protocol,
    Cancelled,
    Response,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureStage {
    Request,
    Resolve,
    Connect,
    Send,
    Receive,
    Decode,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpFailure {
    pub category: FailureKind,
    pub status: Option<u16>,
    pub stage: FailureStage,
}
impl HttpFailure {
    pub fn new(category: FailureKind, stage: FailureStage) -> Self {
        Self {
            category,
            status: None,
            stage,
        }
    }
    pub fn http(status: u16, bytes: &[u8]) -> Self {
        let value: serde_json::Value = serde_json::from_slice(bytes).unwrap_or_default();
        let code = value.pointer("/error/code").and_then(|v| v.as_str());
        let kind = value.pointer("/error/type").and_then(|v| v.as_str());
        let category = match (status, code, kind) {
            (429, Some("insufficient_quota"), _) | (429, _, Some("insufficient_quota")) => {
                FailureKind::Quota
            }
            (400 | 404, Some("model_not_found"), _) => FailureKind::Model,
            (401, _, _) => FailureKind::Authentication,
            (403, _, _) => FailureKind::Permission,
            (429, _, _) => FailureKind::RateLimit,
            (400 | 422, _, _) => FailureKind::InvalidRequest,
            (500..=599, _, _) => FailureKind::Server,
            _ => FailureKind::Http,
        };
        Self {
            category,
            status: Some(status),
            stage: FailureStage::Request,
        }
    }
    pub fn transport(error: &ureq::Error, cancelled: bool, stage: FailureStage) -> Self {
        use ureq::Error as E;
        if cancelled {
            return Self::new(FailureKind::Cancelled, stage);
        }
        let category = match error {
            E::Timeout(_) => FailureKind::Timeout,
            E::HostNotFound => FailureKind::Dns,
            E::Tls(_) | E::Rustls(_) | E::TlsRequired => FailureKind::Tls,
            E::Protocol(_) => FailureKind::Protocol,
            E::StatusCode(status) => return Self::http(*status, &[]),
            _ => FailureKind::Connection,
        };
        let stage = match error {
            E::Timeout(ureq::Timeout::Resolve) | E::HostNotFound => FailureStage::Resolve,
            E::Timeout(ureq::Timeout::Connect) => FailureStage::Connect,
            E::Timeout(ureq::Timeout::SendRequest | ureq::Timeout::SendBody) => FailureStage::Send,
            E::Timeout(ureq::Timeout::RecvResponse | ureq::Timeout::RecvBody) => {
                FailureStage::Receive
            }
            _ => stage,
        };
        Self::new(category, stage)
    }
    pub fn read(error: &std::io::Error, cancelled: bool) -> Self {
        if let Some(error) = error
            .get_ref()
            .and_then(|e| e.downcast_ref::<ureq::Error>())
        {
            return Self::transport(error, cancelled, FailureStage::Receive);
        }
        Self::new(
            if cancelled {
                FailureKind::Cancelled
            } else {
                FailureKind::Response
            },
            FailureStage::Receive,
        )
    }
    pub fn message(self) -> String {
        // This canonical envelope preserves the existing String error boundary.
        format!(
            "AI request failed.\nAI diagnostic: {}",
            serde_json::to_string(&self).expect("closed diagnostic")
        )
    }
    pub fn from_message(message: &str) -> Option<Self> {
        let line = message.lines().nth(1)?.strip_prefix("AI diagnostic: ")?;
        if line.len() > 192 {
            return None;
        }
        let failure: Self = serde_json::from_str(line).ok()?;
        if failure.status.is_some_and(|s| !(100..=599).contains(&s)) {
            return None;
        }
        Some(failure)
    }
    pub fn key(self) -> String {
        let name = serde_json::to_value(self.category).expect("closed category");
        format!("chat.failure.{}", name.as_str().expect("category string"))
    }
    pub fn stage_key(self) -> String {
        let name = serde_json::to_value(self.stage).expect("closed stage");
        format!(
            "chat.failure.stage.{}",
            name.as_str().expect("stage string")
        )
    }
}

/// Closed form of a reply the host refused to read. Never carries its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyDefect {
    /// No text at all.
    Empty,
    /// Free text without a JSON object.
    Prose,
    /// A JSON object inside a Markdown fence or next to other text.
    WrappedJson,
    /// Text that starts as a JSON object and breaks its syntax before the end.
    BrokenJson,
    /// A JSON object that stops before it is closed.
    TruncatedJson,
    /// Valid JSON that is not the reply: missing or unknown field, wrong type.
    WrongShape,
    /// A readable reply whose combination of parts the host does not accept.
    Rule,
    /// More bytes than one reply may hold.
    TooLarge,
}
impl ReplyDefect {
    /// The form of bytes the JSON reader refused, judged from the bytes alone.
    pub fn of_unreadable(bytes: &[u8], error: &serde_json::Error) -> Self {
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim();
        if text.is_empty() {
            return Self::Empty;
        }
        if error.classify() == serde_json::error::Category::Data {
            return Self::WrongShape;
        }
        if !text.starts_with('{') {
            // Candidates are bounded: a long text is not searched brace by brace.
            let embedded = text.match_indices('{').take(16).any(|(start, _)| {
                matches!(
                    serde_json::Deserializer::from_str(&text[start..])
                        .into_iter::<serde_json::Value>()
                        .next(),
                    Some(Ok(serde_json::Value::Object(_)))
                )
            });
            return if embedded {
                Self::WrappedJson
            } else {
                Self::Prose
            };
        }
        if error.classify() == serde_json::error::Category::Eof {
            return Self::TruncatedJson;
        }
        // A complete object followed by anything else is a wrapped reply.
        let mut values = serde_json::Deserializer::from_str(text).into_iter::<serde_json::Value>();
        match values.next() {
            Some(Ok(_)) => Self::WrappedJson,
            _ => Self::BrokenJson,
        }
    }
    pub fn key(self) -> String {
        let name = serde_json::to_value(self).expect("closed defect");
        format!(
            "chat.failure.reply.{}",
            name.as_str().expect("defect string")
        )
    }
}

/// Messages the host loop raises itself. Shared so classification cannot drift.
pub const CONTEXT_EXHAUSTED: &str = "Chat context budget exhausted. Narrow the request";
pub const COMPLETED_CONTEXT_EXCEEDED: &str =
    "Completed-step context exceeds the chat budget. Narrow the request";
pub const TRANSPORT_CONTEXT_EXCEEDED: &str = "Chat context exceeds the supported byte limit";
pub const HISTORY_EXCEEDED: &str = "Chat history exceeds the supported context limit";
/// Every refusal of a repeated read, script or batch starts with these words.
pub const REPEATED_PREFIX: &str = "The AI repeated ";

/// Closed cause of a failed chat turn. Never carries provider or user text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnFailureCategory {
    ContextLimit,
    InvalidReply,
    ProviderEvent,
    ProcessStart,
    ProcessExit,
    ResponseLimit,
    RepeatedRequest,
    Cancelled,
    Stale,
    Http,
    Refused,
}
impl TurnFailureCategory {
    /// For failures the transport did not classify at their origin.
    pub fn from_host_message(message: &str) -> Self {
        if HttpFailure::from_message(message).is_some() {
            Self::Http
        } else if [
            CONTEXT_EXHAUSTED,
            COMPLETED_CONTEXT_EXCEEDED,
            TRANSPORT_CONTEXT_EXCEEDED,
            HISTORY_EXCEEDED,
        ]
        .contains(&message)
        {
            Self::ContextLimit
        } else if message.starts_with(REPEATED_PREFIX) {
            Self::RepeatedRequest
        } else {
            Self::Refused
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn host_messages_map_to_closed_categories_without_their_text() {
        use TurnFailureCategory::*;
        for (message, category) in [
            (CONTEXT_EXHAUSTED, ContextLimit),
            (COMPLETED_CONTEXT_EXCEEDED, ContextLimit),
            (TRANSPORT_CONTEXT_EXCEEDED, ContextLimit),
            (HISTORY_EXCEEDED, ContextLimit),
            (
                "The AI repeated the same read without new information. Retry remaining work.",
                RepeatedRequest,
            ),
            ("Choose an existing group ID", Refused),
            ("private /Users/someone sk-private", Refused),
        ] {
            assert_eq!(TurnFailureCategory::from_host_message(message), category);
        }
        let http = HttpFailure::http(500, b"private").message();
        assert_eq!(TurnFailureCategory::from_host_message(&http), Http);
        assert_eq!(
            serde_json::to_string(&ContextLimit).unwrap(),
            "\"context_limit\""
        );
    }
    #[test]
    fn every_unreadable_form_gets_its_own_closed_defect() {
        use ReplyDefect::*;
        let defect = |text: &str| {
            let error = serde_json::from_str::<crate::assistant::chat::ChatReply>(text)
                .expect_err("unreadable reply");
            ReplyDefect::of_unreadable(text.as_bytes(), &error)
        };
        let valid = r#"{"message":"Va bene","actions":[],"read":null}"#;
        for (text, expected) in [
            ("", Empty),
            (" \n\t", Empty),
            (
                "Con quattro file possiamo usare 7 + 7 + 6 + 6 scomparti.",
                Prose,
            ),
            ("Uso le parentesi {graffe} solo nel testo.", Prose),
            (format!("```json\n{valid}\n```").as_str(), WrappedJson),
            (format!("Ecco la risposta:\n{valid}").as_str(), WrappedJson),
            (format!("{valid}\nFatto.").as_str(), WrappedJson),
            (
                "{\"message\":\"prima riga\nseconda riga\",\"actions\":[],\"read\":null}",
                BrokenJson,
            ),
            (
                r#"{"message":"Vuoi chiamarla "Scatola"?","actions":[],"read":null}"#,
                BrokenJson,
            ),
            (
                r#"{"message":"Va bene","actions":[{"kind":"translate","object_ids":[1],"#,
                TruncatedJson,
            ),
            (r#"{"message":"Va bene"}"#, WrongShape),
            (
                r#"{"message":"Va bene","actions":[],"read":null,"note":"extra"}"#,
                WrongShape,
            ),
            (
                r#"{"message":"","actions":[],"read":{"family":"boxes","query":"new"}}"#,
                WrongShape,
            ),
            (
                r#"{"message":"","actions":[],"read":{"family":"boxes","offset":0.0,"limit":100}}"#,
                WrongShape,
            ),
            (
                r#"{"message":"","actions":[{"kind":"machine_start"}],"read":null}"#,
                WrongShape,
            ),
            (r#"["Va bene"]"#, WrongShape),
            (r#""Va bene""#, WrongShape),
        ] {
            assert_eq!(defect(text), expected, "{text}");
        }
        assert_eq!(
            ReplyDefect::WrappedJson.key(),
            "chat.failure.reply.wrapped_json"
        );
        assert_eq!(
            serde_json::to_string(&ReplyDefect::TruncatedJson).unwrap(),
            "\"truncated_json\""
        );
    }
    #[test]
    fn provider_content_never_leaves_closed_projection() {
        for (status, body, category) in [
            (
                401,
                r#"{"error":{"message":"sk-private prompt /Users/private"}}"#,
                FailureKind::Authentication,
            ),
            (403, "<html>private</html>", FailureKind::Permission),
            (
                404,
                r#"{"error":{"code":"model_not_found"}}"#,
                FailureKind::Model,
            ),
            (
                429,
                r#"{"error":{"code":"insufficient_quota","message":"private"}}"#,
                FailureKind::Quota,
            ),
            (
                429,
                r#"{"error":{"code":"private"}}"#,
                FailureKind::RateLimit,
            ),
            (500, "not json", FailureKind::Server),
            (400, "{", FailureKind::InvalidRequest),
        ] {
            let failure = HttpFailure::http(status, body.as_bytes());
            assert_eq!(failure.category, category);
            assert_eq!(HttpFailure::from_message(&failure.message()), Some(failure));
            assert!(!failure.message().contains("private"));
        }
        assert!(
            HttpFailure::from_message("error\nAI diagnostic: {\"category\":\"private\"}").is_none()
        );
        let error = ureq::Error::Io(std::io::Error::other(
            "sk-private https://user:secret@example.test",
        ));
        assert!(
            !HttpFailure::transport(&error, false, FailureStage::Request)
                .message()
                .contains("secret")
        );
        assert_eq!(
            HttpFailure::transport(&error, true, FailureStage::Request).category,
            FailureKind::Cancelled
        );
        assert_eq!(
            HttpFailure::transport(
                &ureq::Error::Timeout(ureq::Timeout::Connect),
                false,
                FailureStage::Request
            )
            .stage,
            FailureStage::Connect
        );
    }
}
