//! Revision-guarded local catalog publication outside the UI callback.
use crate::{material_storage, materials::MaterialLibraries};
use std::{path::PathBuf, sync::mpsc};

struct CatalogWrite {
    receiver: mpsc::Receiver<Result<MaterialLibraries, String>>,
}

pub(super) struct MaterialsStore {
    pub(super) catalog: MaterialLibraries,
    pub(super) warning: Option<String>,
    pub(super) error: Option<String>,
    path: PathBuf,
    write: Option<CatalogWrite>,
}

impl MaterialsStore {
    pub(super) fn load(path: PathBuf) -> Self {
        let loaded = material_storage::load_material_libraries(&path);
        Self {
            catalog: loaded.libraries,
            warning: loaded.warning,
            error: None,
            path,
            write: None,
        }
    }

    pub(super) fn busy(&self) -> bool {
        self.write.is_some()
    }

    pub(super) fn publish(&mut self, catalog: MaterialLibraries) -> Result<(), String> {
        if self.busy() {
            return Err("Wait for the current library save to finish".into());
        }
        if let Some(warning) = &self.warning {
            return Err(format!(
                "Library changes are blocked to preserve the original file: {warning}"
            ));
        }
        catalog.validate().map_err(|error| error.to_string())?;
        let path = self.path.clone();
        let expected = self.catalog.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::Builder::new()
            .name("sparkline-material-save".into())
            .spawn(move || {
                let result = (|| {
                    let current = material_storage::load_material_libraries(&path);
                    if let Some(warning) = current.warning {
                        return Err(warning);
                    }
                    if current.libraries != expected {
                        return Err("The material library file changed outside this application. Reopen the application before editing it.".into());
                    }
                    material_storage::save_material_libraries_atomic(&path, &catalog)
                        .map_err(|error| error.to_string())?;
                    Ok(catalog)
                })();
                let _ = sender.send(result);
            })
            .map_err(|error| format!("Could not start library save: {error}"))?;
        self.error = None;
        self.write = Some(CatalogWrite { receiver });
        Ok(())
    }

    /// Publish only a fully verified persisted catalog. Other save requests are
    /// rejected while this write owns admission, so no stale result can win.
    pub(super) fn poll(&mut self) -> bool {
        let Some(write) = &self.write else {
            return false;
        };
        let result = match write.receiver.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err("The library save worker stopped unexpectedly".into())
            }
        };
        self.write = None;
        match result {
            Ok(catalog) => {
                self.catalog = catalog;
                self.error = None;
            }
            Err(error) => self.error = Some(error),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{material_contract::LibraryId, materials::MaterialLibrary};
    use std::time::{Duration, Instant};

    fn changed_catalog(store: &MaterialsStore) -> MaterialLibraries {
        store
            .catalog
            .with_library(
                MaterialLibrary::new(LibraryId::new("synthetic-library").unwrap(), "Synthetic")
                    .unwrap(),
            )
            .unwrap()
    }

    fn drain(store: &mut MaterialsStore) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while store.busy() {
            store.poll();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn publication_waits_for_persistence_and_disallows_competing_save() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("materials.json");
        let mut store = MaterialsStore::load(path.clone());
        let before = store.catalog.clone();
        let changed = changed_catalog(&store);
        store.publish(changed.clone()).unwrap();
        assert_eq!(store.catalog, before);
        assert!(store.publish(changed.clone()).is_err());
        drain(&mut store);
        assert_eq!(store.catalog, changed);
        assert_eq!(
            material_storage::load_material_libraries(&path).libraries,
            changed
        );
        assert!(store.error.is_none());
    }

    #[test]
    fn corrupt_existing_catalog_is_preserved_and_mutation_stays_blocked() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("materials.json");
        let original = b"not a catalog";
        std::fs::write(&path, original).unwrap();
        let mut store = MaterialsStore::load(path.clone());
        assert!(store.warning.is_some());
        assert!(store.publish(changed_catalog(&store)).is_err());
        assert_eq!(std::fs::read(path).unwrap(), original);
        assert!(!store.busy());
    }

    #[test]
    fn externally_changed_valid_catalog_is_not_overwritten() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("materials.json");
        let mut store = MaterialsStore::load(path.clone());
        let requested = changed_catalog(&store);
        let external = MaterialLibraries::default()
            .with_library(
                MaterialLibrary::new(LibraryId::new("external-library").unwrap(), "External")
                    .unwrap(),
            )
            .unwrap();
        material_storage::save_material_libraries_atomic(&path, &external).unwrap();
        let original_bytes = std::fs::read(&path).unwrap();
        store.publish(requested).unwrap();
        drain(&mut store);
        assert!(store.error.as_ref().unwrap().contains("changed outside"));
        assert_eq!(std::fs::read(path).unwrap(), original_bytes);
        assert!(store.catalog.libraries().is_empty());
    }

    #[test]
    fn failed_disk_publication_keeps_previous_catalog() {
        let directory = tempfile::tempdir().unwrap();
        let parent = directory.path().join("blocked-parent");
        let mut store = MaterialsStore::load(parent.join("materials.json"));
        std::fs::write(&parent, b"parent became a file").unwrap();
        let before = store.catalog.clone();
        store.publish(changed_catalog(&store)).unwrap();
        drain(&mut store);
        assert_eq!(store.catalog, before);
        assert!(store.error.is_some());
    }
}
