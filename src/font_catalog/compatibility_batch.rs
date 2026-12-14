//! Worker-local compatibility checks sharing one validated collection payload.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

type BatchResults = Vec<(FontId, Result<Compatibility, String>)>;

impl FontCatalog {
    /// Inspect each physical source once; never retain a whole-system byte cache.
    pub fn compatibility_batch(
        &self,
        ids: &[FontId],
        text: &str,
        cancel: &AtomicBool,
    ) -> Result<BatchResults, CatalogError> {
        self.compatibility_batch_with(ids, text, cancel, |id| self.load_cancellable(id, cancel))
    }

    fn compatibility_batch_with(
        &self,
        ids: &[FontId],
        text: &str,
        cancel: &AtomicBool,
        mut load: impl FnMut(FontId) -> Result<LoadedFace, CatalogError>,
    ) -> Result<BatchResults, CatalogError> {
        let cancelled = || cancel.load(Ordering::Acquire);
        scan_checkpoint(&cancelled)?;
        if ids.len() > MAX_FACES {
            return Err(CatalogError::TooManyFaces { maximum: MAX_FACES });
        }
        let requested: BTreeSet<_> = ids.iter().copied().collect();
        // File paths remain distinct even when their admitted content digests match.
        let mut groups = std::collections::BTreeMap::new();
        for entry in &self.entries {
            if requested.contains(&entry.id) {
                let path = match &entry.source {
                    FontSource::File { path, .. } => Some(path.clone()),
                    _ => None,
                };
                groups
                    .entry((entry.id.digest, path))
                    .or_insert_with(Vec::new)
                    .push(entry);
            }
        }
        let characters: BTreeSet<_> = text.chars().filter(|ch| !ch.is_control()).collect();
        let mut output = Vec::new();
        for mut entries in groups.into_values() {
            scan_checkpoint(&cancelled)?;
            // What was noted while reading answers without touching the file.
            entries.retain(|entry| {
                let Some(coverage) = entry.coverage.as_deref() else {
                    return true;
                };
                output.push((
                    entry.id,
                    Ok(Compatibility {
                        id: entry.id,
                        missing_characters: characters
                            .iter()
                            .copied()
                            .filter(|ch| !coverage.contains(*ch))
                            .collect(),
                    }),
                ));
                false
            });
            if entries.is_empty() {
                continue;
            }
            let loaded = load(entries[0].id).map_err(|error| error.to_string());
            for entry in entries {
                scan_checkpoint(&cancelled)?;
                let result = match &loaded {
                    Err(error) => Err(error.clone()),
                    Ok(loaded) => FontRef::from_index(&loaded.bytes, entry.face_index)
                        .map_err(|error| error.to_string())
                        .map(|font| {
                            let charmap = font.charmap();
                            Compatibility {
                                id: entry.id,
                                missing_characters: characters
                                    .iter()
                                    .copied()
                                    .filter(|ch| charmap.map(*ch).is_none())
                                    .collect(),
                            }
                        }),
                };
                output.push((entry.id, result));
            }
        }
        for id in requested {
            if !self.entries.iter().any(|entry| entry.id == id) {
                output.push((id, Err(CatalogError::UnknownFont(id).to_string())));
            }
        }
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_face_collection() -> Vec<u8> {
        let fonts: [&[u8]; 2] = [
            include_bytes!("../../assets/fonts/text/Roboto-Regular.ttf"),
            include_bytes!("../../assets/fonts/text/Roboto-Bold.ttf"),
        ];
        let mut bytes = b"ttcf\x00\x01\x00\x00\x00\x00\x00\x02".to_vec();
        bytes.resize(20, 0);
        for (index, font) in fonts.into_iter().enumerate() {
            while !bytes.len().is_multiple_of(4) {
                bytes.push(0);
            }
            let start = bytes.len();
            bytes[12 + index * 4..16 + index * 4].copy_from_slice(&(start as u32).to_be_bytes());
            bytes.extend_from_slice(font);
            let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
            for table in 0..tables {
                let field = start + 12 + table * 16 + 8;
                let offset = u32::from_be_bytes(bytes[field..field + 4].try_into().unwrap());
                bytes[field..field + 4].copy_from_slice(&(offset + start as u32).to_be_bytes());
            }
        }
        bytes
    }

    #[test]
    fn collection_faces_share_one_read_but_keep_distinct_coverage_and_identity() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("collection.ttc");
        std::fs::write(&path, two_face_collection()).unwrap();
        let catalog = FontCatalog::from_files(std::slice::from_ref(&path)).unwrap();
        let ids: Vec<_> = catalog.entries().iter().map(|entry| entry.id).collect();
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1]);
        let mut reads = 0;
        let results = catalog
            .compatibility_batch_with(&ids, "Caffè 🦀", &AtomicBool::new(false), |id| {
                reads += 1;
                catalog.load(id)
            })
            .unwrap();
        assert_eq!(reads, 1);
        for (id, result) in results {
            assert_eq!(
                result.unwrap(),
                catalog.compatibility(id, "Caffè 🦀").unwrap()
            );
        }
        std::fs::write(
            path,
            include_bytes!("../../assets/fonts/text/Roboto-Regular.ttf"),
        )
        .unwrap();
        assert!(catalog
            .compatibility_batch(&ids, "Caffè", &AtomicBool::new(false))
            .unwrap()
            .into_iter()
            .all(|(_, result)| result.is_err()));
    }

    #[test]
    fn batch_matches_individual_physical_coverage() {
        let catalog = FontCatalog::bundled().unwrap();
        let ids: Vec<_> = catalog.entries().iter().map(|entry| entry.id).collect();
        for (id, result) in catalog
            .compatibility_batch(&ids, "Caffè 🦀\n", &AtomicBool::new(false))
            .unwrap()
        {
            assert_eq!(
                result.unwrap(),
                catalog.compatibility(id, "Caffè 🦀\n").unwrap()
            );
        }
    }

    #[test]
    fn cancellation_prevents_source_reads() {
        let catalog = FontCatalog::bundled().unwrap();
        let ids = [catalog.entries()[0].id];
        let result = catalog.compatibility_batch_with(&ids, "Text", &AtomicBool::new(true), |_| {
            panic!("cancelled read")
        });
        assert!(result.is_err());
    }

    #[test]
    fn repeated_requested_face_reads_once_and_reports_source_failure() {
        let catalog = FontCatalog::bundled().unwrap();
        let id = catalog.entries()[0].id;
        let mut reads = 0;
        let result = catalog
            .compatibility_batch_with(&[id, id], "Text", &AtomicBool::new(false), |id| {
                reads += 1;
                Err(CatalogError::UnknownFont(id))
            })
            .unwrap();
        assert_eq!(reads, 1);
        assert_eq!(result.len(), 1);
        assert!(result[0].1.is_err());
    }
}
