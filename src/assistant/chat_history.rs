//! Opt-in local chat history and admitted media sidecars, separate from projects and credentials.
use super::chat::{ChatMessage, MAX_CHAT_TURNS, MAX_MESSAGE_BYTES, MAX_TRANSCRIPT_BYTES};
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

pub const MAX_HISTORY_BYTES: u64 = 8 * 1024 * 1024;
#[derive(Clone, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoredConversation {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generated_images: Vec<super::generated_media::StoredImage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery: Option<super::recovery::Checkpoint>,
    pub title: String,
    pub messages: Vec<ChatMessage>,
    pub draft: String,
    pub scope: String,
    pub connection_id: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub usage_by_turn: std::collections::BTreeMap<usize, super::chat_context::TurnUsage>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct HistoryFile {
    version: u32,
    conversations: Vec<StoredConversation>,
}

fn validate(conversations: &[StoredConversation]) -> Result<(), String> {
    if conversations.len() > 32 {
        return Err("Chat history exceeds its conversation limit".into());
    }
    for conversation in conversations {
        for image in &conversation.generated_images {
            image.validate()?;
            if !conversation
                .messages
                .get(image.message_index)
                .is_some_and(|m| m.role == super::chat::ChatRole::Assistant)
            {
                return Err("Generated image has no assistant message".into());
            }
        }
        if let Some(checkpoint) = &conversation.recovery {
            checkpoint.validate()?;
        }
        if conversation.usage_by_turn.keys().any(|index| {
            conversation
                .messages
                .get(*index)
                .is_none_or(|m| m.role != super::chat::ChatRole::User)
        }) {
            return Err("Saved usage does not refer to a user turn".into());
        }
        if conversation.reasoning_effort.as_deref().is_some_and(|v| {
            !matches!(
                v,
                "" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
            )
        }) {
            return Err("Saved reasoning level is invalid".into());
        }
        let bytes: usize = conversation.messages.iter().map(|m| m.text.len()).sum();
        if conversation.title.len() > 1024
            || conversation.scope.len() > 128
            || conversation.connection_id.len() > 64
            || conversation.model.len() > 256
            || conversation.draft.len() > super::MAX_PROMPT_BYTES
            || conversation.messages.len() > MAX_CHAT_TURNS
            || bytes > MAX_TRANSCRIPT_BYTES
            || conversation
                .messages
                .iter()
                .any(|m| m.text.len() > MAX_MESSAGE_BYTES)
        {
            return Err("A saved chat exceeds supported limits".into());
        }
    }
    Ok(())
}

pub fn load(path: &Path) -> Result<Vec<StoredConversation>, String> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("Could not open saved chat history".into()),
    };
    let mut bytes = Vec::new();
    file.take(MAX_HISTORY_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read chat history")?;
    if bytes.len() as u64 > MAX_HISTORY_BYTES {
        return Err("Saved chat history is too large".into());
    }
    let mut file: HistoryFile = serde_json::from_slice(&bytes)
        .map_err(|_| "Saved chat history is invalid; the original file was preserved")?;
    if file.version != 1 {
        return Err("Unsupported chat history version".into());
    }
    validate(&file.conversations)?;
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let root = path.with_file_name("chat-media");
    for chat in &mut file.conversations {
        for image in &mut chat.generated_images {
            if image.load(&root, &cancel).is_err() {
                image.asset = None;
            }
        }
    }
    Ok(file.conversations)
}

pub fn save(path: &Path, conversations: Vec<StoredConversation>) -> Result<(), String> {
    validate(&conversations)?;
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let root = path.with_file_name("chat-media");
    for chat in &conversations {
        for image in &chat.generated_images {
            image.save(&root, &cancel)?;
        }
    }
    // Preserve an invalid existing file rather than silently replacing it.
    if path.exists() {
        load(path)?;
    }
    let parent = path.parent().ok_or("Chat history path has no parent")?;
    fs::create_dir_all(parent).map_err(|_| "Could not create chat history directory")?;
    let bytes = serde_json::to_vec(&HistoryFile {
        version: 1,
        conversations,
    })
    .map_err(|_| "Could not encode chat history")?;
    if bytes.len() as u64 > MAX_HISTORY_BYTES {
        return Err("Chat history exceeds its storage limit".into());
    }
    let mut random = [0u8; 8];
    getrandom::fill(&mut random).map_err(|_| "Could not allocate chat history staging file")?;
    let stamp = u64::from_le_bytes(random);
    let staging = parent.join(format!(".chat-history-{stamp:016x}.tmp"));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&staging)
            .map_err(|_| "Could not stage chat history")?;
        file.write_all(&bytes)
            .and_then(|_| file.sync_all())
            .map_err(|_| "Could not persist chat history")?;
        // Reuse the host's platform-aware atomic replacement boundary.
        crate::preferences::replace_file(&staging, path)
            .map_err(|_| "Could not replace chat history")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(staging);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reasoning_override_is_optional_validated_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        for effort in [None, Some(String::new()), Some("high".into())] {
            let conversation = StoredConversation {
                reasoning_effort: effort.clone(),
                ..Default::default()
            };
            save(&path, vec![conversation]).unwrap();
            assert_eq!(load(&path).unwrap()[0].reasoning_effort, effort);
        }
        let conversation = StoredConversation {
            reasoning_effort: Some("invented".into()),
            ..Default::default()
        };
        assert!(save(&path, vec![conversation]).is_err());
    }

    #[test]
    fn corrupted_history_is_preserved_and_unknown_fields_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.json");
        fs::write(&path, b"broken").unwrap();
        assert!(save(&path, vec![]).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"broken");
        fs::write(
            &path,
            br#"{"version":1,"conversations":[],"api_key":"secret"}"#,
        )
        .unwrap();
        assert!(load(&path).is_err());
    }
    #[test]
    fn monitoring_round_trips_without_restoring_authority_and_legacy_files_load() {
        use super::super::{
            chat::{ChatMessage, ChatRole},
            chat_context::{InputEstimate, TurnUsage},
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");
        let mut usage = TurnUsage::default();
        usage.start_request(InputEstimate::default());
        let chat = StoredConversation {
            generated_images: vec![],
            messages: vec![ChatMessage {
                role: ChatRole::User,
                text: "Draw".into(),
            }],
            usage_by_turn: std::collections::BTreeMap::from([(0, usage)]),
            ..Default::default()
        };
        save(&path, vec![chat.clone()]).unwrap();
        assert!(load(&path).unwrap() == vec![chat]);
        let mut legacy: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        legacy["conversations"][0]
            .as_object_mut()
            .unwrap()
            .remove("usage_by_turn");
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        assert!(load(&path).unwrap()[0].usage_by_turn.is_empty());
        let mut invalid = load(&path).unwrap();
        invalid[0].usage_by_turn.insert(999, TurnUsage::default());
        assert!(save(&path, invalid).is_err());
    }
    #[test]
    fn history_round_trip_is_separate_from_consent_and_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chat.json");
        let chats = vec![StoredConversation {
            generated_images: vec![],
            title: "Fixture".into(),
            scope: "saved-fixture".into(),
            ..Default::default()
        }];
        save(&path, chats.clone()).unwrap();
        assert!(load(&path).unwrap() == chats);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }
}
