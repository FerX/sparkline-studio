//! Public release discovery. No document, device or account information crosses this boundary.
mod activation;
mod notes;
pub(crate) use notes::ReleaseNotes;
mod package;
#[cfg(test)]
mod tests;

use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

pub(crate) use activation::{redirect, AfterClose, Store};
pub(crate) use package::Ready;

const INDEX: &str = "https://api.github.com/repos/FerX/sparkline-studio/releases?per_page=30";
const RELEASES: &str = "https://github.com/FerX/sparkline-studio/releases";
const MIB: u64 = 1024 * 1024;
const MAX_ARCHIVE: u64 = 768 * MIB;
const MAX_MANIFEST: u64 = 2 * MIB;
const MAX_INDEX: u64 = 4 * MIB;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) enum Error {
    Network,
    Invalid,
    Storage,
    Cancelled,
    Untrusted,
    Expired,
    Incompatible,
    Startup,
    AccessDenied,
    FileBusy,
    Protection,
}

impl Error {
    fn launch_failure(code: Option<i32>) -> Self {
        match code {
            Some(5) => Self::AccessDenied,
            Some(32 | 33) => Self::FileBusy,
            Some(225 | 226) => Self::Protection,
            _ => Self::Startup,
        }
    }

    fn failure_flag(self) -> &'static str {
        match self {
            Self::AccessDenied => "--update-failed=denied",
            Self::FileBusy => "--update-failed=busy",
            Self::Protection => "--update-failed=protection",
            _ => "--update-failed",
        }
    }

    pub(crate) fn from_failure_flag(arg: &str) -> Option<Self> {
        [
            Self::Startup,
            Self::AccessDenied,
            Self::FileBusy,
            Self::Protection,
        ]
        .into_iter()
        .find(|e| e.failure_flag() == arg)
    }
}

impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Storage
    }
}
type Result<T> = std::result::Result<T, Error>;

#[derive(Default)]
pub(crate) struct Progress {
    pub cancel: AtomicBool,
    pub total: AtomicU64,
    pub received: AtomicU64,
    pub verifying: AtomicBool,
}
impl Progress {
    fn check(&self) -> Result<()> {
        if self.cancel.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Policy {
    target: &'static str,
    version: [u32; 3],
    revision: u64,
    beta: bool,
    key: Option<[u8; 32]>,
}

fn target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("macOS-arm64"),
        ("macos", "x86_64") => Some("macOS-x86_64"),
        ("linux", "aarch64") => Some("Linux-aarch64"),
        ("linux", "x86_64") => Some("Linux-x86_64"),
        ("windows", "x86_64") => Some("Windows-x64"),
        _ => None,
    }
}

fn number(value: &str) -> Option<u64> {
    let n: u64 = value.parse().ok()?;
    (n.to_string() == value).then_some(n)
}

fn version(value: &str) -> Option<[u32; 3]> {
    let mut parts = value.split('.');
    let mut next = || u32::try_from(number(parts.next()?)?).ok();
    let result = [next()?, next()?, next()?];
    parts.next().is_none().then_some(result)
}

/// Store packages must never start an externally staged build or contact the release feed.
pub(crate) fn microsoft_store() -> bool {
    (cfg!(target_os = "windows") || cfg!(debug_assertions))
        && std::env::current_exe().is_ok_and(|exe| store_marker(&exe))
}

fn store_marker(exe: &std::path::Path) -> bool {
    exe.with_file_name("microsoft-store.flag").is_file()
}

#[cfg(test)]
#[test]
fn store_channel_is_local_to_the_executable() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("sparkline-studio.exe");
    for name in ["managed.flag", "portable.flag"] {
        std::fs::write(dir.path().join(name), []).unwrap();
        assert!(!store_marker(&exe));
    }
    std::fs::write(dir.path().join("microsoft-store.flag"), b"1").unwrap();
    assert!(store_marker(&exe));
    assert!(!store_marker(&dir.path().join("other/app.exe")));
}

impl Policy {
    pub fn current() -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Trust {
            channel: String,
            ed25519: Option<String>,
        }
        let trust: Trust = serde_json::from_str(include_str!("../../assets/update-trust.json"))
            .map_err(|_| Error::Untrusted)?;
        let key = trust
            .ed25519
            .map(|value| {
                STANDARD
                    .decode(value)
                    .ok()
                    .and_then(|b| b.try_into().ok())
                    .ok_or(Error::Untrusted)
            })
            .transpose()?;
        Ok(Self {
            target: target().ok_or(Error::Incompatible)?,
            version: version(env!("CARGO_PKG_VERSION")).ok_or(Error::Invalid)?,
            revision: number(crate::BUILD_REVISION.trim()).ok_or(Error::Invalid)?,
            beta: match trust.channel.as_str() {
                "beta" => true,
                "stable" => false,
                _ => return Err(Error::Invalid),
            },
            key: key.filter(|_| !crate::preferences::distribution_profile().1),
        })
    }

    fn accepts(&self, tag: &str, revision: u64) -> bool {
        let Some((v, beta)) = parse_tag(tag) else {
            return false;
        };
        revision > self.revision
            && v >= self.version
            && beta.is_none_or(|b| self.beta && b == revision)
    }

    fn identifies_current_build(&self, tag: &str, revision: u64) -> bool {
        self.revision == revision
            && parse_tag(tag) == Some((self.version, self.beta.then_some(revision)))
    }

    pub fn check(&self, progress: &Progress) -> Result<Discovery> {
        let mut bytes = Vec::new();
        fetch(INDEX, MAX_INDEX, None, &mut bytes, progress)?;
        self.select(&bytes)
    }

    fn select(&self, bytes: &[u8]) -> Result<Discovery> {
        let releases: Vec<Release> = serde_json::from_slice(bytes).map_err(|_| Error::Invalid)?;
        if releases.len() > 30 {
            return Err(Error::Invalid);
        }
        let mut best: Option<Offer> = None;
        let mut notes = None;
        let mut published = None;
        for release in releases {
            if release.draft {
                continue;
            }
            let tag = release.tag_name;
            let Some((_, beta)) = parse_tag(&tag) else {
                continue;
            };
            if release.prerelease != beta.is_some() {
                continue;
            }
            let suffix = if self.target.starts_with("macOS-") {
                ".dmg"
            } else if self.target.starts_with("Linux-") {
                ".tar.gz"
            } else {
                ".zip"
            };
            let prefix = format!("SparkLine-Studio-{}-", self.target);
            let mut builds = release
                .assets
                .iter()
                .filter_map(|a| number(a.name.strip_prefix(&prefix)?.strip_suffix(suffix)?));
            let Some(revision) = builds.next() else {
                continue;
            };
            if builds.next().is_some() {
                return Err(Error::Invalid);
            }
            if !self.accepts(&tag, revision) {
                // A development build can be ahead of the published build of the same version.
                if best.is_none()
                    && (self.identifies_current_build(&tag, revision)
                        || (!self.beta
                            && parse_tag(&tag) == Some((self.version, None))
                            && revision < self.revision))
                    && published.is_none_or(|previous| revision > previous)
                {
                    published = Some(revision);
                    notes = ReleaseNotes::parse(&tag, revision, release.body.as_deref());
                }
                continue;
            }
            let stem = format!("SparkLine-Update-{}-{revision}", self.target);
            let mut offer = Offer {
                tag,
                revision,
                automatic: false,
                stem,
            };
            let count = |name: &str| release.assets.iter().filter(|a| a.name == name).count();
            offer.automatic = self.key.is_some()
                && count(&offer.asset("json")) == 1
                && count(&offer.asset("zip")) == 1;
            if best.as_ref().is_some_and(|b| b.revision == revision) {
                return Err(Error::Invalid);
            }
            if best.as_ref().is_none_or(|b| b.revision < revision) {
                notes = ReleaseNotes::parse(&offer.tag, revision, release.body.as_deref());
                best = Some(offer);
            }
        }
        Ok(Discovery { offer: best, notes })
    }
}

fn parse_tag(tag: &str) -> Option<([u32; 3], Option<u64>)> {
    let value = tag.strip_prefix('v')?;
    if let Some((v, n)) = value.split_once("-beta.") {
        return Some((version(v)?, Some(number(n)?)));
    }
    Some((version(value)?, None))
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    body: Option<String>,
    prerelease: bool,
    draft: bool,
    assets: Vec<Asset>,
}
#[derive(Debug, Default)]
pub(crate) struct Discovery {
    pub offer: Option<Offer>,
    pub notes: Option<ReleaseNotes>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
}

#[derive(Clone, Debug)]
pub(crate) struct Offer {
    pub tag: String,
    pub revision: u64,
    pub automatic: bool,
    stem: String,
}
impl Offer {
    fn asset(&self, ext: &str) -> String {
        format!("{}.{ext}", self.stem)
    }
    pub fn page(&self) -> String {
        format!("{RELEASES}/tag/{}", self.tag)
    }
    fn url(&self, ext: &str) -> String {
        format!("{RELEASES}/download/{}/{}", self.tag, self.asset(ext))
    }
}

// Construct all URLs locally. Redirects for signed assets may lead to GitHub's HTTPS CDN.
fn fetch(
    url: &str,
    limit: u64,
    expected: Option<u64>,
    output: &mut impl Write,
    progress: &Progress,
) -> Result<()> {
    progress.check()?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(if url == INDEX { 0 } else { 3 })
        .timeout_global(Some(Duration::from_secs(if expected.is_some() {
            300
        } else {
            20
        })))
        .timeout_connect(Some(Duration::from_secs(8)))
        .timeout_recv_body(Some(Duration::from_secs(15)))
        .build()
        .into();
    let response = agent
        .get(url)
        .header("User-Agent", "SparkLine-Studio")
        .header("Accept-Encoding", "identity")
        .call()
        .map_err(|_| Error::Network)?;
    if response.status() != 200 {
        return Err(Error::Network);
    }
    let mut reader = response
        .into_body()
        .into_with_config()
        .limit(limit + 1)
        .reader();
    transfer(&mut reader, output, limit, expected, progress)
}

fn transfer(
    input: &mut impl Read,
    output: &mut impl Write,
    limit: u64,
    expected: Option<u64>,
    progress: &Progress,
) -> Result<()> {
    let mut buffer = [0; 65536];
    let mut total = 0;
    loop {
        progress.check()?;
        let n = input.read(&mut buffer).map_err(|_| Error::Network)?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > limit {
            return Err(Error::Invalid);
        }
        output.write_all(&buffer[..n])?;
        if expected.is_some() {
            progress.received.store(total, Ordering::Relaxed);
        }
    }
    progress.check()?;
    if expected.is_some_and(|e| e != total) {
        return Err(Error::Invalid);
    }
    Ok(())
}
