//! Cancellable integrity/publication work kept off the UI thread.

use super::{ownership, publish_proposal_with_cancel, CalibrationEditor};
use crate::calibration::{GeneratedCalibration, ManualResult, StoredCalibration};
use crate::document::{Document, GroupId};
use crate::materials::MaterialLibraries;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

pub(super) enum Context {
    Open {
        group_id: GroupId,
    },
    Apply {
        editor: Box<CalibrationEditor>,
        proposal: Box<GeneratedCalibration>,
    },
    SaveResult {
        editor: Box<CalibrationEditor>,
    },
    NewRecipe {
        editor: Box<CalibrationEditor>,
        cell: String,
    },
    SaveRecipe {
        editor: Box<CalibrationEditor>,
        draft: Box<super::recipe::RecipeDraft>,
        next: Box<MaterialLibraries>,
    },
}

pub(super) enum Output {
    Publication(ownership::Publication),
    Applied {
        document: Document,
        first_object: u64,
    },
    ResultSaved {
        document: Document,
        saved: Box<StoredCalibration>,
    },
}

pub(in crate::app) struct IntegrityJob {
    pub(super) revision: u64,
    pub(super) context: Context,
    cancel: Arc<AtomicBool>,
    _cancel_on_drop: CancelOnDrop,
    rx: mpsc::Receiver<Result<Output, String>>,
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl IntegrityJob {
    fn spawn(
        revision: u64,
        context: Context,
        work: impl FnOnce(&AtomicBool) -> Result<Output, String> + Send + 'static,
    ) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(work(&worker_cancel));
        });
        Self {
            revision,
            context,
            cancel: Arc::clone(&cancel),
            _cancel_on_drop: CancelOnDrop(cancel),
            rx,
        }
    }

    pub(super) fn open(document: Document, revision: u64, group_id: GroupId) -> Self {
        Self::spawn(revision, Context::Open { group_id }, move |cancel| {
            ownership::resolve_with_cancel(&document, group_id, cancel).map(Output::Publication)
        })
    }

    pub(super) fn apply(
        document: Document,
        revision: u64,
        editor: CalibrationEditor,
        proposal: GeneratedCalibration,
    ) -> Self {
        let replace_group = editor.replace_group;
        Self::spawn(
            revision,
            Context::Apply {
                editor: Box::new(editor),
                proposal: Box::new(proposal.clone()),
            },
            move |cancel| {
                let mut document = document;
                let first_object =
                    publish_proposal_with_cancel(&mut document, &proposal, replace_group, cancel)?;
                Ok(Output::Applied {
                    document,
                    first_object,
                })
            },
        )
    }

    pub(super) fn save_result(
        document: Document,
        revision: u64,
        editor: CalibrationEditor,
        result: ManualResult,
    ) -> Self {
        let group = editor
            .replace_group
            .expect("saved calibration group admitted");
        let expected = editor
            .saved_source
            .clone()
            .expect("saved calibration source admitted");
        Self::spawn(
            revision,
            Context::SaveResult {
                editor: Box::new(editor),
            },
            move |cancel| {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Calibration result save cancelled".into());
                }
                let mut document = document;
                let saved = super::results::record_result_with_cancel(
                    &mut document,
                    group,
                    &expected,
                    result,
                    cancel,
                )?;
                Ok(Output::ResultSaved {
                    document,
                    saved: Box::new(saved),
                })
            },
        )
    }

    pub(super) fn verify_new_recipe(
        document: Document,
        revision: u64,
        editor: CalibrationEditor,
        cell: String,
    ) -> Self {
        let group = editor
            .replace_group
            .expect("saved calibration group admitted");
        let expected = editor
            .saved_source
            .clone()
            .expect("saved calibration source admitted");
        Self::spawn(
            revision,
            Context::NewRecipe {
                editor: Box::new(editor),
                cell,
            },
            move |cancel| {
                ownership::expected_with_cancel(&document, group, &expected, cancel)
                    .map(Output::Publication)
            },
        )
    }

    pub(super) fn verify_save_recipe(
        document: Document,
        revision: u64,
        editor: CalibrationEditor,
        draft: super::recipe::RecipeDraft,
        next: MaterialLibraries,
    ) -> Self {
        let group = editor
            .replace_group
            .expect("saved calibration group admitted");
        let expected = draft.expected_source.clone();
        Self::spawn(
            revision,
            Context::SaveRecipe {
                editor: Box::new(editor),
                draft: Box::new(draft),
                next: Box::new(next),
            },
            move |cancel| {
                ownership::expected_with_cancel(&document, group, &expected, cancel)
                    .map(Output::Publication)
            },
        )
    }

    pub(super) fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub(super) fn try_recv(&self) -> Option<Result<Output, String>> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err(
                "Calibration integrity worker stopped unexpectedly".into(),
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calibration::{self, CalibrationConfig};

    fn small_proposal(document: &Document) -> GeneratedCalibration {
        let mut config = CalibrationConfig::default();
        config.horizontal.values.truncate(2);
        config.vertical = None;
        calibration::generate(
            &config,
            document.page_size(),
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap()
    }

    fn receive(job: &IntegrityJob) -> Result<Output, String> {
        job.rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("integrity worker did not finish within five seconds")
    }

    #[test]
    fn async_apply_returns_a_complete_validated_document() {
        let document = Document::default();
        let proposal = small_proposal(&document);
        let editor = CalibrationEditor::new(document.page_size());
        let job = IntegrityJob::apply(document.clone(), 7, editor, proposal);
        let Output::Applied { document: next, .. } = receive(&job).unwrap() else {
            panic!("apply output")
        };
        assert!(document.groups.is_empty());
        next.validate().unwrap();
        crate::processing::prepare(&next, &AtomicBool::new(false), |_, _| {}).unwrap();
    }

    #[test]
    fn cancel_guard_and_disconnected_worker_are_terminal() {
        let cancel = Arc::new(AtomicBool::new(false));
        drop(CancelOnDrop(Arc::clone(&cancel)));
        assert!(cancel.load(Ordering::Relaxed));

        let (tx, rx) = mpsc::channel();
        drop(tx);
        let token = Arc::new(AtomicBool::new(false));
        let job = IntegrityJob {
            revision: 0,
            context: Context::Open { group_id: 0 },
            cancel: Arc::clone(&token),
            _cancel_on_drop: CancelOnDrop(token),
            rx,
        };
        assert!(job.try_recv().unwrap().is_err());
    }
}
