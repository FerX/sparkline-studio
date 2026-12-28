//! Inert opt-in observations of native file effects. Never a replay authority.
mod external;
pub(super) use external::{absolute, ExternalJournal};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Intent {
    pub id: String,
    pub request_id: String,
    pub document_sha256: String,
    pub request: crate::assistant::file_operations::Request,
}
pub(super) struct Journal {
    root: PathBuf,
    intent: Intent,
}
fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("File journal cancelled".into())
    } else {
        Ok(())
    }
}
fn write_new(root: &Path, name: &str, value: &impl Serialize) -> Result<(), String> {
    let path = root.join(name);
    let temporary = crate::project_storage::unique_sibling_temporary_path(&path, "file-effect")?;
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temporary)
            .map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut file, value).map_err(|e| e.to_string())?;
        file.write_all(b"\n").map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        fs::hard_link(&temporary, &path).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        fs::File::open(root)
            .and_then(|d| d.sync_all())
            .map_err(|e| e.to_string())?;
        Ok(())
    })();
    let _ = fs::remove_file(temporary);
    result
}
impl Journal {
    pub fn begin(
        root: &Path,
        request_id: String,
        document_sha256: String,
        request: crate::assistant::file_operations::Request,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        check(cancel)?;
        request.validate()?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(root).map_err(|e| e.to_string())?;
        if !fs::symlink_metadata(root)
            .map_err(|e| e.to_string())?
            .is_dir()
        {
            return Err("File journal must be a directory".into());
        }
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|e| e.to_string())?;
        let id = random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let journal = Self {
            root: root.into(),
            intent: Intent {
                id,
                request_id,
                document_sha256,
                request,
            },
        };
        write_new(
            root,
            &format!("{}.intent.json", journal.intent.id),
            &journal.intent,
        )?;
        check(cancel)?;
        Ok(journal)
    }
    pub fn finish(&self, result: &Result<serde_json::Value, String>) -> Result<(), String> {
        // Cancellation after publication must not prevent recording its receipt.
        write_new(
            &self.root,
            &format!("{}.result.json", self.intent.id),
            &serde_json::json!({"id":self.intent.id,"result":result}),
        )
    }
    pub fn id(&self) -> &str {
        &self.intent.id
    }
}
fn read_record(path: &Path) -> Option<Vec<u8>> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.is_file() || metadata.len() > 131072 {
        return None;
    }
    let mut data = vec![];
    fs::File::open(path)
        .ok()?
        .take(131073)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() > 131072 {
        return None;
    }
    Some(data)
}
pub(super) fn inspect(
    root: &Path,
    document_sha256: &str,
    offset: usize,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<serde_json::Value, String> {
    check(cancel)?;
    if !root.exists() {
        return Ok(serde_json::json!({"total":0,"items":[]}));
    }
    if !fs::symlink_metadata(root)
        .map_err(|e| e.to_string())?
        .is_dir()
    {
        return Err("Invalid journal directory".into());
    }
    let mut paths = fs::read_dir(root)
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
        let intent = read_record(&path).and_then(|b| serde_json::from_slice::<Intent>(&b).ok());
        let Some(intent) = intent else {
            items
                .push(serde_json::json!({"status":"uncertain","reason":"Invalid intent metadata"}));
            continue;
        };
        if intent.document_sha256 != document_sha256 {
            continue;
        }
        if intent.id.len() != 32 || !intent.id.bytes().all(|b| b.is_ascii_hexdigit()) {
            items.push(
                serde_json::json!({"status":"uncertain","reason":"Invalid journal identity"}),
            );
            continue;
        }
        let result = read_record(&root.join(format!("{}.result.json", intent.id)))
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
        let valid = result.filter(|v| {
            v["id"] == intent.id
                && (v["result"].get("Err").is_some_and(|e| e.is_string())
                    || v["result"].get("Ok").is_some_and(|r| {
                        r["path"].as_str() == Some(intent.request.path())
                            && matches!(r["kind"].as_str(), Some("saved_project" | "exported_svg"))
                    }))
        });
        let status = match valid.as_ref() {
            Some(v) if v["result"].get("Ok").is_some() => "completed_historically",
            Some(_) => "worker_failed",
            None => "uncertain",
        };
        items.push(serde_json::json!({"intent":intent,"status":status,"terminal":valid}));
    }
    items.extend(external::items(root, document_sha256, cancel)?);
    let total = items.len();
    let items = items
        .into_iter()
        .skip(offset)
        .take(limit)
        .collect::<Vec<_>>();
    Ok(
        serde_json::json!({"total":total,"items":items,"instruction":"Historical observations only. Uncertain effects must be inspected; never replay automatically. Completion does not prove destination freshness."}),
    )
}
/// Verify retained observations before starting document-only continuation.
/// Never recreate, replace or repair an output here.
pub(super) fn verify_completed(
    root: Option<&Path>,
    steps: &[crate::assistant::recovery::CompletedStep],
    preferences: Option<&super::chat_preferences::Snapshot>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    use crate::assistant::{application::ApplicationStep, file_operations::Request};
    use sha2::{Digest, Sha256};
    check(cancel)?;
    let mut checked = std::collections::HashSet::new();
    for step in steps.iter().rev() {
        check(cancel)?;
        if !step.supports_document_recovery() {
            return Err("This completed workflow has no supported recovery proof".into());
        }
        let Some(id) = step.file_journal_id() else {
            continue;
        };
        let root = root.ok_or("File-effect recovery storage is unavailable")?;
        if crate::assistant::recovery::effects::is_external(step) {
            external::verify(root, step, preferences, &mut checked, cancel)?;
            continue;
        }
        if !fs::symlink_metadata(root)
            .map_err(|e| e.to_string())?
            .is_dir()
        {
            return Err("Invalid file-effect journal directory".into());
        }
        let intent: Intent = serde_json::from_slice(
            &read_record(&root.join(format!("{id}.intent.json")))
                .ok_or("File-effect intent is missing or invalid")?,
        )
        .map_err(|_| "Invalid file-effect intent")?;
        let [ApplicationStep::FileOperation { request }] = step.operations.as_slice() else {
            return Err("Invalid file-effect request".into());
        };
        if intent.id != id
            || intent.request_id != step.request_id
            || intent.request != *request
            || intent.document_sha256.len() != 64
            || !intent
                .document_sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        {
            return Err("Recovered file effect does not match its recorded intent".into());
        }
        let terminal: serde_json::Value = serde_json::from_slice(
            &read_record(&root.join(format!("{id}.result.json")))
                .ok_or("File-effect result is missing or uncertain")?,
        )
        .map_err(|_| "Invalid file-effect result")?;
        let mut receipt = step
            .file_result
            .clone()
            .ok_or("Missing recovered file receipt")?;
        receipt
            .as_object_mut()
            .ok_or("Malformed file receipt")?
            .remove("journal");
        if terminal["id"] != id || terminal["result"]["Ok"] != receipt {
            return Err("Recovered file receipt does not match the actual recorded result".into());
        }
        // Later writes in this same verified ledger supersede earlier bytes.
        if !checked.insert(request.path().to_owned()) {
            continue;
        }
        let path = Path::new(request.path());
        let current = crate::plan_export::DestinationReview::capture(path.into(), true)?;
        if !current.is_replacement() {
            return Err("A completed file is missing; recovery will not recreate it".into());
        }
        match request {
            Request::SaveProject { .. } => {
                let loaded = crate::project_storage::load(path, cancel)?;
                if crate::assistant::recovery::digest(&loaded.document, cancel)?
                    != intent.document_sha256
                {
                    return Err(
                        "A saved project changed since the recorded effect; recovery stopped"
                            .into(),
                    );
                }
            }
            Request::ExportSvg { .. } => {
                let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
                let mut hash = Sha256::new();
                let mut chunk = [0u8; 65536];
                loop {
                    check(cancel)?;
                    let count = file.read(&mut chunk).map_err(|e| e.to_string())?;
                    if count == 0 {
                        break;
                    }
                    hash.update(&chunk[..count]);
                }
                if receipt["sha256"].as_str() != Some(format!("{:x}", hash.finalize()).as_str()) {
                    return Err(
                        "An exported SVG changed since the recorded effect; recovery stopped"
                            .into(),
                    );
                }
            }
            _ => return Err("This file workflow cannot be recovered".into()),
        }
        current.validate_current()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn begin(root: &Path) -> Journal {
        Journal::begin(
            root,
            "request".into(),
            "a".repeat(64),
            crate::assistant::file_operations::Request::SaveProject {
                path: root.join("explicit.spark").to_str().unwrap().to_owned(),
                overwrite: false,
            },
            &AtomicBool::new(false),
        )
        .unwrap()
    }
    #[test]
    fn crash_gap_and_corrupt_terminal_stay_uncertain_without_any_output_or_replay() {
        let dir = tempfile::tempdir().unwrap();
        let j = begin(dir.path());
        let c = AtomicBool::new(false);
        assert_eq!(
            inspect(dir.path(), &"a".repeat(64), 0, 10, &c).unwrap()["items"][0]["status"],
            "uncertain"
        );
        fs::write(
            dir.path().join(format!("{}.result.json", j.id())),
            b"interrupted",
        )
        .unwrap();
        assert_eq!(
            inspect(dir.path(), &"a".repeat(64), 0, 10, &c).unwrap()["items"][0]["status"],
            "uncertain"
        );
    }
    #[test]
    fn terminal_records_are_immutable_and_survive_reload_and_paging() {
        let dir = tempfile::tempdir().unwrap();
        let a = begin(dir.path());
        let b = begin(dir.path());
        assert_ne!(a.id(), b.id());
        a.finish(&Ok(
            serde_json::json!({"kind":"saved_project","path":dir.path().join("explicit.spark")}),
        ))
        .unwrap();
        assert!(a.finish(&Err("replace receipt".into())).is_err());
        b.finish(&Err("worker failed".into())).unwrap();
        let state = inspect(dir.path(), &"a".repeat(64), 0, 10, &AtomicBool::new(false)).unwrap();
        assert_eq!(state["total"], 2);
        let status = state["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["status"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert!(status.contains(&"completed_historically"));
        assert!(status.contains(&"worker_failed"));
        assert_eq!(
            inspect(dir.path(), &"a".repeat(64), 1, 1, &AtomicBool::new(false)).unwrap()["items"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    #[test]
    fn cancellation_and_other_document_do_not_create_or_disclose_effects() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("journal");
        let result = Journal::begin(
            &root,
            "request".into(),
            "a".repeat(64),
            crate::assistant::file_operations::Request::SaveProject {
                path: root.join("explicit.spark").to_str().unwrap().to_owned(),
                overwrite: false,
            },
            &AtomicBool::new(true),
        );
        assert!(result.is_err());
        assert!(!root.exists());
        let _j = begin(&root);
        assert_eq!(
            inspect(&root, &"b".repeat(64), 0, 20, &AtomicBool::new(false)).unwrap()["total"],
            0
        );
    }
    #[test]
    fn mismatched_receipt_or_post_publication_storage_failure_is_never_confirmed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("journal");
        let j = begin(&root);
        j.finish(&Ok(
            serde_json::json!({"kind":"saved_project","path":root.join("different.spark")}),
        ))
        .unwrap();
        assert_eq!(
            inspect(&root, &"a".repeat(64), 0, 20, &AtomicBool::new(false)).unwrap()["items"][0]
                ["status"],
            "uncertain"
        );
        let j = begin(&root);
        let output = dir.path().join("already-published");
        fs::write(&output, b"published output").unwrap();
        fs::rename(&root, dir.path().join("retained-intents")).unwrap();
        assert!(j
            .finish(&Ok(
                serde_json::json!({"kind":"saved_project","path":root.join("explicit.spark")})
            ))
            .is_err());
        assert_eq!(fs::read(&output).unwrap(), b"published output");
    }
    fn completed(
        journal: &Journal,
        request: crate::assistant::file_operations::Request,
        mut result: serde_json::Value,
    ) -> crate::assistant::recovery::CompletedStep {
        journal.finish(&Ok(result.clone())).unwrap();
        result["journal"] = serde_json::json!({"id":journal.id(),"recorded":true});
        crate::assistant::recovery::CompletedStep {
            file_result: Some(result),
            fingerprint: None,
            request_id: "request".into(),
            actions: vec![],
            operations: vec![
                crate::assistant::application::ApplicationStep::FileOperation { request },
            ],
            source_revision: 1,
            resulting_revision: 1,
            changed: false,
            created_object_ids: vec![],
            removed_object_ids: vec![],
            exported: None,
        }
    }
    #[test]
    fn svg_recovery_checks_content_cancel_and_superseding_writes_without_replay() {
        use crate::assistant::file_operations::Request;
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("journal");
        let target = dir.path().join("output.svg");
        let cancel = AtomicBool::new(false);
        let mut steps = vec![];
        for content in [b"first SVG".as_slice(), b"second SVG".as_slice()] {
            let request = Request::ExportSvg {
                path: target.to_string_lossy().into_owned(),
                overwrite: true,
            };
            let j = Journal::begin(
                &root,
                "request".into(),
                "a".repeat(64),
                request.clone(),
                &cancel,
            )
            .unwrap();
            std::fs::write(&target, content).unwrap();
            steps.push(completed(&j,request,serde_json::json!({"kind":"exported_svg","path":target,"sha256":format!("{:x}",Sha256::digest(content))})));
        }
        verify_completed(Some(&root), &steps, None, &cancel).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"second SVG");
        assert!(verify_completed(Some(&root), &steps, None, &AtomicBool::new(true)).is_err());
        let last = steps.last().unwrap().file_journal_id().unwrap().to_owned();
        std::fs::remove_file(root.join(format!("{last}.result.json"))).unwrap();
        assert!(verify_completed(Some(&root), &steps, None, &cancel).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"second SVG");
    }
}
