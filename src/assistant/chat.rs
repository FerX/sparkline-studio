//! Provider-neutral internal chat data. Document authority stays in `direct`.

use super::chat_failure::ReplyDefect;
use super::direct::{DirectAction, DirectCommand, DirectRequest, DIRECT_PROTOCOL_VERSION};
use super::{MAX_ACTIONS, MAX_PROMPT_BYTES, MAX_RESPONSE_BYTES};
use serde::{Deserialize, Serialize};

pub const MAX_MESSAGE_BYTES: usize = 32 * 1024;
pub const MAX_TRANSCRIPT_BYTES: usize = 128 * 1024;
pub const MAX_CHAT_TURNS: usize = 64;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChatPreferences {
    pub connections: Vec<ChatConnection>,
    pub default_connection_id: String,
    /// Local conversation retention is a separate explicit operator choice.
    pub persist_history: bool,
    pub persist_recovery: bool,
}

impl Default for ChatPreferences {
    fn default() -> Self {
        Self {
            connections: vec![ChatConnection::codex(), ChatConnection::claude()],
            default_connection_id: "chat-codex".into(),
            persist_history: false,
            persist_recovery: false,
        }
    }
}

impl ChatPreferences {
    pub fn validate(&self) -> Result<(), String> {
        if self.connections.len() > 32 {
            return Err("At most 32 AI connections are supported".into());
        }
        let mut ids = std::collections::HashSet::new();
        for connection in &self.connections {
            connection.validate()?;
            if !ids.insert(&connection.id) {
                return Err("AI connection identifiers must be unique".into());
            }
        }
        if !self.default_connection_id.is_empty()
            && !self
                .connections
                .iter()
                .any(|c| c.id == self.default_connection_id)
        {
            return Err("The default AI connection no longer exists".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionKind {
    CodexCli,
    ClaudeCli,
    CustomCli,
    OpenAiCompatible,
    AnthropicCompatible,
}

/// Non-secret connection metadata. Credentials live in the OS keyring by id.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChatConnection {
    pub id: String,
    pub name: String,
    pub kind: ConnectionKind,
    pub endpoint: String,
    pub executable: String,
    pub arguments: Vec<String>,
    pub model: String,
    #[serde(default)]
    pub reasoning_effort: String,
    /// Legacy profile metadata; ignored by chat execution since revision563.
    #[serde(default)]
    pub timeout_seconds: u64,
}

impl ChatConnection {
    pub fn codex() -> Self {
        Self {
            id: "chat-codex".into(),
            name: "Codex CLI".into(),
            kind: ConnectionKind::CodexCli,
            endpoint: String::new(),
            executable: "codex".into(),
            arguments: Vec::new(),
            model: "gpt-6.1-terra".into(),
            reasoning_effort: "medium".into(),
            timeout_seconds: 180,
        }
    }

    pub fn claude() -> Self {
        Self {
            id: "chat-claude".into(),
            name: "Claude CLI".into(),
            kind: ConnectionKind::ClaudeCli,
            executable: "claude".into(),
            model: String::new(),
            reasoning_effort: String::new(),
            ..Self::codex()
        }
    }

    pub fn reasoning_levels(&self) -> &'static [&'static str] {
        match self.kind {
            ConnectionKind::CodexCli => &["low", "medium", "high", "xhigh", "max", "ultra"],
            ConnectionKind::OpenAiCompatible => &["low", "medium", "high"],
            _ => &[],
        }
    }

    pub fn is_cli(&self) -> bool {
        matches!(
            self.kind,
            ConnectionKind::CodexCli | ConnectionKind::ClaudeCli | ConnectionKind::CustomCli
        )
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_empty()
            || self.id.len() > 64
            || !self
                .id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err("Connection id must contain 1..=64 ASCII identifier characters".into());
        }
        if self.name.trim().is_empty() || self.name.len() > 128 || self.model.len() > 256 {
            return Err("Connection name or model is invalid".into());
        }
        if !matches!(
            self.reasoning_effort.as_str(),
            "" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
        ) {
            return Err("Unsupported reasoning effort".into());
        }
        if self.arguments.len() > 64
            || self
                .arguments
                .iter()
                .any(|a| a.len() > 4096 || a.contains('\0'))
        {
            return Err("Connection arguments exceed supported limits".into());
        }
        if self.is_cli() {
            if self.executable.trim().is_empty()
                || self.executable.len() > 4096
                || self.executable.contains('\0')
            {
                return Err("A CLI connection needs an executable".into());
            }
        } else if self.endpoint.trim().is_empty()
            || self.endpoint.len() > 2048
            || self.model.trim().is_empty()
        {
            return Err("An API connection needs an endpoint and model".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    User,
    Assistant,
    Result,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub text: String,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadFamily {
    #[default]
    Scene,
    Workspace,
    Symbols,
    Fonts,
    ImageAssets,
    ImagePalette,
    VisualPreview,
    Series,
    DatasetAttachments,
    Nodes,
    Corners,
    Effects,
    Boxes,
    Calibration,
    Nesting,
    Processing,
    Materials,
    Preparation,
    Preferences,
    FileIo,
    Capabilities,
    Measurements,
    Artwork,
    GroupMembers,
    Distance,
    DocumentIndex,
    Summary,
    ObjectList,
}

/// A model may request one page of summaries; the host supplies the live identity.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SceneRead {
    #[serde(default)]
    pub target: Option<super::application::query::ArtworkQuery>,
    #[serde(default)]
    pub family: ReadFamily,
    #[serde(default)]
    pub query: String,
    pub offset: usize,
    pub limit: usize,
}

impl SceneRead {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=100).contains(&self.limit)
            || self.offset.checked_add(self.limit).is_none()
            || self.query.chars().count() > 1024
        {
            return Err("Scene read is outside supported limits".into());
        }
        if let Some(target) = &self.target {
            if !matches!(
                self.family,
                ReadFamily::Artwork
                    | ReadFamily::Measurements
                    | ReadFamily::GroupMembers
                    | ReadFamily::Distance
                    | ReadFamily::VisualPreview
                    | ReadFamily::Summary
                    | ReadFamily::ObjectList
            ) {
                return Err("This read family does not accept artwork filters".into());
            }
            target.validate()?;
        }
        if !self.query.is_empty()
            && matches!(
                self.family,
                ReadFamily::Artwork
                    | ReadFamily::Measurements
                    | ReadFamily::GroupMembers
                    | ReadFamily::Distance
                    | ReadFamily::VisualPreview
                    | ReadFamily::DocumentIndex
                    | ReadFamily::Summary
                    | ReadFamily::ObjectList
            )
        {
            return Err("Use typed target fields for artwork filters, not query text".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SymbolChoice {
    pub symbol_id: String,
    pub content_sha256: String,
}

/// What the reader says about every text it cannot take as a reply.
pub const UNREADABLE_REPLY: &str = "The provider did not return a valid structured chat response";

/// Why one reply was refused. The detail may quote the reply, so it stays inside
/// the turn and the panel; reports keep the closed defect only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyRejection {
    pub defect: ReplyDefect,
    pub detail: String,
}
impl ReplyRejection {
    /// The text the existing `String` error boundary carried before.
    pub fn message(&self) -> String {
        match self.defect {
            ReplyDefect::Rule | ReplyDefect::TooLarge => self.detail.clone(),
            _ => UNREADABLE_REPLY.into(),
        }
    }
}

/// A refused reply as its own turn may use it. Kept in memory only: it is never
/// serialized, logged or added to a report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RejectedReply {
    pub defect: ReplyDefect,
    pub detail: String,
    /// The beginning of the refused text, at most `MAX_REJECTED_TEXT_BYTES`.
    pub text: String,
    pub truncated: bool,
}
pub const MAX_REJECTED_TEXT_BYTES: usize = 16 * 1024;
impl RejectedReply {
    pub fn new(rejection: ReplyRejection, bytes: &[u8]) -> Self {
        let text = String::from_utf8_lossy(bytes);
        let mut end = text.len().min(MAX_REJECTED_TEXT_BYTES);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        Self {
            defect: rejection.defect,
            detail: rejection.detail,
            truncated: end < text.len(),
            text: text[..end].to_owned(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ChatReply {
    #[serde(skip)]
    pub generated_images: Vec<super::generated_media::GeneratedImage>,
    #[serde(default)]
    pub finish_after_apply: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<super::python::ScriptSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<super::task_plan::Directive>,
    #[serde(skip)]
    pub reported_tokens: Option<super::chat_context::ReportedTokens>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbol_choices: Vec<SymbolChoice>,
    pub message: String,
    pub actions: Vec<DirectAction>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<super::application::ApplicationStep>,
    pub read: Option<SceneRead>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reads: Vec<SceneRead>,
}

impl ChatReply {
    pub fn has_reads(&self) -> bool {
        self.read.is_some() || !self.reads.is_empty()
    }

    pub fn read_requests(&self) -> impl Iterator<Item = &SceneRead> {
        self.read.iter().chain(self.reads.iter())
    }

    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        Self::read(bytes).map_err(|rejection| rejection.message())
    }

    /// The strict reader, keeping why it refused: nothing is repaired or extracted.
    pub fn read(bytes: &[u8]) -> Result<Self, ReplyRejection> {
        if bytes.len() > MAX_RESPONSE_BYTES {
            return Err(ReplyRejection {
                defect: ReplyDefect::TooLarge,
                detail: "Chat response exceeds the supported byte limit".into(),
            });
        }
        let reply: Self = serde_json::from_slice(bytes).map_err(|error| ReplyRejection {
            defect: ReplyDefect::of_unreadable(bytes, &error),
            detail: error.to_string(),
        })?;
        reply.checked().map_err(|detail| ReplyRejection {
            defect: ReplyDefect::Rule,
            detail,
        })
    }

    /// Combination rules of a reply the reader accepted.
    fn checked(self) -> Result<Self, String> {
        let reply = self;
        if reply.finish_after_apply
            && (reply.message.trim().is_empty()
                || reply.has_reads()
                || reply.task.is_some()
                || !reply.symbol_choices.is_empty()
                || (reply.actions.is_empty()
                    && reply.operations.is_empty()
                    && reply.python.is_none())
                || reply.operations.iter().any(|step| {
                    matches!(
                        step,
                        super::application::ApplicationStep::FileOperation { .. }
                            | super::application::ApplicationStep::Preferences { .. }
                            | super::application::ApplicationStep::Processing { .. }
                    )
                }))
        {
            return Err("finish_after_apply requires a final document-only batch without reads, choices or task metadata".into());
        }
        if reply.read.is_some() && !reply.reads.is_empty() {
            return Err("Use either read or reads, not both".into());
        }
        if reply.reads.len() > super::application::MAX_APPLICATION_STEPS {
            return Err("Read batch exceeds the application request envelope".into());
        }
        let mut unique_reads = std::collections::HashSet::new();
        for (index, read) in reply.reads.iter().enumerate() {
            read.validate()
                .map_err(|error| format!("Read batch item {index}: {error}"))?;
            if read.family == ReadFamily::VisualPreview {
                return Err("visual_preview requires a standalone read".into());
            }
            let identity = serde_json::to_string(read).map_err(|_| "Invalid read batch")?;
            if !unique_reads.insert(identity) {
                return Err("A read batch cannot repeat the same request".into());
            }
        }
        if let Some(script) = &reply.python {
            script.validate()?;
            if (reply.task.is_some()
                && !matches!(
                    reply.task,
                    Some(
                        super::task_plan::Directive::Step { .. }
                            | super::task_plan::Directive::Repair { .. }
                    )
                ))
                || reply.has_reads()
                || !reply.actions.is_empty()
                || !reply.operations.is_empty()
                || !reply.symbol_choices.is_empty()
                || reply.message.trim().is_empty()
            {
                return Err("Python source requires a standalone explanatory reply; it cannot execute operations".into());
            }
        }
        if let Some(task) = &reply.task {
            task.validate()?;
            let execution = reply.has_reads()
                || !reply.actions.is_empty()
                || !reply.operations.is_empty()
                || reply.python.is_some();
            let valid = match task {
                super::task_plan::Directive::Step { .. } => execution,
                super::task_plan::Directive::Repair { .. } => {
                    !reply.has_reads()
                        && (!reply.actions.is_empty()
                            || !reply.operations.is_empty()
                            || reply.python.is_some())
                }
                _ => !execution,
            };
            if !valid || !reply.symbol_choices.is_empty() {
                return Err(
                    "Task Begin/Verify must be standalone; Step needs execution and Repair needs a corrective operation"
                        .into(),
                );
            }
        }
        if reply.symbol_choices.len() > 6 {
            return Err("At most six symbol choices can be presented at once".into());
        }
        if !reply.symbol_choices.is_empty() {
            if reply.message.trim().is_empty() {
                return Err("Symbol choices require an accompanying message".into());
            }
            if reply.has_reads() || !reply.actions.is_empty() || !reply.operations.is_empty() {
                return Err("Symbol choices cannot be combined with reads or modifications".into());
            }
            let mut ids = std::collections::HashSet::new();
            for choice in &reply.symbol_choices {
                if choice.symbol_id.is_empty()
                    || choice.symbol_id.len() > 256
                    || choice.content_sha256.len() != 64
                    || !choice.content_sha256.bytes().all(|b| b.is_ascii_hexdigit())
                    || !ids.insert(&choice.symbol_id)
                {
                    return Err("Invalid or duplicate symbol choice".into());
                }
            }
        }
        if reply.message.len() > MAX_MESSAGE_BYTES
            || reply.actions.len() > MAX_ACTIONS
            || reply.operations.len() > super::application::MAX_APPLICATION_STEPS
        {
            return Err("Chat reply exceeds message or action limits".into());
        }
        if !reply.actions.is_empty() && !reply.operations.is_empty() {
            return Err("Use either artwork actions or application operations, not both".into());
        }
        if reply.has_reads() && (!reply.actions.is_empty() || !reply.operations.is_empty()) {
            return Err("A response cannot request a read and a modification together".into());
        }
        if reply
            .operations
            .iter()
            .any(|step| matches!(step, super::application::ApplicationStep::Processing { .. }))
        {
            if reply.operations.len() != 1 || !reply.actions.is_empty() || reply.has_reads() {
                return Err("Processing workflow operations must be standalone".into());
            }
            if let super::application::ApplicationStep::Processing { request } =
                &reply.operations[0]
            {
                request.validate()?;
            }
        }
        if reply
            .operations
            .iter()
            .any(|s| matches!(s, super::application::ApplicationStep::Preferences { .. }))
        {
            if reply.operations.len() != 1 || !reply.actions.is_empty() || reply.has_reads() {
                return Err("Preferences updates must be standalone".into());
            }
            if let super::application::ApplicationStep::Preferences { request } =
                &reply.operations[0]
            {
                request.validate()?;
            }
        }
        if reply.operations.iter().any(|op| {
            matches!(
                op,
                super::application::ApplicationStep::FileOperation { .. }
            )
        }) {
            if reply.operations.len() != 1 || !reply.actions.is_empty() || reply.has_reads() {
                return Err("File operations must be standalone".into());
            }
            if let super::application::ApplicationStep::FileOperation { request } =
                &reply.operations[0]
            {
                request.validate()?;
            }
        }
        if let Some(read) = &reply.read {
            read.validate()?;
        }
        if reply.message.trim().is_empty()
            && reply.actions.is_empty()
            && reply.operations.is_empty()
            && !reply.has_reads()
            && reply.symbol_choices.is_empty()
            && reply.task.is_none()
        {
            return Err("The provider returned an empty reply".into());
        }
        Ok(reply)
    }

    pub fn allows_artwork_removal(&self) -> bool {
        self.python.is_some()
            || self
                .actions
                .iter()
                .any(|a| matches!(a, DirectAction::Delete { .. }))
            || self
                .operations
                .iter()
                .any(super::application::ApplicationStep::allows_artwork_removal)
    }

    pub fn requires_review(&self) -> bool {
        matches!(self.task, Some(super::task_plan::Directive::Repair { .. }))
            || self
                .actions
                .iter()
                .any(|a| matches!(a, DirectAction::Delete { .. }))
            || self
                .operations
                .iter()
                .any(super::application::ApplicationStep::requires_review)
    }

    pub fn has_generated_source(&self) -> bool {
        self.python.is_some()
            || self
                .operations
                .iter()
                .any(|op| matches!(op, super::application::ApplicationStep::ImportSvg { .. }))
    }
    pub fn context_request(&self) -> Result<String, String> {
        let mut value = serde_json::to_value(self).map_err(|e| e.to_string())?;
        value["operations"] = super::application::context_steps(&self.operations)?;
        if self.python.is_some() {
            value["python"] =
                serde_json::json!({"sdk_version":1,"source_fingerprint":self.batch_fingerprint()?});
        }
        Ok(value.to_string())
    }

    pub fn batch_fingerprint(&self) -> Result<String, String> {
        if let Some(script) = &self.python {
            use sha2::{Digest, Sha256};
            // Preserve checkpoint identity for scripts created before parameters existed.
            let bytes = if script.parameters.is_empty() {
                serde_json::to_vec(&(script.sdk_version, &script.source))
            } else {
                let values: std::collections::BTreeMap<_, _> = script
                    .parameters
                    .iter()
                    .map(|(key, parameter)| (key, &parameter.value))
                    .collect();
                serde_json::to_vec(&(script.sdk_version, &script.source, values))
            }
            .map_err(|_| "Invalid Python source")?;
            return Ok(format!("python:{:x}", Sha256::digest(bytes)));
        }
        serde_json::to_string(&(&self.actions, &self.operations))
            .map_err(|_| "Invalid application batch".into())
    }

    /// Identities are host inputs, never deserialized from the provider reply.
    pub fn command(
        &self,
        document_id: String,
        request_id: String,
        revision: u64,
    ) -> Option<DirectRequest> {
        if self.actions.is_empty() && self.operations.is_empty() {
            return None;
        }
        Some(DirectRequest {
            protocol_version: DIRECT_PROTOCOL_VERSION,
            document_id,
            request_id,
            expected_revision: revision,
            command: if self.operations.is_empty() {
                DirectCommand::ArtworkTransaction {
                    actions: self.actions.clone(),
                }
            } else {
                DirectCommand::ApplicationTransaction {
                    steps: self.operations.clone(),
                }
            },
        })
    }
}

pub fn validate_turn(prompt: &str, history: &[ChatMessage]) -> Result<(), String> {
    if prompt.trim().is_empty() || prompt.len() > MAX_PROMPT_BYTES {
        return Err("Chat prompt is empty or exceeds the supported limit".into());
    }
    let bytes = history
        .iter()
        .try_fold(0usize, |sum, m| sum.checked_add(m.text.len()));
    if history.len() > MAX_CHAT_TURNS
        || bytes.is_none_or(|n| n > MAX_TRANSCRIPT_BYTES)
        || history.iter().any(|m| m.text.len() > MAX_MESSAGE_BYTES)
    {
        return Err(super::chat_failure::HISTORY_EXCEEDED.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_timeout_metadata_is_optional_and_does_not_reject_profiles() {
        for seconds in [0, 1, 180, u64::MAX] {
            let mut profile = ChatConnection::codex();
            profile.timeout_seconds = seconds;
            assert!(profile.validate().is_ok());
        }
        let mut value = serde_json::to_value(ChatConnection::codex()).unwrap();
        value.as_object_mut().unwrap().remove("timeout_seconds");
        let profile: ChatConnection = serde_json::from_value(value).unwrap();
        assert!(profile.validate().is_ok());
    }

    #[test]
    fn symbol_choice_replies_are_non_mutating_unique_references() {
        let choice =
            serde_json::json!({"symbol_id":"sparkline:star","content_sha256":"a".repeat(64)});
        let mut reply = serde_json::json!({"message":"Choose a symbol","actions":[],"operations":[],"read":null,"symbol_choices":[choice.clone()]});
        assert_eq!(
            ChatReply::parse(&serde_json::to_vec(&reply).unwrap())
                .unwrap()
                .symbol_choices
                .len(),
            1
        );
        reply["symbol_choices"] = serde_json::json!([choice.clone(), choice.clone()]);
        assert!(ChatReply::parse(&serde_json::to_vec(&reply).unwrap()).is_err());
        reply["symbol_choices"] = serde_json::json!([choice]);
        reply["actions"] =
            serde_json::json!([{"kind":"translate","object_ids":[1],"delta_mm":[4,0]}]);
        assert!(ChatReply::parse(&serde_json::to_vec(&reply).unwrap()).is_err());
        reply["actions"] = serde_json::json!([]);
        reply["symbol_choices"][0]["svg"] = "<svg/>".into();
        assert!(ChatReply::parse(&serde_json::to_vec(&reply).unwrap()).is_err());
    }

    #[test]
    fn codex_effort_defaults_are_isolated_and_legacy_profiles_keep_cli_defaults() {
        let codex = ChatConnection::codex();
        assert_eq!(codex.model, "gpt-6.1-terra");
        assert_eq!(codex.reasoning_effort, "medium");
        assert!(ChatConnection::claude().model.is_empty());
        assert!(ChatConnection::claude().reasoning_effort.is_empty());
        let mut old = serde_json::to_value(&codex).unwrap();
        old.as_object_mut().unwrap().remove("reasoning_effort");
        let mut restored: ChatConnection = serde_json::from_value(old).unwrap();
        assert!(restored.reasoning_effort.is_empty());
        restored.reasoning_effort = "medium\" override".into();
        assert!(restored.validate().is_err());
    }

    #[test]
    fn untrusted_reply_cannot_choose_authority_or_mix_reads_and_writes() {
        assert!(ChatReply::parse(
            br#"{"message":"ok","actions":[],"read":null,"expected_revision":3}"#
        )
        .is_err());
        assert!(ChatReply::parse(br#"{"message":"ok","actions":[{"kind":"delete","object_ids":[12]}],"read":{"offset":0,"limit":1}}"#).is_err());
        assert!(ChatReply::parse(
            br#"{"message":"ok","actions":[{"kind":"machine_start"}],"read":null}"#
        )
        .is_err());
    }

    #[test]
    fn refused_replies_keep_their_reason_and_the_old_message() {
        let rejection = ChatReply::read(b"Va bene, quattro file.").unwrap_err();
        assert_eq!(rejection.defect, ReplyDefect::Prose);
        assert_eq!(rejection.message(), UNREADABLE_REPLY);
        let rejection = ChatReply::read(br#"{"message":"Va bene"}"#).unwrap_err();
        assert_eq!(rejection.defect, ReplyDefect::WrongShape);
        assert!(rejection.detail.contains("missing field `actions`"));
        assert_eq!(rejection.message(), UNREADABLE_REPLY);
        let rejection = ChatReply::read(br#"{"message":"","actions":[],"read":null}"#).unwrap_err();
        assert_eq!(rejection.defect, ReplyDefect::Rule);
        assert_eq!(rejection.message(), "The provider returned an empty reply");
        assert_eq!(
            ChatReply::parse(b"```json\n{}\n```").unwrap_err(),
            UNREADABLE_REPLY
        );
        // The kept text is bounded on a character boundary and says so.
        let long = "è".repeat(MAX_REJECTED_TEXT_BYTES);
        let kept = RejectedReply::new(
            ChatReply::read(long.as_bytes()).unwrap_err(),
            long.as_bytes(),
        );
        assert!(kept.truncated && kept.text.len() <= MAX_REJECTED_TEXT_BYTES);
        assert!(kept.text.chars().all(|c| c == 'è'));
    }

    #[test]
    fn valid_action_uses_host_revision_and_identity() {
        let reply = ChatReply::parse(br#"{"message":"Move","actions":[{"kind":"translate","object_ids":[12],"delta_mm":[10,0]}],"read":null}"#).unwrap();
        let command = reply
            .command("document-host".into(), "invocation-host".into(), 42)
            .unwrap();
        assert_eq!(command.expected_revision, 42);
        assert_eq!(command.document_id, "document-host");
        assert_eq!(command.request_id, "invocation-host");
    }

    #[test]
    fn application_replies_cannot_mix_reads_artwork_or_unknown_operations() {
        for raw in [
            r#"{"message":"bad","actions":[{"kind":"delete","object_ids":[1]}],"operations":[{"kind":"activate_page","page":0}],"read":null}"#,
            r#"{"message":"bad","actions":[],"operations":[{"kind":"activate_page","page":0}],"read":{"offset":0,"limit":1}}"#,
            r#"{"message":"bad","actions":[],"operations":[{"kind":"execute_python","code":"print(1)"}],"read":null}"#,
        ] {
            assert!(ChatReply::parse(raw.as_bytes()).is_err());
        }
        let reply = ChatReply::parse(br#"{"message":"Activate","actions":[],"operations":[{"kind":"activate_page","page":0}],"read":null}"#).unwrap();
        assert!(matches!(
            reply
                .command("host".into(), "request".into(), 9)
                .unwrap()
                .command,
            DirectCommand::ApplicationTransaction { .. }
        ));
    }

    #[test]
    fn prompts_and_scene_requests_are_bounded_without_silent_truncation() {
        assert!(validate_turn(&"x".repeat(MAX_PROMPT_BYTES + 1), &[]).is_err());
        assert!(ChatReply::parse(
            br#"{"message":"","actions":[],"read":{"offset":0,"limit":101}}"#
        )
        .is_err());
        assert!(ChatReply::parse(br#"{"message":"","actions":[],"read":null}"#).is_err());
        assert!(
            ChatReply::parse(br#"{"message":"Which objects?","actions":[],"read":null}"#)
                .unwrap()
                .command("d".into(), "r".into(), 0)
                .is_none()
        );
    }
}

#[cfg(test)]
mod read_batch_tests;
