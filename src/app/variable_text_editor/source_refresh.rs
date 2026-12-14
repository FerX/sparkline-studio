//! Explicit, cancellable draft adoption of current original artwork.
use super::*;
use std::sync::{atomic::Ordering, Arc};

#[derive(Clone, Debug)]
pub(super) struct Failure {
    pub key: &'static str,
    pub detail: String,
}
impl Failure {
    fn new(key: &'static str) -> Self {
        Self {
            key,
            detail: String::new(),
        }
    }
    fn detail(detail: String) -> Self {
        Self {
            key: "variable.source.invalid",
            detail,
        }
    }
}
struct Candidate {
    sources: Vec<Object>,
    fingerprint: [u8; 32],
    batch: PreparedBatch,
}
pub(super) struct RefreshJob {
    receiver: mpsc::Receiver<Result<Candidate, Failure>>,
    revision: u64,
    generation: u64,
    cancel: Arc<AtomicBool>,
    phase: Arc<std::sync::atomic::AtomicU8>,
    started: std::time::Instant,
}
impl RefreshJob {
    pub(super) fn phase_key(&self) -> &'static str {
        match self.phase.load(Ordering::Acquire) {
            0 => "variable.source.checking",
            1 => "variable.source.preparing",
            _ => "variable.source.reviewing",
        }
    }
    pub(super) fn elapsed_seconds(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }
    pub(super) fn cancel(&self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl Drop for RefreshJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

fn gather(doc: &Document, editor: &VariableTextEditor) -> Result<Vec<Object>, Failure> {
    crate::variable_text::source_refresh::capture(
        doc,
        editor.template_page_id,
        &editor.sources,
        &editor.bindings,
        &AtomicBool::new(false),
    )
    .map_err(|error| Failure::new(error.key()))
}

impl Studio {
    pub(super) fn start_variable_source_refresh(&mut self) {
        let Some(mut editor) = self.variable_text_editor.take() else {
            return;
        };
        if editor.job.is_some() || editor.save_job.is_some() || editor.source_refresh_job.is_some()
        {
            self.variable_text_editor = Some(editor);
            return;
        }
        let admitted = template_record::review_source(&self.doc, self.revision, &editor)
            .map_err(Failure::detail)
            .and_then(|saved| saved.ok_or_else(|| Failure::new("variable.source.saved")))
            .and_then(|_| {
                if editor.parsed_literal
                    != Some(literal_fingerprint(&editor.raw_data, editor.delimiter))
                {
                    return Err(Failure::new("variable.source.read_data"));
                }
                let dataset = editor
                    .effective_dataset()
                    .ok_or_else(|| Failure::new("variable.source.read_data"))?;
                Ok((gather(&self.doc, &editor)?, dataset))
            });
        match admitted {
            Err(error) => editor.source_refresh_error = Some(error),
            Ok((sources, dataset)) => {
                // Current sources and ready output stay valid until atomic adoption.
                editor.generation = editor.generation.wrapping_add(1);
                editor.source_refresh_error = None;
                editor.error = None;
                editor.feedback = None;
                let revision = self.revision;
                let generation = editor.generation;
                let bindings = editor.effective_bindings();
                let layout = editor.layout;
                let cancel = Arc::new(AtomicBool::new(false));
                let stop = cancel.clone();
                let (sender, receiver) = mpsc::channel();
                let phase = Arc::new(std::sync::atomic::AtomicU8::new(0));
                let worker_phase = phase.clone();
                std::thread::spawn(move || {
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        if stop.load(Ordering::Acquire) {
                            return Err(Failure::new("variable.source.cancelled"));
                        }
                        let fingerprint =
                            crate::variable_text::template_fingerprint_cancel(&sources, &stop)
                                .map_err(|e| Failure::detail(e.to_string()))?;
                        worker_phase.store(1, Ordering::Release);
                        let batch = prepare_batch_cancel(
                            &sources,
                            &dataset,
                            &bindings,
                            layout,
                            &stop,
                            Some(fingerprint),
                        )
                        .map_err(|error| Failure::detail(error.to_string()))?;
                        worker_phase.store(2, Ordering::Release);
                        Ok(Candidate {
                            sources,
                            fingerprint,
                            batch,
                        })
                    }))
                    .unwrap_or_else(|_| Err(Failure::new("variable.source.stopped")));
                    let _ = sender.send(result);
                });
                editor.source_refresh_job = Some(RefreshJob {
                    receiver,
                    revision,
                    generation,
                    cancel,
                    phase,
                    started: std::time::Instant::now(),
                });
            }
        }
        self.variable_text_editor = Some(editor);
    }

    pub(super) fn cancel_variable_source_refresh(&mut self) {
        if let Some(editor) = &mut self.variable_text_editor {
            if let Some(job) = editor.source_refresh_job.take() {
                job.cancel();
                editor.source_refresh_error = Some(Failure::new("variable.source.cancelled"));
            }
        }
    }

    pub(super) fn poll_variable_source_refresh(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.variable_text_editor.take() else {
            return;
        };
        let Some(job) = editor.source_refresh_job.take() else {
            self.variable_text_editor = Some(editor);
            return;
        };
        if job.cancel.load(Ordering::Acquire)
            || job.revision != self.revision
            || job.generation != editor.generation
        {
            editor.source_refresh_error = Some(Failure::new("variable.source.stale"));
            self.variable_text_editor = Some(editor);
            return;
        }
        match job.receiver.try_recv() {
            Err(mpsc::TryRecvError::Empty) => {
                editor.source_refresh_job = Some(job);
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                editor.source_refresh_error = Some(Failure::new("variable.source.stopped"))
            }
            Ok(result) => {
                if job.cancel.load(Ordering::Acquire)
                    || job.revision != self.revision
                    || job.generation != editor.generation
                {
                    editor.source_refresh_error = Some(Failure::new("variable.source.stale"));
                } else if let Err(error) =
                    template_record::review_source(&self.doc, self.revision, &editor)
                {
                    editor.source_refresh_error = Some(Failure::detail(error));
                } else {
                    match result {
                        Err(error) => editor.source_refresh_error = Some(error),
                        Ok(candidate) => {
                            editor.bindings = candidate
                                .sources
                                .iter()
                                .filter(|source| is_bindable(source))
                                .map(|source| {
                                    let default = default_binding(source, String::new());
                                    editor
                                        .bindings
                                        .iter()
                                        .find(|binding| {
                                            binding.source_object_id == source.id
                                                && binding.kind == default.kind
                                        })
                                        .cloned()
                                        .unwrap_or(default)
                                })
                                .collect();
                            editor.sources = Arc::new(candidate.sources);
                            editor.source_fingerprint = candidate.fingerprint;
                            editor.preview_row = editor
                                .preview_row
                                .min(candidate.batch.items.len().saturating_sub(1));
                            editor.result = Some(Arc::new(candidate.batch));
                            editor.last_preview = None;
                            editor.last_page_preview = None;
                            editor.error = None;
                            editor.source_refresh_error = None;
                            editor.feedback = Some(super::super::localization::text(
                                ctx,
                                "variable.source.ready",
                            ));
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
    fn stale_refresh_releases_an_empty_live_channel_immediately() {
        for mode in 0..3 {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            let mut editor = super::super::tests::mixed_editor(&mut studio);
            let (sender, receiver) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(mode == 0));
            editor.source_refresh_job = Some(RefreshJob {
                receiver,
                revision: studio.revision,
                generation: editor.generation,
                cancel: stop.clone(),
                phase: Arc::new(std::sync::atomic::AtomicU8::new(1)),
                started: std::time::Instant::now(),
            });
            if mode == 1 {
                studio.revision += 1;
            }
            if mode == 2 {
                editor.generation += 1;
            }
            let sources = editor.sources.clone();
            studio.variable_text_editor = Some(editor);
            let before = studio.doc.clone();
            studio.poll_variable_source_refresh(&ctx);
            let editor = studio.variable_text_editor.as_ref().unwrap();
            assert!(editor.source_refresh_job.is_none());
            assert_eq!(editor.sources, sources);
            assert_eq!(studio.doc, before);
            assert!(stop.load(Ordering::Acquire));
            assert!(sender
                .send(Err(Failure::new("variable.source.cancelled")))
                .is_err());
        }
    }
}
