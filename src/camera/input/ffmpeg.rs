//! Transitional Linux bridge.
use super::*;
use std::process::{Command, Stdio};
fn tool() -> Result<Command> {
    let mut command = Command::new(
        ["/usr/bin/ffmpeg", "/usr/local/bin/ffmpeg"]
            .into_iter()
            .find(|f| Path::new(f).is_file())
            .ok_or(Fault::MissingTool)?,
    );
    command
        .env_remove("FFREPORT")
        .args(["-nostdin", "-hide_banner"])
        .stdin(Stdio::null());
    Ok(command)
}
#[cfg(not(target_os = "macos"))]
fn invoke(cmd: &mut Command, listing: bool, stop: &Stop) -> Result<Vec<u8>> {
    use std::{
        thread,
        time::{Duration, Instant},
    };
    stop.check()?;
    let mut child = cmd
        .stderr(if listing {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(if listing {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .spawn()
        .map_err(|_| Fault::Unavailable)?;
    let source: Box<dyn Read + Send> = if listing {
        Box::new(child.stderr.take().unwrap())
    } else {
        Box::new(child.stdout.take().unwrap())
    };
    let reader = thread::spawn(move || {
        let mut data = Vec::new();
        source
            .take(if listing { 128 * 1024 } else { MAX_INPUT + 1 })
            .read_to_end(&mut data)
            .map_err(|_| Fault::Format)?;
        Ok(data)
    });
    let started = Instant::now();
    loop {
        let state = if stop.check().is_err() {
            Err(Fault::Cancelled)
        } else if started.elapsed() > Duration::from_secs(5) {
            Err(Fault::Timeout)
        } else {
            child.try_wait().map_err(|_| Fault::Unavailable)
        };
        match state {
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Ok(Some(exit)) => {
                let data = reader.join().map_err(|_| Fault::Format)??;
                return if listing || exit.success() {
                    Ok(data)
                } else {
                    Err(Fault::Unavailable)
                };
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return Err(e);
            }
        }
    }
}
#[cfg(all(not(windows), not(target_os = "macos")))]
pub fn list(stop: &Stop) -> Result<Vec<Device>> {
    let _ = tool()?;
    let mut out = Vec::new();
    for dir in ["/dev/v4l/by-id", "/dev/v4l/by-path"] {
        for entry in std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .take(128)
        {
            stop.check()?;
            if !entry.file_name().to_string_lossy().ends_with("-index0") {
                continue;
            }
            let Some(path) = entry.path().canonicalize().ok() else {
                continue;
            };
            if path.parent() != Some(Path::new("/dev")) {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name
                .strip_prefix("video")
                .is_none_or(|n| n.parse::<u32>().is_err())
            {
                continue;
            }
            let label = std::fs::read_to_string(
                Path::new("/sys/class/video4linux").join(name).join("name"),
            )
            .unwrap_or_else(|_| name.to_owned());
            out.push(Device {
                label: format!("{} ({})", label.trim(), name),
                id: entry.path().to_string_lossy().into_owned(),
            });
        }
        if !out.is_empty() {
            break;
        }
    }
    Ok(out)
}

#[cfg(not(target_os = "macos"))]
pub fn capture(device: &Device, stop: &Stop) -> Result<Frame> {
    let mut cmd = tool()?;
    cmd.args(["-f", "v4l2", "-i", &device.id]);
    let bytes = invoke(
        cmd.args([
            "-map",
            "0:v:0",
            "-an",
            "-frames:v",
            "1",
            "-c:v",
            "png",
            "-f",
            "image2pipe",
            "pipe:1",
        ]),
        false,
        stop,
    )?;
    decode(&bytes, stop)
}
