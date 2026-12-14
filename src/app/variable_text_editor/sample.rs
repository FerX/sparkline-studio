//! Coalesced selected-record geometry. A sample has no publication authority.
use super::*;
use std::sync::{atomic::Ordering, Arc};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(super) struct State {
    job: Option<Job>,
    due: Option<Instant>,
    pub item: Option<PreparedItem>,
    pub error: Option<PreparationFailure>,
    pub fresh: bool,
    pub blank: bool,
    row: usize,
}
struct Job {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<PreparedItem, PreparationFailure>>,
    generation: u64,
    revision: u64,
    row: usize,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl State {
    pub fn invalidate(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
        self.fresh = false;
        self.blank = false;
        self.error = None;
        self.due = Some(Instant::now() + Duration::from_millis(220));
    }
    pub fn stop(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
        self.due = None;
        self.fresh = false;
    }
    pub fn busy(&self) -> bool {
        self.job.is_some() || self.due.is_some()
    }
}
impl VariableTextEditor {
    pub(super) fn poll_sample(&mut self, ctx: &egui::Context, revision: u64) {
        if self.sample.row != self.selected_data_row {
            self.sample.row = self.selected_data_row;
            self.sample.invalidate();
        }
        if let Some(job) = self.sample.job.take() {
            match job.receiver.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    self.sample.job = Some(job);
                    ctx.request_repaint_after(Duration::from_millis(30));
                }
                reply => {
                    if !job.cancel.load(Ordering::Acquire)
                        && job.revision == revision
                        && job.generation == self.generation
                        && job.row == self.selected_data_row
                    {
                        match reply {
                            Ok(Ok(item)) => {
                                self.sample.item = Some(item);
                                self.sample.error = None;
                                self.sample.fresh = true;
                            }
                            Ok(Err(mut failure)) => {
                                if let Some((row, _)) = &mut failure.target {
                                    *row = job.row;
                                }
                                if let Some((row, _)) = &mut failure.required {
                                    *row = job.row + 1;
                                }
                                self.sample.error = Some(failure);
                                self.sample.fresh = false;
                            }
                            Err(_) => {
                                self.sample.error =
                                    Some("Sample preparation stopped unexpectedly".into());
                                self.sample.fresh = false;
                            }
                        }
                    }
                }
            }
        }
        if self.expired {
            self.sample.stop();
            return;
        }
        if self.result.is_some() {
            self.sample.stop();
            return;
        }
        if self.job.is_some()
            || self.save_job.is_some()
            || self.source_refresh_job.is_some()
            || self.input.pending
            || self.input.job.is_some()
        {
            if let Some(job) = &self.sample.job {
                job.cancel.store(true, Ordering::Release);
            }
            return;
        }
        let Some(due) = self.sample.due else { return };
        if self.sample.job.is_some() {
            return;
        }
        if due > Instant::now() {
            ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
            return;
        }
        self.sample.due = None;
        if self.parsed_literal.is_none() {
            return;
        }
        let Some(data) = &self.dataset else { return };
        let Some(row) = data.rows.get(self.selected_data_row) else {
            self.sample.blank = true;
            self.sample.item = None;
            return;
        };
        if row.values.iter().all(String::is_empty) {
            self.sample.blank = true;
            self.sample.item = None;
            self.sample.fresh = false;
            return;
        }
        let mut row = row.clone();
        row.included = true;
        row.quantity = "1".into();
        let dataset = Dataset {
            fields: data.fields.clone(),
            rows: vec![row],
            quantities: false,
        };
        let sources = self.sources.clone();
        let bindings = self.effective_bindings();
        let fingerprint = self.source_fingerprint;
        let index = self.selected_data_row;
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                // The sample is fitted only to its own bounds, never a publishable Page.
                let layout = SeriesLayout {
                    mode: DestinationMode::Matrix,
                    page_size_mm: [100_000., 100_000.],
                    rows: 1,
                    columns: 1,
                    gap_mm: [0., 0.],
                    margin_mm: 0.,
                    order: FillOrder::Rows,
                };
                let mut batch = prepare_batch_cancel(
                    &sources,
                    &dataset,
                    &bindings,
                    layout,
                    &stop,
                    Some(fingerprint),
                )?;
                let mut item = batch.items.pop().ok_or_else(|| {
                    PreparationFailure::from("Sample contains no visible artwork")
                })?;
                item.row_index = index + 1;
                Ok(item)
            }))
            .unwrap_or_else(|_| Err("Sample preparation stopped unexpectedly".into()));
            let _ = sender.send(result);
        });
        self.sample.job = Some(Job {
            cancel,
            receiver,
            generation: self.generation,
            revision,
            row: index,
        });
        ctx.request_repaint_after(Duration::from_millis(30));
    }
}
