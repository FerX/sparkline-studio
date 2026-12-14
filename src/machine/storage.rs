//! Atomic local persistence for machine profiles.

use super::ProfileCatalog;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug)]
pub struct CatalogStore {
    path: PathBuf,
}

impl CatalogStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<ProfileCatalog, String> {
        if !self.path.exists() {
            return Ok(ProfileCatalog::default());
        }
        let bytes =
            fs::read(&self.path).map_err(|e| format!("Cannot read device profiles: {e}"))?;
        let catalog: ProfileCatalog = serde_json::from_slice(&bytes)
            .map_err(|e| format!("Device profiles are corrupt; the file was preserved: {e}"))?;
        catalog.validate()?;
        Ok(catalog)
    }

    pub fn save(&self, catalog: &ProfileCatalog) -> Result<(), String> {
        catalog.validate()?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Cannot create device settings folder: {e}"))?;
        }
        let data = serde_json::to_vec_pretty(catalog)
            .map_err(|e| format!("Cannot encode device profiles: {e}"))?;
        let temp = self
            .path
            .with_extension(format!("tmp-{}", std::process::id()));
        fs::write(&temp, data)
            .map_err(|e| format!("Cannot write temporary device profiles: {e}"))?;
        if let Err(error) = fs::rename(&temp, &self.path) {
            let _ = fs::remove_file(&temp);
            return Err(format!(
                "Cannot replace device profiles atomically: {error}"
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    fn path() -> PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let sequence = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "sparkline-machines-{}-{}-{}.json",
            std::process::id(),
            sequence,
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }
    #[test]
    fn corrupt_catalog_is_preserved_and_never_replaced_on_load() {
        let p = path();
        fs::write(&p, b"{broken").unwrap();
        let before = fs::read(&p).unwrap();
        assert!(CatalogStore::new(p.clone()).load().is_err());
        assert_eq!(fs::read(&p).unwrap(), before);
        fs::remove_file(p).unwrap();
    }
    #[test]
    fn every_firmware_key_roundtrips_through_the_catalog_and_unknown_keys_are_refused() {
        use crate::machine::{ControllerDialect, FirmwareExpectation, MachineProfile};
        let keys: Vec<&str> = std::iter::once(MachineProfile::AUTOMATIC_FIRMWARE)
            .chain(ControllerDialect::ALL.map(ControllerDialect::key))
            .collect();
        assert_eq!(
            keys,
            [
                "auto",
                "1.1f",
                "1.1h",
                "creality-falcon2-pro",
                "grblhal-xyz",
                "fluidnc-laser"
            ]
        );
        let catalog = ProfileCatalog {
            profiles: keys
                .iter()
                .enumerate()
                .map(|(index, key)| {
                    serde_json::from_str(&format!(
                        r#"{{"id":"p{index}","name":"Fixture","serial_port":"virtual://grbl","baud":115200,"workspace_mm":[400.0,300.0],"s_max":1000,"version_prefix":"{key}","coordinate_mode":"ManualPositioning"}}"#
                    ))
                    .unwrap()
                })
                .collect(),
            ..Default::default()
        };
        let p = path();
        let store = CatalogStore::new(p.clone());
        store.save(&catalog).unwrap();
        let saved = fs::read(&p).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded, catalog);
        for (profile, key) in loaded.profiles.iter().zip(&keys) {
            assert_eq!(profile.version_prefix, *key);
            assert_eq!(
                profile.firmware_expectation(),
                FirmwareExpectation::from_key(key)
            );
            assert!(!matches!(
                profile.firmware_expectation(),
                FirmwareExpectation::Unknown(_)
            ));
        }
        store.save(&loaded).unwrap();
        assert_eq!(fs::read(&p).unwrap(), saved);

        let unknown = String::from_utf8(saved)
            .unwrap()
            .replacen("\"1.1h\"", "\"1.1g\"", 1);
        assert!(unknown.contains("\"1.1g\""));
        fs::write(&p, &unknown).unwrap();
        let error = store.load().unwrap_err();
        assert!(error.starts_with("Select Automatic"), "{error}");
        assert_eq!(fs::read(&p).unwrap(), unknown.as_bytes());
        let mut refused = catalog;
        refused.profiles[2].version_prefix = "1.1g".into();
        assert!(matches!(
            refused.profiles[2].firmware_expectation(),
            FirmwareExpectation::Unknown("1.1g")
        ));
        assert!(store.save(&refused).is_err());
        assert_eq!(fs::read(&p).unwrap(), unknown.as_bytes());
        fs::remove_file(p).unwrap();
    }
    #[test]
    fn valid_catalog_roundtrips_atomically() {
        let p = path();
        let store = CatalogStore::new(p.clone());
        store.save(&ProfileCatalog::default()).unwrap();
        assert_eq!(store.load().unwrap(), ProfileCatalog::default());
        fs::remove_file(p).unwrap();
    }
}
