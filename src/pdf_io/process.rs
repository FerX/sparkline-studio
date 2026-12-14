//! Trusted one-shot worker ownership; kill/reap precedes joining pipe threads.
use super::{cancelled, wire};
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{atomic::AtomicBool, mpsc},
    time::{Duration, Instant},
};
struct Reaped(std::process::Child);
impl std::ops::Deref for Reaped {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for Reaped {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl Drop for Reaped {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
pub(super) fn bundled_worker(cancel: &AtomicBool) -> Result<PathBuf, String> {
    #[cfg(test)]
    if let Some(path) = std::env::var_os("SPARKLINE_PDF_WORKER_TEST") {
        return Ok(path.into());
    }
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let directory = executable.parent().ok_or("Missing application directory")?;
    let runtime = if cfg!(windows) {
        directory.join("runtime")
    } else {
        directory.to_owned()
    };
    let worker = runtime.join(if cfg!(windows) {
        "sparkline-pdf-worker.exe"
    } else {
        "sparkline-pdf-worker"
    });
    let manifest = if cfg!(target_os = "macos") {
        directory
            .parent()
            .ok_or("Missing application Contents directory")?
            .join("Resources/pdf-worker.json")
    } else {
        runtime.join("pdf-worker.json")
    };
    let bytes = std::fs::read(manifest).map_err(|_| "Bundled PDF importer is missing")?;
    if bytes.len() > 4096 {
        return Err("Invalid PDF worker manifest".into());
    }
    let manifest: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "Invalid PDF worker manifest")?;
    if manifest["identity"] != wire::IDENTITY {
        return Err("Unsupported PDF worker identity".into());
    }
    let mut file = std::fs::File::open(&worker).map_err(|_| "Bundled PDF importer is missing")?;
    if file.metadata().map_err(|e| e.to_string())?.len() > 256 * 1024 * 1024 {
        return Err("PDF runtime exceeds its size limit".into());
    }
    let mut hash = Sha256::new();
    let mut chunk = [0u8; 64 * 1024];
    loop {
        cancelled(cancel)?;
        let count = file.read(&mut chunk).map_err(|e| e.to_string())?;
        if count == 0 {
            break;
        }
        hash.update(&chunk[..count]);
    }
    if manifest["sha256"].as_str() != Some(format!("{:x}", hash.finalize()).as_str()) {
        return Err("PDF runtime integrity check failed".into());
    }
    Ok(worker)
}
pub(super) fn run(
    worker: &Path,
    bytes: Vec<u8>,
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
    timeout: Duration,
) -> Result<wire::Frame, String> {
    cancelled(cancel)?;
    if bytes.is_empty()
        || bytes.len() > wire::MAX_INPUT
        || !worker.is_absolute()
        || !worker.is_file()
    {
        return Err("A trusted PDF worker and 1..64 MiB input are required".into());
    }
    let mut child = crate::process_window::hide_console(&mut Command::new(worker))
        .env_clear()
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not start PDF importer: {e}"))?;
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err("Missing PDF worker pipes".into());
    };
    std::thread::scope(|scope| {
        let mut child = Reaped(child);
        let (tx, rx) = mpsc::sync_channel(1);
        scope.spawn(move || {
            let request = wire::Request {
                version: wire::VERSION,
                pdf_base64: STANDARD.encode(bytes),
            };
            let _ = serde_json::to_writer(&mut stdin, &request);
            let _ = stdin.flush();
            drop(stdin);
        });
        scope.spawn(move || {
            let mut reader = BufReader::new(stdout);
            for _ in 0..=66 {
                let mut bytes = Vec::new();
                let mut frame = reader
                    .by_ref()
                    .take((wire::MAX_FRAME + 1) as u64)
                    .read_until(b'\n', &mut bytes)
                    .map_err(|e| e.to_string())
                    .and_then(|_| {
                        if bytes.is_empty()
                            || bytes.len() > wire::MAX_FRAME
                            || bytes.last() != Some(&b'\n')
                        {
                            Err("Invalid or oversized PDF worker frame".into())
                        } else {
                            serde_json::from_slice::<wire::Frame>(&bytes)
                                .map_err(|_| "Malformed PDF worker response".into())
                        }
                    });
                let terminal = !matches!(frame, Ok(wire::Frame::Progress { .. }));
                if terminal && frame.is_ok() {
                    let mut extra = [0];
                    if reader.read(&mut extra).map_or(true, |n| n != 0) {
                        frame = Err("PDF worker returned trailing terminal output".into());
                    }
                }
                if tx.send(frame).is_err() || terminal {
                    break;
                }
            }
        });
        let start = Instant::now();
        let mut latest = None;
        let result = (|| loop {
            cancelled(cancel)?;
            if start.elapsed() > timeout {
                return Err("PDF import exceeded its worker time limit".into());
            }
            let frame = match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(frame) => frame?,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err("PDF worker output stopped".into()),
            };
            match frame {
                wire::Frame::Progress {
                    version,
                    completed,
                    total,
                } => {
                    if version != wire::VERSION
                        || total == 0
                        || total > 64
                        || completed > total
                        || latest.is_some_and(|(done, count)| total != count || completed < done)
                    {
                        return Err("PDF worker progress identity is invalid".into());
                    }
                    latest = Some((completed, total));
                    progress(completed, total);
                }
                wire::Frame::Error { version, message } => {
                    if version != wire::VERSION || message.len() > 2048 {
                        return Err("Invalid PDF worker error".into());
                    }
                    return Err(message);
                }
                report @ wire::Frame::Report { .. } => {
                    let wire::Frame::Report { version, pages, .. } = &report else {
                        unreachable!()
                    };
                    if *version != wire::VERSION || latest != Some((pages.len(), pages.len())) {
                        return Err("PDF worker report arrived before complete progress".into());
                    }
                    loop {
                        cancelled(cancel)?;
                        if start.elapsed() > timeout {
                            return Err("PDF worker did not exit within its time limit".into());
                        }
                        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
                            if !status.success() {
                                return Err("PDF worker failed after preparing its report".into());
                            }
                            return Ok(report);
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            }
        })();
        let _ = child.kill();
        let _ = child.wait();
        drop(rx);
        result
    })
}
