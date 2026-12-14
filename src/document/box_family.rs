//! Canonical generator identity, separate from artwork grouping and placement.
use super::{Document, Geometry, Object};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

pub const BOX_FAMILY_SCHEMA: u32 = 25;
const MAX_FAMILIES: usize = 256;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BoxFamilyMember {
    pub key: String,
    pub object_id: u64,
    pub geometry_sha256: String,
    pub nominal_size_mm: [f64; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nominal_origin_mm: Option<[f64; 2]>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct BoxFamily {
    pub version: u32,
    pub id: String,
    pub definition: sparkline_box_design::BoxDefinition,
    pub members: Vec<BoxFamilyMember>,
    pub create_reference_sheet: bool,
    pub group_panels: bool,
    pub reference_sheet_ids: Vec<String>,
}

pub(crate) fn geometry_digest(geometry: &Geometry) -> Result<String, String> {
    let bytes = serde_json::to_vec(geometry).map_err(|error| error.to_string())?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

impl BoxFamilyMember {
    pub(crate) fn capture(object: &Object) -> Result<Self, String> {
        Ok(Self {
            key: object.name.clone(),
            object_id: object.id,
            geometry_sha256: geometry_digest(&object.geometry)?,
            nominal_size_mm: object.size,
            nominal_origin_mm: Some([0.0, 0.0]),
        })
    }
}

pub(crate) fn validate_families(document: &Document) -> Result<(), String> {
    if document.version < BOX_FAMILY_SCHEMA && !document.box_families.is_empty() {
        return Err("Editable boxes require project schema25; use Save As first".into());
    }
    if document.box_families.len() > MAX_FAMILIES {
        return Err("Editable box family count exceeds256".into());
    }
    let mut families = HashSet::new();
    let mut ownership = HashSet::new();
    let mut reference_ownership = HashSet::new();
    let mut count = 0usize;
    for family in &document.box_families {
        if family.version != 1 || !valid_key(&family.id) || !families.insert(&family.id) {
            return Err("Editable box identity/version is invalid".into());
        }
        sparkline_box_design::validate_definition(&family.definition)
            .map_err(|error| format!("Invalid stored box: {error}"))?;
        if family.reference_sheet_ids.len() > super::reference_sheets::MAX_REFERENCE_SHEETS
            || family
                .reference_sheet_ids
                .iter()
                .any(|id| !valid_key(id) || !reference_ownership.insert(id))
        {
            return Err("Editable box reference ownership is invalid".into());
        }
        if family.members.is_empty() {
            return Err("Editable box has no recorded members".into());
        }
        let mut keys = HashSet::new();
        count = count
            .checked_add(family.members.len())
            .ok_or("Box member count overflow")?;
        if count > super::MAX_DOCUMENT_OBJECTS {
            return Err("Editable box member budget exceeded".into());
        }
        for member in &family.members {
            if !valid_key(&member.key)
                || !keys.insert(&member.key)
                || member.object_id == 0
                || member.object_id >= document.next_id
                || !ownership.insert(member.object_id)
                || member.geometry_sha256.len() != 64
                || !member
                    .geometry_sha256
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit())
                || member
                    .nominal_origin_mm
                    .is_some_and(|p| p.iter().any(|v| !v.is_finite()))
                || (document.version < super::BOX_COPY_SCHEMA && member.nominal_origin_mm.is_some())
                || !member
                    .nominal_size_mm
                    .iter()
                    .all(|n| n.is_finite() && *n > 0.0 && *n <= super::MAX_PAGE_DIMENSION_MM)
            {
                return Err("Editable box member identity/baseline is invalid".into());
            }
        }
    }
    // Missing artwork is deliberately detectable at edit admission, not a reason
    // to make a document with a deleted panel unsavable.
    Ok(())
}

fn valid_key(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 512 && !value.chars().any(char::is_control)
}
