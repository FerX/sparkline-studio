//! Optional daily installation count. Never serialize this state into preferences.
use super::{
    localization::{self, UiLocale},
    Studio,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Consent {
    id: String,
    last: Option<u64>,
}

fn read(path: &Path) -> Option<Consent> {
    let file = fs::File::open(path).ok()?;
    if file.metadata().ok()?.len() > 128 {
        return None;
    }
    let c: Consent = serde_json::from_reader(file).ok()?;
    let b = c.id.as_bytes();
    (b.len() == 36
        && b[14] == b'4'
        && b"89ab".contains(&b[19])
        && b.iter().enumerate().all(|(i, x)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                *x == b'-'
            } else {
                x.is_ascii_hexdigit()
            }
        }))
    .then_some(c)
}
fn update(path: &Path, choice: Option<bool>, day: Option<u64>) -> io::Result<Option<String>> {
    if choice.is_none() && !path.exists() {
        return Ok(None);
    }
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(dir)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_added_extension("lock"))?;
    lock.try_lock().map_err(io::Error::from)?;
    if choice == Some(false) {
        match fs::remove_file(path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e),
        }
        return Ok(None);
    }
    let mut state = match read(path) {
        Some(c) => c,
        None if choice == Some(true) => {
            let mut bytes = [0; 16];
            getrandom::fill(&mut bytes).map_err(|_| io::Error::other("random"))?;
            bytes[6] = (bytes[6] & 15) | 64;
            bytes[8] = (bytes[8] & 63) | 128;
            let h = format!("{:032x}", u128::from_be_bytes(bytes));
            Consent {
                id: format!(
                    "{}-{}-{}-{}-{}",
                    &h[..8],
                    &h[8..12],
                    &h[12..16],
                    &h[16..20],
                    &h[20..]
                ),
                last: None,
            }
        }
        None => return Ok(None),
    };
    if day <= state.last && choice.is_none() {
        return Ok(None);
    }
    if day > state.last {
        state.last = day;
    }
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(&serde_json::to_vec(&state)?)?;
    tmp.persist(path)?;
    Ok(day.map(|_| state.id))
}
fn payload(id: &str, locale: UiLocale) -> String {
    serde_json::json!({"id":id,"version":env!("CARGO_PKG_VERSION"),"build":crate::BUILD_REVISION.trim(),"os":std::env::consts::OS,"arch":std::env::consts::ARCH,"language":match locale{UiLocale::Italian=>"it",UiLocale::English=>"en"}}).to_string()
}
fn endpoint() -> Option<&'static str> {
    match option_env!("SPARKLINE_USAGE_ENDPOINT") {
        Some(url @ "https://sparkline-segnalazioni.fernandofigaroli.chatgpt.site/v1/usage") => {
            Some(url)
        }
        #[cfg(debug_assertions)]
        Some(url @ "http://127.0.0.1:18742/v1/usage") => Some(url),
        #[cfg(debug_assertions)]
        Some(url @ "http://127.0.0.1:18740/v1/usage") => Some(url),
        _ => None,
    }
}
impl Studio {
    fn usage_path(&self) -> std::path::PathBuf {
        self.preferences_path.with_added_extension("usage")
    }
    pub(super) fn usage_enabled(&self) -> bool {
        read(&self.usage_path()).is_some()
    }
    pub(super) fn usage_choice(&mut self, choice: Option<bool>) {
        if !self.usage_allowed {
            return;
        }
        let path = self.usage_path();
        if let Some(value) = choice {
            if update(&path, Some(value), None).is_err() {
                self.notice = self.notice_text("usage.error");
                return;
            }
            if !value {
                return;
            }
        }
        let Some(url) = endpoint() else {
            return;
        };
        let locale = localization::locale_for_preference(self.preferences.display.language);
        let _ = std::thread::Builder::new()
            .name("usage".into())
            .spawn(move || {
                let Ok(time) = SystemTime::now().duration_since(UNIX_EPOCH) else {
                    return;
                };
                let Ok(Some(id)) = update(&path, None, Some(time.as_secs() / 86400)) else {
                    return;
                };
                let agent: ureq::Agent = ureq::Agent::config_builder()
                    .timeout_global(Some(Duration::from_secs(5)))
                    .max_redirects(0)
                    .build()
                    .into();
                if read(&path).is_some_and(|c| c.id == id) {
                    let _ = agent
                        .post(url)
                        .header("Content-Type", "application/json")
                        .send(payload(&id, locale).as_bytes());
                }
            });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opt_in_daily_and_revoke() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("prefs.usage");
        assert_eq!(update(&p, None, Some(1)).unwrap(), None);
        assert!(!p.exists());
        update(&p, Some(true), None).unwrap();
        let id = update(&p, None, Some(1)).unwrap().unwrap();
        assert_eq!(update(&p, None, Some(1)).unwrap(), None);
        assert_eq!(update(&p, None, Some(0)).unwrap(), None);
        assert_eq!(update(&p, None, Some(2)).unwrap().unwrap(), id);
        update(&p, Some(false), None).unwrap();
        assert!(!p.exists());
        assert_eq!(update(&p, None, Some(3)).unwrap(), None);
        update(&p, Some(true), None).unwrap();
        assert_ne!(read(&p).unwrap().id, id);
        fs::write(&p, "{}").unwrap();
        assert_eq!(update(&p, None, Some(4)).unwrap(), None);
    }
    #[test]
    fn strict_fields() {
        let v: serde_json::Value =
            serde_json::from_str(&payload("test", UiLocale::Italian)).unwrap();
        assert_eq!(v["language"], "it");
        assert_eq!(v.as_object().unwrap().len(), 6);
        for k in ["id", "version", "build", "os", "arch"] {
            assert!(v[k].is_string())
        }
    }
}
