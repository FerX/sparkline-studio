//! Cancellable local bundle export; no network and no original-project save.
use super::*;
use crate::{assistant::chat::ChatMessage, document::Document};
use std::io::{Seek, SeekFrom};
use zip::write::SimpleFileOptions;

pub struct Report {
    pub description: String,
    pub metadata: serde_json::Value,
    pub capture: Capture,
    pub project: Option<Document>,
    pub conversation: Option<Vec<ChatMessage>>,
    pub screenshot: Option<Arc<eframe::egui::ColorImage>>,
    pub connection: Option<crate::machine::ConnectionSnapshot>,
    pub machine_communication: Option<crate::machine::WireSnapshot>,
}
pub struct ExportJob {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<Option<PathBuf>, String>>,
}
impl ExportJob {
    pub fn start(report: Report, ctx: eframe::egui::Context) -> Result<Self, String> {
        Self::spawn(
            ctx,
            format!(
                "SparkLine-report-{}-{}.zip",
                crate::BUILD_REVISION.trim(),
                unix_ms()
            ),
            move |target, cancel| write_report(report, target, cancel),
        )
    }
    pub(crate) fn connection(preview: String, ctx: eframe::egui::Context) -> Result<Self, String> {
        Self::spawn(
            ctx,
            format!("SparkLine-connection-{}.zip", crate::BUILD_REVISION.trim()),
            move |target, cancel| write_connection(&preview, target, cancel),
        )
    }
    fn spawn(
        ctx: eframe::egui::Context,
        filename: String,
        write: impl FnOnce(&Path, &AtomicBool) -> Result<(), String> + Send + 'static,
    ) -> Result<Self, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("sparkline-feedback".into())
            .spawn(move || {
                let result = (|| {
                    if worker_cancel.load(Ordering::Relaxed) {
                        return Ok(None);
                    }
                    let target = rfd::FileDialog::new()
                        .add_filter("ZIP report", &["zip"])
                        .set_file_name(filename)
                        .save_file();
                    let Some(mut target) = target else {
                        return Ok(None);
                    };
                    if target.extension().is_none() {
                        target.set_extension("zip");
                    }
                    if worker_cancel.load(Ordering::Relaxed) {
                        return Ok(None);
                    }
                    write(&target, &worker_cancel)?;
                    Ok(Some(target))
                })();
                let _ = sender.send(result);
                ctx.request_repaint();
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { cancel, receiver })
    }
    pub fn poll(&self) -> Option<Result<Option<PathBuf>, String>> {
        match self.receiver.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                Some(Err("Feedback worker stopped unexpectedly".into()))
            }
        }
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Drop for ExportJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Report export cancelled".into())
    } else {
        Ok(())
    }
}
fn add<W: Write + Seek>(
    zip: &mut zip::ZipWriter<W>,
    name: &str,
    bytes: &[u8],
    total: &mut u64,
    cancel: &AtomicBool,
) -> Result<(), String> {
    check(cancel)?;
    *total = total
        .checked_add(bytes.len() as u64)
        .ok_or("Report is too large")?;
    if *total > REPORT_BYTES {
        return Err("Report exceeds 64 MiB. Remove an optional attachment and try again.".into());
    }
    zip.start_file(
        name,
        SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(0o600),
    )
    .map_err(|e| e.to_string())?;
    for chunk in bytes.chunks(64 * 1024) {
        check(cancel)?;
        zip.write_all(chunk).map_err(|e| e.to_string())?;
    }
    Ok(())
}
pub fn write_report(mut report: Report, target: &Path, cancel: &AtomicBool) -> Result<(), String> {
    check(cancel)?;
    if report.description.len() > 16 * 1024 {
        return Err("Description exceeds 16 KiB".into());
    }
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(temporary.as_file_mut());
    let mut total = 0;
    let (events, rejected) = read_events(&report.capture);
    report.metadata["journal"] = serde_json::json!({"dropped_events":report.capture.dropped,"storage_error":report.capture.io_failed,"rejected_log_records":rejected,"event_count":events.len()});
    report.metadata["attachments"] = serde_json::json!({"project":report.project.is_some(),"conversation":report.conversation.is_some(),"screenshot":report.screenshot.is_some(),"connection":report.connection.is_some(),"machine_communication":report.machine_communication.is_some()});
    add(
        &mut zip,
        "report.json",
        &serde_json::to_vec_pretty(&report.metadata).map_err(|e| e.to_string())?,
        &mut total,
        cancel,
    )?;
    add(
        &mut zip,
        "description.txt",
        report.description.as_bytes(),
        &mut total,
        cancel,
    )?;
    add(
        &mut zip,
        "events.json",
        &serde_json::to_vec_pretty(&events).map_err(|e| e.to_string())?,
        &mut total,
        cancel,
    )?;
    add(&mut zip, "README.txt", b"SparkLine Studio feedback report\nReview before sharing. Nothing was sent automatically.\nreport.json: capture-time build/platform/state and numeric AI usage.\nevents.json: bounded allowlisted events collected only while debug mode was enabled; recent events may be absent after abrupt termination.\nNo credentials, configuration files, environment or automatic project/chat content. machine-communication.json: recent machine communication, recorded even with debug off and included when selected. It may contain device identifiers, coordinates and G-code.\nDescription and optional attachments including connection.json may contain private information.\nThis archive is not encrypted. Treat it as private.\n", &mut total, cancel)?;
    if let Some(trace) = &report.machine_communication {
        add(
            &mut zip,
            "machine-communication.json",
            &serde_json::to_vec(trace).map_err(|e| e.to_string())?,
            &mut total,
            cancel,
        )?;
    }
    if let Some(connection) = &report.connection {
        add(
            &mut zip,
            "connection.json",
            &serde_json::to_vec_pretty(connection).map_err(|e| e.to_string())?,
            &mut total,
            cancel,
        )?;
    }
    if let Some(messages) = &report.conversation {
        add(
            &mut zip,
            "conversation.json",
            &serde_json::to_vec_pretty(messages).map_err(|e| e.to_string())?,
            &mut total,
            cancel,
        )?;
    }
    if let Some(image) = &report.screenshot {
        let rgba_len = image
            .pixels
            .len()
            .checked_mul(4)
            .ok_or("Screenshot is too large")?;
        if rgba_len as u64 > REPORT_BYTES {
            return Err("Screenshot exceeds 64 MiB".into());
        }
        let pixels: Vec<u8> = image.pixels.iter().flat_map(|p| p.to_array()).collect();
        let mut png = Vec::new();
        {
            let mut encoder =
                png::Encoder::new(&mut png, image.size[0] as u32, image.size[1] as u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .map_err(|e| e.to_string())?
                .write_image_data(&pixels)
                .map_err(|e| e.to_string())?;
        }
        add(&mut zip, "screenshot.png", &png, &mut total, cancel)?;
    }
    if let Some(document) = &report.project {
        check(cancel)?;
        let directory = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
        let path = directory.path().join("project.spark");
        crate::project_storage::save(document, &path, None, cancel)?;
        let file = fs::File::open(path).map_err(|e| e.to_string())?;
        if file.metadata().map_err(|e| e.to_string())?.len() > REPORT_BYTES.saturating_sub(total) {
            return Err("Project attachment exceeds the 64 MiB report budget".into());
        }
        let mut bytes = Vec::new();
        file.take(REPORT_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        add(&mut zip, "project.spark", &bytes, &mut total, cancel)?;
    }
    zip.finish().map_err(|e| e.to_string())?;
    publish(temporary, target, cancel)
}

/// No access to application state, the full report or the raw wire journal.
pub(super) fn write_connection(
    preview: &str,
    target: &Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    check(cancel)?;
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(temporary.as_file_mut());
    add(
        &mut zip,
        "connection-report.json",
        preview.as_bytes(),
        &mut 0,
        cancel,
    )?;
    zip.finish().map_err(|e| e.to_string())?;
    publish(temporary, target, cancel)
}

fn publish(
    mut temporary: tempfile::NamedTempFile,
    target: &Path,
    cancel: &AtomicBool,
) -> Result<(), String> {
    temporary.as_file_mut().flush().map_err(|e| e.to_string())?;
    if temporary
        .as_file_mut()
        .seek(SeekFrom::End(0))
        .map_err(|e| e.to_string())?
        > REPORT_BYTES + 64 * 1024
    {
        return Err("Report exceeds the archive size budget".into());
    }
    temporary.as_file().sync_all().map_err(|e| e.to_string())?;
    check(cancel)?;
    temporary.persist(target).map_err(|e| e.error.to_string())?;
    Ok(())
}
