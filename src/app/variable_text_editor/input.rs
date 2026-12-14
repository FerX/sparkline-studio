//! Bounded column input commands on immutable snapshots; adoption stays in the editor.
use super::*;
use std::sync::{atomic::Ordering, Arc};
use std::time::Instant;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Mode {
    List,
    Sequence,
    #[default]
    Table,
}

pub(super) struct State {
    pub mode: Mode,
    pub list: String,
    pub field: Option<String>,
    pub pending: bool,
    pub due: Option<Instant>,
    pub job: Option<Job>,
    pub snapshot: Option<Arc<Dataset>>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            mode: Mode::Table,
            list: String::new(),
            field: None,
            pending: false,
            due: None,
            job: None,
            snapshot: None,
        }
    }
}
pub(super) use crate::variable_text::data_input::Values;
struct Candidate {
    dataset: Dataset,
    inverse: data_history::Change,
}
struct Reply {
    original: Arc<Dataset>,
    result: Result<Candidate, String>,
}
pub(super) struct Job {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Reply>,
    revision: u64,
    generation: u64,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

fn prepare(
    dataset: Dataset,
    field: &str,
    input: Values,
    cancel: &AtomicBool,
) -> Result<Candidate, String> {
    let prepared = crate::variable_text::data_input::prepare(dataset, field, input, cancel)?;
    let inverse = match prepared.inverse {
        crate::variable_text::data_input::Inverse::Cells { old, old_rows } => {
            data_history::Change::Cells { old, old_rows }
        }
        crate::variable_text::data_input::Inverse::ListColumn {
            old,
            old_rows,
            removed,
        } => data_history::Change::ListColumn {
            old,
            old_rows,
            removed,
        },
    };
    Ok(Candidate {
        dataset: prepared.dataset,
        inverse,
    })
}

impl VariableTextEditor {
    pub(super) fn start_input(&mut self, values: Values) {
        if self.expired || self.input.job.is_some() {
            return;
        }
        let Some(dataset) = self.dataset.take() else {
            return;
        };
        let field = self
            .input
            .field
            .clone()
            .or_else(|| dataset.fields.first().map(|f| f.id.clone()));
        let Some(field) = field else {
            self.dataset = Some(dataset);
            return;
        };
        self.mark_changed();
        self.input.pending = true;
        self.input.due = None;
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        let original = Arc::new(dataset);
        self.input.snapshot = Some(original.clone());
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if stop.load(Ordering::Acquire) {
                    Err("Input cancelled".into())
                } else {
                    prepare((*original).clone(), &field, values, &stop)
                }
            }))
            .unwrap_or_else(|_| Err("Data input stopped unexpectedly".into()));
            let _ = sender.send(Reply { original, result });
        });
        self.input.job = Some(Job {
            cancel,
            receiver,
            revision: self.revision,
            generation: self.generation,
        });
    }
    pub(super) fn poll_input(&mut self, ctx: &egui::Context, revision: u64) {
        if let Some(job) = self.input.job.take() {
            match job.receiver.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    self.input.job = Some(job);
                    ctx.request_repaint_after(std::time::Duration::from_millis(30));
                }
                reply => {
                    let reply = match reply {
                        Ok(reply) => {
                            self.input.snapshot = None;
                            self.dataset = Some(
                                Arc::try_unwrap(reply.original)
                                    .unwrap_or_else(|original| (*original).clone()),
                            );
                            Ok(reply.result)
                        }
                        Err(error) => {
                            if let Some(snapshot) = self.input.snapshot.take() {
                                self.dataset = Some(
                                    Arc::try_unwrap(snapshot)
                                        .unwrap_or_else(|snapshot| (*snapshot).clone()),
                                );
                            }
                            Err(error)
                        }
                    };
                    if !job.cancel.load(Ordering::Acquire)
                        && job.generation == self.generation
                        && job.revision == revision
                    {
                        match reply {
                            Ok(Ok(mut candidate)) => {
                                match self
                                    .data_history
                                    .record(candidate.inverse, &mut candidate.dataset)
                                {
                                    Ok(()) => {
                                        self.multiline_cells =
                                            dataset_has_multiline(&candidate.dataset);
                                        self.dataset = Some(candidate.dataset);
                                        self.input.pending = false;
                                        self.mark_changed();
                                    }
                                    Err(error) => self.error = Some(error),
                                }
                            }
                            Ok(Err(error)) => self.error = Some(error),
                            Err(_) => self.error = Some("Data input stopped unexpectedly".into()),
                        }
                    }
                }
            }
        }
        if let Some(due) = self.input.due {
            if due <= Instant::now() && self.input.job.is_none() {
                self.start_input(Values::List(self.input.list.clone()));
            } else {
                ctx.request_repaint_after(due.saturating_duration_since(Instant::now()));
            }
        }
    }
    pub(super) fn invalidate_input(&mut self) {
        if let Some(job) = &self.input.job {
            job.cancel.store(true, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn list_preserves_literals_identity_metadata_other_columns_and_undo() {
        let mut original =
            parse_delimited("Name\tCode\nOld\t0007\nSecond\t0008\nThird\t0009", '\t').unwrap();
        original.rows[1].included = false;
        original.rows[0].quantity = "003".into();
        let field = original.fields[0].id.clone();
        let mut result = prepare(
            original.clone(),
            &field,
            Values::List(" Anna \r\n\nCaffè\n".into()),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.dataset.rows[0].values, [" Anna ", "0007"]);
        assert_eq!(result.dataset.rows[1].values[0], "");
        assert_eq!(result.dataset.rows[2].values[0], "Caffè");
        assert_eq!(result.dataset.rows[0].quantity, "003");
        assert!(!result.dataset.rows[1].included);
        assert_eq!(result.dataset.rows[2].id, original.rows[2].id);
        result.inverse.reverse(&mut result.dataset);
        assert_eq!(result.dataset, original);
    }
    #[test]
    fn list_count_is_exact_and_undo_restores_removed_records_while_cancel_never_returns_candidate()
    {
        let original = parse_delimited("Name\nA\nB", '\t').unwrap();
        let field = original.fields[0].id.clone();
        let mut result = prepare(
            original.clone(),
            &field,
            Values::List("0007\n".into()),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.dataset.rows.len(), 1);
        result.inverse.reverse(&mut result.dataset);
        assert_eq!(result.dataset, original);
        assert!(prepare(
            original,
            &field,
            Values::List("C".into()),
            &AtomicBool::new(true)
        )
        .is_err());
    }
}
