//! Optional test observer: filesystem polling never implies continuous UI painting.
use eframe::egui;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(in crate::app) struct State {
    directory: Option<PathBuf>,
    worker: Option<Worker>,
    error: Option<String>,
}
impl State {
    pub(super) fn maintain(&mut self, ctx: &egui::Context, directory: Option<&Path>) {
        if self.directory.as_deref() != directory {
            self.worker = None;
            self.error = None;
            self.directory = directory.map(Path::to_path_buf);
            if let Some(directory) = directory {
                let repaint = ctx.clone();
                match Worker::start(directory.join("command.json"), move || {
                    let viewports =
                        repaint.input(|i| i.raw.viewports.keys().copied().collect::<Vec<_>>());
                    repaint.request_repaint_of(egui::ViewportId::ROOT);
                    for id in viewports {
                        if id != egui::ViewportId::ROOT {
                            repaint.request_repaint_of(id);
                        }
                    }
                }) {
                    Ok(worker) => self.worker = Some(worker),
                    Err(error) => {
                        self.error = Some(format!("Cannot start diagnostic observer: {error}"))
                    }
                }
            }
        }
        if self.worker.as_ref().is_some_and(|w| w.handle.is_finished()) {
            self.worker = None;
            self.error = Some("Diagnostic observer stopped unexpectedly".into());
        }
        if self.error.is_some() {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }
    pub(super) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}
struct Worker {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}
impl Worker {
    fn start(file: PathBuf, wake: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let handle = thread::Builder::new()
            .name("diagnostic-request-observer".into())
            .spawn(move || {
                let mut last_wake: Option<Instant> = None;
                while !cancelled.load(Ordering::Acquire) {
                    if file.exists() {
                        if last_wake.is_none_or(|t| t.elapsed() >= Duration::from_millis(500)) {
                            wake();
                            last_wake = Some(Instant::now());
                        }
                    } else {
                        last_wake = None;
                    }
                    thread::park_timeout(Duration::from_millis(50));
                }
            })?;
        Ok(Self { stop, handle })
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.handle.thread().unpark();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    #[test]
    fn idle_observer_only_wakes_for_requests_and_rearms_after_removal() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("command.json");
        let (tx, rx) = mpsc::channel();
        let worker = Worker::start(file.clone(), move || {
            let _ = tx.send(());
        })
        .unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());
        std::fs::write(&file, b"not consumed by observer").unwrap();
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"not consumed by observer");
        assert!(rx.recv_timeout(Duration::from_millis(150)).is_err());
        std::fs::remove_file(&file).unwrap();
        thread::sleep(Duration::from_millis(100));
        std::fs::write(&file, b"replacement").unwrap();
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let cancelled = worker.stop.clone();
        let thread = worker.handle.thread().clone();
        drop(worker);
        assert!(cancelled.load(Ordering::Acquire));
        thread.unpark();
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }
    #[test]
    fn changing_or_disabling_directory_cancels_previous_worker() {
        let ctx = egui::Context::default();
        let one = tempfile::tempdir().unwrap();
        let two = tempfile::tempdir().unwrap();
        let mut s = State::default();
        s.maintain(&ctx, Some(one.path()));
        let first = s.worker.as_ref().unwrap().stop.clone();
        s.maintain(&ctx, Some(two.path()));
        assert!(first.load(Ordering::Acquire));
        let second = s.worker.as_ref().unwrap().stop.clone();
        s.maintain(&ctx, None);
        assert!(second.load(Ordering::Acquire));
        assert!(s.worker.is_none());
        assert!(s.error().is_none());
    }
    #[test]
    fn persistent_or_fast_replaced_request_is_retried_without_a_busy_repaint_loop() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("command.json");
        let (tx, rx) = mpsc::channel();
        let worker = Worker::start(file.clone(), move || {
            let _ = tx.send(Instant::now());
        })
        .unwrap();
        std::fs::write(&file, b"first").unwrap();
        let first = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        std::fs::write(&file, b"second").unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
        let second = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(second.duration_since(first) >= Duration::from_millis(500));
        assert_eq!(std::fs::read(&file).unwrap(), b"second");
        drop(worker);
    }
    #[test]
    fn stopped_worker_is_reported_and_does_not_restart_on_every_frame() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        state.maintain(&ctx, Some(dir.path()));
        let worker = state.worker.as_ref().unwrap();
        worker.stop.store(true, Ordering::Release);
        worker.handle.thread().unpark();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !worker.handle.is_finished() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
        state.maintain(&ctx, Some(dir.path()));
        assert!(state.error().unwrap().contains("stopped"));
        assert!(state.worker.is_none());
        state.maintain(&ctx, Some(dir.path()));
        assert!(state.worker.is_none());
        state.maintain(&ctx, None);
        assert!(state.error().is_none());
    }
}
