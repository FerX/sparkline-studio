//! One active display worker and one replaceable pending viewport.
use crate::{
    preview::detail::{self, View},
    processing::Plan,
};
use eframe::egui;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::Instant,
};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Key {
    pub plan: String,
    pub view: View,
}
pub(super) struct Frame {
    pub key: Key,
    pub pixels: Vec<u8>,
    pub seconds: f64,
}
struct Request {
    key: Key,
    plan: Arc<Plan>,
    owner: egui::ViewportId,
    retained_bytes: usize,
}
struct Job {
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<Frame, String>>,
}
#[derive(Default)]
pub(super) struct Refiner {
    wanted: Option<Key>,
    pending: Option<Request>,
    job: Option<Job>,
    pub error: Option<String>,
}
impl Refiner {
    pub fn cancel(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
        self.wanted = None;
        self.pending = None;
        self.error = None;
    }
    #[cfg(test)]
    pub fn update(&mut self, plan: Arc<Plan>, view: View, ctx: &egui::Context) -> Option<Frame> {
        self.update_with_retained(plan, view, ctx, 0)
    }

    pub fn update_with_retained(
        &mut self,
        plan: Arc<Plan>,
        view: View,
        ctx: &egui::Context,
        retained_bytes: usize,
    ) -> Option<Frame> {
        let key = Key {
            plan: plan.id.clone(),
            view,
        };
        if self.wanted.as_ref() != Some(&key) {
            if let Some(job) = &self.job {
                job.cancel.store(true, Ordering::Release);
            }
            self.wanted = Some(key.clone());
            self.error = None;
            self.pending = Some(Request {
                key: key.clone(),
                plan,
                owner: ctx.viewport_id(),
                retained_bytes,
            });
        }
        let mut frame = None;
        if let Some(job) = &self.job {
            match job.rx.try_recv() {
                Ok(result) => {
                    let cancelled = job.cancel.load(Ordering::Acquire);
                    self.job = None;
                    match result {
                        Ok(done) if !cancelled && self.wanted.as_ref() == Some(&done.key) => {
                            frame = Some(done)
                        }
                        Err(error) if !cancelled => self.error = Some(error),
                        _ => {}
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    let cancelled = job.cancel.load(Ordering::Acquire);
                    self.job = None;
                    if !cancelled {
                        self.error = Some("Preview display worker stopped".into());
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.job.is_none() {
            if let Some(request) = self.pending.take() {
                let cancel = Arc::new(AtomicBool::new(false));
                let worker_cancel = Arc::clone(&cancel);
                let (tx, rx) = mpsc::sync_channel(1);
                let wake = ctx.clone();
                std::thread::spawn(move || {
                    let start = Instant::now();
                    let result = std::panic::catch_unwind(|| {
                        detail::render_with_retained(
                            &request.plan,
                            &request.key.view,
                            &worker_cancel,
                            request.retained_bytes,
                        )
                    })
                    .unwrap_or_else(|_| Err("Preview display rendering failed".into()))
                    .map(|pixels| Frame {
                        key: request.key,
                        pixels,
                        seconds: start.elapsed().as_secs_f64(),
                    });
                    let _ = tx.send(result);
                    wake.request_repaint_of(request.owner);
                });
                self.job = Some(Job { cancel, rx });
            }
        }
        frame
    }
}
impl Drop for Refiner {
    fn drop(&mut self) {
        self.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coalesced_worker_wakes_captured_child_after_root_becomes_current_276() {
        let ctx = egui::Context::default();
        let plan = Arc::new(
            crate::processing::prepare(
                &crate::document::Document::demo(),
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap(),
        );
        let (old_tx, old_rx) = mpsc::sync_channel(1);
        let old_cancel = Arc::new(AtomicBool::new(false));
        let mut refiner = Refiner {
            job: Some(Job {
                cancel: Arc::clone(&old_cancel),
                rx: old_rx,
            }),
            wanted: None,
            pending: None,
            error: None,
        };
        let mut last = None;
        let mut owner = egui::ViewportId::ROOT;
        for index in 0..10 {
            owner = egui::ViewportId::from_hash_of(("refiner-owner-276", index));
            let view = View::bounded(
                [0., 0., 100. + f64::from(index), 100.],
                [100, 100],
                1.,
                true,
                true,
                false,
            )
            .unwrap();
            let mut input = egui::RawInput {
                viewport_id: owner,
                ..Default::default()
            };
            input.viewports.insert(
                owner,
                egui::ViewportInfo {
                    parent: Some(egui::ViewportId::ROOT),
                    ..Default::default()
                },
            );
            let _ = ctx.run(input, |ctx| {
                assert!(refiner
                    .update(Arc::clone(&plan), view.clone(), ctx)
                    .is_none());
                assert_eq!(refiner.pending.as_ref().unwrap().owner, owner);
            });
            last = Some(view);
        }
        assert!(old_cancel.load(Ordering::Acquire));
        // Drain initial child repaint requests before observing a worker wake.
        // egui coalesces an already-pending repaint instead of repeating callbacks.
        for _ in 0..5 {
            let mut input = egui::RawInput {
                viewport_id: owner,
                ..Default::default()
            };
            input.viewports.insert(
                owner,
                egui::ViewportInfo {
                    parent: Some(egui::ViewportId::ROOT),
                    ..Default::default()
                },
            );
            let _ = ctx.run(input, |_| {});
        }
        assert!(!ctx.has_requested_repaint_for(&owner));
        let ui_thread = std::thread::current().id();
        let (wake_tx, wake_rx) = mpsc::channel();
        ctx.set_request_repaint_callback(move |info| {
            if std::thread::current().id() != ui_thread {
                let _ = wake_tx.send(info.viewport_id);
            }
        });
        old_tx.send(Err("Cancelled".into())).unwrap();
        assert!(refiner
            .update(Arc::clone(&plan), last.clone().unwrap(), &ctx)
            .is_none());
        assert_eq!(
            wake_rx
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap(),
            owner
        );
        assert!(refiner
            .update(Arc::clone(&plan), last.unwrap(), &ctx)
            .is_some());
        assert!(refiner.pending.is_none() && refiner.job.is_none());
        assert!(refiner.error.is_none());
    }

    #[test]
    fn background_current_viewport_wake_reproducer_and_explicit_owner_275() {
        for index in 0..10 {
            let ctx = egui::Context::default();
            let owner = egui::ViewportId::from_hash_of(("preview-owner-275", index));
            let mut captured = None;
            for _ in 0..5 {
                let mut input = egui::RawInput {
                    viewport_id: owner,
                    ..Default::default()
                };
                input.viewports.insert(
                    owner,
                    egui::ViewportInfo {
                        parent: Some(egui::ViewportId::ROOT),
                        ..Default::default()
                    },
                );
                let _ = ctx.run(input, |ctx| captured = Some(ctx.viewport_id()));
            }
            assert_eq!(captured, Some(owner));
            assert!(!ctx.has_requested_repaint_for(&owner));
            let worker = ctx.clone();
            std::thread::spawn(move || worker.request_repaint())
                .join()
                .unwrap();
            assert!(ctx.has_requested_repaint_for(&egui::ViewportId::ROOT));
            assert!(
                !ctx.has_requested_repaint_for(&owner),
                "Current-at-completion is not the captured child owner"
            );
            let worker = ctx.clone();
            std::thread::spawn(move || worker.request_repaint_of(captured.unwrap()))
                .join()
                .unwrap();
            assert!(ctx.has_requested_repaint_for(&owner));
        }
    }

    #[test]
    fn rapid_camera_changes_replace_one_pending_request_and_drop_cancels() {
        let ctx = egui::Context::default();
        let plan = Arc::new(
            crate::processing::prepare(
                &crate::document::Document::demo(),
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap(),
        );
        let (_tx, rx) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let mut refiner = Refiner {
            wanted: None,
            job: Some(Job {
                cancel: Arc::clone(&cancel),
                rx,
            }),
            pending: None,
            error: None,
        };
        for i in 0..20 {
            let view = View::bounded(
                [0., 0., 100. + f64::from(i), 100.],
                [200, 200],
                1.,
                true,
                true,
                false,
            )
            .unwrap();
            assert!(refiner
                .update(Arc::clone(&plan), view.clone(), &ctx)
                .is_none());
            assert_eq!(refiner.pending.as_ref().unwrap().key.view, view);
            assert!(Arc::ptr_eq(&refiner.job.as_ref().unwrap().cancel, &cancel));
        }
        assert!(refiner.error.is_none());
        drop(refiner);
        assert!(cancel.load(Ordering::Acquire));
    }
    #[test]
    fn superseded_completed_frame_cannot_publish_and_pending_is_coalesced() {
        let ctx = egui::Context::default();
        let plan = Arc::new(
            crate::processing::prepare(
                &crate::document::Document::demo(),
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap(),
        );
        let view = View::bounded([0., 0., 100., 100.], [200, 200], 1., true, true, false).unwrap();
        let old = Key {
            plan: plan.id.clone(),
            view: view.clone(),
        };
        let (tx, rx) = mpsc::sync_channel(1);
        tx.send(Ok(Frame {
            key: old.clone(),
            pixels: vec![],
            seconds: 0.,
        }))
        .unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut refiner = Refiner {
            wanted: Some(old),
            job: Some(Job {
                cancel: Arc::clone(&cancel),
                rx,
            }),
            pending: None,
            error: None,
        };
        let mut changed = view.clone();
        changed.world[2] = 101.;
        assert!(refiner
            .update(Arc::clone(&plan), changed.clone(), &ctx)
            .is_none());
        assert!(cancel.load(Ordering::Acquire));
        assert_eq!(refiner.wanted.as_ref().unwrap().view, changed);
        let last = refiner.job.as_ref().unwrap().cancel.clone();
        refiner.cancel();
        assert!(last.load(Ordering::Acquire));
        assert!(refiner.pending.is_none() && refiner.wanted.is_none());
    }
}
