//! Loopback-only experiment. Never infer consent from the installation counter.
use super::Studio;
use std::{fs, io::Write, path::Path, time::Duration};

pub(super) fn available() -> bool {
    cfg!(debug_assertions)
        && option_env!("SPARKLINE_LOCAL_LAUNCH_TEST") == Some("1")
        && std::env::args().any(|a| a == "--preferences-file")
        && option_env!("SPARKLINE_USAGE_ENDPOINT") == Some("http://127.0.0.1:18742/v1/usage")
}
fn enabled(path: &Path) -> bool {
    fs::read(path).is_ok_and(|v| v == b"on")
}
fn save(path: &Path, on: bool) -> std::io::Result<()> {
    let dir = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(if on { b"on" } else { b"off" })?;
    tmp.persist(path)?;
    Ok(())
}
fn fresh(p: &Path) -> bool {
    [
        p.to_owned(),
        p.with_added_extension("support"),
        p.with_added_extension("usage"),
        p.with_added_extension("launch"),
    ]
    .iter()
    .all(|f| matches!(f.try_exists(), Ok(false)))
}
impl Studio {
    pub(super) fn launch_enabled(&self) -> bool {
        available() && enabled(&self.preferences_path.with_added_extension("launch"))
    }
    pub(super) fn launch_default(&self) -> bool {
        available() && self.usage_allowed && fresh(&self.preferences_path)
    }
    pub(super) fn launch_choice(&mut self, choice: Option<bool>) {
        if !available() || !self.usage_allowed {
            return;
        }
        let path = self.preferences_path.with_added_extension("launch");
        if let Some(on) = choice {
            if save(&path, on).is_err() {
                self.notice = self.notice_text("usage.error");
                return;
            }
        }
        if self.launch_attempted || !enabled(&path) {
            return;
        }
        self.launch_attempted = true;
        let _ = std::thread::Builder::new()
            .name("launch-count".into())
            .spawn(move || send(&path));
    }
}

fn send(path: &Path) {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], 18741));
    let timeout = Duration::from_secs(1);
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(&addr, timeout) else {
        return;
    };
    if stream.set_write_timeout(Some(timeout)).is_err() || !enabled(path) {
        return;
    }
    let version = env!("CARGO_PKG_VERSION");
    let _ = write!(
        stream,
        concat!(
            "POST /v1/launch HTTP/1.1\r\nHost: 127.0.0.1:18741\r\n",
            "Content-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}"
        ),
        version.len(),
        version
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_profiles_are_never_preselected() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("prefs");
        assert!(fresh(&p));
        for file in [
            p.clone(),
            p.with_added_extension("support"),
            p.with_added_extension("usage"),
            p.with_added_extension("launch"),
        ] {
            fs::write(&file, b"?").unwrap();
            assert!(!fresh(&p));
            assert!(!enabled(&file));
            fs::remove_file(file).unwrap();
        }
    }
    #[test]
    fn toggle_is_independent() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("prefs");
        let f = p.with_added_extension("launch");
        let id = p.with_added_extension("usage");
        fs::write(&id, b"untouched").unwrap();
        for on in [true, false] {
            save(&f, on).unwrap();
            assert_eq!(enabled(&f), on);
            assert_eq!(fs::read(&id).unwrap(), b"untouched");
        }
    }
}
