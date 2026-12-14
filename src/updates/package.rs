//! Only signed, complete application trees can enter the per-user version store.
use super::{fetch, Error, Offer, Policy, Progress, Result, Store, MAX_ARCHIVE, MAX_MANIFEST};
#[cfg(test)]
#[path = "package_tests.rs"]
mod tests;
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::signature;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    payload: String,
    signature: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: String,
    size: u64,
    sha256: String,
    executable: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    product: String,
    tag: String,
    revision: u64,
    target: String,
    expires: u64,
    bytes: u64,
    sha256: String,
    files: Vec<Entry>,
}

#[derive(Debug, Clone)]
pub(crate) struct Ready {
    pub(super) id: String,
    pub(super) exe: PathBuf,
    pub(super) revision: u64,
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
}

// Keep the original archive name and a bounded number of independent retries.
const COPY_SUFFIXES: [&str; 4] = ["", ".1", ".2", ".3"];
pub(super) const MAX_COPY_ID: u64 = 66;

pub(super) fn archive_digest(id: &str) -> Option<&str> {
    let (hash, suffix) = id.split_at_checked(64)?;
    (digest(hash) && COPY_SUFFIXES.contains(&suffix)).then_some(hash)
}

fn safe_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 500
        && value.split('/').all(|part| {
            let stem = part
                .split('.')
                .next()
                .unwrap_or("")
                .trim_end()
                .to_ascii_uppercase();
            !part.is_empty()
                && part.len() <= 200
                && !part.ends_with(['.', ' '])
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b" ._+-()@".contains(&c))
                && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                && !(stem.len() == 4
                    && (stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.as_bytes()[3].is_ascii_digit())
        })
}

pub(super) fn executable(target: &str) -> &'static str {
    if target.starts_with("macOS-") {
        "SparkLine Studio.app/Contents/MacOS/sparkline-studio"
    } else if target == "Windows-x64" {
        "sparkline-studio.exe"
    } else {
        "sparkline-studio"
    }
}

#[derive(Clone, Copy)]
pub(super) enum Phase<'a> {
    Download(&'a Offer),
    Restart,
    Confirm,
    Active,
}

fn validate(raw: &[u8], policy: &Policy, phase: Phase<'_>) -> Result<Manifest> {
    if raw.len() as u64 > MAX_MANIFEST {
        return Err(Error::Invalid);
    }
    let envelope: Envelope = serde_json::from_slice(raw).map_err(|_| Error::Invalid)?;
    let bytes = STANDARD
        .decode(envelope.payload)
        .map_err(|_| Error::Untrusted)?;
    let sig = STANDARD
        .decode(envelope.signature)
        .map_err(|_| Error::Untrusted)?;
    let key = policy.key.ok_or(Error::Untrusted)?;
    signature::UnparsedPublicKey::new(&signature::ED25519, key)
        .verify(&bytes, &sig)
        .map_err(|_| Error::Untrusted)?;
    let m: Manifest = serde_json::from_slice(&bytes).map_err(|_| Error::Invalid)?;
    let allowed = match phase {
        Phase::Confirm => policy.identifies_current_build(&m.tag, m.revision),
        Phase::Download(offer) => {
            policy.accepts(&m.tag, m.revision) && offer.tag == m.tag && offer.revision == m.revision
        }
        Phase::Restart | Phase::Active => policy.accepts(&m.tag, m.revision),
    };
    if m.product != "sparkline-studio-update-v1" || m.target != policy.target || !allowed {
        return Err(Error::Incompatible);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Error::Expired)?
        .as_secs();
    // Expiration prevents new installations. An already activated copy must keep working offline.
    if !matches!(phase, Phase::Active) && (m.expires <= now || m.expires - now > 366 * 24 * 3600) {
        return Err(Error::Expired);
    }
    if !(1..=MAX_ARCHIVE).contains(&m.bytes)
        || !digest(&m.sha256)
        || m.files.is_empty()
        || m.files.len() > 4096
    {
        return Err(Error::Invalid);
    }
    let mut names = BTreeSet::new();
    let mut total = 0u64;
    for item in &m.files {
        total = total.checked_add(item.size).ok_or(Error::Invalid)?;
        if total > m.bytes
            || !safe_path(&item.path)
            || !digest(&item.sha256)
            || !names.insert(item.path.to_ascii_lowercase())
        {
            return Err(Error::Invalid);
        }
    }
    m.check_layout()?;
    Ok(m)
}

impl Manifest {
    fn required(&self, path: &str, executable: bool) -> Result<&Entry> {
        self.files
            .iter()
            .find(|e| e.path == path && e.executable == executable && e.size > 0)
            .ok_or(Error::Incompatible)
    }

    fn resources(&self) -> &'static str {
        match self.target.as_str() {
            "Windows-x64" => "runtime/",
            "macOS-arm64" | "macOS-x86_64" => "SparkLine Studio.app/Contents/Resources/",
            _ => "",
        }
    }

    fn worker(&self, kind: &str) -> Result<(&Entry, &Entry)> {
        let path = match self.target.as_str() {
            "Windows-x64" => format!("runtime/sparkline-{kind}-worker.exe"),
            "macOS-arm64" | "macOS-x86_64" => {
                format!("SparkLine Studio.app/Contents/MacOS/sparkline-{kind}-worker")
            }
            _ => format!("sparkline-{kind}-worker"),
        };
        let binary = self.required(&path, true)?;
        let metadata = self.required(&format!("{}{kind}-worker.json", self.resources()), false)?;
        if binary.size > 256 * super::MIB || metadata.size > 4096 {
            return Err(Error::Incompatible);
        }
        Ok((binary, metadata))
    }

    fn check_layout(&self) -> Result<()> {
        self.required(executable(&self.target), true)?;
        for kind in ["python", "pdf"] {
            self.worker(kind)?;
        }
        for name in [
            "build-info.json",
            "licenses/index.json",
            "licenses/product/LICENSE",
            "licenses/THIRD-PARTY-NOTICES.txt",
        ] {
            self.required(&format!("{}{name}", self.resources()), false)?;
        }
        if self.target.starts_with("macOS-") {
            self.required(
                "SparkLine Studio.app/Contents/MacOS/sparkline-speech-worker",
                true,
            )?;
            self.required("SparkLine Studio.app/Contents/Info.plist", false)?;
        } else {
            self.required(&format!("{}SHA256SUMS.txt", self.resources()), false)?;
        }
        if self.target == "Windows-x64" {
            for name in ["opengl32.dll", "libgallium_wgl.dll"] {
                self.required(&format!("runtime/graphics/{name}"), false)?;
            }
        }
        Ok(())
    }

    fn verify_workers(&self, root: &Path) -> Result<()> {
        #[derive(Deserialize)]
        struct Worker {
            identity: String,
            sha256: String,
        }
        for kind in ["python", "pdf"] {
            let (binary, metadata) = self.worker(kind)?;
            let bytes = read_limited(&root.join(&metadata.path), 4096)?;
            let worker: Worker = serde_json::from_slice(&bytes).map_err(|_| Error::Incompatible)?;
            // A future app may change protocols. Only that app knows the exact identity.
            if worker.identity.trim().is_empty() || worker.sha256 != binary.sha256 {
                return Err(Error::Incompatible);
            }
        }
        Ok(())
    }
}

fn copy_checked(
    input: &mut impl Read,
    output: &mut impl Write,
    size: u64,
    hash: &str,
    p: &Progress,
) -> Result<()> {
    let mut sha = Sha256::new();
    let mut bytes = 0;
    let mut buf = [0; 65536];
    loop {
        p.check()?;
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        if bytes > size {
            return Err(Error::Invalid);
        }
        sha.update(&buf[..n]);
        output.write_all(&buf[..n])?;
    }
    if bytes != size || format!("{:x}", sha.finalize()) != hash {
        return Err(Error::Invalid);
    }
    Ok(())
}

pub(super) fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>> {
    if !path.symlink_metadata()?.is_file() {
        return Err(Error::Invalid);
    }
    let mut buf = Vec::new();
    File::open(path)?.take(limit + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > limit {
        return Err(Error::Invalid);
    }
    Ok(buf)
}

fn walk(path: &Path, allowed: &mut BTreeSet<PathBuf>) -> Result<()> {
    if !path.symlink_metadata()?.is_dir() {
        return Err(Error::Invalid);
    }
    for item in fs::read_dir(path)? {
        let item = item?;
        if !allowed.remove(&item.path()) {
            return Err(Error::Invalid);
        }
        let kind = item.file_type()?;
        if kind.is_dir() {
            walk(&item.path(), allowed)?;
        } else if !kind.is_file() {
            return Err(Error::Invalid);
        }
    }
    Ok(())
}

fn verify_tree(root: &Path, m: &Manifest, progress: &Progress) -> Result<()> {
    let mut paths = BTreeSet::new();
    for item in &m.files {
        let file = root.join(&item.path);
        paths.extend(
            file.ancestors()
                .take_while(|p| *p != root)
                .map(Path::to_owned),
        );
    }
    walk(root, &mut paths)?;
    if !paths.is_empty() {
        return Err(Error::Invalid);
    }
    for item in &m.files {
        let file = root.join(&item.path);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = file.metadata()?.permissions().mode();
            if mode & 0o6022 != 0 || (mode & 0o111 != 0) != item.executable {
                return Err(Error::Invalid);
            }
        }
        copy_checked(
            &mut File::open(&file)?,
            &mut std::io::sink(),
            item.size,
            &item.sha256,
            progress,
        )?;
    }
    m.verify_workers(root)
}

impl Store {
    pub fn prepare(&self, offer: &Offer, p: &Progress) -> Result<Ready> {
        if !offer.automatic || self.policy.key.is_none() {
            return Err(Error::Untrusted);
        }
        let mut envelope = Vec::new();
        fetch(&offer.url("json"), MAX_MANIFEST, None, &mut envelope, p)?;
        let manifest = validate(&envelope, &self.policy, Phase::Download(offer))?;
        p.total.store(manifest.bytes, Ordering::Relaxed);
        self.ensure()?;
        let mut file = tempfile::tempfile_in(&self.root)?;
        fetch(
            &offer.url("zip"),
            manifest.bytes,
            Some(manifest.bytes),
            &mut file,
            p,
        )?;
        self.unpack(file, manifest, &envelope, p)
    }

    fn unpack(
        &self,
        mut file: File,
        manifest: Manifest,
        envelope: &[u8],
        p: &Progress,
    ) -> Result<Ready> {
        p.verifying.store(true, Ordering::Relaxed);
        file.rewind()?;
        copy_checked(
            &mut file,
            &mut std::io::sink(),
            manifest.bytes,
            &manifest.sha256,
            p,
        )?;
        file.rewind()?;
        let mut zip = zip::ZipArchive::new(file).map_err(|_| Error::Invalid)?;
        if zip.len() != manifest.files.len() {
            return Err(Error::Invalid);
        }
        let tmp = tempfile::tempdir_in(&self.root)?;
        let root = tmp.path().join("payload");
        for (index, item) in manifest.files.iter().enumerate() {
            p.check()?;
            let mut entry = zip.by_index(index).map_err(|_| Error::Invalid)?;
            if entry.name().map_err(|_| Error::Invalid)? != item.path
                || entry.is_symlink()
                || entry.is_dir()
                || entry.encrypted()
                || entry.compression() != zip::CompressionMethod::Stored
                || entry.size() != item.size
            {
                return Err(Error::Invalid);
            }
            let dest = root.join(&item.path);
            fs::create_dir_all(dest.parent().ok_or(Error::Invalid)?)?;
            let mut out = File::create_new(&dest)?;
            copy_checked(&mut entry, &mut out, item.size, &item.sha256, p)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                out.set_permissions(fs::Permissions::from_mode(if item.executable {
                    0o700
                } else {
                    0o600
                }))?;
            }
            out.sync_all()?;
        }
        manifest.verify_workers(&root)?;
        let mut proof = File::create_new(tmp.path().join("release.json"))?;
        proof.write_all(envelope)?;
        proof.sync_all()?;
        drop(proof);
        p.check()?;
        self.stage(tmp, &manifest.sha256, envelope, p)
    }

    fn stage(
        &self,
        tmp: tempfile::TempDir,
        hash: &str,
        envelope: &[u8],
        p: &Progress,
    ) -> Result<Ready> {
        let selected = self.selected()?;
        for suffix in COPY_SUFFIXES {
            p.check()?;
            let id = format!("{hash}{suffix}");
            // A missing active directory must not spring back to life on download.
            if selected.as_deref() == Some(id.as_str()) {
                continue;
            }
            let dest = self.root.join(&id);
            match dest.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    match fs::rename(tmp.path(), &dest) {
                        Ok(()) => return self.verify_copy(&id, Phase::Restart, p, Some(envelope)),
                        // Another process may have just published its own complete copy.
                        Err(e) if dest.symlink_metadata().is_err() => return Err(e.into()),
                        Err(_) => {}
                    }
                }
                Err(e) => return Err(e.into()),
                Ok(_) => {}
            }
            match self.verify_copy(&id, Phase::Restart, p, Some(envelope)) {
                Ok(ready) => return Ok(ready),
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(_) => continue,
            }
        }
        Err(Error::Storage)
    }

    pub(super) fn verified(&self, id: &str, phase: Phase<'_>, p: &Progress) -> Result<Ready> {
        self.verify_copy(id, phase, p, None)
    }

    fn verify_copy(
        &self,
        id: &str,
        phase: Phase<'_>,
        p: &Progress,
        expected: Option<&[u8]>,
    ) -> Result<Ready> {
        p.check()?;
        let hash = archive_digest(id).ok_or(Error::Invalid)?;
        let dir = self.root.join(id);
        if !dir.symlink_metadata()?.is_dir() {
            return Err(Error::Invalid);
        }
        let content = read_limited(&dir.join("release.json"), MAX_MANIFEST)?;
        if expected.is_some_and(|bytes| bytes != content) {
            return Err(Error::Invalid);
        }
        let manifest = validate(&content, &self.policy, phase)?;
        if manifest.sha256 != hash {
            return Err(Error::Invalid);
        }
        let root = dir.join("payload");
        verify_tree(&root, &manifest, p)?;
        let exe = root.join(executable(self.policy.target));
        Ok(Ready {
            id: id.to_owned(),
            exe,
            revision: manifest.revision,
        })
    }
}
