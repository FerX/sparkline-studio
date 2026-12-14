//! Optional local USB adapter hints. Never opens ports or changes profiles.
use super::{ProfileCatalog, UsbPortIdentity};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::PathBuf,
};

pub(crate) type UsbHints = HashMap<String, (String, UsbPortIdentity)>;
const MAX_BYTES: usize = 64 * 1024;
const MAX_ENTRIES: usize = 256;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedHints {
    schema_version: u32,
    entries: UsbHints,
}

pub(crate) struct UsbHintStore {
    path: PathBuf,
    read_only: bool,
    saved: UsbHints,
    pub(crate) error: Option<String>,
}
impl UsbHintStore {
    pub(crate) fn new(catalog_path: &std::path::Path) -> Self {
        Self {
            path: catalog_path.with_extension("usb-hints.json"),
            read_only: false,
            saved: HashMap::new(),
            error: None,
        }
    }
    pub(crate) fn load(&mut self, catalog: &ProfileCatalog) -> UsbHints {
        let result = (|| {
            let metadata = match fs::symlink_metadata(&self.path) {
                Ok(value) => value,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
                Err(e) => return Err(format!("Cannot inspect USB hints: {e}")),
            };
            if !metadata.is_file() || metadata.len() > MAX_BYTES as u64 {
                return Err("USB hints are not a supported bounded regular file; preserved".into());
            }
            let mut bytes = Vec::new();
            fs::File::open(&self.path)
                .and_then(|file| file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes))
                .map_err(|e| format!("Cannot read USB hints: {e}"))?;
            if bytes.len() > MAX_BYTES {
                return Err("USB hints exceed the size limit; preserved".into());
            }
            let saved: SavedHints = serde_json::from_slice(&bytes)
                .map_err(|e| format!("USB hints are corrupt; preserved: {e}"))?;
            if saved.schema_version != 1 {
                return Err("Unsupported USB hints version; preserved".into());
            }
            validate(&saved.entries)?;
            Ok(coherent(&saved.entries, catalog))
        })();
        match result {
            Ok(entries) => {
                self.saved = entries;
                self.saved.clone()
            }
            Err(error) => {
                self.read_only = true;
                self.error = Some(error);
                HashMap::new()
            }
        }
    }
    pub(crate) fn update(
        &mut self,
        id: &str,
        hint: Option<(String, UsbPortIdentity)>,
        catalog: &ProfileCatalog,
    ) {
        let mut next = self.saved.clone();
        if let Some(hint) = hint {
            next.insert(id.to_owned(), hint);
        } else {
            next.remove(id);
        }
        self.save(&next, catalog);
    }
    fn save(&mut self, hints: &UsbHints, catalog: &ProfileCatalog) {
        if self.read_only {
            return;
        }
        let entries = coherent(hints, catalog)
            .into_iter()
            .filter(|(_, (_, usb))| usb.unique_serial())
            .collect::<UsbHints>();
        if entries == self.saved {
            return;
        }
        let result = (|| {
            validate(&entries)?;
            let data = serde_json::to_vec_pretty(&SavedHints {
                schema_version: 1,
                entries: entries.clone(),
            })
            .map_err(|e| format!("Cannot encode USB hints: {e}"))?;
            if data.len() > MAX_BYTES {
                return Err("USB hints exceed the size limit".into());
            }
            if let Some(parent) = self.path.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Cannot create USB hint folder: {e}"))?;
            }
            let temp = self
                .path
                .with_extension(format!("usb-tmp-{}", std::process::id()));
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)
                .map_err(|e| format!("Cannot create temporary USB hints: {e}"))?;
            let written = file.write_all(&data).and_then(|()| file.sync_all());
            drop(file);
            let replaced = written.and_then(|()| fs::rename(&temp, &self.path));
            if let Err(e) = replaced {
                let _ = fs::remove_file(&temp);
                return Err(format!("Cannot replace USB hints: {e}"));
            }
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.saved = entries;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
    }
}
fn coherent(hints: &UsbHints, catalog: &ProfileCatalog) -> UsbHints {
    hints
        .iter()
        .filter(|(id, (path, _))| {
            catalog
                .profiles
                .iter()
                .any(|profile| profile.id == **id && profile.serial_port == *path)
        })
        .map(|(id, hint)| (id.clone(), hint.clone()))
        .collect()
}
fn validate(entries: &UsbHints) -> Result<(), String> {
    if entries.len() > MAX_ENTRIES {
        return Err("Too many USB hints; preserved".into());
    }
    for (id, (path, usb)) in entries {
        if id.is_empty()
            || id.len() > 64
            || !id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            || path.is_empty()
            || path.len() > 1024
            || path.contains('\0')
            || !usb.unique_serial()
            || usb
                .serial
                .as_ref()
                .is_some_and(|s| s.len() > 1024 || s.contains('\0'))
        {
            return Err("Invalid USB hint; preserved".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn catalog() -> ProfileCatalog {
        serde_json::from_value(serde_json::json!({"version":1,"profiles":[{
            "id":"laser","name":"Fixture","serial_port":"COM4","baud":115200,
            "workspace_mm":[400,400],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"
        }],"active_profile":"laser","default_profile":"laser"})).unwrap()
    }
    fn hints() -> UsbHints {
        HashMap::from([(
            "laser".into(),
            (
                "COM4".into(),
                UsbPortIdentity {
                    vid: 1,
                    pid: 2,
                    serial: Some("fixture-unique".into()),
                },
            ),
        )])
    }
    #[test]
    fn usb559_roundtrip_is_optional_coherent_and_does_not_rewrite_unchanged_hints() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("machines.json");
        fs::write(&path, b"catalog sentinel").unwrap();
        let mut store = UsbHintStore::new(&path);
        assert!(store.load(&catalog()).is_empty());
        assert!(!store.path.exists());
        store.save(&hints(), &catalog());
        assert!(store.error.is_none());
        let bytes = fs::read(&store.path).unwrap();
        let modified = fs::metadata(&store.path).unwrap().modified().unwrap();
        store.save(&hints(), &catalog());
        assert_eq!(
            modified,
            fs::metadata(&store.path).unwrap().modified().unwrap()
        );
        let mut restored = UsbHintStore::new(&path);
        assert_eq!(restored.load(&catalog()), hints());
        let mut changed = catalog();
        changed.profiles[0].serial_port = "COM6".into();
        assert!(UsbHintStore::new(&path).load(&changed).is_empty());
        changed.profiles.clear();
        assert!(UsbHintStore::new(&path).load(&changed).is_empty());
        assert_eq!(bytes, fs::read(&store.path).unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"catalog sentinel");
    }
    #[test]
    fn usb559_corrupt_future_oversize_and_invalid_records_remain_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("machines.json");
        for bytes in [
            b"{broken".to_vec(),
            br#"{"schema_version":9,"entries":{}}"#.to_vec(),
            vec![b' '; MAX_BYTES + 1],
            br#"{"schema_version":1,"entries":{"laser":["COM4",{"vid":1,"pid":2,"serial":" "}]}}"#
                .to_vec(),
        ] {
            let mut store = UsbHintStore::new(&path);
            fs::write(&store.path, &bytes).unwrap();
            assert!(store.load(&catalog()).is_empty());
            assert!(store.error.is_some());
            store.save(&hints(), &catalog());
            assert_eq!(fs::read(&store.path).unwrap(), bytes);
        }
    }
    #[test]
    fn usb559_write_failure_and_limits_keep_existing_cache_intact() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("machines.json");
        let mut store = UsbHintStore::new(&path);
        store.save(&hints(), &catalog());
        let original = fs::read(&store.path).unwrap();
        let mut changed = hints();
        changed.get_mut("laser").unwrap().1.serial = Some("changed".into());
        let temp = store
            .path
            .with_extension(format!("usb-tmp-{}", std::process::id()));
        fs::write(&temp, b"do not overwrite").unwrap();
        store.save(&changed, &catalog());
        assert!(store.error.is_some());
        assert_eq!(fs::read(&store.path).unwrap(), original);
        assert_eq!(fs::read(temp).unwrap(), b"do not overwrite");
        changed.get_mut("laser").unwrap().1.serial = None;
        assert!(validate(&changed).is_err());
        changed.get_mut("laser").unwrap().1.serial = Some("x".repeat(1025));
        assert!(validate(&changed).is_err());
        let too_many = (0..257)
            .map(|n| (format!("p{n}"), hints().remove("laser").unwrap()))
            .collect();
        assert!(validate(&too_many).is_err());
    }
}
