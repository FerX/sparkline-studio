//! Worker-owned consistent snapshots of local profile stores.
use super::{
    archive::*,
    journal::{self, Change, Key, CHANGED, MAX},
    merge::Plan,
    *,
};
use crate::{
    machine::{MachinePreferences, ProfileCatalog},
    material_storage,
    materials::MaterialLibraries,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use std::sync::atomic::Ordering;

type Files = BTreeMap<Key, Option<Vec<u8>>>;
fn active(cancel: &AtomicBool) -> Outcome<()> {
    if cancel.load(Ordering::Acquire) {
        Err("backup.cancelled")
    } else {
        Ok(())
    }
}
fn isolated_sqlite(path: &Path) -> Outcome<()> {
    for ext in ["sqlite-wal", "sqlite-journal", "sqlite-shm"] {
        if path.with_extension(ext).try_exists().map_err(|_| IO)? {
            return Err(CHANGED);
        }
    }
    Ok(())
}
fn files(path: &Path, cancel: &AtomicBool) -> Outcome<Files> {
    let mut keys = vec![Key::Preferences, Key::Machine, Key::Materials, Key::Symbols];
    let dir = path.with_file_name("stroke-fonts");
    journal::safe_directory(&dir)?;
    if dir.try_exists().map_err(|_| IO)? {
        for (i, entry) in fs::read_dir(&dir).map_err(|_| IO)?.enumerate() {
            if i >= 1024 {
                return Err(INVALID);
            }
            let file = entry.map_err(|_| IO)?.path();
            if file
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("svg"))
            {
                keys.push(Key::Font(
                    file.file_name()
                        .and_then(|n| n.to_str())
                        .ok_or(INVALID)?
                        .to_string(),
                ));
            }
        }
    }
    let mut map = Files::new();
    let mut total = 0;
    for key in keys {
        active(cancel)?;
        let dest = key.path(path)?;
        if key == Key::Symbols {
            isolated_sqlite(&dest)?
        }
        let bytes = journal::read(&dest, MAX - total)?;
        total += bytes.as_ref().map_or(0, Vec::len);
        map.insert(key, bytes);
    }
    Ok(map)
}
fn catalog(path: &Path) -> Outcome<ProfileCatalog> {
    let Some(bytes) = journal::read(&path.with_file_name("machines.json"), 8 * 1024 * 1024)? else {
        return Ok(ProfileCatalog::default());
    };
    let catalog: ProfileCatalog = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    catalog.validate().map_err(|_| INVALID)?;
    Ok(catalog)
}
fn font(bytes: &[u8]) -> Outcome<String> {
    if bytes.len() > crate::font_catalog::stroke_library::MAX_BYTES {
        return Err(INVALID);
    }
    crate::text::parse_single_line_font(bytes)
        .map(|p| p.family.clone())
        .map_err(|_| "backup.font_error")
}
fn stage_fonts(items: &Bundle, tree: &mut Files, cancel: &AtomicBool) -> Outcome<()> {
    let mut total = 0;
    let mut wanted = std::collections::BTreeSet::new();
    for (i, item) in items.group(FONTS).enumerate() {
        active(cancel)?;
        let bytes = STANDARD
            .decode(item.value.as_str().ok_or(INVALID)?)
            .map_err(|_| INVALID)?;
        total += bytes.len();
        if i >= 128
            || total > 64 * 1024 * 1024
            || font(&bytes)? != item.name
            || !item.scope.is_empty()
        {
            return Err(INVALID);
        }
        let key = tree
            .iter()
            .find(|(k, b)| matches!(k, Key::Font(_)) && b.as_ref() == Some(&bytes))
            .map(|(k, _)| k.clone())
            .unwrap_or_else(|| Key::Font(format!("custom-{}.svg", hash(&bytes))));
        wanted.insert(key.clone());
        tree.insert(key, Some(bytes));
    }
    for (key, value) in tree.iter_mut() {
        if matches!(key, Key::Font(_)) && !wanted.contains(key) {
            *value = None
        }
    }
    Ok(())
}
pub struct Snapshot {
    pub bundle: Bundle,
    pub prefs: Preferences,
    pub sizes: [usize; COUNT],
    pub counts: [usize; COUNT],
    catalog: ProfileCatalog,
    machine: MachinePreferences,
    materials: MaterialLibraries,
    files: Files,
    path: PathBuf,
}
impl Snapshot {
    pub fn load(path: &Path, admit: Admit, cancel: &AtomicBool) -> Outcome<Self> {
        journal::require_ready(path)?;
        let catalog = catalog(path)?;
        let tree = files(path, cancel)?;
        let prefs = tree[&Key::Preferences]
            .as_deref()
            .map(decode_preferences)
            .transpose()
            .map_err(|_| INVALID)?
            .unwrap_or_default();
        let machine = tree[&Key::Machine]
            .as_deref()
            .map(serde_json::from_slice)
            .transpose()
            .map_err(|_| INVALID)?
            .unwrap_or_default();
        let materials = tree[&Key::Materials]
            .as_deref()
            .map(material_storage::decode_material_libraries)
            .transpose()
            .map_err(|_| INVALID)?
            .unwrap_or_default();
        let mut bundle = Bundle::capture(&prefs, &catalog.profiles, admit)?;
        bundle.add_operations(&catalog.profiles, &machine, &materials)?;
        bundle.included[SYMBOLS] = true;
        bundle.included[FONTS] = true;
        for (key, data) in &tree {
            active(cancel)?;
            if let Some(bytes) = data {
                match key {
                    Key::Symbols => {
                        for (name, value) in
                            crate::symbols::profile::snapshot(&key.path(path)?, cancel)
                                .map_err(|_| "backup.symbol_error")?
                        {
                            bundle.items.push(Item {
                                group: SYMBOLS,
                                name,
                                scope: String::new(),
                                value,
                            });
                        }
                    }
                    Key::Font(_) => bundle.items.push(Item::new(
                        FONTS,
                        "",
                        &font(bytes)?,
                        STANDARD.encode(bytes),
                    )?),
                    _ => {}
                }
            }
        }
        bundle.check(admit)?;
        let mut sizes = [0; COUNT];
        let mut counts = [0; COUNT];
        for e in &bundle.items {
            sizes[e.group] += serde_json::to_vec(e).map_err(|_| INVALID)?.len();
            counts[e.group] += 1;
        }
        Ok(Self {
            bundle,
            prefs,
            catalog,
            machine,
            materials,
            files: tree,
            path: path.into(),
            sizes,
            counts,
        })
    }
    pub fn plan(&self, incoming: Bundle) -> Plan {
        let mut plan = Plan::new(&self.bundle, incoming);
        // Paired devices and live automation settings never leave the local
        // catalog. Only absent templates and pending drafts can be removed.
        for group in [DEVICES, AUTOMATIONS] {
            let present: std::collections::BTreeSet<_> =
                plan.incoming.group(group).map(Item::key).collect();
            for item in self
                .bundle
                .group(group)
                .filter(|e| !present.contains(&e.key()))
            {
                if group == DEVICES {
                    if self.catalog.profiles.iter().any(|d| {
                        item.data::<Template>()
                            .is_ok_and(|t| t == Template::from(d))
                    }) {
                        plan.protected[group] += 1;
                    }
                } else if !self.machine.pending_imports.contains(item) {
                    plan.protected[group] += 1;
                }
            }
        }
        plan
    }
    pub fn current(&self, cancel: &AtomicBool) -> Outcome<()> {
        if files(&self.path, cancel)? != self.files || catalog(&self.path)? != self.catalog {
            return Err(CHANGED);
        }
        Ok(())
    }
    pub fn apply(
        self,
        plan: Plan,
        admit: Admit,
        cancel: &AtomicBool,
        protect: impl FnOnce(&Bundle) -> Outcome<()>,
    ) -> Outcome<Preferences> {
        active(cancel)?;
        let mut result = plan.result(&self.bundle)?;
        result.check(admit)?;
        let changed = plan.stats().map(|s| s.changes() > 0);
        // Reconstruct only changed groups. The portable form of unchanged
        // groups can lose local device bindings, IDs or preset ordering.
        result.included = changed;
        let mut tree = self.files.clone();
        let mut prefs = self.prefs.clone();
        if changed[SETTINGS] || changed[PRESETS] || changed[DEVICES] {
            prefs = result.preferences(&self.prefs, &self.catalog.profiles, admit)?;
            prefs.profile_undo = None;
            tree.insert(
                Key::Preferences,
                Some(serde_json::to_vec_pretty(&prefs).map_err(|_| INVALID)?),
            );
        }
        if changed[MATERIALS] {
            let libs = result.materials(&self.materials)?;
            tree.insert(
                Key::Materials,
                Some(material_storage::encode_material_libraries(&libs).map_err(|_| INVALID)?),
            );
        }
        if changed[MACROS] || changed[POSITIONS] || changed[AUTOMATIONS] {
            let m = result.machine(&self.catalog.profiles, &self.machine)?;
            tree.insert(
                Key::Machine,
                Some(serde_json::to_vec_pretty(&m).map_err(|_| INVALID)?),
            );
        }
        if changed[FONTS] {
            stage_fonts(&result, &mut tree, cancel)?;
        }
        if changed[SYMBOLS] {
            let db = crate::symbols::profile::stage(
                tree[&Key::Symbols].as_deref(),
                result.group(SYMBOLS).map(|e| (e.name.as_str(), &e.value)),
                cancel,
            )
            .map_err(|_| "backup.symbol_error")?;
            tree.insert(Key::Symbols, Some(db));
        }
        self.current(cancel)?;
        let mut changes = vec![];
        for (file, after) in tree {
            let before = self.files.get(&file).cloned().flatten();
            if after != before {
                changes.push(Change {
                    file,
                    before,
                    after,
                })
            }
        }
        if !changes.is_empty() {
            protect(&self.bundle)?;
            self.current(cancel)?;
            journal::publish(&self.path, changes, cancel)?;
        }
        Ok(prefs)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::BundledSingleLineFont;
    fn admit(_: &str, v: &serde_json::Value) -> Result<serde_json::Value, String> {
        Ok(v.clone())
    }
    #[test]
    fn font_restore_requires_valid_bytes_and_a_return_point() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("prefs.json");
        let stop = &AtomicBool::new(false);
        let load = || Snapshot::load(&p, admit, stop).unwrap();
        let before = load();
        let mut b = before.bundle.clone();
        let bytes = BundledSingleLineFont::Sans.bytes();
        b.items
            .push(Item::new(FONTS, "", &font(bytes).unwrap(), STANDARD.encode(bytes)).unwrap());
        let plan = || Plan::new(&before.bundle, b.clone());
        assert!(load().apply(plan(), admit, stop, |_| Err(IO)).is_err());
        assert_eq!(load().counts[FONTS], 0);
        load().apply(plan(), admit, stop, |_| Ok(())).unwrap();
        assert_eq!(load().bundle, b);
        let mut bad = b.clone();
        bad.items.last_mut().unwrap().value = serde_json::json!("AAAA");
        let mut plan = Plan::new(&b, bad);
        plan.mode = super::super::merge::Mode::Replace;
        assert!(load().apply(plan, admit, stop, |_| Ok(())).is_err());
        assert_eq!(load().bundle, b);
    }
}
