//! Explicit copied-part provenance; artwork still owns independent pose and recipe.
use super::{box_family::geometry_digest, BoxFamily, BoxFamilyMember, Document, ReferenceSheet};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

pub const BOX_COPY_SCHEMA: u32 = 26;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BoxCopyClearance {
    pub spacing_mm: f64,
    pub margin_mm: f64,
    pub tolerance_mm: f64,
    pub parts_in_holes: bool,
}

impl BoxCopyClearance {
    pub(crate) fn validate(&self) -> bool {
        [self.spacing_mm, self.margin_mm]
            .iter()
            .all(|n| n.is_finite() && *n >= 0.0 && *n <= super::MAX_PAGE_DIMENSION_MM)
            && self.tolerance_mm.is_finite()
            && (0.001..=1.0).contains(&self.tolerance_mm)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BoxPartCopy {
    pub version: u32,
    pub family_id: String,
    pub topology_sha256: String,
    pub member: BoxFamilyMember,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clearance: Option<BoxCopyClearance>,
}

pub(crate) fn topology_digest(family: &BoxFamily) -> String {
    let mut keys: Vec<_> = family.members.iter().map(|m| &m.key).collect();
    keys.sort();
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&keys).expect("string keys serialize"))
    )
}

/// Canonical generated keys identify the panel explicitly; ordinary artwork names
/// are never used. Packing offsets cancel, so nested copies cannot follow a new
/// automatic generator layout. Cut origins stay fixed; marks follow their panel.
pub(crate) fn relative_origin(
    member: &BoxFamilyMember,
    members: &[BoxFamilyMember],
    objects: &[super::Object],
) -> Result<[f64; 2], String> {
    if member.key.ends_with("/cut") {
        return Ok([0.0, 0.0]);
    }
    let (panel, _) = member
        .key
        .rsplit_once("/mark/")
        .ok_or("Box member has no canonical panel anchor")?;
    let cut = members
        .iter()
        .find(|m| m.key == format!("{panel}/cut"))
        .ok_or("Box marking panel anchor is missing")?;
    let anchor = objects
        .iter()
        .find(|o| o.id == cut.object_id)
        .ok_or("Box panel anchor artwork is missing")?;
    let object = objects
        .iter()
        .find(|o| o.id == member.object_id)
        .ok_or("Box member artwork is missing")?;
    Ok([
        object.origin[0] - anchor.origin[0],
        object.origin[1] - anchor.origin[1],
    ])
}

pub(crate) fn capture_origins(
    members: &mut [BoxFamilyMember],
    objects: &[super::Object],
) -> Result<(), String> {
    let origins = members
        .iter()
        .map(|m| relative_origin(m, members, objects))
        .collect::<Result<Vec<_>, _>>()?;
    for (member, origin) in members.iter_mut().zip(origins) {
        member.nominal_origin_mm = Some(origin);
    }
    Ok(())
}

/// Captured metadata only; no document clone or geometry duplication.
#[derive(Clone, Debug, Default)]
pub(crate) struct BoxLineageSnapshot {
    pub families: Vec<BoxFamily>,
    pub copies: Vec<BoxPartCopy>,
    pub sheets: Vec<ReferenceSheet>,
}

impl BoxLineageSnapshot {
    pub(crate) fn capture(document: &Document, selected: &HashSet<u64>) -> Self {
        let mut families: Vec<_> = document
            .box_families
            .iter()
            .filter(|f| f.members.iter().any(|m| selected.contains(&m.object_id)))
            .cloned()
            .collect();
        for family in &mut families {
            let origins: Vec<_> = family
                .members
                .iter()
                .map(|m| {
                    m.nominal_origin_mm
                        .or_else(|| relative_origin(m, &family.members, &document.objects).ok())
                })
                .collect();
            for (member, origin) in family.members.iter_mut().zip(origins) {
                member.nominal_origin_mm = origin;
            }
        }
        let sheets = document
            .reference_sheets
            .iter()
            .filter(|s| {
                families
                    .iter()
                    .any(|f| f.reference_sheet_ids.contains(&s.id))
            })
            .cloned()
            .collect();
        Self {
            families,
            copies: document
                .box_copies
                .iter()
                .filter(|c| selected.contains(&c.member.object_id))
                .cloned()
                .collect(),
            sheets,
        }
    }
}

pub(crate) fn record_copies(
    document: &mut Document,
    source: &BoxLineageSnapshot,
    mapping: &HashMap<u64, u64>,
    independent_families: bool,
    clearance: Option<BoxCopyClearance>,
    foreign_namespace: bool,
    preserve_copy_clearance: bool,
) -> Result<(), String> {
    if source.families.is_empty() && source.copies.is_empty() {
        return Ok(());
    }
    if document.version < BOX_COPY_SCHEMA {
        return Err("Box copies require project schema26; use Save As first".into());
    }
    let seed = mapping
        .values()
        .min()
        .copied()
        .ok_or("Box copy mapping is empty")?;
    let mut family_ids = HashMap::new();
    for family in &source.families {
        let complete = family
            .members
            .iter()
            .all(|m| mapping.contains_key(&m.object_id));
        if independent_families && complete {
            let mut copy = family.clone();
            copy.id = unique_family_id(document, seed, &family.id);
            family_ids.insert(family.id.clone(), copy.id.clone());
            for member in &mut copy.members {
                member.object_id = mapping[&member.object_id];
            }
            copy.reference_sheet_ids.clear();
            for sheet in &source.sheets {
                if !family.reference_sheet_ids.contains(&sheet.id) {
                    continue;
                }
                let mut sheet = sheet.clone();
                sheet.id = format!("box-copy-sheet/{seed}/{}", document.reference_sheets.len());
                sheet.owner_id = copy.id.clone();
                copy.reference_sheet_ids.push(sheet.id.clone());
                document.reference_sheets.push(sheet);
            }
            document.box_families.push(copy);
        } else {
            let family_id = if foreign_namespace {
                unique_family_id(document, seed, &family.id)
            } else {
                family.id.clone()
            };
            family_ids.insert(family.id.clone(), family_id.clone());
            for member in &family.members {
                let Some(&id) = mapping.get(&member.object_id) else {
                    continue;
                };
                let mut member = member.clone();
                member.object_id = id;
                document.box_copies.push(BoxPartCopy {
                    version: 1,
                    family_id: family_id.clone(),
                    topology_sha256: topology_digest(family),
                    member,
                    clearance: clearance.clone(),
                });
            }
        }
    }
    for original in &source.copies {
        let Some(&id) = mapping.get(&original.member.object_id) else {
            continue;
        };
        let mut copy = original.clone();
        copy.member.object_id = id;
        copy.clearance = if preserve_copy_clearance {
            clearance.clone().or_else(|| original.clearance.clone())
        } else {
            clearance.clone()
        };
        if let Some(family_id) = family_ids.get(&original.family_id) {
            copy.family_id = family_id.clone();
        } else if foreign_namespace {
            copy.family_id = unique_family_id(document, seed, &original.family_id);
        }
        document.box_copies.push(copy);
    }
    Ok(())
}

fn unique_family_id(document: &Document, seed: u64, original: &str) -> String {
    let hash = format!("{:x}", Sha256::digest(original.as_bytes()));
    let mut sequence = 0u64;
    loop {
        let id = format!("box-copy/{seed}/{}/{sequence}", &hash[..16]);
        if !document.box_families.iter().any(|f| f.id == id)
            && !document.box_copies.iter().any(|c| c.family_id == id)
        {
            return id;
        }
        sequence += 1;
    }
}

pub(crate) fn prune_removed(document: &mut Document) {
    let present: HashSet<_> = document.objects.iter().map(|o| o.id).collect();
    let mut sheets = HashSet::new();
    document.box_families.retain(|f| {
        if f.members.iter().any(|m| present.contains(&m.object_id)) {
            true
        } else {
            sheets.extend(f.reference_sheet_ids.iter().cloned());
            false
        }
    });
    document
        .reference_sheets
        .retain(|s| !sheets.contains(&s.id));
    document
        .box_copies
        .retain(|c| present.contains(&c.member.object_id));
}

pub(crate) fn validate(document: &Document) -> Result<(), String> {
    if document.version < BOX_COPY_SCHEMA && !document.box_copies.is_empty() {
        return Err("Box copies require project schema26; use Save As first".into());
    }
    if document.box_copies.len() > super::MAX_DOCUMENT_OBJECTS {
        return Err("Box copy budget exceeded".into());
    }
    let mut ids: HashSet<_> = document
        .box_families
        .iter()
        .flat_map(|f| f.members.iter().map(|m| m.object_id))
        .collect();
    for copy in &document.box_copies {
        let valid_hash = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
        if copy.version != 1
            || copy.family_id.trim().is_empty()
            || copy.family_id.len() > 512
            || copy.family_id.chars().any(char::is_control)
            || copy.member.key.trim().is_empty()
            || copy.member.key.len() > 512
            || copy.member.key.chars().any(char::is_control)
            || copy.member.object_id == 0
            || copy.member.object_id >= document.next_id
            || !ids.insert(copy.member.object_id)
            || !valid_hash(&copy.topology_sha256)
            || !valid_hash(&copy.member.geometry_sha256)
            || copy
                .member
                .nominal_origin_mm
                .is_some_and(|p| p.iter().any(|v| !v.is_finite()))
            || !copy
                .member
                .nominal_size_mm
                .iter()
                .all(|n| n.is_finite() && *n > 0.0 && *n <= super::MAX_PAGE_DIMENSION_MM)
            || copy.clearance.as_ref().is_some_and(|c| !c.validate())
        {
            return Err("Box copy identity/baseline/clearance is invalid".into());
        }
    }
    Ok(())
}

pub(crate) fn unchanged(object: &super::Object, member: &BoxFamilyMember) -> Result<bool, String> {
    Ok(object.content_source.is_none()
        && object.manual_bridge_anchors.is_empty()
        && geometry_digest(&object.geometry)? == member.geometry_sha256)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        commands::{self, ArtworkCommand},
        document::{ArtworkLocation, Geometry},
    };
    use std::sync::atomic::AtomicBool;

    pub(crate) fn fixture() -> Document {
        let mut d = Document::default();
        d.pages[0].size = [400.0, 400.0];
        let a = d.add("Panel/cut", Geometry::Rectangle, [10.0, 10.0], [30.0, 20.0]);
        let b = d.add("Other/cut", Geometry::Rectangle, [60.0, 10.0], [30.0, 20.0]);
        let members = [a, b]
            .iter()
            .map(|id| {
                BoxFamilyMember::capture(d.objects.iter().find(|o| o.id == *id).unwrap()).unwrap()
            })
            .collect();
        d.box_families.push(BoxFamily {
            version: 1, id: "fixture-family".into(),
            definition: serde_json::from_value(serde_json::json!({"width":80.0,"depth":60.0,"height":35.0,"thickness":3.0,"compartments":false,"columns":1,"rows":1,"divider_height":25.0,"finger_width":6.0,"finger_space":6.0,"joint_clearance":0.0,"lid_style":"flat","lid_handle":"none"})).unwrap(),
            members, create_reference_sheet: false, group_panels: false, reference_sheet_ids: vec![],
        });
        d.validate().unwrap();
        d
    }
    pub(crate) fn policy() -> BoxCopyClearance {
        BoxCopyClearance {
            spacing_mm: 2.0,
            margin_mm: 5.0,
            tolerance_mm: 0.05,
            parts_in_holes: false,
        }
    }
    pub(crate) fn copy_part(d: &mut Document, id: u64) -> u64 {
        let lineage = BoxLineageSnapshot::capture(d, &HashSet::from([id]));
        let mut copy = d.objects.iter().find(|o| o.id == id).unwrap().clone();
        copy.id = d.next_id;
        d.next_id += 1;
        copy.placement = copy.placement.translate_world([100.0, 100.0]).unwrap();
        let new = copy.id;
        d.objects.push(copy);
        record_copies(
            d,
            &lineage,
            &HashMap::from([(id, new)]),
            false,
            Some(policy()),
            false,
            false,
        )
        .unwrap();
        d.validate().unwrap();
        new
    }
    #[test]
    fn complete_duplicate_is_independent_but_partial_is_copy_without_invented_clearance() {
        let d = fixture();
        let ids: Vec<_> = d.objects.iter().map(|o| o.id).collect();
        let full = commands::propose(
            &d,
            &ids,
            ArtworkCommand::Duplicate {
                offset: [100.0, 0.0],
            },
        )
        .unwrap()
        .document;
        assert_eq!(full.box_families.len(), 2);
        assert!(full.box_copies.is_empty());
        assert_ne!(full.box_families[0].id, full.box_families[1].id);
        let partial = commands::propose(
            &d,
            &ids[..1],
            ArtworkCommand::Duplicate {
                offset: [100.0, 0.0],
            },
        )
        .unwrap()
        .document;
        assert_eq!(partial.box_families.len(), 1);
        assert_eq!(partial.box_copies.len(), 1);
        assert!(partial.box_copies[0].clearance.is_none());
        assert_eq!(partial.box_copies[0].member.key, "Panel/cut");
    }
    #[test]
    fn copy_of_copy_keeps_origin_but_duplicate_has_no_new_nesting_receipt() {
        let mut d = fixture();
        let source = d.objects[0].id;
        let copy = copy_part(&mut d, source);
        let next = commands::propose(
            &d,
            &[copy],
            ArtworkCommand::Duplicate {
                offset: [100.0, 0.0],
            },
        )
        .unwrap()
        .document;
        assert_eq!(next.box_copies.len(), 2);
        assert_eq!(next.box_copies[0].family_id, next.box_copies[1].family_id);
        assert!(next.box_copies[0].clearance.is_some());
        assert!(next.box_copies[1].clearance.is_none());
    }
    #[test]
    fn schema_unknown_version_duplicate_ownership_and_nonfinite_clearance_refuse() {
        let mut d = fixture();
        let id = d.objects[0].id;
        copy_part(&mut d, id);
        let mut old = d.clone();
        old.version = 25;
        for f in &mut old.box_families {
            for m in &mut f.members {
                m.nominal_origin_mm = None;
            }
        }
        assert!(old.validate().unwrap_err().contains("schema26"));
        let mut bad = d.clone();
        bad.box_copies[0].version = 2;
        assert!(bad.validate().is_err());
        let mut bad = d.clone();
        bad.box_copies[0].member.object_id = id;
        assert!(bad.validate().is_err());
        d.box_copies[0].clearance.as_mut().unwrap().spacing_mm = f64::NAN;
        assert!(d.validate().is_err());
    }
    #[test]
    fn clipboard_full_family_rekeys_and_partial_foreign_cannot_alias_target_family() {
        let d = fixture();
        let stop = AtomicBool::new(false);
        let partial = crate::artwork_clipboard::capture(&d, &[d.objects[0].id], &stop).unwrap();
        let pasted = crate::artwork_clipboard::paste(
            &d,
            &partial,
            ArtworkLocation::Page(0),
            [0.0, 100.0],
            &stop,
        )
        .unwrap()
        .document;
        assert_ne!(pasted.box_copies[0].family_id, d.box_families[0].id);
        let full = crate::artwork_clipboard::capture(
            &d,
            &d.objects.iter().map(|o| o.id).collect::<Vec<_>>(),
            &stop,
        )
        .unwrap();
        let pasted = crate::artwork_clipboard::paste(
            &d,
            &full,
            ArtworkLocation::Page(0),
            [0.0, 100.0],
            &stop,
        )
        .unwrap()
        .document;
        assert_eq!(pasted.box_families.len(), 2);
        assert!(pasted.box_copies.is_empty());
    }
    #[test]
    fn job_copy_remaps_multi_page_family_and_copy_origins_after_complete_map() {
        let mut d = fixture();
        let source = d.objects[0].id;
        copy_part(&mut d, source);
        let page = d
            .add_page(d.active_job, "Second", [400.0, 400.0], [450.0, 0.0])
            .unwrap();
        d.objects[1].location = ArtworkLocation::Page(page);
        let old_family = d.box_families[0].id.clone();
        let job = d.copy_job(d.active_job, "Copy").unwrap();
        assert_eq!(d.box_families.len(), 2);
        assert_eq!(d.box_copies.len(), 2);
        assert_ne!(d.box_families[1].id, old_family);
        assert_eq!(d.box_copies[1].family_id, d.box_families[1].id);
        assert_eq!(d.box_copies[1].clearance, d.box_copies[0].clearance);
        for m in &d.box_families[1].members {
            let o = d.objects.iter().find(|o| o.id == m.object_id).unwrap();
            assert_eq!(d.location_job(o.location), Some(job));
        }
    }
    #[test]
    fn partial_page_copy_has_lineage_and_full_deletion_prunes_only_owned_records() {
        let mut d = fixture();
        let source = d.objects[0].id;
        let page = d
            .add_page(d.active_job, "Second", [400.0, 400.0], [450.0, 0.0])
            .unwrap();
        d.objects[1].location = ArtworkLocation::Page(page);
        d.copy_page(
            0,
            d.active_job,
            "Page copy",
            crate::job_layers::LayerTransferPolicy::PreserveRecipes,
        )
        .unwrap();
        assert_eq!(d.box_families.len(), 1);
        assert_eq!(d.box_copies.len(), 1);
        let partially = commands::propose(&d, &[source], ArtworkCommand::Delete)
            .unwrap()
            .document;
        assert_eq!(partially.box_families.len(), 1);
        let remainder = d.box_families[0].members[1].object_id;
        let deleted = commands::propose(&partially, &[remainder], ArtworkCommand::Delete)
            .unwrap()
            .document;
        assert!(deleted.box_families.is_empty());
        assert_eq!(deleted.box_copies.len(), 1);
        deleted.validate().unwrap();
    }
}

#[cfg(test)]
mod admission205_tests {
    use super::{
        tests::{copy_part, fixture},
        *,
    };
    #[test]
    fn future_original_or_copy_ids_refuse_but_intentionally_missing_past_ids_remain_loadable() {
        let mut d = fixture();
        let id = d.objects[0].id;
        copy_part(&mut d, id);
        let mut bad = d.clone();
        bad.box_families[0].members[0].object_id = bad.next_id;
        assert!(bad.validate().is_err());
        let mut bad = d.clone();
        bad.box_copies[0].member.object_id = bad.next_id;
        assert!(bad.validate().is_err());
        let copy = d.box_copies[0].member.object_id;
        d.objects.retain(|o| o.id != copy);
        d.validate().unwrap();
    }
    #[test]
    fn family_reference_aliases_refuse_without_rewriting_the_document() {
        let mut d = fixture();
        d.box_families[0].reference_sheet_ids = vec!["shared".into(), "shared".into()];
        assert!(d.validate().is_err());
        d.box_families[0].reference_sheet_ids.pop();
        let mut other = d.box_families[0].clone();
        other.id = "other".into();
        let id = d.add(
            "Independent",
            super::super::Geometry::Rectangle,
            [200.0, 200.0],
            [30.0, 20.0],
        );
        other.members =
            vec![BoxFamilyMember::capture(d.objects.iter().find(|o| o.id == id).unwrap()).unwrap()];
        d.box_families.push(other);
        assert!(d.validate().unwrap_err().contains("reference ownership"));
    }
}
