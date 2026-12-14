//! Native nesting search and private publication for background application workers.
use crate::document::Document;
pub use crate::nesting_host::{
    NestingDestination, NestingObjective, NestingSettings, RotationChoice, SearchDuration,
};
use sparkline_nesting::{NestPortfolioOutcome, NestService, NestingControl};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

#[derive(Clone, Debug, serde::Serialize)]
#[serde(tag = "phase", content = "progress", rename_all = "snake_case")]
pub enum NestingProgress {
    Capture,
    Native(sparkline_nesting::ProgressEvent),
    Publish,
}

pub struct PreparedNesting {
    pub proposal: super::Proposal,
    pub portfolio: NestPortfolioOutcome,
    pub automatically_included_ids: Vec<u64>,
}

/// Never call from a UI callback. Native progress describes work, not time remaining.
pub fn prepare(
    document: &Document,
    revision: u64,
    object_ids: &[u64],
    settings: &NestingSettings,
    cancel: &AtomicBool,
    progress: Option<&(dyn Fn(NestingProgress) + Send + Sync)>,
) -> Result<PreparedNesting, String> {
    prepare_with_stop(
        document, revision, object_ids, settings, cancel, None, progress,
    )
}

pub fn prepare_with_stop(
    document: &Document,
    revision: u64,
    object_ids: &[u64],
    settings: &NestingSettings,
    cancel: &AtomicBool,
    stop_requested: Option<&AtomicBool>,
    progress: Option<&(dyn Fn(NestingProgress) + Send + Sync)>,
) -> Result<PreparedNesting, String> {
    let checkpoint = || {
        if cancel.load(Ordering::Acquire) {
            Err("Nesting preparation cancelled".to_string())
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    settings.validate_persistent()?;
    if let Some(progress) = progress {
        progress(NestingProgress::Capture);
    }
    checkpoint()?;
    let capture = crate::nesting_host::capture_document_cancellable(
        document,
        revision,
        object_ids,
        settings.tolerance_mm,
        settings.keep_internal_objects,
        cancel,
    )?;
    checkpoint()?;
    let request = capture.request(settings)?;
    let portfolio = std::thread::scope(|scope| {
        let control = NestingControl::default();
        let worker_control = control.clone();
        let (stop_sender, receiver) = mpsc::channel::<()>();
        let watcher = std::thread::Builder::new()
            .name("nesting-cancellation".into())
            .spawn_scoped(scope, move || loop {
                if cancel.load(Ordering::Acquire) {
                    worker_control.request_cancel();
                    break;
                }
                if stop_requested.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                    worker_control.request_stop();
                }
                match receiver.recv_timeout(Duration::from_millis(5)) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    _ => break,
                }
            })
            .map_err(|error| format!("Could not start nesting cancellation bridge: {error}"))?;
        let forward = |event| {
            if let Some(progress) = progress {
                progress(NestingProgress::Native(event));
            }
            if cancel.load(Ordering::Acquire) {
                control.request_cancel();
            }
            if stop_requested.is_some_and(|flag| flag.load(Ordering::Acquire)) {
                control.request_stop();
            }
        };
        let result = if settings.fill_sheet {
            NestService.solve_equal_sets(&request, &control, Some(&forward))
        } else {
            NestService.solve_portfolio(&request, &control, Some(&forward))
        }
        .map_err(|error| error.to_string());
        drop(stop_sender);
        watcher
            .join()
            .map_err(|_| "Nesting cancellation bridge failed")?;
        checkpoint()?;
        result
    })?;
    let outcome = portfolio
        .proposals
        .first()
        .ok_or("Native nesting search returned no verified proposal")?;
    if !outcome.verification.verified {
        return Err("Native nesting proposal was not independently verified".into());
    }
    checkpoint()?;
    if let Some(progress) = progress {
        progress(NestingProgress::Publish);
    }
    checkpoint()?;
    let published = crate::nesting_host::publish_layout_cancellable(
        document, revision, &capture, outcome, settings, cancel,
    )?;
    checkpoint()?;
    Ok(PreparedNesting {
        proposal: super::Proposal {
            document: published.document,
            selection: published.selected_ids,
        },
        portfolio,
        automatically_included_ids: capture
            .member_review
            .iter()
            .filter(|member| member.auto_included)
            .map(|member| member.id)
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{Geometry, History};
    fn settings(destination: NestingDestination) -> NestingSettings {
        NestingSettings {
            destination,
            spacing_mm: 2.,
            edge_margin_mm: 3.,
            duration: SearchDuration::Custom,
            custom_seconds: 1.,
            max_pages: 2,
            ..NestingSettings::default()
        }
    }
    #[test]
    fn native_worker_copies_and_moves_with_verified_quality_and_exact_history() {
        for destination in [NestingDestination::NewPages, NestingDestination::ActivePage] {
            let mut document = Document::default();
            let ids = vec![
                document.add("A", Geometry::Rectangle, [10., 20.], [20., 10.]),
                document.add("B", Geometry::Rectangle, [70., 60.], [15., 10.]),
            ];
            let before = document.clone();
            let events = std::sync::Mutex::new(Vec::new());
            let sink = |event| events.lock().unwrap().push(event);
            let prepared = prepare(
                &document,
                7,
                &ids,
                &settings(destination),
                &AtomicBool::new(false),
                Some(&sink),
            )
            .unwrap();
            assert_eq!(document, before);
            prepared.proposal.document.validate().unwrap();
            let outcome = &prepared.portfolio.proposals[0];
            assert!(outcome.complete);
            assert!(outcome.verification.verified);
            let observed = events.lock().unwrap();
            assert!(matches!(observed.first(), Some(NestingProgress::Capture)));
            assert!(matches!(observed.last(), Some(NestingProgress::Publish)));
            assert!(observed
                .iter()
                .any(|event| matches!(event, NestingProgress::Native(_))));
            drop(observed);
            assert!(prepared.automatically_included_ids.is_empty());
            if destination == NestingDestination::NewPages {
                assert_eq!(prepared.proposal.document.objects.len(), 4);
                for original in &before.objects {
                    assert_eq!(
                        prepared
                            .proposal
                            .document
                            .objects
                            .iter()
                            .find(|object| object.id == original.id),
                        Some(original)
                    );
                }
            } else {
                assert_eq!(prepared.proposal.document.objects.len(), 2);
                assert_eq!(
                    prepared
                        .proposal
                        .document
                        .objects
                        .iter()
                        .map(|object| object.id)
                        .collect::<Vec<_>>(),
                    ids
                );
            }
            let after = prepared.proposal.document;
            let mut history = History::default();
            history.record(before.clone(), &after);
            let mut live = after.clone();
            history.undo(&mut live);
            assert_eq!(live, before);
            history.redo(&mut live);
            assert_eq!(live, after);
        }
    }
    #[test]
    fn cancellation_from_native_search_event_never_returns_a_publication() {
        let mut document = Document::default();
        let id = document.add("Material", Geometry::Rectangle, [10., 20.], [20., 10.]);
        let before = document.clone();
        let cancel = AtomicBool::new(false);
        let sink = |event| {
            if matches!(event, NestingProgress::Native(_)) {
                cancel.store(true, Ordering::Release);
            }
        };
        assert!(prepare(
            &document,
            7,
            &[id],
            &settings(NestingDestination::NewPages),
            &cancel,
            Some(&sink)
        )
        .is_err());
        assert!(cancel.load(Ordering::Acquire));
        assert_eq!(document, before);
        assert!(prepare(
            &document,
            7,
            &[id],
            &settings(NestingDestination::NewPages),
            &AtomicBool::new(true),
            None
        )
        .is_err());
    }
}

#[cfg(test)]
mod publication_cancellation_tests {
    use super::*;
    #[test]
    fn late_cancel_before_publication_and_invalid_settings_leave_document_exact() {
        let mut document = Document::default();
        let id = document.add(
            "Material",
            crate::document::Geometry::Rectangle,
            [10., 20.],
            [20., 10.],
        );
        let before = document.clone();
        let settings = NestingSettings {
            duration: SearchDuration::Custom,
            custom_seconds: 1.,
            ..NestingSettings::default()
        };
        let cancel = AtomicBool::new(false);
        let sink = |event| {
            if matches!(event, NestingProgress::Publish) {
                cancel.store(true, Ordering::Release);
            }
        };
        assert!(prepare(&document, 7, &[id], &settings, &cancel, Some(&sink)).is_err());
        assert_eq!(document, before);
        let mut invalid = settings;
        invalid.memory_mib = 0;
        assert!(prepare(&document, 7, &[id], &invalid, &AtomicBool::new(false), None).is_err());
        assert_eq!(document, before);
    }
}

#[cfg(test)]
mod stop_tests {
    use super::*;
    #[test]
    fn stop_retains_verified_best_for_review_but_cancel_still_discards_it() {
        for also_cancel in [false, true] {
            let mut document = Document::default();
            let id = document.add(
                "Material",
                crate::document::Geometry::Rectangle,
                [10., 20.],
                [20., 10.],
            );
            let before = document.clone();
            let settings = NestingSettings {
                duration: SearchDuration::Custom,
                custom_seconds: 1.,
                ..NestingSettings::default()
            };
            let cancel = AtomicBool::new(false);
            let stop = AtomicBool::new(false);
            let sink = |event| {
                if matches!(
                    event,
                    NestingProgress::Native(sparkline_nesting::ProgressEvent::Proposal { .. })
                ) {
                    stop.store(true, Ordering::Release);
                    if also_cancel {
                        cancel.store(true, Ordering::Release);
                    }
                }
            };
            let result = prepare_with_stop(
                &document,
                7,
                &[id],
                &settings,
                &cancel,
                Some(&stop),
                Some(&sink),
            );
            assert!(stop.load(Ordering::Acquire));
            assert_eq!(document, before);
            if also_cancel {
                assert!(result.is_err());
            } else {
                let prepared = result.unwrap();
                assert!(prepared.portfolio.stopped);
                assert!(prepared.portfolio.proposals[0].verification.verified);
                assert!(prepared.portfolio.proposals[0].complete);
                assert_eq!(prepared.proposal.document.objects.len(), 2);
            }
        }
    }
}
