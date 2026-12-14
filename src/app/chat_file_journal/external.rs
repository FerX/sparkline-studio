//! Inert external-effect records. Validation never writes preferences or programs.
use super::{check, read_record, write_new};
use crate::assistant::recovery::{self, effects::Effect, CompletedStep};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Intent {
    id: String,
    request_id: String,
    document_sha256: String,
    effect: Effect,
}
pub(in crate::app) struct ExternalJournal {
    root: PathBuf,
    intent: Intent,
}
fn directory(path: &Path) -> Result<(), String> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path).map_err(|e| e.to_string())?;
    if !fs::symlink_metadata(path)
        .map_err(|e| e.to_string())?
        .is_dir()
    {
        return Err("Invalid effect journal directory".into());
    }
    Ok(())
}
pub(in crate::app) fn absolute(path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute() {
        Ok(path.to_owned())
    } else {
        std::env::current_dir()
            .map(|p| p.join(path))
            .map_err(|e| e.to_string())
    }
}
impl ExternalJournal {
    pub fn begin(
        root: &Path,
        request_id: String,
        document_sha256: String,
        effect: Effect,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        check(cancel)?;
        effect.validate()?;
        if !recovery::effects::digest_valid(&document_sha256) {
            return Err("Invalid effect document digest".into());
        }
        directory(root)?;
        let root = root.join("external");
        directory(&root)?;
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|e| e.to_string())?;
        let id = random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let journal = Self {
            root,
            intent: Intent {
                id,
                request_id,
                document_sha256,
                effect,
            },
        };
        write_new(
            &journal.root,
            &format!("{}.intent.json", journal.intent.id),
            &journal.intent,
        )?;
        check(cancel)?;
        Ok(journal)
    }
    pub fn finish(&self, result: &Result<Value, String>) -> Value {
        let recorded = write_new(
            &self.root,
            &format!("{}.result.json", self.intent.id),
            &json!({"id":self.intent.id,"result":result}),
        );
        json!({"id":self.intent.id,"recorded":recorded.is_ok(),"warning":recorded.err()})
    }
}
pub(super) fn items(
    root: &Path,
    document_sha256: &str,
    cancel: &AtomicBool,
) -> Result<Vec<Value>, String> {
    let root = root.join("external");
    if !root.exists() {
        return Ok(vec![]);
    }
    if !fs::symlink_metadata(&root)
        .map_err(|e| e.to_string())?
        .is_dir()
    {
        return Err("Invalid external journal directory".into());
    }
    let mut paths = fs::read_dir(&root)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(".intent.json"))
        })
        .collect::<Vec<_>>();
    paths.sort();
    let mut items = vec![];
    for path in paths {
        check(cancel)?;
        let Some(intent) =
            read_record(&path).and_then(|b| serde_json::from_slice::<Intent>(&b).ok())
        else {
            items.push(json!({"status":"uncertain","reason":"Invalid external intent"}));
            continue;
        };
        if intent.document_sha256 != document_sha256 {
            continue;
        }
        if intent.effect.validate().is_err()
            || intent.id.len() != 32
            || !intent.id.bytes().all(|b| b.is_ascii_hexdigit())
        {
            items.push(json!({"status":"uncertain","reason":"Invalid external effect metadata"}));
            continue;
        }
        let terminal = read_record(&root.join(format!("{}.result.json", intent.id)))
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .filter(|v| {
                v["id"] == intent.id
                    && (v["result"]["Ok"] == intent.effect.receipt()
                        || v["result"].get("Err").is_some_and(Value::is_string))
            });
        let status = match terminal.as_ref() {
            Some(v) if v["result"].get("Ok").is_some() => "completed_historically",
            Some(_) => "worker_failed",
            None => "uncertain",
        };
        items.push(json!({"intent":intent,"status":status,"terminal":terminal}));
    }
    Ok(items)
}
pub(super) fn verify(
    root: &Path,
    step: &CompletedStep,
    preferences: Option<&crate::app::chat_preferences::Snapshot>,
    checked: &mut std::collections::HashSet<String>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    check(cancel)?;
    if !fs::symlink_metadata(root)
        .map_err(|e| e.to_string())?
        .is_dir()
    {
        return Err("Invalid journal root".into());
    }
    let root = root.join("external");
    if !fs::symlink_metadata(&root)
        .map_err(|e| e.to_string())?
        .is_dir()
    {
        return Err("Invalid external journal directory".into());
    }
    let id = step
        .file_journal_id()
        .ok_or("Missing external journal identity")?;
    let intent: Intent = serde_json::from_slice(
        &read_record(&root.join(format!("{id}.intent.json"))).ok_or("Missing external intent")?,
    )
    .map_err(|_| "Invalid external intent")?;
    intent.effect.validate()?;
    if intent.id != id
        || intent.request_id != step.request_id
        || !recovery::effects::digest_valid(&intent.document_sha256)
        || !intent.effect.matches_step(step)
    {
        return Err("External effect differs from its recorded request".into());
    }
    let terminal: Value = serde_json::from_slice(
        &read_record(&root.join(format!("{id}.result.json")))
            .ok_or("External completion is missing or uncertain")?,
    )
    .map_err(|_| "Invalid external completion")?;
    let mut receipt = step.file_result.clone().ok_or("Missing external receipt")?;
    receipt
        .as_object_mut()
        .ok_or("Invalid external receipt")?
        .remove("journal");
    if terminal["id"] != id
        || terminal["result"]["Ok"] != receipt
        || receipt != intent.effect.receipt()
    {
        return Err("External receipt does not match its durable observation".into());
    }
    if !checked.insert(intent.effect.path().to_owned()) {
        return Ok(());
    }
    let path = Path::new(intent.effect.path());
    let destination = crate::plan_export::DestinationReview::capture(path.into(), true)?;
    if !destination.is_replacement() {
        return Err(
            "Completed external destination is missing; recovery will not recreate it".into(),
        );
    }
    match &intent.effect {
        Effect::Preferences {
            settings_sha256, ..
        } => {
            let current = preferences.ok_or("Current native preferences are unavailable")?;
            let expected = absolute(
                current
                    .path
                    .as_deref()
                    .ok_or("Missing native preference path")?,
            )?;
            if expected != path {
                return Err(
                    "External preference destination differs from the current native store".into(),
                );
            }
            let disk = crate::preferences::load_preferences(path);
            if disk.warning.is_some()
                || recovery::digest(
                    &crate::assistant::preferences::PublicSettings::capture(&disk.preferences),
                    cancel,
                )? != *settings_sha256
                || recovery::digest(
                    &crate::assistant::preferences::PublicSettings::capture(&current.preferences),
                    cancel,
                )? != *settings_sha256
            {
                return Err("Saved or current public preferences changed; recovery stopped".into());
            }
        }
        Effect::Gcode { receipt, .. } => {
            use sha2::{Digest, Sha256};
            let mut input = fs::File::open(path).map_err(|e| e.to_string())?;
            let mut hash = Sha256::new();
            let mut size = 0u64;
            let mut chunk = [0u8; 65536];
            loop {
                check(cancel)?;
                let n = input.read(&mut chunk).map_err(|e| e.to_string())?;
                if n == 0 {
                    break;
                }
                size += n as u64;
                hash.update(&chunk[..n]);
            }
            if size != receipt.bytes || format!("{:x}", hash.finalize()) != receipt.program_sha256 {
                return Err("Exported G-code changed; recovery will not replay it".into());
            }
        }
    }
    check(cancel)?;
    destination.validate_current()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::{
        application::ApplicationStep,
        preferences::{Change, PublicSettings, Request},
    };
    use std::sync::Arc;
    fn step(effect: &Effect, note: Value) -> CompletedStep {
        let mut receipt = effect.receipt();
        receipt["journal"] = note;
        let (operations, exported) = match effect {
            Effect::Preferences { request, .. } => (
                vec![ApplicationStep::Preferences {
                    request: request.clone(),
                }],
                None,
            ),
            Effect::Gcode { request, receipt } => (
                vec![ApplicationStep::Processing {
                    request: request.clone(),
                }],
                Some(receipt.clone()),
            ),
        };
        CompletedStep {
            file_result: Some(receipt),
            fingerprint: None,
            request_id: "effect".into(),
            actions: vec![],
            operations,
            source_revision: 0,
            resulting_revision: 0,
            changed: false,
            created_object_ids: vec![],
            removed_object_ids: vec![],
            exported,
        }
    }
    #[test]
    fn preference_observations_verify_native_store_and_never_repair_changed_or_missing_output() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("journal");
        let path = dir.path().join("settings.json");
        let c = AtomicBool::new(false);
        let before = crate::preferences::Preferences::default();
        let request = Request {
            settings_sha256: recovery::digest(&PublicSettings::capture(&before), &c).unwrap(),
            changes: vec![Change::Grid(false)],
        };
        let mut after = request.prepare(&before, &c).unwrap();
        after.assistant.chat.connections[0].model = "private-model-not-journaled".into();
        let effect = Effect::Preferences {
            path: path.to_string_lossy().into_owned(),
            request,
            settings_sha256: recovery::digest(&PublicSettings::capture(&after), &c).unwrap(),
            wrote_file: true,
        };
        let document_hash = "a".repeat(64);
        let journal = ExternalJournal::begin(
            &root,
            "effect".into(),
            document_hash.clone(),
            effect.clone(),
            &c,
        )
        .unwrap();
        assert!(!path.exists());
        assert_eq!(
            items(&root, &document_hash, &c).unwrap()[0]["status"],
            "uncertain"
        );
        crate::preferences::save_preferences_atomic(&path, &after).unwrap();
        let note = journal.finish(&Ok(effect.receipt()));
        assert_eq!(note["recorded"], true);
        let step = step(&effect, note);
        assert!(step.supports_document_recovery());
        let snapshot = crate::app::chat_preferences::Snapshot {
            preferences: Arc::new(after.clone()),
            path: Some(path.clone()),
        };
        super::super::verify_completed(
            Some(&root),
            std::slice::from_ref(&step),
            Some(&snapshot),
            &c,
        )
        .unwrap();
        let encoded = serde_json::to_string(&items(&root, &document_hash, &c).unwrap()).unwrap();
        assert!(!encoded.contains("private-model-not-journaled"));
        assert!(!encoded.contains("connections"));
        assert_eq!(journal.finish(&Ok(effect.receipt()))["recorded"], false);
        let mut changed = after.clone();
        changed.display.grid_visible = true;
        crate::preferences::save_preferences_atomic(&path, &changed).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert!(super::super::verify_completed(
            Some(&root),
            std::slice::from_ref(&step),
            Some(&snapshot),
            &c
        )
        .is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
        crate::preferences::save_preferences_atomic(&path, &after).unwrap();
        let mut other = snapshot.clone();
        other.preferences = Arc::new(changed);
        assert!(super::super::verify_completed(
            Some(&root),
            std::slice::from_ref(&step),
            Some(&other),
            &c
        )
        .is_err());
        fs::remove_file(&path).unwrap();
        assert!(super::super::verify_completed(
            Some(&root),
            std::slice::from_ref(&step),
            Some(&snapshot),
            &c
        )
        .is_err());
        assert!(!path.exists());
        fs::remove_file(
            journal
                .root
                .join(format!("{}.result.json", journal.intent.id)),
        )
        .unwrap();
        assert_eq!(
            items(&root, &document_hash, &c).unwrap()[0]["status"],
            "uncertain"
        );
        assert!(ExternalJournal::begin(
            &dir.path().join("cancelled"),
            "effect".into(),
            document_hash,
            effect,
            &AtomicBool::new(true)
        )
        .is_err());
        assert!(!dir.path().join("cancelled").exists());
    }
    fn gcode(path: &Path, bytes: &[u8], overwrite: bool) -> Effect {
        use sha2::{Digest, Sha256};
        let receipt = crate::plan_export::ExportReceipt {
            path: path.to_string_lossy().into_owned(),
            plan_id: "a".repeat(64),
            profile_fingerprint: "b".repeat(64),
            program_sha256: format!("{:x}", Sha256::digest(bytes)),
            bytes: bytes.len() as u64,
        };
        Effect::Gcode {
            request: crate::commands::preparation::Request::Export {
                plan_id: receipt.plan_id.clone(),
                path: receipt.path.clone(),
                overwrite,
            },
            receipt,
        }
    }
    #[test]
    fn gcode_recovery_checks_exact_current_bytes_and_keeps_superseded_historical_receipts_without_replay(
    ) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("journal");
        let path = dir.path().join("output.gcode");
        let c = AtomicBool::new(false);
        let mut steps = vec![];
        for (bytes, overwrite) in [
            (b"G0 X1\n".as_slice(), false),
            (b"G0 X2\n".as_slice(), true),
        ] {
            let effect = gcode(&path, bytes, overwrite);
            let j =
                ExternalJournal::begin(&root, "effect".into(), "c".repeat(64), effect.clone(), &c)
                    .unwrap();
            fs::write(&path, bytes).unwrap();
            let note = j.finish(&Ok(effect.receipt()));
            steps.push(step(&effect, note));
        }
        super::super::verify_completed(Some(&root), &steps, None, &c).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"G0 X2\n");
        assert!(
            super::super::verify_completed(Some(&root), &steps, None, &AtomicBool::new(true))
                .is_err()
        );
        let mut invalid = steps.clone();
        invalid[0].exported.as_mut().unwrap().profile_fingerprint = "d".repeat(64);
        assert!(super::super::verify_completed(Some(&root), &invalid, None, &c).is_err());
        invalid = steps.clone();
        invalid[0].file_result.as_mut().unwrap()["journal"]["recorded"] = json!(false);
        assert!(!invalid[0].supports_document_recovery());
        fs::write(&path, b"changed").unwrap();
        assert!(super::super::verify_completed(Some(&root), &steps, None, &c).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"changed");
        let observations = items(&root, &"c".repeat(64), &c).unwrap();
        assert_eq!(observations.len(), 2);
        assert!(!serde_json::to_string(&observations)
            .unwrap()
            .contains("G0 X"));
    }
    #[test]
    fn intent_failure_prevents_publication_and_terminal_failure_never_erases_actual_output() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("output.gcode");
        let root = dir.path().join("journal");
        let c = AtomicBool::new(false);
        let effect = gcode(&path, b"G0 X1\n", false);
        fs::write(&root, b"not a journal directory").unwrap();
        assert!(
            ExternalJournal::begin(&root, "effect".into(), "a".repeat(64), effect.clone(), &c)
                .is_err()
        );
        assert!(!path.exists());
        fs::remove_file(&root).unwrap();
        let journal =
            ExternalJournal::begin(&root, "effect".into(), "a".repeat(64), effect.clone(), &c)
                .unwrap();
        fs::write(&path, b"G0 X1\n").unwrap();
        fs::rename(&journal.root, root.join("archived")).unwrap();
        let note = journal.finish(&Ok(effect.receipt()));
        assert_eq!(note["recorded"], false);
        assert!(note["warning"].is_string());
        assert!(!step(&effect, note).supports_document_recovery());
        assert_eq!(fs::read(&path).unwrap(), b"G0 X1\n");
    }
}
