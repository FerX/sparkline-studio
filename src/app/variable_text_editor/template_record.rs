//! Explicit save-only document records. Geometry publication stays in the parent.
use super::*;
use std::sync::{atomic::Ordering, Arc};

pub(super) struct SaveJob {
    receiver: mpsc::Receiver<Result<PersistedVariableTemplate, String>>,
    revision: u64,
    generation: u64,
    pub(super) cancel: Arc<AtomicBool>,
}
impl Drop for SaveJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

pub(super) use crate::variable_text::publication::new_identity;

pub(super) fn review_source(
    doc: &Document,
    revision: u64,
    editor: &VariableTextEditor,
) -> Result<Option<PersistedVariableTemplate>, String> {
    if editor.revision != revision {
        return Err("The document changed. Reopen Variable data and review again.".into());
    }
    if !doc
        .pages
        .iter()
        .any(|page| page.id == editor.template_page_id && page.job_id == doc.active_job)
    {
        return Err("The variable template belongs to another Job. Reopen it from its Job.".into());
    }
    let saved = editor
        .persisted_id
        .as_deref()
        .and_then(|id| doc.variable_templates.iter().find(|saved| saved.id == id))
        .cloned();
    if editor.persisted_id.is_some() {
        if !saved.as_ref().is_some_and(|saved| {
            // Reopening and saving share the exact snapshot after validation.
            let shared_snapshot = Arc::ptr_eq(&saved.source_snapshots, &editor.sources)
                && saved.template_fingerprint == editor.source_fingerprint;
            Some(saved.template_fingerprint) == editor.saved_source_fingerprint
                && (shared_snapshot
                    || template_fingerprint(&editor.sources).ok()
                        == Some(editor.source_fingerprint))
        }) {
            return Err(
                "Saved template changed or was detached. Reopen Variable data and review again."
                    .into(),
            );
        }
    } else {
        let current = editor
            .sources
            .iter()
            .filter_map(|source| {
                doc.objects
                    .iter()
                    .find(|object| object.id == source.id)
                    .cloned()
            })
            .collect::<Vec<_>>();
        if current.len() != editor.sources.len()
            || template_fingerprint(&current).ok() != Some(editor.source_fingerprint)
        {
            return Err("Template artwork changed. Reopen Variable data and review again.".into());
        }
    }
    Ok(saved)
}

impl Studio {
    pub(super) fn start_variable_save(&mut self) {
        let Some(editor) = &mut self.variable_text_editor else {
            return;
        };
        if editor.input.pending
            || editor.input.job.is_some()
            || editor.save_job.is_some()
            || editor.job.is_some()
            || editor.source_refresh_job.is_some()
        {
            return;
        }
        if editor.parsed_literal != Some(literal_fingerprint(&editor.raw_data, editor.delimiter)) {
            editor.error = Some("Read and confirm the current data before saving.".into());
            return;
        }
        let saved = match review_source(&self.doc, self.revision, editor) {
            Ok(saved) => saved,
            Err(error) => {
                editor.error = Some(error);
                return;
            }
        };
        let Some(dataset) = editor.effective_dataset() else {
            editor.error = Some("Choose an available quantity field before saving.".into());
            return;
        };
        let bindings = editor.effective_bindings();
        let id = match saved
            .as_ref()
            .map(|saved| Ok(saved.id.clone()))
            .unwrap_or_else(|| new_identity(&self.doc))
        {
            Ok(id) => id,
            Err(error) => {
                editor.error = Some(error);
                return;
            }
        };
        let record = PersistedVariableTemplate {
            schema: VARIABLE_SCHEMA,
            id,
            template_page_id: editor.template_page_id,
            source_object_ids: editor.sources.iter().map(|source| source.id).collect(),
            source_snapshots: Arc::clone(&editor.sources),
            template_fingerprint: editor.source_fingerprint,
            dataset: Arc::new(dataset),
            bindings: Arc::new(bindings),
            layout: editor.layout,
            generated_page_ids: saved
                .as_ref()
                .map(|saved| saved.generated_page_ids.clone())
                .unwrap_or_default(),
            generated_object_ids: saved
                .as_ref()
                .map(|saved| saved.generated_object_ids.clone())
                .unwrap_or_default(),
            generated_definition_fingerprint: saved
                .as_ref()
                .and_then(|saved| saved.generated_definition_fingerprint),
            generated_value_fingerprints: saved
                .as_ref()
                .map(|saved| saved.generated_value_fingerprints.clone())
                .unwrap_or_default(),
            detached_item_keys: saved
                .as_ref()
                .map(|saved| saved.detached_item_keys.clone())
                .unwrap_or_default(),
            generated: saved
                .as_ref()
                .map(|saved| saved.generated.clone())
                .unwrap_or_else(|| Arc::new(Vec::new())),
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if stop.load(Ordering::Acquire) {
                    return Err("Data save cancelled".into());
                }
                let validated = record.validate_cancel(&stop);
                if stop.load(Ordering::Acquire) {
                    Err("Data save cancelled".into())
                } else {
                    validated
                        .map(|()| record)
                        .map_err(|error| error.to_string())
                }
            }))
            .unwrap_or_else(|_| Err("Data save stopped unexpectedly. Review and retry.".into()));
            let _ = sender.send(result);
        });
        editor.error = None;
        editor.feedback = None;
        editor.save_job = Some(SaveJob {
            receiver,
            revision: self.revision,
            generation: editor.generation,
            cancel,
        });
    }

    pub(super) fn poll_variable_save(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.variable_text_editor.take() else {
            return;
        };
        let Some(job) = editor.save_job.take() else {
            self.variable_text_editor = Some(editor);
            return;
        };
        if job.cancel.load(Ordering::Acquire)
            || job.revision != self.revision
            || job.generation != editor.generation
        {
            editor.error = Some("Data changed while saving. Review and save again.".into());
            self.variable_text_editor = Some(editor);
            return;
        }
        match job.receiver.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                editor.save_job = Some(job);
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                editor.error =
                    Some("Data save stopped unexpectedly. The project is unchanged.".into())
            }
            Ok(result) => {
                if job.cancel.load(Ordering::Acquire)
                    || job.revision != self.revision
                    || job.generation != editor.generation
                {
                    editor.error = Some("Data changed while saving. Review and save again.".into());
                } else if let Err(error) = review_source(&self.doc, self.revision, &editor) {
                    editor.error = Some(error);
                } else {
                    match result {
                        Err(error) => editor.error = Some(error),
                        Ok(record) => {
                            let id = record.id.clone();
                            if self
                                .doc
                                .variable_templates
                                .iter()
                                .any(|saved| saved.id == id)
                                && editor.persisted_id.as_ref() != Some(&id)
                            {
                                editor.error=Some("A different saved template owns this identity. Nothing was changed.".into());
                                self.variable_text_editor = Some(editor);
                                return;
                            }
                            let before = self.doc.clone();
                            if let Some(index) = self
                                .doc
                                .variable_templates
                                .iter()
                                .position(|saved| saved.id == id)
                            {
                                self.doc.variable_templates[index] = record;
                            } else {
                                self.doc.variable_templates.push(record);
                            }
                            if self.doc == before || self.commit_change(before) {
                                editor.revision = self.revision;
                                editor.saved_source_fingerprint = Some(editor.source_fingerprint);
                                editor.persisted_id = Some(id.clone());
                                editor.saved_template_choice = Some(id);
                                let locale = super::super::localization::locale_for_preference(
                                    self.preferences.display.language,
                                );
                                if editor.close_after_save {
                                    self.notice = super::super::localization::text_for(
                                        locale,
                                        "variable.flow.model_saved",
                                    );
                                    return;
                                }
                                editor.feedback = Some(super::super::localization::text_for(
                                    locale,
                                    "variable.data_saved",
                                ));
                            } else {
                                editor.error = Some(
                                    "The data record was not saved. Review the project status."
                                        .into(),
                                );
                            }
                        }
                    }
                }
            }
        }
        self.variable_text_editor = Some(editor);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "local saved-model save latency measurement"]
    fn profile_saving_a_reopened_variable_model() {
        use std::time::{Duration, Instant};

        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let poll_save = |studio: &mut Studio| {
            let started = Instant::now();
            while studio
                .variable_text_editor
                .as_ref()
                .is_some_and(|editor| editor.save_job.is_some())
            {
                let poll_started = Instant::now();
                studio.poll_variable_save(&ctx);
                if studio
                    .variable_text_editor
                    .as_ref()
                    .is_none_or(|editor| editor.save_job.is_none())
                {
                    return poll_started.elapsed();
                }
                assert!(started.elapsed() < Duration::from_secs(20));
                std::thread::sleep(Duration::from_millis(1));
            }
            panic!("Save did not start");
        };

        studio.variable_text_editor = Some(super::super::tests::mixed_editor(&mut studio));
        studio.start_variable_save();
        poll_save(&mut studio);
        let baseline = studio.doc.variable_templates[0].clone();
        let font_source = baseline
            .source_snapshots
            .iter()
            .find(|object| matches!(object.content_source, Some(ContentSource::Text(_))))
            .unwrap();

        for text_copies in [1, 16] {
            let mut record = baseline.clone();
            let sources = Arc::make_mut(&mut record.source_snapshots);
            for index in 1..text_copies {
                let mut source = font_source.clone();
                source.id += 10_000 + index;
                sources.push(source);
            }
            record.source_object_ids = sources.iter().map(|source| source.id).collect();
            record.template_fingerprint = template_fingerprint(sources).unwrap();
            let json_bytes = serde_json::to_vec(sources).unwrap().len();
            studio.variable_text_editor =
                Some(VariableTextEditor::from_persisted(studio.revision, &record).unwrap());
            studio.doc.variable_templates[0] = record;
            let before = studio.doc.clone();

            for run in 0..=7 {
                let started = Instant::now();
                studio.start_variable_save();
                let admission = started.elapsed();
                let completion = poll_save(&mut studio);
                let total = started.elapsed();
                let editor = studio.variable_text_editor.as_ref().unwrap();
                assert!(editor.error.is_none(), "{:?}", editor.error);
                assert!(studio.doc == before, "Repeated save changed the document");
                println!(
                    "saved_model text_copies={text_copies} json_bytes={json_bytes} run={run} admission_us={} completion_us={} total_us={} hash={:02x?}",
                    admission.as_micros(),
                    completion.as_micros(),
                    total.as_micros(),
                    studio.doc.variable_templates[0].template_fingerprint,
                );
            }
        }
    }

    #[test]
    fn pending_save_blocks_preview_and_releases_on_invalidation() {
        for mode in 0..3 {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            let mut editor = super::super::tests::mixed_editor(&mut studio);
            let (sender, receiver) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(false));
            editor.save_job = Some(SaveJob {
                receiver,
                revision: studio.revision,
                generation: editor.generation,
                cancel: stop.clone(),
            });
            editor.start_job();
            assert!(editor.job.is_none());
            if mode == 0 {
                stop.store(true, Ordering::Release);
            }
            if mode == 1 {
                studio.revision += 1;
            }
            if mode == 2 {
                editor.generation += 1;
            }
            studio.variable_text_editor = Some(editor);
            let before = studio.doc.clone();
            studio.poll_variable_save(&ctx);
            assert!(studio
                .variable_text_editor
                .as_ref()
                .unwrap()
                .save_job
                .is_none());
            assert_eq!(studio.doc, before);
            assert!(stop.load(Ordering::Acquire));
            assert!(sender.send(Err("late".into())).is_err());
        }
    }
}
