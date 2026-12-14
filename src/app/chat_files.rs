//! Worker preparation for explicit chat file operations. No UI or final publication here.
use crate::{
    assistant::file_operations::Request,
    document::Document,
    project_storage::{self, ProjectSource},
};
use std::{
    io::Read,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

pub(super) enum Prepared {
    Inspection(serde_json::Value),
    Open(project_storage::LoadedProject),
    Save(project_storage::StagedProjectSave),
    SvgExport {
        review: crate::source_export::SvgExportReview,
        destination: crate::plan_export::DestinationReview,
        staged: crate::source_export::VerifiedSvgExport,
    },
    SvgImport {
        document: Box<Document>,
        count: usize,
        source_sha256: String,
    },
}

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("File operation cancelled".into())
    } else {
        Ok(())
    }
}
fn regular_input(path: &Path) -> Result<(), String> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Could not inspect input file: {e}"))?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err("Input must be an explicitly selected regular file".into());
    }
    Ok(())
}

pub(super) fn prepare(
    document: &Document,
    source: Option<&ProjectSource>,
    revision: u64,
    request: &Request,
    cancel: &AtomicBool,
) -> Result<Prepared, String> {
    request.validate()?;
    check(cancel)?;
    match request {
        Request::InspectProject { path } | Request::OpenProject { path } => {
            regular_input(Path::new(path))?;
            let loaded = project_storage::load(Path::new(path), cancel)?;
            check(cancel)?;
            if matches!(request, Request::OpenProject { .. }) {
                return Ok(Prepared::Open(loaded));
            }
            Ok(Prepared::Inspection(
                serde_json::json!({"path":path,"objects":loaded.document.objects.len(),"jobs":loaded.document.jobs.len(),"pages":loaded.document.pages.len(),"requires_save_as":loaded.source.requires_save_as(),"effect":"Inspected only; current document unchanged"}),
            ))
        }
        Request::SaveProject { path, overwrite } => {
            let destination =
                crate::plan_export::DestinationReview::capture(path.into(), *overwrite)?;
            Ok(Prepared::Save(project_storage::stage_save_reviewed(
                document,
                destination,
                source,
                cancel,
            )?))
        }
        Request::ExportSvg { path, overwrite } => {
            let destination =
                crate::plan_export::DestinationReview::capture(path.into(), *overwrite)?;
            let review = crate::source_export::SvgExportReview::new(revision, path.into())?;
            let staged = crate::source_export::stage_svg_export(
                Arc::new(document.clone()),
                review.clone(),
                cancel,
            )?
            .verify_for_publication(cancel)?;
            destination.validate_current()?;
            Ok(Prepared::SvgExport {
                review,
                destination,
                staged,
            })
        }
        Request::ImportSvg { path } => {
            regular_input(Path::new(path))?;
            let mut file = std::fs::File::open(path)
                .map_err(|e| e.to_string())?
                .take(crate::svg_io::MAX_SVG_BYTES as u64 + 1);
            let mut bytes = Vec::new();
            let mut chunk = [0u8; 65536];
            loop {
                check(cancel)?;
                let read = file.read(&mut chunk).map_err(|e| e.to_string())?;
                if read == 0 {
                    break;
                }
                bytes.extend_from_slice(&chunk[..read]);
            }
            if bytes.len() > crate::svg_io::MAX_SVG_BYTES {
                return Err("SVG exceeds the native import byte limit".into());
            }
            let proposal = crate::svg_io::propose(
                &bytes,
                document,
                crate::svg_io::RasterPolicy::Reject,
                Some(Path::new(path)),
            )?;
            let source_sha256 = proposal.inspection().source_sha256;
            let mut draft = document.clone();
            let count = crate::svg_io::adopt(proposal, &mut draft)?;
            check(cancel)?;
            Ok(Prepared::SvgImport {
                document: Box::new(draft),
                count,
                source_sha256,
            })
        }
    }
}

/// Worker result; only the UI owner may adopt its document/source lifecycle.
pub(super) enum Completed {
    Inspection(serde_json::Value),
    Open(project_storage::LoadedProject),
    Saved(project_storage::SaveReceipt),
    Exported(crate::source_export::SvgExportReceipt),
    Imported {
        document: Box<Document>,
        count: usize,
        source_sha256: String,
    },
}
impl Prepared {
    /// Call only after host admission; disk verification/publication stays off the UI.
    pub fn complete(self, cancel: &AtomicBool) -> Result<Completed, String> {
        check(cancel)?;
        match self {
            Self::Inspection(value) => Ok(Completed::Inspection(value)),
            Self::Open(loaded) => Ok(Completed::Open(loaded)),
            Self::Save(staged) => Ok(Completed::Saved(staged.publish(cancel)?)),
            Self::SvgExport {
                review,
                destination,
                staged,
            } => Ok(Completed::Exported(staged.publish_reviewed(
                &review,
                &destination,
                cancel,
            )?)),
            Self::SvgImport {
                document,
                count,
                source_sha256,
            } => Ok(Completed::Imported {
                document,
                count,
                source_sha256,
            }),
        }
    }
}

pub(super) enum State {
    Prepared(Prepared),
    Completed(Completed),
}

/// The chat job remains visible/cancellable while this separate worker publishes.
pub(super) struct Pending {
    outcome: Option<super::chat_job::ChatOutcome>,
    receiver: std::sync::mpsc::Receiver<Result<Published, String>>,
    cancel: Arc<AtomicBool>,
    cancel_on_drop: bool,
}
enum Published {
    File(Box<Completed>, Option<serde_json::Value>),
    Preferences(
        Box<super::chat_preferences::Prepared>,
        Option<serde_json::Value>,
    ),
    Preparation(
        Box<super::chat_preparation::Prepared>,
        Option<serde_json::Value>,
    ),
}
impl Drop for Pending {
    fn drop(&mut self) {
        if self.cancel_on_drop {
            self.cancel.store(true, Ordering::Release);
        }
    }
}
impl Pending {
    pub fn start(
        mut outcome: super::chat_job::ChatOutcome,
        cancel: Arc<AtomicBool>,
        journal_root: Option<std::path::PathBuf>,
        document: Document,
    ) -> Result<Self, String> {
        let Some(State::Prepared(prepared)) = outcome.file.take() else {
            return Err("Missing prepared file operation".into());
        };
        let request_id = outcome
            .file_request_id
            .clone()
            .ok_or("Missing file request identity")?;
        let request = match outcome.reply.operations.as_slice() {
            [crate::assistant::application::ApplicationStep::FileOperation { request }] => {
                request.clone()
            }
            _ => return Err("Missing file request".into()),
        };
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let worker_cancel = cancel.clone();
        std::thread::Builder::new()
            .name("sparkline-chat-file".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let journal=if let Some(root)=journal_root.filter(|_|matches!(request, Request::SaveProject {..} | Request::ExportSvg {..})) {
                        Some(super::chat_file_journal::Journal::begin(&root,request_id,crate::assistant::recovery::digest(&document,&worker_cancel)?,request,&worker_cancel)?)
                    } else {None};
                    let completed=prepared.complete(&worker_cancel);
                    let note=journal.map(|journal| {
                        let result=match &completed {
                            Ok(value)=>Ok(value.published_receipt().expect("Journaled native write receipt")),
                            Err(error)=>Err(error.clone()),
                        };
                        let recorded=journal.finish(&result);
                        serde_json::json!({"id":journal.id(),"recorded":recorded.is_ok(),"warning":recorded.err()})
                    });
                    completed.map(|completed|Published::File(Box::new(completed),note))
                }))
                .unwrap_or_else(|_| Err("File worker stopped unexpectedly".into()));
                let _ = sender.send(result);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            outcome: Some(outcome),
            receiver,
            cancel,
            cancel_on_drop: true,
        })
    }
    pub fn start_preferences(
        mut outcome: super::chat_job::ChatOutcome,
        cancel: Arc<AtomicBool>,
        journal_root: Option<std::path::PathBuf>,
        document: Document,
    ) -> Result<Self, String> {
        let prepared = outcome
            .preferences
            .take()
            .ok_or("Missing prepared preferences")?;
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let stop = cancel.clone();
        std::thread::Builder::new()
            .name("sparkline-chat-preferences".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let journal = journal_root
                        .map(|root| {
                            let effect = prepared
                                .journal_effect()
                                .cloned()
                                .ok_or("Missing public preference effect descriptor")?;
                            super::chat_file_journal::ExternalJournal::begin(
                                &root,
                                prepared.request_id.clone(),
                                crate::assistant::recovery::digest(&document, &stop)?,
                                effect,
                                &stop,
                            )
                        })
                        .transpose()?;
                    let result = prepared.publish(&stop);
                    let note = journal.map(|journal| {
                        journal.finish(
                            &result
                                .as_ref()
                                .map(|p| {
                                    p.external_receipt()
                                        .expect("Published preference observation")
                                })
                                .map_err(Clone::clone),
                        )
                    });
                    result.map(|mut p| {
                        if let Some(note) = &note {
                            let mut value = p.external_receipt().expect("Preference receipt");
                            value["journal"] = note.clone();
                            p.record_effect(value);
                        }
                        Published::Preferences(Box::new(p), note)
                    })
                }))
                .unwrap_or_else(|_| Err("Preferences worker stopped unexpectedly".into()));
                let _ = sender.send(result);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            outcome: Some(outcome),
            receiver,
            cancel,
            cancel_on_drop: true,
        })
    }
    pub fn start_export(
        mut outcome: super::chat_job::ChatOutcome,
        token: crate::plan_export::ExportReviewToken,
        cancel: Arc<AtomicBool>,
        journal_root: Option<std::path::PathBuf>,
        document: Document,
    ) -> Result<Self, String> {
        let prepared = outcome
            .preparation
            .take()
            .ok_or("Missing prepared export")?;
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        let stop = cancel.clone();
        std::thread::Builder::new()
            .name("sparkline-chat-export".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let journal = journal_root
                        .map(|root| {
                            super::chat_file_journal::ExternalJournal::begin(
                                &root,
                                prepared.request_id.clone(),
                                crate::assistant::recovery::digest(&document, &stop)?,
                                prepared.journal_effect()?,
                                &stop,
                            )
                        })
                        .transpose()?;
                    let result = prepared.publish_export(token, &stop);
                    let note = journal.map(|journal| {
                        journal.finish(
                            &result
                                .as_ref()
                                .map(|p| {
                                    p.external_receipt().expect("Published export observation")
                                })
                                .map_err(Clone::clone),
                        )
                    });
                    result.map(|mut p| {
                        if let Some(note) = &note {
                            let mut value = p.external_receipt().expect("Export receipt");
                            value["journal"] = note.clone();
                            p.record_effect(value);
                        }
                        Published::Preparation(Box::new(p), note)
                    })
                }))
                .unwrap_or_else(|_| Err("Export worker stopped unexpectedly".into()));
                let _ = sender.send(result);
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            outcome: Some(outcome),
            receiver,
            cancel,
            cancel_on_drop: true,
        })
    }
    pub fn poll(&mut self) -> Option<Result<super::chat_job::ChatOutcome, String>> {
        match self.receiver.try_recv() {
            Ok(result) => {
                self.cancel_on_drop = false;
                Some(result.map(|published| {
                    let mut outcome = self.outcome.take().expect("Publication adopted once");
                    match published {
                        Published::File(completed, journal) => {
                            outcome.file = Some(State::Completed(*completed));
                            outcome.file_journal = journal;
                        }
                        Published::Preferences(prepared, note) => {
                            outcome.preferences = Some(*prepared);
                            outcome.file_journal = note;
                        }
                        Published::Preparation(prepared, note) => {
                            outcome.preparation = Some(*prepared);
                            outcome.file_journal = note;
                        }
                    }
                    outcome
                }))
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some(Err("File worker disconnected".into()))
            }
        }
    }
}

pub(super) fn read(
    document: &Document,
    source: Option<&ProjectSource>,
    journal: Option<&Path>,
    read: &crate::assistant::chat::SceneRead,
    cancel: &AtomicBool,
) -> Result<serde_json::Value, String> {
    read.validate()?;
    let effects = journal
        .filter(|_| read.query == "file_effects")
        .map(|root| {
            super::chat_file_journal::inspect(
                root,
                &crate::assistant::recovery::digest(document, cancel)?,
                read.offset,
                read.limit,
                cancel,
            )
        })
        .transpose()?;
    Ok(serde_json::json!({
        "file_effect_journal":effects,
        "current_project_path": source.map(|s| s.path.to_string_lossy()),
        "requires_save_as": source.is_some_and(ProjectSource::requires_save_as),
        "operations": ["inspect_project", "open_project", "save_project", "import_svg", "export_svg"],
        "instructions": "To inspect opt-in historical file effects for this exact drawing use file_io query:file_effects, offset and limit. Missing/corrupt terminal observations are uncertain, never replay authority. Use a standalone file_operation. Paths must be absolute and explicitly supplied in user messages; save_project and inspect_project may also use current_project_path. For an unsaved project ask for a path. overwrite must express replacement intent. Do not auto-save before Open: opening replaces the current project, resets Undo and ends this exchange. SVG export uses native active artwork/page semantics and reports omitted references; it is not a multi-page project backup. Import uses native SVG validation and rejects unsupported content. Wait for the actual host receipt before claiming success."
    }))
}

impl Completed {
    /// Actual external publication, retained even if continuation is rejected.
    pub fn published_receipt(&self) -> Option<serde_json::Value> {
        use serde_json::json;
        match self {
            Self::Saved(r) => Some(
                json!({"kind":"saved_project","path":r.source.path.to_string_lossy(),"unique_assets":r.unique_assets,"stored_asset_bytes":r.stored_asset_bytes}),
            ),
            Self::Exported(r) => Some(
                json!({"kind":"exported_svg","path":r.path.to_string_lossy(),"sha256":r.summary.svg_sha256,"bytes":r.summary.byte_len,"omitted_reference_count":r.summary.omitted_reference_count}),
            ),
            _ => None,
        }
    }
}

pub(super) fn receipt_message(ctx: &eframe::egui::Context, value: &serde_json::Value) -> String {
    let kind = value["kind"].as_str().unwrap_or("inspected_project");
    let mut message = super::localization::text_with(
        ctx,
        &format!("chat.file.{kind}"),
        &[
            ("path", value["path"].as_str().unwrap_or("").to_owned()),
            ("count", value["objects"].to_string()),
            ("omitted", value["omitted_reference_count"].to_string()),
        ],
    );
    if value["journal"]["recorded"] == false {
        message.push('\n');
        message.push_str(&super::localization::text(
            ctx,
            "chat.file.recovery_unavailable",
        ));
    }
    message
}

impl super::Studio {
    /// Caller validates epoch/revision/editor state before document adoption.
    pub(super) fn adopt_chat_file(
        &mut self,
        ctx: &eframe::egui::Context,
        completed: Completed,
    ) -> Result<(serde_json::Value, bool), String> {
        use serde_json::json;
        let published = completed.published_receipt();
        match completed {
            Completed::Inspection(value) => Ok((value, false)),
            Completed::Open(loaded) => {
                let path = loaded.source.path.to_string_lossy().into_owned();
                self.adopt_project(loaded.document, Some(loaded.source));
                Ok((
                    json!({"kind":"opened_project","path":path,"objects":self.doc.objects.len(),"previous_exchange_ended":true}),
                    true,
                ))
            }
            Completed::Saved(receipt) => {
                self.adopt_current_project_save(ctx, receipt);
                Ok((published.expect("Published save receipt"), false))
            }
            Completed::Exported(_) => Ok((published.expect("Published export receipt"), false)),
            Completed::Imported {
                document,
                count,
                source_sha256,
            } => {
                self.publish_assistant_document(*document, None)
                    .map_err(|e| e.to_string())?;
                Ok((
                    json!({"kind":"imported_svg","objects":count,"source_sha256":source_sha256}),
                    false,
                ))
            }
        }
    }

    /// A disk effect already happened; cancellation cannot erase that fact or
    /// mark a newer in-memory document saved. Preserve the receipt before retry.
    pub(super) fn record_stale_chat_file(
        &mut self,
        ctx: &eframe::egui::Context,
        job: &mut super::chat_job::ChatJob,
        outcome: &super::chat_job::ChatOutcome,
    ) {
        let recovery_warning = if outcome
            .file_journal
            .as_ref()
            .is_some_and(|note| note["recorded"] == false)
        {
            format!(
                "\n{}",
                super::localization::text(ctx, "chat.effect_recovery_unavailable")
            )
        } else {
            String::new()
        };
        if let Some(prepared) = outcome.preferences.as_ref() {
            if let Some(value) = prepared.published_receipt() {
                self.chat.conversations[self.chat.active].messages.push(
                    crate::assistant::chat::ChatMessage {
                        role: crate::assistant::chat::ChatRole::Result,
                        text: format!(
                            "{}{}",
                            super::localization::text(ctx, "chat.preferences_saved_stale"),
                            recovery_warning
                        ),
                    },
                );
                if let Ok(mut task) = job.work.task.lock() {
                    task.acknowledge(prepared.request_id.clone());
                }
                job.completed.push(super::chat_job::ChatCompletedStep {
                    file_result: Some(prepared.recorded_effect().cloned().unwrap_or_else(
                        || serde_json::json!({"kind":"saved_preferences","settings":value}),
                    )),
                    fingerprint: None,
                    exported: None,
                    request_id: prepared.request_id.clone(),
                    actions: vec![],
                    operations: outcome.reply.operations.clone(),
                    source_revision: job.revision,
                    resulting_revision: job.revision,
                    changed: false,
                    created_object_ids: vec![],
                    removed_object_ids: vec![],
                });
                job.committed_steps += 1;
                self.chat.history.changed();
            }
            return;
        }
        if let Some(prepared) = outcome.preparation.as_ref() {
            if let Some(value) = prepared.published_receipt() {
                self.chat.conversations[self.chat.active].messages.push(
                    crate::assistant::chat::ChatMessage {
                        role: crate::assistant::chat::ChatRole::Result,
                        text: format!(
                            "{}{}",
                            super::localization::text_with(
                                ctx,
                                "chat.export_saved_stale",
                                &[("path", value.path.clone())]
                            ),
                            recovery_warning
                        ),
                    },
                );
                if let Ok(mut task) = job.work.task.lock() {
                    task.acknowledge(prepared.request_id.clone());
                }
                job.completed.push(super::chat_job::ChatCompletedStep {
                    file_result: prepared.recorded_effect().cloned(),
                    fingerprint: None,
                    exported: Some(value.clone()),
                    request_id: prepared.request_id.clone(),
                    actions: vec![],
                    operations: outcome.reply.operations.clone(),
                    source_revision: job.revision,
                    resulting_revision: job.revision,
                    changed: false,
                    created_object_ids: vec![],
                    removed_object_ids: vec![],
                });
                job.committed_steps += 1;
                self.chat.history.changed();
            }
            return;
        }
        let Some(State::Completed(completed)) = &outcome.file else {
            return;
        };
        let Some(mut value) = completed.published_receipt() else {
            return;
        };
        if let Some(journal) = &outcome.file_journal {
            value["journal"] = journal.clone();
        }
        let Some(request_id) = &outcome.file_request_id else {
            return;
        };
        self.chat.conversations[self.chat.active].messages.push(
            crate::assistant::chat::ChatMessage {
                role: crate::assistant::chat::ChatRole::Result,
                text: receipt_message(ctx, &value),
            },
        );
        if let Ok(mut task) = job.work.task.lock() {
            task.acknowledge(request_id.clone());
        }
        job.completed.push(super::chat_job::ChatCompletedStep {
            file_result: Some(value),
            fingerprint: None,
            exported: None,
            request_id: request_id.clone(),
            actions: vec![],
            operations: outcome.reply.operations.clone(),
            source_revision: job.revision,
            resulting_revision: job.revision,
            changed: false,
            created_object_ids: vec![],
            removed_object_ids: vec![],
        });
        job.committed_steps += 1;
        self.chat.history.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_prepare_is_inert_then_save_inspect_and_open_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roundtrip.sparkline");
        let name = path.to_string_lossy().into_owned();
        let document = Document::default();
        let cancel = AtomicBool::new(false);
        let staged = prepare(
            &document,
            None,
            0,
            &Request::SaveProject {
                path: name.clone(),
                overwrite: false,
            },
            &cancel,
        )
        .unwrap();
        assert!(!path.exists());
        let Completed::Saved(saved) = staged.complete(&cancel).unwrap() else {
            panic!("save receipt")
        };
        assert!(path.exists());
        let inspected = prepare(
            &document,
            None,
            0,
            &Request::InspectProject { path: name.clone() },
            &cancel,
        )
        .unwrap()
        .complete(&cancel)
        .unwrap();
        let Completed::Inspection(info) = inspected else {
            panic!("inspection receipt")
        };
        assert_eq!(info["objects"], document.objects.len());
        let opened = prepare(
            &document,
            None,
            0,
            &Request::OpenProject { path: name.clone() },
            &cancel,
        )
        .unwrap()
        .complete(&cancel)
        .unwrap();
        let Completed::Open(opened) = opened else {
            panic!("open receipt")
        };
        assert_eq!(opened.document, saved.document);
        assert!(prepare(
            &document,
            None,
            0,
            &Request::SaveProject {
                path: name,
                overwrite: false
            },
            &cancel
        )
        .is_err());
    }

    #[test]
    fn cancelled_file_publication_and_competing_creation_preserve_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("destination.sparkline");
        let request = Request::SaveProject {
            path: path.to_string_lossy().into_owned(),
            overwrite: false,
        };
        let cancel = AtomicBool::new(false);
        let staged = prepare(&Document::default(), None, 0, &request, &cancel).unwrap();
        cancel.store(true, Ordering::Release);
        assert!(staged.complete(&cancel).is_err());
        assert!(!path.exists());
        cancel.store(false, Ordering::Release);
        let staged = prepare(&Document::default(), None, 0, &request, &cancel).unwrap();
        std::fs::write(&path, b"concurrent writer").unwrap();
        assert!(staged.complete(&cancel).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"concurrent writer");
    }

    #[test]
    fn svg_import_is_private_and_export_has_verified_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("source.svg");
        std::fs::write(&input, br#"<svg xmlns="http://www.w3.org/2000/svg" width="30mm" height="20mm" viewBox="0 0 30 20"><rect x="2" y="3" width="10" height="5"/></svg>"#).unwrap();
        let document = Document::default();
        let before = document.clone();
        let cancel = AtomicBool::new(false);
        let imported = prepare(
            &document,
            None,
            0,
            &Request::ImportSvg {
                path: input.to_string_lossy().into_owned(),
            },
            &cancel,
        )
        .unwrap()
        .complete(&cancel)
        .unwrap();
        assert_eq!(document, before);
        let Completed::Imported {
            document: draft,
            count,
            ..
        } = imported
        else {
            panic!("import receipt")
        };
        assert_eq!(count, 1);
        assert_eq!(draft.objects.len(), document.objects.len() + 1);
        let output = dir.path().join("result.svg");
        let staged = prepare(
            &draft,
            None,
            1,
            &Request::ExportSvg {
                path: output.to_string_lossy().into_owned(),
                overwrite: false,
            },
            &cancel,
        )
        .unwrap();
        assert!(!output.exists());
        let Completed::Exported(receipt) = staged.complete(&cancel).unwrap() else {
            panic!("export receipt")
        };
        assert_eq!(receipt.path, output);
        assert_eq!(
            receipt.summary.byte_len as usize,
            std::fs::read(&output).unwrap().len()
        );
    }
}
