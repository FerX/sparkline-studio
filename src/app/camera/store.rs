//! Numeric calibration records only. Keys bind the explicit local source to
//! the machine, axis convention, bed and exact surface height.
use crate::camera::{
    plane::{Record, Surface},
    Fault, Result,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, io::Read, path::Path};

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Catalog {
    version: u32,
    #[serde(deserialize_with = "unique_records")]
    entries: BTreeMap<String, Record>,
}
// The normal BTreeMap deserializer silently keeps the last duplicate.
// Never replace a file whose identity-to-calibration mapping is ambiguous.
fn unique_records<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<BTreeMap<String, Record>, D::Error> {
    struct Entries;
    impl<'de> serde::de::Visitor<'de> for Entries {
        type Value = BTreeMap<String, Record>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("at most 64 unique camera calibrations")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> std::result::Result<Self::Value, M::Error> {
            let mut entries = BTreeMap::new();
            while let Some((id, r)) = map.next_entry::<String, Record>()? {
                if entries.len() >= 64
                    || id.len() != 64
                    || !id
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    || r.surface.validate().is_err()
                    || crate::camera::pixels(r.size).is_err()
                    || entries.insert(id, r).is_some()
                {
                    return Err(serde::de::Error::custom("invalid camera catalog"));
                }
            }
            Ok(entries)
        }
    }
    d.deserialize_map(Entries)
}
pub(super) fn key(device: &str, profile: &str, area: Surface) -> String {
    let mut sha = Sha256::new();
    for field in [device, profile] {
        sha.update((field.len() as u64).to_le_bytes());
        sha.update(field.as_bytes());
    }
    for value in [area.mm[0], area.mm[1], area.top_mm] {
        sha.update(value.to_le_bytes());
    }
    format!("{:x}", sha.finalize())
}
const MAX: u64 = 1024 * 1024;
fn read(path: &Path) -> Result<Catalog> {
    let f = match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && m.len() <= MAX => {
            fs::File::open(path).map_err(|_| Fault::Storage)?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Catalog {
                version: 1,
                entries: Default::default(),
            })
        }
        _ => return Err(Fault::Storage),
    };
    let mut bytes = Vec::new();
    f.take(MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Fault::Storage)?;
    if bytes.len() as u64 > MAX {
        return Err(Fault::Storage);
    }
    let catalog: Catalog = serde_json::from_slice(&bytes).map_err(|_| Fault::Storage)?;
    if catalog.version != 1 {
        return Err(Fault::Storage);
    }
    Ok(catalog)
}
pub(super) fn get(path: &Path, key: &str) -> Result<Option<Record>> {
    Ok(read(path)?.entries.remove(key))
}
pub(super) fn replace(
    path: &Path,
    key: String,
    expected: Option<&Record>,
    entry: Option<Record>,
) -> Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|_| Fault::Storage)?;
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))
        .map_err(|_| Fault::Storage)?;
    lock.try_lock().map_err(|_| Fault::Busy)?;
    let mut c = read(path)?;
    if c.entries.get(&key) != expected {
        return Err(Fault::Stale);
    }
    if let Some(r) = entry {
        c.entries.insert(key, r);
    } else {
        c.entries.remove(&key);
    }
    let bytes = serde_json::to_vec(&c).map_err(|_| Fault::Storage)?;
    if bytes.len() as u64 > MAX || c.entries.len() > 64 {
        return Err(Fault::Storage);
    }
    crate::preferences::transfer::journal::atomic(path, &bytes, false).map_err(|_| Fault::Storage)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{optics::Optics, plane::Alignment, target, Stop};
    #[test]
    fn calibration_is_local_height_bound_and_cannot_overwrite_a_newer_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("camera-calibrations.json");
        let s = Surface {
            mm: [400., 400.],
            top_mm: 3.,
        };
        let m = std::array::from_fn(|i| target::point(i).map(|p| 400. * p));
        let a = Alignment::measure(
            Optics::estimate([401, 401], m, &Stop::default()).unwrap(),
            s,
        )
        .unwrap();
        let saved = Record::new(&a).unwrap();
        let id = key("USB-sensitive", "profile", s);
        replace(&path, id.clone(), None, Some(saved.clone())).unwrap();
        assert_eq!(get(&path, &id).unwrap(), Some(saved.clone()));
        assert!(!fs::read_to_string(&path).unwrap().contains("USB-sensitive"));
        assert!(get(
            &path,
            &key("USB-sensitive", "profile", Surface { top_mm: 4., ..s })
        )
        .unwrap()
        .is_none());
        assert_eq!(replace(&path, id.clone(), None, None), Err(Fault::Stale));
        replace(&path, id.clone(), Some(&saved), None).unwrap();
        assert!(get(&path, &id).unwrap().is_none());
        let record = serde_json::to_string(&saved).unwrap();
        let dup = format!(r#"{{"version":1,"entries":{{"{id}":{record},"{id}":{record}}}}}"#);
        fs::write(&path, &dup).unwrap();
        assert_eq!(get(&path, &id), Err(Fault::Storage));
        assert_eq!(
            replace(&path, id.clone(), Some(&saved), None),
            Err(Fault::Storage)
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), dup);
        fs::write(&path, "future").unwrap();
        assert_eq!(replace(&path, id, None, Some(saved)), Err(Fault::Storage));
        assert_eq!(fs::read_to_string(path).unwrap(), "future");
    }
}
