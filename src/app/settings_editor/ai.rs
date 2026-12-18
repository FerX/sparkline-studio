//! AI connection drafts, explicit diagnostics and transactional credential saving.
use super::*;
use crate::assistant::chat::{ChatConnection, ConnectionKind};
use crate::assistant::ProviderSecret;
use crate::assistant_secrets::KeyringSecretStore;
use std::collections::BTreeMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

#[derive(Default)]
pub(super) struct AiDraft {
    active: usize,
    credentials: BTreeMap<String, String>,
    delete_credentials: Vec<String>,
    probe: Option<Probe>,
    feedback: Option<String>,
    next_id: u64,
    models: Vec<String>,
    generation: u64,
}
impl AiDraft {
    pub(super) fn has_pending_changes(&self) -> bool {
        self.credentials.values().any(|v| !v.is_empty())
            || !self.delete_credentials.is_empty()
            || self.probe.is_some()
    }
}
struct Probe {
    connection: ChatConnection,
    generation: u64,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<Vec<String>, String>>,
}
impl Drop for Probe {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl Drop for AiDraft {
    fn drop(&mut self) {
        for (_, value) in std::mem::take(&mut self.credentials) {
            let mut bytes = value.into_bytes();
            bytes.fill(0);
        }
    }
}

pub(super) struct SettingsSave {
    rx: mpsc::Receiver<Result<Preferences, String>>,
}
impl SettingsSave {
    pub fn poll(&self) -> Option<Result<Preferences, String>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("Settings save worker stopped".into()))
            }
        }
    }
    pub fn start(editor: &mut SettingsEditor, path: std::path::PathBuf) -> Result<Self, String> {
        editor.draft.validate().map_err(|e| e.to_string())?;
        let draft = editor.draft.clone();
        let credentials = std::mem::take(&mut editor.ai.credentials);
        let deleted = std::mem::take(&mut editor.ai.delete_credentials);
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("sparkline-ai-settings-save".into())
            .spawn(move || {
                let result = save(draft, path, credentials, deleted);
                let _ = tx.send(result);
            })
            .map_err(|_| "Could not start the Settings save worker")?;
        Ok(Self { rx })
    }
}

trait Credentials {
    fn load(&self, id: &str) -> Result<Option<ProviderSecret>, String>;
    fn store(&self, id: &str, secret: ProviderSecret) -> Result<(), String>;
    fn delete(&self, id: &str) -> Result<(), String>;
}
impl Credentials for KeyringSecretStore {
    fn load(&self, id: &str) -> Result<Option<ProviderSecret>, String> {
        KeyringSecretStore::load(self, id).map_err(|e| e.to_string())
    }
    fn store(&self, id: &str, secret: ProviderSecret) -> Result<(), String> {
        KeyringSecretStore::store(self, id, secret).map_err(|e| e.to_string())
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        KeyringSecretStore::delete(self, id).map_err(|e| e.to_string())
    }
}

fn save(
    draft: Preferences,
    path: std::path::PathBuf,
    credentials: BTreeMap<String, String>,
    deleted: Vec<String>,
) -> Result<Preferences, String> {
    save_with_credentials(draft, path, credentials, deleted, &KeyringSecretStore)
}

fn save_with_credentials(
    draft: Preferences,
    path: std::path::PathBuf,
    credentials: BTreeMap<String, String>,
    deleted: Vec<String>,
    store: &impl Credentials,
) -> Result<Preferences, String> {
    let mut rollback = Vec::new();
    let result = (|| {
        let mut updates: BTreeMap<String, Option<String>> =
            deleted.into_iter().map(|id| (id, None)).collect();
        for (id, value) in credentials {
            if !value.is_empty() {
                updates.insert(id, Some(value));
            }
        }
        for (id, update) in updates {
            let old = store.load(&id).map_err(|e| e.to_string())?;
            rollback.push((id.clone(), old));
            match update {
                Some(value) => {
                    store.store(&id, ProviderSecret::new(value).map_err(|e| e.to_string())?)
                }
                None => store.delete(&id),
            }
            .map_err(|e| e.to_string())?;
        }
        crate::preferences::save_preferences_atomic(&path, &draft).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(error) = result {
        let mut restored = true;
        for (id, old) in rollback.into_iter().rev() {
            restored &= match old {
                Some(secret) => store.store(&id, secret),
                None => store.delete(&id),
            }
            .is_ok();
        }
        return Err(if restored {
            error
        } else {
            format!("{error}. Credential rollback failed; check the affected AI connections")
        });
    }
    Ok(draft)
}

mod surface;
pub(super) use surface::contents;

fn poll_probe(
    ui: &mut egui::Ui,
    ai: &mut AiDraft,
    connections: &[ChatConnection],
    language: LanguagePreference,
) {
    if let Some(probe) = &ai.probe {
        match probe.rx.try_recv() {
            Ok(result) => {
                let current = connections.get(ai.active) == Some(&probe.connection)
                    && ai.generation == probe.generation;
                if current {
                    ai.feedback = Some(match result {
                        Ok(models) => {
                            ai.models = models;
                            tr(language, "chat.connected")
                        }
                        Err(e) => e,
                    });
                }
                ai.probe = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                ai.feedback = Some(tr(language, "chat.probe_failed"));
                ai.probe = None;
            }
            Err(mpsc::TryRecvError::Empty) => {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
    }
}

fn start_probe(
    ai: &mut AiDraft,
    connection: &ChatConnection,
    load_models: bool,
    language: LanguagePreference,
) {
    let c = connection.clone();
    let worker_connection = c.clone();
    let secret_draft = ai
        .credentials
        .get(&connection.id)
        .filter(|s| !s.is_empty())
        .cloned();
    let deleted = ai.delete_credentials.contains(&connection.id);
    let cancel = Arc::new(AtomicBool::new(false));
    let worker_cancel = cancel.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    let spawn = std::thread::Builder::new().name("sparkline-ai-probe".into()).spawn(move || {
            let result = (|| {
                let secret = match secret_draft {
                    Some(s) => Some(ProviderSecret::new(s).map_err(|e| e.to_string())?),
                    None if !worker_connection.is_cli() && !deleted => KeyringSecretStore.load(&worker_connection.id).map_err(|e| e.to_string())?,
                    _ => None,
                };
                if load_models { return crate::assistant::chat_transport::list_models(&worker_connection, secret, &worker_cancel); }
                let reply = crate::assistant::chat_transport::generate_scoped(&worker_connection,
                    "Connection test only. Return message Connected, actions [], read null. Do not read files or run tools.", secret, &worker_cancel, &crate::assistant::chat_context::SchemaScope::probe())?;
                if !reply.actions.is_empty() || !reply.operations.is_empty() || reply.read.is_some() { return Err("Connection test returned an unexpected operation".into()); }
                Ok(Vec::new())
            })();
            let _ = tx.send(result);
        });
    if spawn.is_ok() {
        ai.probe = Some(Probe {
            connection: c,
            generation: ai.generation,
            cancel,
            rx,
        });
    } else {
        ai.feedback = Some(tr(language, "chat.probe_failed"));
    }
}

fn invalidate(ai: &mut AiDraft) {
    ai.generation = ai.generation.wrapping_add(1);
    ai.models.clear();
    ai.feedback = None;
    if let Some(probe) = &ai.probe {
        probe.cancel.store(true, Ordering::Release);
    }
}
fn unbind_key(ai: &mut AiDraft, id: &str) {
    ai.credentials.remove(id);
    if !ai.delete_credentials.iter().any(|key| key == id) {
        ai.delete_credentials.push(id.to_owned());
    }
    invalidate(ai);
}

fn kind_name(kind: ConnectionKind) -> &'static str {
    match kind {
        ConnectionKind::CodexCli => "Codex CLI",
        ConnectionKind::ClaudeCli => "Claude CLI",
        ConnectionKind::CustomCli => "Custom CLI",
        ConnectionKind::OpenAiCompatible => "OpenAI-compatible",
        ConnectionKind::AnthropicCompatible => "Anthropic-compatible",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    #[derive(Default)]
    struct FixtureCredentials {
        present: RefCell<std::collections::BTreeSet<String>>,
    }
    impl Credentials for FixtureCredentials {
        fn load(&self, id: &str) -> Result<Option<ProviderSecret>, String> {
            Ok(self
                .present
                .borrow()
                .contains(id)
                .then(|| ProviderSecret::new("fixture".into()).unwrap()))
        }
        fn store(&self, id: &str, _secret: ProviderSecret) -> Result<(), String> {
            self.present.borrow_mut().insert(id.into());
            Ok(())
        }
        fn delete(&self, id: &str) -> Result<(), String> {
            self.present.borrow_mut().remove(id);
            Ok(())
        }
    }
    #[test]
    fn failed_preference_save_rolls_back_new_and_removed_keys_without_touching_os_keyring() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, b"invalid original").unwrap();
        let store = FixtureCredentials::default();
        store.present.borrow_mut().insert("old".into());
        let updates = BTreeMap::from([("new".into(), "fixture-key".into())]);
        assert!(save_with_credentials(
            Preferences::default(),
            path.clone(),
            updates,
            vec!["old".into()],
            &store
        )
        .is_err());
        assert_eq!(
            store.present.borrow().iter().cloned().collect::<Vec<_>>(),
            vec!["old".to_string()]
        );
        assert_eq!(std::fs::read(path).unwrap(), b"invalid original");
    }
}
