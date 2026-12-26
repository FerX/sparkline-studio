//! Data-only transfer. Imported commands are validated but never dispatched.
use super::{archive::*, *};
use crate::machine::{
    automation::{Action, Settings},
    CommandMacro, MachinePreferences, Parking, SavedPosition,
};
use crate::materials::{LibraryId, MaterialLibraries, MaterialLibrary, MaterialRecipe, RecipeId};
use std::collections::BTreeSet;

fn identity(e: &Item) -> String {
    hash(format!("{}\0{}\0{}", e.group, e.key().1, e.name).as_bytes())
}
fn descriptor(profiles: &[MachineProfile], id: &str) -> Outcome<Template> {
    profiles
        .iter()
        .find(|p| p.id == id)
        .map(Template::from)
        .ok_or("backup.orphan")
}
fn suspended(mut actions: Settings) -> Settings {
    for hook in &mut actions.hooks {
        hook.target.clear();
        hook.expected.clear();
    }
    actions
}
fn validate_suspended(actions: &Settings) -> Outcome<()> {
    if suspended(actions.clone()) != *actions {
        return Err(INVALID);
    }
    let mut check = actions.clone();
    for h in &mut check.hooks {
        h.target = if h.action == Action::Script {
            if cfg!(windows) {
                r"C:\placeholder.exe"
            } else {
                "/placeholder"
            }
        } else {
            "http://127.0.0.1/"
        }
        .to_owned();
    }
    check.validate().map_err(|_| INVALID)
}
pub(crate) fn draft(machine: &MachinePreferences, profile: &MachineProfile) -> Option<Settings> {
    machine
        .pending_imports
        .iter()
        .filter(|e| e.group == AUTOMATIONS)
        .find_map(|e| {
            let (t, s): (Template, Settings) = e.data().ok()?;
            (t == Template::from(profile) && validate_suspended(&s).is_ok()).then_some(s)
        })
}
pub(crate) fn consume_draft(machine: &mut MachinePreferences, profile: &MachineProfile) {
    machine.pending_imports.retain(|e| {
        e.group != AUTOMATIONS
            || !e
                .data::<(Template, Settings)>()
                .is_ok_and(|(t, _)| t == Template::from(profile))
    });
}
pub(crate) fn pair(
    machine: &mut MachinePreferences,
    profile: &MachineProfile,
) -> Result<(), String> {
    let mut next = machine.clone();
    for e in std::mem::take(&mut next.pending_imports) {
        if e.group != POSITIONS || !attach(&mut next, &e, std::slice::from_ref(profile), machine)? {
            next.pending_imports.push(e)
        }
    }
    next.validate()?;
    *machine = next;
    Ok(())
}
fn attach(
    out: &mut MachinePreferences,
    e: &Item,
    profiles: &[MachineProfile],
    old: &MachinePreferences,
) -> Outcome<bool> {
    let (d, park, xy): (Template, bool, [f64; 2]) = e.data()?;
    if !d.valid() || e.scope != d.name || park && e.name != "@parking" {
        return Err(INVALID);
    }
    let mut matches = profiles.iter().filter(|p| Template::from(*p) == d);
    let id = matches
        .next()
        .map(|p| p.id.clone())
        .filter(|_| matches.next().is_none());
    let profile_id = id.clone().unwrap_or_else(|| "pending".into());
    if park {
        let mut p = Parking {
            profile_id,
            xy_mm: xy,
            after_job: false,
            after_homing: false,
        };
        p.validate().map_err(|_| INVALID)?;
        if id.is_some() {
            if let Some(existing) = old.parking_for(&p.profile_id).filter(|x| x.xy_mm == xy) {
                p = existing.clone()
            }
            out.parking.push(p);
        }
    } else {
        let local = old
            .positions
            .iter()
            .find(|x| x.profile_id == profile_id && x.name == e.name);
        let p = SavedPosition {
            id: local.map(|v| v.id.clone()).unwrap_or_else(|| identity(e)),
            profile_id,
            name: e.name.clone(),
            xy_mm: xy,
        };
        p.validate().map_err(|_| INVALID)?;
        if id.is_some() {
            out.positions.push(p)
        }
    }
    Ok(id.is_some())
}
impl Bundle {
    pub fn add_operations(
        &mut self,
        profiles: &[MachineProfile],
        m: &MachinePreferences,
        libs: &MaterialLibraries,
    ) -> Outcome<()> {
        m.validate().map_err(|_| INVALID)?;
        libs.validate().map_err(|_| INVALID)?;
        self.included[MATERIALS..=AUTOMATIONS].fill(true);
        for l in libs.libraries() {
            self.items
                .push(Item::new(MATERIALS, "", &l.name, (&l.id, l.loaded))?);
            for r in l.recipes() {
                self.items.push(Item::new(MATERIALS, &l.name, &r.name, r)?)
            }
        }
        for c in &m.macros {
            self.items.push(Item::new(MACROS, "", &c.name, &c.source)?)
        }
        for p in &m.positions {
            let d = descriptor(profiles, &p.profile_id)?;
            self.items.push(Item::new(
                POSITIONS,
                &d.name,
                &p.name,
                (&d, false, p.xy_mm),
            )?);
        }
        for p in &m.parking {
            let d = descriptor(profiles, &p.profile_id)?;
            self.items.push(Item::new(
                POSITIONS,
                &d.name,
                "@parking",
                (&d, true, p.xy_mm),
            )?);
        }
        for (id, settings) in &m.automations {
            let d = descriptor(profiles, id)?;
            self.items.push(Item::new(
                AUTOMATIONS,
                "",
                &d.name,
                (&d, suspended(settings.clone())),
            )?);
        }
        let mut pending = BTreeSet::new();
        for p in &m.pending_imports {
            if !matches!(p.group, POSITIONS | AUTOMATIONS) || !pending.insert(p.key()) {
                return Err(INVALID);
            }
            if let Some(old) = self
                .items
                .iter_mut()
                .find(|e| e.group == p.group && e.key() == p.key())
            {
                if p.group == POSITIONS && old != p {
                    return Err(INVALID);
                }
                *old = p.clone()
            } else {
                self.items.push(p.clone())
            }
        }
        Ok(())
    }
    pub fn machine(
        &self,
        profiles: &[MachineProfile],
        old: &MachinePreferences,
    ) -> Outcome<MachinePreferences> {
        let mut next = old.clone();
        if self.included[MACROS] {
            next.macros.clear();
            for e in self.group(MACROS) {
                if !e.scope.is_empty() {
                    return Err(INVALID);
                }
                let id = old
                    .macros
                    .iter()
                    .find(|m| m.name == e.name)
                    .map(|m| m.id.clone())
                    .unwrap_or_else(|| identity(e));
                next.macros.push(CommandMacro {
                    id,
                    name: e.name.clone(),
                    source: e.data()?,
                });
            }
        }
        if self.included[POSITIONS] {
            next.positions.clear();
            next.parking.clear();
            next.pending_imports.retain(|e| e.group != POSITIONS);
            for e in self.group(POSITIONS) {
                if !attach(&mut next, e, profiles, old)? {
                    next.pending_imports.push(e.clone())
                }
            }
        }
        if self.included[AUTOMATIONS] {
            next.pending_imports.retain(|e| e.group != AUTOMATIONS);
            for e in self.group(AUTOMATIONS) {
                let (t, s): (Template, Settings) = e.data()?;
                if !t.valid() || t.name != e.name || !e.scope.is_empty() {
                    return Err(INVALID);
                }
                validate_suspended(&s)?;
                let exists = profiles.iter().any(|p| {
                    Template::from(p) == t
                        && old
                            .automations
                            .get(&p.id)
                            .is_some_and(|a| suspended(a.clone()) == s)
                });
                if !exists {
                    next.pending_imports.push(e.clone())
                }
            }
        }
        next.validate().map_err(|_| INVALID)?;
        if serde_json::to_vec_pretty(&next).map_err(|_| INVALID)?.len() > 1024 * 1024 {
            return Err("backup.large");
        }
        Ok(next)
    }
    pub fn materials(&self, old: &MaterialLibraries) -> Outcome<MaterialLibraries> {
        if !self.included[MATERIALS] {
            return Ok(old.clone());
        }
        let mut out = MaterialLibraries::default();
        let mut consumed = 0;
        let mut used = BTreeSet::new();
        for entry in self.group(MATERIALS).filter(|e| e.scope.is_empty()) {
            let (mut id, loaded): (LibraryId, bool) = entry.data()?;
            let local = old
                .libraries()
                .iter()
                .find(|l| l.name.eq_ignore_ascii_case(&entry.name));
            if let Some(l) = local {
                id = l.id.clone()
            } else if old.library(&id).is_some() || used.contains(&id) {
                id = LibraryId::new(identity(entry)).map_err(|_| INVALID)?
            }
            if !used.insert(id.clone()) {
                return Err(INVALID);
            }
            let mut l = MaterialLibrary::new(id, entry.name.clone()).map_err(|_| INVALID)?;
            l.loaded = loaded;
            l.reference_machine = local.and_then(|x| x.reference_machine.clone());
            consumed += 1;
            for e in self.group(MATERIALS).filter(|e| e.scope == entry.name) {
                let mut recipe: MaterialRecipe = e.data()?;
                recipe.name = e.name.clone();
                recipe.validate().map_err(|_| INVALID)?;
                if let Some(r) = local.and_then(|x| {
                    x.recipes()
                        .iter()
                        .find(|r| r.name.eq_ignore_ascii_case(&e.name))
                }) {
                    recipe.id = r.id.clone()
                } else if l.recipe(&recipe.id).is_some()
                    || local.is_some_and(|x| x.recipe(&recipe.id).is_some())
                {
                    recipe.id = RecipeId::new(identity(e)).map_err(|_| INVALID)?;
                }
                if l.recipe(&recipe.id).is_some() {
                    return Err(INVALID);
                }
                l = l.with_recipe(recipe).map_err(|_| INVALID)?;
                consumed += 1;
            }
            out = out.with_library(l).map_err(|_| INVALID)?;
        }
        if consumed != self.group(MATERIALS).count() {
            return Err(INVALID);
        }
        if let Some(id) = &old.active_library {
            if out.library(id).is_some_and(|x| x.loaded) {
                out.active_library = Some(id.clone())
            }
        }
        crate::material_storage::encode_material_libraries(&out).map_err(|_| INVALID)?;
        Ok(out)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::automation::{Event, Hook};
    fn device() -> MachineProfile {
        serde_json::from_value(serde_json::json!({"id":"private-id","name":"Demo","serial_port":"COM99","baud":115200,"workspace_mm":[400.,320.],"s_max":1000,"version_prefix":"auto","coordinate_mode":"ManualPositioning"})).unwrap()
    }
    #[test]
    fn operational_data_waits_for_matching_device_and_explicit_configuration() {
        let mut d = device();
        let mut hook = Hook::new(Event::Start);
        hook.target = "http://127.0.0.1/private".into();
        let mut m = MachinePreferences::default();
        m.macros.push(CommandMacro {
            id: "private-id".into(),
            name: "Off".into(),
            source: "M5".into(),
        });
        m.parking.push(Parking {
            profile_id: d.id.clone(),
            xy_mm: [1., 2.],
            after_job: true,
            after_homing: true,
        });
        m.positions.push(SavedPosition {
            id: "unique".into(),
            profile_id: d.id.clone(),
            name: "Corner".into(),
            xy_mm: [4., 2.],
        });
        m.automations.insert(
            d.id.clone(),
            Settings {
                hooks: vec![hook],
                ..Default::default()
            },
        );
        let mut b = Bundle {
            included: [false; COUNT],
            items: vec![],
        };
        b.add_operations(&[d.clone()], &m, &Default::default())
            .unwrap();
        let bytes = String::from_utf8(b.encode([true; COUNT]).unwrap()).unwrap();
        assert!(
            !bytes.contains("COM99") && !bytes.contains("private") && !bytes.contains("127.0.0.1")
        );
        assert!(!String::from_utf8(b.encode(DEFAULT).unwrap())
            .unwrap()
            .contains("hooks"));
        let mut restored = b.machine(&[], &Default::default()).unwrap();
        assert_eq!(restored.pending_imports.len(), 3);
        d.id = "new".into();
        d.serial_port = "/dev/new".into();
        pair(&mut restored, &d).unwrap();
        assert_eq!(restored.positions[0].profile_id, "new");
        assert!(!restored.parking[0].after_job && !restored.parking[0].after_homing);
        assert!(restored.automations.is_empty());
        assert_eq!(draft(&restored, &d).unwrap().hooks[0].target, "");
        assert_eq!(restored.macros[0].source, "M5");
        b.items[0].value = serde_json::json!("M3 S1000");
        assert!(b.machine(&[], &Default::default()).is_err());
    }
    #[test]
    fn empty_library_roundtrips_with_its_identity() {
        let mut b = Bundle {
            included: [false; COUNT],
            items: vec![],
        };
        let l = MaterialLibrary::new(LibraryId::new("one").unwrap(), "Wood").unwrap();
        let libs = MaterialLibraries::default().with_library(l).unwrap();
        b.add_operations(&[], &Default::default(), &libs).unwrap();
        assert_eq!(b.materials(&Default::default()).unwrap(), libs);
    }
}
