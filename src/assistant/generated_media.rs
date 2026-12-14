//! Host-admitted, conversation-owned raster outputs. Model text never grants file access.
use super::image_attachment::ImageAttachment;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::SystemTime,
};

#[derive(Clone, Debug)]
pub struct GeneratedImage {
    pub image: ImageAttachment,
    pub preview: Arc<image::RgbaImage>,
}
impl PartialEq for GeneratedImage {
    fn eq(&self, other: &Self) -> bool {
        self.image.id() == other.image.id() && self.image.file_digest() == other.image.file_digest()
    }
}
impl GeneratedImage {
    pub fn from_image(image: ImageAttachment, cancel: &AtomicBool) -> Result<Self, String> {
        check(cancel)?;
        let decoded = image::load_from_memory(image.bytes())
            .map_err(|_| "Could not decode generated image preview")?;
        let preview = Arc::new(
            decoded
                .thumbnail(decoded.width().min(1280), decoded.height().min(1280))
                .to_rgba8(),
        );
        check(cancel)?;
        Ok(Self { image, preview })
    }
}
fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Generated image admission cancelled".into())
    } else {
        Ok(())
    }
}
fn uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, b)| {
            if [8, 13, 18, 23].contains(&i) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
}
fn regular_bytes(path: &Path, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    check(cancel)?;
    let before = fs::symlink_metadata(path).map_err(|_| "Generated image file is unavailable")?;
    if !before.is_file() || before.len() == 0 || before.len() > 64 * 1024 * 1024 {
        return Err("Generated image must be a regular file up to64MiB".into());
    }
    let file = fs::File::open(path).map_err(|_| "Could not open generated image")?;
    let opened = file
        .metadata()
        .map_err(|_| "Could not inspect generated image")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != opened.dev() || before.ino() != opened.ino() {
            return Err("Generated image identity changed".into());
        }
    }
    if !opened.is_file() || opened.len() != before.len() {
        return Err("Generated image identity changed".into());
    }
    let mut bytes = Vec::new();
    let mut reader = file.take(64 * 1024 * 1024 + 1);
    let mut chunk = [0; 65536];
    loop {
        check(cancel)?;
        let n = reader
            .read(&mut chunk)
            .map_err(|_| "Could not read generated image")?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    if bytes.len() > 64 * 1024 * 1024 {
        return Err("Generated image exceeds64MiB".into());
    }
    check(cancel)?;
    Ok(bytes)
}
pub fn codex_output_root() -> Result<PathBuf, String> {
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|p| PathBuf::from(p).join(".codex"))
        })
        .ok_or("Codex image output directory is unavailable")?;
    Ok(home.join("generated_images"))
}
pub fn collect(
    root: &Path,
    events: &[u8],
    started: SystemTime,
    cancel: &AtomicBool,
) -> Result<Vec<GeneratedImage>, String> {
    let mut thread = None;
    let mut completed = false;
    for line in events
        .split(|b| *b == b'\n')
        .filter(|l| !l.iter().all(u8::is_ascii_whitespace))
    {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        if value["type"] == "thread.started" {
            if thread.is_some() {
                return Err("Ambiguous Codex image thread".into());
            }
            thread = value["thread_id"].as_str().map(str::to_owned);
        }
        if value["type"] == "turn.completed" {
            completed = true;
        }
    }
    let Some(thread) = thread.filter(|id| uuid(id)) else {
        return Ok(vec![]);
    };
    if !completed {
        return Err("Codex image generation did not complete".into());
    }
    let directory = root.join(thread);
    if !directory.exists() {
        return Ok(vec![]);
    }
    for path in [root, &directory] {
        if !fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
            return Err("Codex image output must be a regular directory".into());
        }
    }
    let mut paths = vec![];
    for entry in fs::read_dir(&directory).map_err(|_| "Could not inspect Codex image outputs")? {
        check(cancel)?;
        let path = entry
            .map_err(|_| "Could not inspect Codex image output")?
            .path();
        let extension = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        match extension.as_str() {
            "png"|"jpg"|"jpeg"=>paths.push(path),
            "webp"|"svg"|"gif"=>return Err("Generated image format is unsupported; this connection requires a still PNG or JPEG".into()),
            _=>{},
        }
    }
    if paths.len() > 4 {
        return Err("A single generated-media result exceeds the4-image resource envelope".into());
    }
    paths.sort();
    let mut images = vec![];
    for path in paths {
        let meta = fs::symlink_metadata(&path).map_err(|_| "Generated image disappeared")?;
        if meta
            .modified()
            .map_err(|_| "Generated image timestamp unavailable")?
            < started
        {
            return Err("Refusing an older Codex image output".into());
        }
        let name = "Generated image.png";
        let image = ImageAttachment::admit(name, regular_bytes(&path, cancel)?, cancel)?;
        images.push(GeneratedImage::from_image(image, cancel)?);
    }
    check(cancel)?;
    Ok(images)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredImage {
    pub message_index: usize,
    pub id: String,
    pub sha256: String,
    pub name: String,
    pub extension: String,
    #[serde(skip)]
    pub asset: Option<GeneratedImage>,
}
impl StoredImage {
    pub fn capture(message_index: usize, asset: GeneratedImage) -> Self {
        Self {
            message_index,
            id: asset.image.id().into(),
            sha256: asset.image.file_digest(),
            name: asset.image.display_name().into(),
            extension: asset.image.extension().into(),
            asset: Some(asset),
        }
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.sha256.len() != 64
            || !self.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || !matches!(self.extension.as_str(), "png" | "jpg")
            || !self.id.starts_with("image-")
            || self.id.len() != 38
            || !self.id[6..].bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Invalid saved image descriptor".into());
        }
        Ok(())
    }
    fn path(&self, root: &Path) -> Result<PathBuf, String> {
        self.validate()?;
        Ok(root.join(format!("{}.{}", self.sha256, self.extension)))
    }
    pub fn save(&self, root: &Path, cancel: &AtomicBool) -> Result<(), String> {
        self.validate()?;
        let Some(asset) = self.asset.as_ref() else {
            return Ok(());
        };
        let path = self.path(root)?;
        if asset.image.file_digest() != self.sha256 {
            return Err("Generated image hash changed".into());
        }
        fs::create_dir_all(root).map_err(|_| "Could not create chat media directory")?;
        if !fs::symlink_metadata(root).is_ok_and(|m| m.is_dir()) {
            return Err("Chat media directory is not a regular directory".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(root, fs::Permissions::from_mode(0o700))
                .map_err(|_| "Could not protect chat media directory")?;
        }
        if path.exists() {
            let bytes = regular_bytes(&path, cancel)?;
            let image = ImageAttachment::admit(&self.name, bytes, cancel)?;
            if image.file_digest() != self.sha256 {
                return Err("Saved image content does not match its identity".into());
            }
            return Ok(());
        }
        use std::io::Write;
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).map_err(|_| "Could not allocate media staging identity")?;
        let suffix = random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let staged = root.join(format!(".{}-{suffix}.pending", self.sha256));
        let mut file = options
            .open(&staged)
            .map_err(|_| "Could not store generated chat image")?;
        struct Staged(PathBuf);
        impl Drop for Staged {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
            }
        }
        let _staged = Staged(staged.clone());
        for chunk in asset.image.bytes().chunks(65536) {
            check(cancel)?;
            file.write_all(chunk)
                .map_err(|_| "Could not store generated chat image")?;
        }
        file.sync_all()
            .map_err(|_| "Could not finalize generated chat image")?;
        check(cancel)?;
        fs::hard_link(&staged, &path)
            .map_err(|_| "Could not publish generated chat image without replacement")?;
        Ok(())
    }
    pub fn load(&mut self, root: &Path, cancel: &AtomicBool) -> Result<(), String> {
        let path = self.path(root)?;
        if !fs::symlink_metadata(root).is_ok_and(|m| m.is_dir()) {
            return Err("Saved chat media directory is unavailable".into());
        }
        let image = ImageAttachment::admit(&self.name, regular_bytes(&path, cancel)?, cancel)?;
        if image.file_digest() != self.sha256 {
            return Err("Saved generated image is missing or corrupt".into());
        }
        self.asset = Some(GeneratedImage::from_image(
            image.with_recovery_id(&self.id),
            cancel,
        )?);
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub(crate) fn asset() -> GeneratedImage {
        let cancel = AtomicBool::new(false);
        let pixels = image::RgbaImage::from_raw(
            2,
            2,
            vec![
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 128,
            ],
        )
        .unwrap();
        let mut bytes = std::io::Cursor::new(vec![]);
        image::DynamicImage::ImageRgba8(pixels)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        GeneratedImage::from_image(
            ImageAttachment::admit("Mockup.png", bytes.into_inner(), &cancel).unwrap(),
            &cancel,
        )
        .unwrap()
    }
    fn events(id: &str) -> Vec<u8> {
        format!("{{\"type\":\"thread.started\",\"thread_id\":\"{id}\"}}\n{{\"type\":\"turn.completed\"}}\n").into_bytes()
    }
    const ID: &str = "01a1aa6d-d972-7d80-bdf1-4ad302493497";
    #[test]
    fn only_fresh_images_from_the_completed_cli_thread_are_admitted() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(ID);
        fs::create_dir(&dir).unwrap();
        let file = dir.join("output.png");
        let original = asset();
        fs::write(&file, original.image.bytes()).unwrap();
        let cancel = AtomicBool::new(false);
        let data = events(ID);
        let actual = collect(root.path(), &data, SystemTime::UNIX_EPOCH, &cancel).unwrap();
        assert_eq!(actual.len(), 1);
        assert_eq!(actual[0].image.bytes(), original.image.bytes());
        assert!(collect(
            root.path(),
            &data,
            SystemTime::now() + std::time::Duration::from_secs(1),
            &cancel
        )
        .is_err());
        assert!(collect(
            root.path(),
            b"{\"type\":\"agent_message\",\"path\":\"/etc/passwd\"}",
            SystemTime::UNIX_EPOCH,
            &cancel
        )
        .unwrap()
        .is_empty());
        assert!(collect(
            root.path(),
            &events("../../outside"),
            SystemTime::UNIX_EPOCH,
            &cancel
        )
        .unwrap()
        .is_empty());
        let mut ambiguous = data.clone();
        ambiguous.extend(events(ID));
        assert!(collect(root.path(), &ambiguous, SystemTime::UNIX_EPOCH, &cancel).is_err());
        cancel.store(true, Ordering::Release);
        assert!(collect(root.path(), &data, SystemTime::UNIX_EPOCH, &cancel).is_err());
    }
    #[test]
    fn sidecars_preserve_exact_source_identity_and_never_embed_bytes_in_history() {
        let root = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let original = asset();
        let stored = StoredImage::capture(0, original.clone());
        stored.save(root.path(), &cancel).unwrap();
        let data = serde_json::to_value(&stored).unwrap();
        assert!(data.get("asset").is_none());
        assert!(data.to_string().len() < 500);
        let mut restored: StoredImage = serde_json::from_value(data).unwrap();
        restored.load(root.path(), &cancel).unwrap();
        assert_eq!(restored.asset.as_ref().unwrap(), &original);
        assert_eq!(
            restored.asset.as_ref().unwrap().image.bytes(),
            original.image.bytes()
        );
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        let path = stored.path(root.path()).unwrap();
        fs::write(&path, b"corrupt").unwrap();
        assert!(restored.load(root.path(), &cancel).is_err());
        assert!(stored.save(root.path(), &cancel).is_err());
        assert_eq!(fs::read(path).unwrap(), b"corrupt");
    }
    #[test]
    fn opt_in_history_reloads_generated_media_and_rejects_foreign_message_indices() {
        use crate::assistant::{
            chat::{ChatMessage, ChatRole},
            chat_history::{load, save, StoredConversation},
        };
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("chat-history.json");
        let mut chat = StoredConversation {
            title: "Generated image".into(),
            messages: vec![ChatMessage {
                role: ChatRole::Assistant,
                text: "Mockup".into(),
            }],
            generated_images: vec![StoredImage::capture(0, asset())],
            ..Default::default()
        };
        save(&path, vec![chat.clone()]).unwrap();
        assert!(load(&path).unwrap() == vec![chat.clone()]);
        fs::remove_file(
            chat.generated_images[0]
                .path(&root.path().join("chat-media"))
                .unwrap(),
        )
        .unwrap();
        let missing = load(&path).unwrap();
        assert_eq!(missing[0].messages, chat.messages);
        assert!(missing[0].generated_images[0].asset.is_none());
        save(&path, missing).unwrap();
        assert!(load(&path).unwrap()[0].generated_images[0].asset.is_none());
        chat.generated_images[0].message_index = 1;
        assert!(save(&path, vec![chat]).is_err());
        assert_eq!(load(&path).unwrap().len(), 1);
    }
    #[cfg(unix)]
    #[test]
    fn symlinks_and_corrupt_files_never_grant_source_access() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(ID);
        fs::create_dir(&dir).unwrap();
        let original = asset();
        let outside = root.path().join("outside.png");
        fs::write(&outside, original.image.bytes()).unwrap();
        std::os::unix::fs::symlink(&outside, dir.join("evil.png")).unwrap();
        let cancel = AtomicBool::new(false);
        assert!(collect(root.path(), &events(ID), SystemTime::UNIX_EPOCH, &cancel).is_err());
        fs::remove_file(dir.join("evil.png")).unwrap();
        fs::write(dir.join("broken.png"), b"not an image").unwrap();
        assert!(collect(root.path(), &events(ID), SystemTime::UNIX_EPOCH, &cancel).is_err());
    }
}
