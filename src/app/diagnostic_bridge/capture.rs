//! Correlated single-flight native screenshots; CPU/filesystem work stays off UI.
use eframe::egui::{self, ColorImage, ViewportId};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

const MAX_PIXELS: usize = 32_000_000;
#[derive(Clone, Debug, PartialEq, Eq)]
struct Ticket {
    serial: u64,
    key: String,
    request_id: Option<String>,
    viewport: ViewportId,
}
struct Waiting {
    ticket: Ticket,
    directory: PathBuf,
    started: Instant,
    armed: bool,
}
struct Job {
    rx: mpsc::Receiver<Result<serde_json::Value, String>>,
    cancel: Arc<AtomicBool>,
    started: Instant,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
#[derive(Default)]
pub(in crate::app) struct State {
    serial: u64,
    waiting: Option<Waiting>,
    job: Option<Job>,
    last: serde_json::Value,
}
impl State {
    pub(super) fn next_poll_delay(&self) -> Option<Duration> {
        self.waiting
            .as_ref()
            .map(|w| {
                Duration::from_secs(5)
                    .saturating_sub(w.started.elapsed())
                    .max(Duration::from_millis(100))
            })
            .or_else(|| {
                self.job.as_ref().map(|j| {
                    Duration::from_secs(30)
                        .saturating_sub(j.started.elapsed())
                        .max(Duration::from_millis(100))
                })
            })
    }
    pub(super) fn snapshot(&self) -> &serde_json::Value {
        &self.last
    }
    pub(super) fn begin(
        &mut self,
        directory: &Path,
        request_id: Option<String>,
        viewport: ViewportId,
    ) -> Result<egui::UserData, String> {
        if self.waiting.is_some() || self.job.is_some() {
            return Err("A diagnostic capture is already in progress".into());
        }
        if request_id.as_ref().is_some_and(|s| s.len() > 128) {
            return Err("Capture request ID is too long".into());
        }
        self.serial = self
            .serial
            .checked_add(1)
            .ok_or("Capture sequence exhausted")?;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|_| "Capture clock unavailable")?
            .as_nanos();
        let ticket = Ticket {
            serial: self.serial,
            key: format!(
                "{stamp:032x}-{:08x}-{:016x}",
                std::process::id(),
                self.serial
            ),
            request_id,
            viewport,
        };
        self.last = serde_json::json!({"phase":"waiting","request_id":ticket.request_id,"generation":ticket.key});
        self.waiting = Some(Waiting {
            ticket: ticket.clone(),
            directory: directory.into(),
            started: Instant::now(),
            armed: false,
        });
        Ok(egui::UserData::new(ticket))
    }
    pub(super) fn arm_alignment(&mut self) {
        if let Some(waiting) = self.waiting.as_mut() {
            waiting.armed = true;
            self.last["phase"] = "armed".into();
        }
    }
    pub(super) fn trigger_alignment(
        &mut self,
        ready: bool,
    ) -> Option<(ViewportId, egui::UserData)> {
        let waiting = self.waiting.as_mut()?;
        if !waiting.armed || !ready {
            return None;
        }
        waiting.armed = false;
        self.last["phase"] = "waiting".into();
        Some((
            waiting.ticket.viewport,
            egui::UserData::new(waiting.ticket.clone()),
        ))
    }
    pub(super) fn cancel(&mut self) {
        let active = self.waiting.take().is_some() || self.job.is_some();
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
        if active {
            self.last["phase"] = "cancelled".into();
        }
    }
    pub(super) fn poll(&mut self) {
        if self
            .waiting
            .as_ref()
            .is_some_and(|w| w.started.elapsed() > Duration::from_secs(5))
        {
            let armed = self.waiting.as_ref().is_some_and(|w| w.armed);
            self.waiting = None;
            self.last["phase"] = "failed".into();
            self.last["error"] = if armed {
                "Requested node alignment did not occur before timeout"
            } else {
                "Native capture did not return a frame"
            }
            .into();
        }
        let Some(job) = self.job.take() else {
            return;
        };
        match job.rx.try_recv() {
            Ok(Ok(receipt)) => {
                self.last = receipt;
            }
            Ok(Err(error)) => {
                if self.last["phase"] != "cancelled" {
                    self.last["phase"] = "failed".into();
                    self.last["error"] = error.into();
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.last["phase"] = "failed".into();
                self.last["error"] = "Capture encoder stopped before completion".into();
            }
            Err(mpsc::TryRecvError::Empty) => {
                if job.started.elapsed() > Duration::from_secs(30) {
                    job.cancel.store(true, Ordering::Release);
                    self.last["phase"] = "failed".into();
                    self.last["error"] = "Capture encoding timed out".into();
                }
                self.job = Some(job);
            }
        }
    }
    pub(super) fn frame(
        &mut self,
        viewport: ViewportId,
        data: &egui::UserData,
        image: Arc<ColorImage>,
        ctx: &egui::Context,
    ) {
        let Some(ticket) = data.data.as_ref().and_then(|d| d.downcast_ref::<Ticket>()) else {
            return;
        };
        let Some(waiting) = self.waiting.as_ref() else {
            return;
        };
        if waiting.armed || &waiting.ticket != ticket || viewport != ticket.viewport {
            return;
        }
        let waiting = self.waiting.take().unwrap();
        let [width, height] = image.size;
        let valid = width > 0
            && height > 0
            && width <= 16384
            && height <= 16384
            && width
                .checked_mul(height)
                .is_some_and(|n| n <= MAX_PIXELS && n == image.pixels.len());
        if !valid {
            self.last["phase"] = "failed".into();
            self.last["error"] = "Native frame exceeds capture bounds or is incomplete".into();
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let repaint = ctx.clone();
        match std::thread::Builder::new()
            .name("native-capture-encoder".into())
            .spawn(move || {
                let result =
                    write_frame(&waiting.directory, &waiting.ticket, &image, &worker_cancel);
                let _ = tx.send(result);
                repaint.request_repaint_of(viewport);
                repaint.request_repaint_of(ViewportId::ROOT);
            }) {
            Ok(_) => {
                self.job = Some(Job {
                    rx,
                    cancel,
                    started: Instant::now(),
                });
                self.last["phase"] = "encoding".into();
            }
            Err(error) => {
                self.last["phase"] = "failed".into();
                self.last["error"] = format!("Cannot start capture encoder: {error}").into();
            }
        }
    }
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct Retained {
    image: String,
    sha256: String,
}
fn previous_receipts(directory: &Path) -> Result<Vec<Retained>, String> {
    let file = match std::fs::File::open(directory.join("native-frame.json")) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(16385)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 16384 {
        return Err("Capture receipt is too large".into());
    }
    let metadata: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    if metadata.get("capture_format").is_none() {
        return Ok(Vec::new());
    }
    if metadata["capture_format"] != 1 || metadata["phase"] != "complete" {
        return Err("Capture receipt version/state is invalid".into());
    }
    let retained: Vec<Retained> =
        serde_json::from_value(metadata["retained"].clone()).map_err(|e| e.to_string())?;
    if retained.is_empty() || retained.len() > 2 {
        return Err("Capture receipt retention is invalid".into());
    }
    for item in &retained {
        let valid = item
            .image
            .strip_prefix("native-capture-")
            .and_then(|s| s.strip_suffix(".png"))
            .is_some_and(|key| {
                let parts: Vec<_> = key.split('-').collect();
                parts.len() == 3
                    && parts.iter().zip([32, 8, 16]).all(|(part, n)| {
                        part.len() == n && part.bytes().all(|b| b.is_ascii_hexdigit())
                    })
            });
        if !valid || item.sha256.len() != 64 || !item.sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Capture receipt artifact name/hash is invalid".into());
        }
    }
    let latest = retained.last().unwrap();
    if metadata["image"] != latest.image || metadata["sha256"] != latest.sha256 {
        return Err("Capture receipt identity is inconsistent".into());
    }
    Ok(retained)
}

fn write_frame(
    directory: &Path,
    ticket: &Ticket,
    image: &ColorImage,
    cancel: &AtomicBool,
) -> Result<serde_json::Value, String> {
    use image::ImageEncoder;
    let check = || {
        if cancel.load(Ordering::Acquire) {
            Err("Capture cancelled".to_owned())
        } else {
            Ok(())
        }
    };
    check()?;
    let name = format!("native-capture-{}.png", ticket.key);
    let target = directory.join(&name);
    let pending = directory.join(format!(".native-capture-{}.pending.png", ticket.key));
    let alias_pending = directory.join(format!(".native-capture-{}.alias.pending.png", ticket.key));
    let meta_pending = directory.join(format!(".native-capture-{}.pending.json", ticket.key));
    let result = (|| {
        let previous = previous_receipts(directory)?;
        let mut rgba = Vec::with_capacity(image.pixels.len() * 4);
        for chunk in image.pixels.chunks(65536) {
            check()?;
            for pixel in chunk {
                rgba.extend_from_slice(&pixel.to_array());
            }
        }
        let mut file = std::fs::File::create(&pending).map_err(|e| e.to_string())?;
        image::codecs::png::PngEncoder::new_with_quality(
            &mut file,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::Adaptive,
        )
        .write_image(
            &rgba,
            image.size[0] as u32,
            image.size[1] as u32,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|e| e.to_string())?;
        file.flush()
            .and_then(|_| file.sync_all())
            .map_err(|e| e.to_string())?;
        drop(file);
        drop(rgba);
        check()?;
        std::fs::rename(&pending, &target).map_err(|e| e.to_string())?;
        let mut digest = Sha256::new();
        let mut input = std::fs::File::open(&target).map_err(|e| e.to_string())?;
        let mut buffer = [0u8; 16384];
        loop {
            check()?;
            let n = input.read(&mut buffer).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
        }
        drop(input);
        let sha256 = format!("{:x}", digest.finalize());
        let mut retained: Vec<_> = previous.last().cloned().into_iter().collect();
        retained.push(Retained {
            image: name.clone(),
            sha256: sha256.clone(),
        });
        let metadata = serde_json::json!({"capture_format":1,"retained":retained,"phase":"complete","request_id":ticket.request_id,"generation":ticket.key,
            "image":name,"sha256":sha256,"width":image.size[0],"height":image.size[1],
            "viewport":format!("{:?}",ticket.viewport),"native_preview":ticket.viewport==ViewportId::from_hash_of("sparkline-native-preview")});
        std::fs::copy(&target, &alias_pending).map_err(|e| e.to_string())?;
        check()?;
        crate::project_storage::replace_file_atomically(
            &alias_pending,
            &directory.join("native-frame.png"),
        )?;
        if previous.len() == 2 {
            let old = directory.join(&previous[0].image);
            match std::fs::remove_file(old) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        std::fs::write(
            &meta_pending,
            serde_json::to_vec_pretty(&metadata).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        check()?;
        crate::project_storage::replace_file_atomically(
            &meta_pending,
            &directory.join("native-frame.json"),
        )?;
        Ok(metadata)
    })();
    for path in [&pending, &alias_pending, &meta_pending] {
        let _ = std::fs::remove_file(path);
    }
    if result.is_err() {
        let _ = std::fs::remove_file(target);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wait(state: &mut State) {
        let deadline = Instant::now() + Duration::from_secs(8);
        while state.job.is_some() {
            state.poll();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    fn image() -> Arc<ColorImage> {
        Arc::new(ColorImage::new(
            [3, 2],
            egui::Color32::from_rgb(19, 83, 147),
        ))
    }
    #[test]
    fn correlated_exact_pixels_and_hash_commit_before_complete_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let ctx = egui::Context::default();
        let data = state
            .begin(dir.path(), Some("../not-a-path".into()), ViewportId::ROOT)
            .unwrap();
        assert!(state.begin(dir.path(), None, ViewportId::ROOT).is_err());
        state.frame(
            ViewportId::ROOT,
            &egui::UserData::new("feedback455"),
            image(),
            &ctx,
        );
        assert!(state.waiting.is_some() && state.job.is_none());
        state.frame(ViewportId::from_hash_of("other"), &data, image(), &ctx);
        assert!(state.waiting.is_some());
        let source = image();
        state.frame(ViewportId::ROOT, &data, Arc::clone(&source), &ctx);
        assert_eq!(state.last["phase"], "encoding");
        wait(&mut state);
        assert_eq!(state.last["phase"], "complete");
        assert_eq!(state.last["request_id"], "../not-a-path");
        let metadata: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("native-frame.json")).unwrap())
                .unwrap();
        assert_eq!(metadata, state.last);
        let path = dir.path().join(metadata["image"].as_str().unwrap());
        assert_eq!(path.parent().unwrap(), dir.path());
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(format!("{:x}", Sha256::digest(&bytes)), metadata["sha256"]);
        let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert_eq!(decoded.dimensions(), (3, 2));
        assert!(decoded.pixels().all(|p| p.0 == [19, 83, 147, 255]));
        assert_eq!(
            bytes,
            std::fs::read(dir.path().join("native-frame.png")).unwrap()
        );
    }
    #[test]
    fn cancellation_timeout_and_late_frames_never_reuse_a_new_generation() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let ctx = egui::Context::default();
        let old = state
            .begin(dir.path(), Some("old".into()), ViewportId::ROOT)
            .unwrap();
        state.cancel();
        assert_eq!(state.last["phase"], "cancelled");
        let new = state
            .begin(dir.path(), Some("new".into()), ViewportId::ROOT)
            .unwrap();
        state.frame(ViewportId::ROOT, &old, image(), &ctx);
        assert!(state.waiting.is_some() && state.job.is_none());
        state.frame(ViewportId::ROOT, &new, image(), &ctx);
        wait(&mut state);
        assert_eq!(state.last["request_id"], "new");
        let _ = state
            .begin(dir.path(), Some("timeout".into()), ViewportId::ROOT)
            .unwrap();
        state.waiting.as_mut().unwrap().started = Instant::now() - Duration::from_secs(6);
        state.poll();
        assert_eq!(state.last["phase"], "failed");
        assert!(state.waiting.is_none());
        let committed: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.path().join("native-frame.json")).unwrap())
                .unwrap();
        assert_eq!(committed["request_id"], "new");
    }
    #[test]
    fn cancelled_or_timed_out_encoder_must_drain_before_retry() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        state.job = Some(Job {
            rx,
            cancel: Arc::clone(&cancel),
            started: Instant::now(),
        });
        state.last = serde_json::json!({"phase":"encoding"});
        state.cancel();
        assert!(cancel.load(Ordering::Acquire));
        assert!(state.begin(dir.path(), None, ViewportId::ROOT).is_err());
        tx.send(Err("cancelled worker".into())).unwrap();
        state.poll();
        assert!(state.job.is_none());
        assert_eq!(state.last["phase"], "cancelled");
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        state.job = Some(Job {
            rx,
            cancel: Arc::clone(&cancel),
            started: Instant::now() - Duration::from_secs(31),
        });
        state.poll();
        assert!(cancel.load(Ordering::Acquire));
        assert!(state.job.is_some());
        assert_eq!(state.last["phase"], "failed");
        drop(tx);
        state.poll();
        assert!(state.job.is_none());
    }
    #[test]
    fn invalid_dimensions_and_failed_publication_never_claim_completion() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut state = State::default();
        let ticket = state
            .begin(dir.path(), Some("oversize".into()), ViewportId::ROOT)
            .unwrap();
        let incomplete = Arc::new(ColorImage {
            size: [16385, 1],
            pixels: vec![],
        });
        state.frame(ViewportId::ROOT, &ticket, incomplete, &ctx);
        assert_eq!(state.last["phase"], "failed");
        assert!(state.job.is_none());
        std::fs::create_dir(dir.path().join("native-frame.json")).unwrap();
        let ticket = state
            .begin(dir.path(), Some("write-error".into()), ViewportId::ROOT)
            .unwrap();
        state.frame(ViewportId::ROOT, &ticket, image(), &ctx);
        wait(&mut state);
        assert_eq!(state.last["phase"], "failed");
        assert!(!std::fs::read_dir(dir.path()).unwrap().any(|p| p
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("native-capture-")));
    }
    #[test]
    fn keep_two_owned_immutable_generations_and_preserve_unrelated_files() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut state = State::default();
        std::fs::write(dir.path().join("operator-fixture.png"), b"preserve").unwrap();
        for n in 0..5 {
            if n == 3 {
                state = State::default();
            }
            let data = state
                .begin(dir.path(), Some(n.to_string()), ViewportId::ROOT)
                .unwrap();
            state.frame(ViewportId::ROOT, &data, image(), &ctx);
            wait(&mut state);
            assert_eq!(state.last["phase"], "complete");
        }
        let owned = std::fs::read_dir(dir.path())
            .unwrap()
            .filter(|p| {
                p.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("native-capture-")
            })
            .count();
        assert_eq!(owned, 2);
        assert_eq!(state.last["retained"].as_array().unwrap().len(), 2);
        assert_eq!(
            std::fs::read(dir.path().join("operator-fixture.png")).unwrap(),
            b"preserve"
        );
    }
    #[test]
    fn malformed_retention_receipt_cannot_remove_an_unrelated_file() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let protected = dir.path().join("operator-fixture.png");
        std::fs::write(&protected, b"preserve").unwrap();
        let metadata = serde_json::json!({"capture_format":1,"phase":"complete","image":"operator-fixture.png","sha256":"0".repeat(64),
            "retained":[{"image":"operator-fixture.png","sha256":"0".repeat(64)}]});
        let before = serde_json::to_vec(&metadata).unwrap();
        std::fs::write(dir.path().join("native-frame.json"), &before).unwrap();
        let mut state = State::default();
        let ticket = state
            .begin(dir.path(), Some("corrupt-receipt".into()), ViewportId::ROOT)
            .unwrap();
        state.frame(ViewportId::ROOT, &ticket, image(), &ctx);
        wait(&mut state);
        assert_eq!(state.last["phase"], "failed");
        assert_eq!(std::fs::read(&protected).unwrap(), b"preserve");
        assert_eq!(
            std::fs::read(dir.path().join("native-frame.json")).unwrap(),
            before
        );
    }
    #[test]
    fn alignment_condition_only_dispatches_after_real_readiness_and_ignores_early_frames() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut state = State::default();
        let early = state
            .begin(dir.path(), Some("when-aligned".into()), ViewportId::ROOT)
            .unwrap();
        state.arm_alignment();
        assert_eq!(state.last["phase"], "armed");
        state.frame(ViewportId::ROOT, &early, image(), &ctx);
        assert!(state.job.is_none());
        assert!(state.trigger_alignment(false).is_none());
        let (viewport, ticket) = state.trigger_alignment(true).unwrap();
        assert!(state.trigger_alignment(true).is_none());
        state.frame(viewport, &ticket, image(), &ctx);
        wait(&mut state);
        assert_eq!(state.last["phase"], "complete");
        assert_eq!(state.last["request_id"], "when-aligned");
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    #[test]
    fn armed_capture_has_one_deadline_and_releases_it_after_expiry_or_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::default();
        assert!(state.next_poll_delay().is_none());
        state
            .begin(dir.path(), Some("deadline".into()), ViewportId::ROOT)
            .unwrap();
        state.arm_alignment();
        assert!(state.next_poll_delay().unwrap() > Duration::from_secs(4));
        state.waiting.as_mut().unwrap().started = Instant::now() - Duration::from_secs(6);
        state.poll();
        assert_eq!(state.snapshot()["phase"], "failed");
        assert!(state.next_poll_delay().is_none());
        state
            .begin(dir.path(), Some("cancel".into()), ViewportId::ROOT)
            .unwrap();
        state.cancel();
        assert_eq!(state.snapshot()["phase"], "cancelled");
        assert!(state.next_poll_delay().is_none());
    }
}
