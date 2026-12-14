//! Canonical integrity evidence for one published calibration Page.
//!
//! Runtime object/layer/Page/Job identifiers and workspace Page origins are excluded so
//! a complete Job copy and whole-Page translation retain the same evidence. Member order,
//! semantic roles, Page-local source, effective processing programs and the member-to-layer
//! relationship are bound exactly.
//! Material-library links are intentionally excluded: they are status/provenance
//! references and never auto-refresh a layer. The complete effective program is the
//! machining authority and is hashed here.

use crate::{
    document::{ContentSource, Document, GeneratorSource, Geometry, Group, JobId, Op},
    image_tools::StoredImageEdits,
};
use serde::{ser, Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fmt,
    sync::atomic::{AtomicBool, Ordering},
};

pub const MANIFEST_VERSION: u32 = 1;
const MAX_ROLE_CHARS: usize = 128;
const MAX_HASHED_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: u32,
    pub members: Vec<MemberDigest>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MemberDigest {
    pub role: String,
    pub digest: String,
}

impl Manifest {
    pub fn validate(&self) -> Result<(), String> {
        if !matches!(self.version, 1 | 2) {
            return Err("Unsupported calibration integrity manifest version".into());
        }
        if self.members.is_empty() || self.members.len() > crate::document::MAX_DOCUMENT_OBJECTS {
            return Err("Calibration integrity manifest has an invalid member count".into());
        }
        let mut roles = std::collections::HashSet::new();
        for member in &self.members {
            let role = member.role.trim();
            if role.is_empty()
                || role.chars().count() > MAX_ROLE_CHARS
                || !valid_role(role)
                || !roles.insert(role)
            {
                return Err("Calibration integrity roles must be non-empty and unique".into());
            }
            if member.digest.len() != 64
                || !member
                    .digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err("Calibration integrity digest must be lowercase SHA-256".into());
            }
        }
        Ok(())
    }
}

pub fn capture_page(
    document: &Document,
    group: &Group,
    roles: &[String],
    cancel: &AtomicBool,
) -> Result<Manifest, String> {
    checkpoint(cancel)?;
    if group.member_ids.len() != roles.len() || group.member_ids.is_empty() {
        return Err("Calibration roles must match the ordered group members".into());
    }
    let page_id = group
        .location
        .page_id()
        .ok_or("Calibration integrity requires a Page-owned group")?;
    let mut pages = HashMap::with_capacity(document.pages.len());
    for candidate in &document.pages {
        if pages.insert(candidate.id, candidate).is_some() {
            return Err("Document contains duplicate Page identities".into());
        }
    }
    let page = *pages
        .get(&page_id)
        .ok_or("Calibration Page no longer exists")?;
    let mut objects = HashMap::with_capacity(document.objects.len());
    for object in &document.objects {
        if objects.insert(object.id, object).is_some() {
            return Err("Document contains duplicate object identities".into());
        }
    }
    let mut layers = HashMap::with_capacity(document.layers.len());
    for layer in &document.layers {
        if layers.insert(layer.id, layer).is_some() {
            return Err("Document contains duplicate layer identities".into());
        }
    }
    let stored = match &group.source {
        Some(GeneratorSource::Calibration(stored)) => stored.as_ref(),
        None => return Err("Calibration group has no saved source".into()),
    };
    let publication = stored
        .publication
        .as_ref()
        .ok_or("Legacy calibration has no integrity publication")?;
    let mut used_layers = HashSet::new();
    for publication_group in &document.groups {
        checkpoint(cancel)?;
        let Some(GeneratorSource::Calibration(candidate)) = &publication_group.source else {
            continue;
        };
        let Some(candidate_publication) = &candidate.publication else {
            continue;
        };
        let Some(candidate_page_id) = publication_group.location.page_id() else {
            continue;
        };
        let Some(candidate_page) = pages.get(&candidate_page_id).copied() else {
            return Err("Calibration Page no longer exists".into());
        };
        if candidate_page.job_id != page.job_id
            || candidate_publication.instance_id != publication.instance_id
        {
            continue;
        }
        for member_id in &publication_group.member_ids {
            let object = objects
                .get(member_id)
                .copied()
                .ok_or("Calibration group contains a missing member")?;
            if !object.location.is_page(candidate_page_id) {
                return Err("Calibration member no longer belongs to its recorded Page".into());
            }
            used_layers.insert(object.layer_id);
        }
    }
    let layer_order: BTreeMap<_, _> = document
        .layers
        .iter()
        .filter(|layer| layer.job_id == page.job_id && used_layers.contains(&layer.id))
        .enumerate()
        .map(|(index, layer)| (layer.id, index as u64))
        .collect();

    let mut members = Vec::with_capacity(group.member_ids.len());
    let mut seen = std::collections::HashSet::new();
    for (member_index, (&object_id, role)) in group.member_ids.iter().zip(roles).enumerate() {
        checkpoint(cancel)?;
        if !seen.insert(object_id) {
            return Err("Calibration group contains a duplicate member".into());
        }
        let object = objects
            .get(&object_id)
            .copied()
            .ok_or("Calibration group contains a missing member")?;
        if !object.location.is_page(page_id) {
            return Err("Calibration member no longer belongs to its recorded Page".into());
        }
        let layer = layers
            .get(&object.layer_id)
            .copied()
            .filter(|layer| layer.job_id == page.job_id)
            .ok_or("Calibration member has an invalid processing layer")?;
        let ordinal = *layer_order
            .get(&layer.id)
            .ok_or("Calibration layer order is unavailable")?;
        let digest = digest_member(
            object,
            layer,
            ordinal,
            member_index as u64,
            role,
            (stored, publication),
            cancel,
        )?;
        members.push(MemberDigest {
            role: role.clone(),
            digest,
        });
    }
    let manifest = Manifest {
        version: if stored.schema_version == 4 {
            2
        } else {
            MANIFEST_VERSION
        },
        members,
    };
    manifest.validate()?;
    Ok(manifest)
}

pub fn verify_page(
    document: &Document,
    group: &Group,
    manifest: &Manifest,
    cancel: &AtomicBool,
) -> Result<(), String> {
    manifest.validate()?;
    let roles: Vec<_> = manifest
        .members
        .iter()
        .map(|member| member.role.clone())
        .collect();
    let actual = capture_page(document, group, &roles, cancel)?;
    if &actual != manifest {
        return Err("Saved calibration artwork or processing settings changed".into());
    }
    Ok(())
}

pub fn verify_job(document: &Document, job_id: JobId, cancel: &AtomicBool) -> Result<(), String> {
    checkpoint(cancel)?;
    let mut publications: BTreeMap<u64, Vec<(&Group, &crate::calibration::StoredCalibration)>> =
        BTreeMap::new();
    for group in &document.groups {
        let Some(page_id) = group.location.page_id() else {
            continue;
        };
        let Some(page) = document.pages.iter().find(|page| page.id == page_id) else {
            return Err("Calibration Page no longer exists".into());
        };
        if page.job_id != job_id {
            continue;
        }
        let Some(GeneratorSource::Calibration(stored)) = &group.source else {
            continue;
        };
        stored.validate().map_err(|error| error.to_string())?;
        let publication = stored
            .publication
            .as_ref()
            .ok_or("Legacy calibration must be regenerated before Preview, export or execution")?;
        if stored.schema_version < 3 {
            return Err(
                "Legacy calibration must be regenerated before Preview, export or execution".into(),
            );
        }
        publications
            .entry(publication.instance_id)
            .or_default()
            .push((group, stored));
    }

    let mut claimed_objects = std::collections::HashSet::new();
    for groups in publications.values_mut() {
        checkpoint(cancel)?;
        groups.sort_by_key(|(_, stored)| stored.publication.as_ref().unwrap().page_index);
        let (_, expected) = groups[0];
        let expected_publication = expected.publication.as_ref().unwrap();
        let distinct_pages: std::collections::HashSet<_> = groups
            .iter()
            .filter_map(|(group, _)| group.location.page_id())
            .collect();
        if groups.len() != expected_publication.page_count
            || distinct_pages.len() != expected_publication.page_count
            || groups.iter().enumerate().any(|(index, (_, stored))| {
                let publication = stored.publication.as_ref().unwrap();
                publication.page_index != index
                    || publication.page_count != expected_publication.page_count
                    || publication.page_size_mm != expected_publication.page_size_mm
                    || publication.margin_mm != expected_publication.margin_mm
                    || stored.schema_version != expected.schema_version
                    || stored.config != expected.config
                    || stored.results != expected.results
            })
        {
            return Err("Saved calibration publication is incomplete or inconsistent".into());
        }
        let expected_rows = expected
            .config
            .vertical
            .as_ref()
            .map_or(1, |axis| axis.values.len());
        let expected_columns = expected.config.horizontal.values.len();
        let mut sample_roles = std::collections::HashSet::new();
        let mut compact_sample_layer = None;
        let mut compact_samples = HashSet::new();
        for (group, stored) in groups.iter() {
            checkpoint(cancel)?;
            let publication = stored.publication.as_ref().unwrap();
            let page = group
                .location
                .page_id()
                .and_then(|id| document.pages.iter().find(|page| page.id == id))
                .ok_or("Calibration Page no longer exists")?;
            if page.size != publication.page_size_mm {
                return Err("Saved calibration Page size changed".into());
            }
            let integrity = publication
                .integrity
                .as_ref()
                .ok_or("Calibration integrity manifest is missing")?;
            if group.member_ids.len() != integrity.members.len() {
                return Err("Calibration roles no longer match publication members".into());
            }
            for (member, role) in group
                .member_ids
                .iter()
                .zip(integrity.members.iter().map(|member| member.role.as_str()))
            {
                if !claimed_objects.insert(*member) {
                    return Err(
                        "Calibration object is claimed by more than one publication Page".into(),
                    );
                }
                if stored.schema_version == 4 && role.starts_with("sample:") {
                    let object = document
                        .objects
                        .iter()
                        .find(|object| object.id == *member)
                        .ok_or("Compact calibration sample is missing")?;
                    if compact_sample_layer.is_some_and(|layer| layer != object.layer_id) {
                        return Err(
                            "Compact calibration samples must share one processing layer".into(),
                        );
                    }
                    compact_sample_layer = Some(object.layer_id);
                    compact_samples.insert(*member);
                }
                if role != "annotations" && !sample_roles.insert(role.to_owned()) {
                    return Err("Calibration sample role is duplicated".into());
                }
            }
            verify_page(document, group, integrity, cancel)?;
        }
        if let Some(layer) = compact_sample_layer {
            if document
                .objects
                .iter()
                .any(|object| object.layer_id == layer && !compact_samples.contains(&object.id))
            {
                return Err("Compact calibration sample layer contains foreign artwork".into());
            }
        }
        let expected_roles: std::collections::HashSet<_> = (1..=expected_rows)
            .flat_map(|row| {
                (1..=expected_columns).map(move |column| format!("sample:R{row}C{column}"))
            })
            .collect();
        if sample_roles != expected_roles {
            return Err("Calibration sample roles do not match the saved test definition".into());
        }
    }
    Ok(())
}

fn digest_member(
    object: &crate::document::Object,
    layer: &crate::document::Layer,
    layer_ordinal: u64,
    member_ordinal: u64,
    role: &str,
    definition: (
        &crate::calibration::StoredCalibration,
        &crate::calibration::CalibrationPublication,
    ),
    cancel: &AtomicBool,
) -> Result<String, String> {
    let (stored, publication) = definition;
    let mut sink = CanonicalSink::new(cancel);
    sink.domain(if stored.schema_version == 4 {
        "sparkline.calibration.member.v2"
    } else {
        "sparkline.calibration.member.v1"
    })?;
    if stored.schema_version == 4 {
        if let Some(cell) = role.strip_prefix("sample:") {
            // Capture occurs before installing the manifest on the unpublished candidate.
            let definition = crate::calibration::StoredCalibration {
                schema_version: 1,
                config: stored.config.clone(),
                results: stored.results.clone(),
                publication: None,
            };
            let recipe = definition
                .recipe_for_cell(cell)
                .map_err(|e| e.to_string())?;
            sink.serialize_program(&recipe.processing_program()?)?;
        }
    }
    sink.string(role)?;
    sink.serialize(&stored.config)?;
    sink.u64(publication.page_index as u64)?;
    sink.u64(publication.page_count as u64)?;
    sink.f64_array(&publication.page_size_mm)?;
    sink.f64(publication.margin_mm)?;
    sink.u64(member_ordinal)?;
    sink.u64(layer_ordinal)?;
    sink.bool(layer.enabled)?;
    sink.bool(layer.is_processing_output())?;
    sink.serialize_program(&layer.program)?;
    sink.bool(object.visible)?;
    sink.bool(object.processing_assigned)?;
    sink.serialize(&object.processing_policy)?;
    sink.f64_array(&object.origin)?;
    sink.f64_array(&object.size)?;
    sink.f64_array(&object.placement.matrix)?;
    sink.serialize(&object.manual_bridge_anchors)?;
    sink.serialize(&object.color)?;
    sink.serialize(&object.fill)?;
    sink.f64(object.stroke_width_mm)?;
    sink.serialize_geometry(&object.geometry)?;
    match &object.content_source {
        None => sink.tag(0)?,
        Some(ContentSource::Image(source)) => {
            sink.tag(1)?;
            sink.serialize_image_source(source)?;
        }
        Some(_) => {
            return Err(
                "Calibration integrity does not support this generated content source".into(),
            )
        }
    }
    Ok(sink.finish())
}

struct CanonicalSink<'a> {
    hash: Sha256,
    cancel: &'a AtomicBool,
    hashed_bytes: u64,
}

impl<'a> CanonicalSink<'a> {
    fn new(cancel: &'a AtomicBool) -> Self {
        Self {
            hash: Sha256::new(),
            cancel,
            hashed_bytes: 0,
        }
    }
    fn finish(self) -> String {
        self.hash
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
    fn raw(&mut self, bytes: &[u8]) -> Result<(), String> {
        self.hashed_bytes = self
            .hashed_bytes
            .checked_add(bytes.len() as u64)
            .ok_or("Calibration integrity input size overflow")?;
        if self.hashed_bytes > MAX_HASHED_BYTES {
            return Err("Calibration integrity input exceeds the 512 MiB budget".into());
        }
        for chunk in bytes.chunks(64 * 1024) {
            checkpoint(self.cancel)?;
            self.hash.update(chunk);
        }
        Ok(())
    }
    fn tag(&mut self, value: u8) -> Result<(), String> {
        self.raw(&[value])
    }
    fn domain(&mut self, value: &str) -> Result<(), String> {
        self.string(value)
    }
    fn bool(&mut self, value: bool) -> Result<(), String> {
        self.tag(u8::from(value))
    }
    fn u64(&mut self, value: u64) -> Result<(), String> {
        self.raw(&value.to_le_bytes())
    }
    fn f64(&mut self, value: f64) -> Result<(), String> {
        if !value.is_finite() {
            return Err("Calibration integrity input contains a non-finite number".into());
        }
        self.u64(value.to_bits())
    }
    fn f64_array(&mut self, values: &[f64]) -> Result<(), String> {
        self.u64(values.len() as u64)?;
        for value in values {
            self.f64(*value)?;
        }
        Ok(())
    }
    fn string(&mut self, value: &str) -> Result<(), String> {
        self.u64(value.len() as u64)?;
        self.raw(value.as_bytes())
    }
    fn serialize<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), String> {
        value
            .serialize(CanonicalSerializer { sink: self })
            .map_err(|error| error.0)
    }
    fn serialize_program(
        &mut self,
        program: &crate::document::ProcessingProgram,
    ) -> Result<(), String> {
        self.domain("processing-program.v1")?;
        self.u64(program.global_passes() as u64)?;
        self.u64(program.stages().len() as u64)?;
        for stage in program.stages() {
            // Stage IDs are runtime identities and deliberately excluded.
            self.string(&stage.name)?;
            self.bool(stage.enabled)?;
            self.serialize(&stage.recipe)?;
        }
        Ok(())
    }
    fn serialize_geometry(&mut self, geometry: &Geometry) -> Result<(), String> {
        match geometry {
            Geometry::Rectangle => self.tag(0),
            Geometry::Ellipse => self.tag(1),
            Geometry::Curve { points } => {
                self.tag(2)?;
                self.serialize(points)
            }
            Geometry::Path { ops } => {
                self.tag(3)?;
                self.u64(ops.len() as u64)?;
                for op in ops {
                    match op {
                        Op::M(a) => {
                            self.tag(0)?;
                            self.f64_array(a)?;
                        }
                        Op::L(a) => {
                            self.tag(1)?;
                            self.f64_array(a)?;
                        }
                        Op::Q(a, b) => {
                            self.tag(2)?;
                            self.f64_array(a)?;
                            self.f64_array(b)?;
                        }
                        Op::C(a, b, c) => {
                            self.tag(3)?;
                            self.f64_array(a)?;
                            self.f64_array(b)?;
                            self.f64_array(c)?;
                        }
                        Op::Z => self.tag(4)?,
                    }
                }
                Ok(())
            }
            Geometry::Image {
                width,
                height,
                rgba,
            } => {
                self.tag(4)?;
                self.u64(u64::from(*width))?;
                self.u64(u64::from(*height))?;
                self.u64(rgba.len() as u64)?;
                self.raw(rgba)
            }
        }
    }
    fn serialize_image_source(&mut self, source: &StoredImageEdits) -> Result<(), String> {
        self.domain("stored-image-edits.v1")?;
        self.u64(u64::from(source.original.width))?;
        self.u64(u64::from(source.original.height))?;
        self.f64_array(&source.original.physical_mm)?;
        self.u64(source.original.rgba.len() as u64)?;
        self.raw(&source.original.rgba)?;
        self.serialize(&source.crop)?;
        self.bool(source.flip_horizontal)?;
        self.bool(source.flip_vertical)?;
        self.serialize(&source.quarter_turn)?;
        self.serialize(&source.tone)
    }
}

fn valid_role(role: &str) -> bool {
    if role == "annotations" {
        return true;
    }
    let Some(cell) = role.strip_prefix("sample:R") else {
        return false;
    };
    let Some((row, column)) = cell.split_once('C') else {
        return false;
    };
    !row.is_empty()
        && !column.is_empty()
        && row.bytes().all(|byte| byte.is_ascii_digit())
        && column.bytes().all(|byte| byte.is_ascii_digit())
        && row.parse::<usize>().is_ok_and(|value| value > 0)
        && column.parse::<usize>().is_ok_and(|value| value > 0)
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Calibration integrity verification cancelled".into())
    } else {
        Ok(())
    }
}

#[derive(Debug)]
struct CanonicalError(String);
impl fmt::Display for CanonicalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CanonicalError {}
impl ser::Error for CanonicalError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Self(msg.to_string())
    }
}

struct CanonicalSerializer<'a, 'b> {
    sink: &'a mut CanonicalSink<'b>,
}
struct Compound<'a, 'b> {
    sink: &'a mut CanonicalSink<'b>,
}

macro_rules! integer {
    ($name:ident, $ty:ty, $tag:expr) => {
        fn $name(self, value: $ty) -> Result<Self::Ok, Self::Error> {
            self.sink.tag($tag).map_err(CanonicalError)?;
            self.sink.raw(&value.to_le_bytes()).map_err(CanonicalError)
        }
    };
}
impl<'a, 'b> ser::Serializer for CanonicalSerializer<'a, 'b> {
    type Ok = ();
    type Error = CanonicalError;
    type SerializeSeq = Compound<'a, 'b>;
    type SerializeTuple = Compound<'a, 'b>;
    type SerializeTupleStruct = Compound<'a, 'b>;
    type SerializeTupleVariant = Compound<'a, 'b>;
    type SerializeMap = Compound<'a, 'b>;
    type SerializeStruct = Compound<'a, 'b>;
    type SerializeStructVariant = Compound<'a, 'b>;
    fn serialize_bool(self, v: bool) -> Result<(), CanonicalError> {
        self.sink.tag(1).map_err(CanonicalError)?;
        self.sink.bool(v).map_err(CanonicalError)
    }
    integer!(serialize_i8, i8, 2);
    integer!(serialize_i16, i16, 3);
    integer!(serialize_i32, i32, 4);
    integer!(serialize_i64, i64, 5);
    integer!(serialize_u8, u8, 6);
    integer!(serialize_u16, u16, 7);
    integer!(serialize_u32, u32, 8);
    integer!(serialize_u64, u64, 9);
    fn serialize_f32(self, v: f32) -> Result<(), CanonicalError> {
        self.sink.tag(10).map_err(CanonicalError)?;
        self.sink
            .raw(&v.to_bits().to_le_bytes())
            .map_err(CanonicalError)
    }
    fn serialize_f64(self, v: f64) -> Result<(), CanonicalError> {
        self.sink.tag(11).map_err(CanonicalError)?;
        self.sink.f64(v).map_err(CanonicalError)
    }
    fn serialize_char(self, v: char) -> Result<(), CanonicalError> {
        self.serialize_u32(v as u32)
    }
    fn serialize_str(self, v: &str) -> Result<(), CanonicalError> {
        self.sink.tag(12).map_err(CanonicalError)?;
        self.sink.string(v).map_err(CanonicalError)
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<(), CanonicalError> {
        self.sink.tag(13).map_err(CanonicalError)?;
        self.sink.u64(v.len() as u64).map_err(CanonicalError)?;
        self.sink.raw(v).map_err(CanonicalError)
    }
    fn serialize_none(self) -> Result<(), CanonicalError> {
        self.sink.tag(14).map_err(CanonicalError)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<(), CanonicalError> {
        self.sink.tag(15).map_err(CanonicalError)?;
        v.serialize(self)
    }
    fn serialize_unit(self) -> Result<(), CanonicalError> {
        self.sink.tag(16).map_err(CanonicalError)
    }
    fn serialize_unit_struct(self, name: &'static str) -> Result<(), CanonicalError> {
        self.sink.tag(17).map_err(CanonicalError)?;
        self.sink.string(name).map_err(CanonicalError)
    }
    fn serialize_unit_variant(
        self,
        name: &'static str,
        index: u32,
        variant: &'static str,
    ) -> Result<(), CanonicalError> {
        self.sink.tag(18).map_err(CanonicalError)?;
        self.sink.string(name).map_err(CanonicalError)?;
        self.sink
            .raw(&index.to_le_bytes())
            .map_err(CanonicalError)?;
        self.sink.string(variant).map_err(CanonicalError)
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        v: &T,
    ) -> Result<(), CanonicalError> {
        self.sink.tag(19).map_err(CanonicalError)?;
        self.sink.string(name).map_err(CanonicalError)?;
        v.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        index: u32,
        variant: &'static str,
        v: &T,
    ) -> Result<(), CanonicalError> {
        self.sink.tag(20).map_err(CanonicalError)?;
        self.sink.string(name).map_err(CanonicalError)?;
        self.sink
            .raw(&index.to_le_bytes())
            .map_err(CanonicalError)?;
        self.sink.string(variant).map_err(CanonicalError)?;
        v.serialize(self)
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Compound<'a, 'b>, CanonicalError> {
        self.sink.tag(21).map_err(CanonicalError)?;
        self.sink
            .u64(len.ok_or_else(|| CanonicalError("Unbounded canonical sequence".into()))? as u64)
            .map_err(CanonicalError)?;
        Ok(Compound { sink: self.sink })
    }
    fn serialize_tuple(self, len: usize) -> Result<Compound<'a, 'b>, CanonicalError> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_struct(
        self,
        name: &'static str,
        len: usize,
    ) -> Result<Compound<'a, 'b>, CanonicalError> {
        self.sink.tag(22).map_err(CanonicalError)?;
        self.sink.string(name).map_err(CanonicalError)?;
        self.sink.u64(len as u64).map_err(CanonicalError)?;
        Ok(Compound { sink: self.sink })
    }
    fn serialize_tuple_variant(
        self,
        name: &'static str,
        index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Compound<'a, 'b>, CanonicalError> {
        self.sink.tag(23).map_err(CanonicalError)?;
        self.sink.string(name).map_err(CanonicalError)?;
        self.sink
            .raw(&index.to_le_bytes())
            .map_err(CanonicalError)?;
        self.sink.string(variant).map_err(CanonicalError)?;
        self.sink.u64(len as u64).map_err(CanonicalError)?;
        Ok(Compound { sink: self.sink })
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Compound<'a, 'b>, CanonicalError> {
        Err(CanonicalError(
            "Maps are not admitted in canonical calibration evidence".into(),
        ))
    }
    fn serialize_struct(
        self,
        name: &'static str,
        len: usize,
    ) -> Result<Compound<'a, 'b>, CanonicalError> {
        self.sink.tag(24).map_err(CanonicalError)?;
        self.sink.string(name).map_err(CanonicalError)?;
        self.sink.u64(len as u64).map_err(CanonicalError)?;
        Ok(Compound { sink: self.sink })
    }
    fn serialize_struct_variant(
        self,
        name: &'static str,
        index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Compound<'a, 'b>, CanonicalError> {
        self.sink.tag(25).map_err(CanonicalError)?;
        self.sink.string(name).map_err(CanonicalError)?;
        self.sink
            .raw(&index.to_le_bytes())
            .map_err(CanonicalError)?;
        self.sink.string(variant).map_err(CanonicalError)?;
        self.sink.u64(len as u64).map_err(CanonicalError)?;
        Ok(Compound { sink: self.sink })
    }
    fn collect_str<T: fmt::Display + ?Sized>(self, value: &T) -> Result<(), CanonicalError> {
        self.serialize_str(&value.to_string())
    }
}
impl ser::SerializeSeq for Compound<'_, '_> {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), Self::Error> {
        v.serialize(CanonicalSerializer { sink: self.sink })
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}
impl ser::SerializeTuple for Compound<'_, '_> {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), Self::Error> {
        ser::SerializeSeq::serialize_element(self, v)
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}
impl ser::SerializeTupleStruct for Compound<'_, '_> {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), Self::Error> {
        ser::SerializeSeq::serialize_element(self, v)
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}
impl ser::SerializeTupleVariant for Compound<'_, '_> {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), Self::Error> {
        ser::SerializeSeq::serialize_element(self, v)
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}
impl ser::SerializeMap for Compound<'_, '_> {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, _: &T) -> Result<(), Self::Error> {
        Err(CanonicalError(
            "Maps are not admitted in canonical calibration evidence".into(),
        ))
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, _: &T) -> Result<(), Self::Error> {
        Err(CanonicalError(
            "Maps are not admitted in canonical calibration evidence".into(),
        ))
    }
    fn end(self) -> Result<(), Self::Error> {
        Err(CanonicalError(
            "Maps are not admitted in canonical calibration evidence".into(),
        ))
    }
}
impl ser::SerializeStruct for Compound<'_, '_> {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        v: &T,
    ) -> Result<(), Self::Error> {
        self.sink.string(key).map_err(CanonicalError)?;
        v.serialize(CanonicalSerializer { sink: self.sink })
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}
impl ser::SerializeStructVariant for Compound<'_, '_> {
    type Ok = ();
    type Error = CanonicalError;
    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        v: &T,
    ) -> Result<(), Self::Error> {
        ser::SerializeStruct::serialize_field(self, key, v)
    }
    fn end(self) -> Result<(), Self::Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        calibration::{CalibrationConfig, CalibrationPublication, StoredCalibration},
        document::{ArtworkLocation, Document, Geometry},
        image_tools::{ImageSource, StoredImageEdits},
    };
    use std::sync::Arc;

    fn fixture() -> (Document, usize, Vec<String>) {
        let mut document = Document::default();
        let first = document.add("Sample", Geometry::Rectangle, [10., 20.], [30., 40.]);
        let second = document.add(
            "Annotation",
            Geometry::Path {
                ops: vec![Op::M([0., 0.]), Op::L([1., 1.])],
            },
            [4., 5.],
            [6., 7.],
        );
        let group_id = document
            .create_group(document.active_page, "Test", &[first, second])
            .unwrap();
        let index = document
            .groups
            .iter()
            .position(|group| group.id == group_id)
            .unwrap();
        let mut config = CalibrationConfig::default();
        config.horizontal.values.truncate(1);
        config.vertical = None;
        document.groups[index].source =
            Some(GeneratorSource::Calibration(Box::new(StoredCalibration {
                schema_version: 2,
                config,
                results: Vec::new(),
                publication: Some(CalibrationPublication {
                    instance_id: 41,
                    page_index: 0,
                    page_count: 1,
                    page_size_mm: document.pages[0].size,
                    margin_mm: 10.0,
                    integrity: None,
                }),
            })));
        (
            document,
            index,
            vec!["sample:R1C1".into(), "annotations".into()],
        )
    }

    #[test]
    fn page_and_job_translation_and_runtime_ids_do_not_change_evidence() {
        let (mut document, group, roles) = fixture();
        let cancel = AtomicBool::new(false);
        let expected = capture_page(&document, &document.groups[group], &roles, &cancel).unwrap();
        document.pages[0].origin = [500., -200.];
        document.pages[0].id = 88;
        document.jobs[0].id = 77;
        document.pages[0].job_id = 77;
        document.groups[group].location = ArtworkLocation::Page(88);
        document.layers[0].job_id = 77;
        document.layers[0].id = 66;
        document.objects.iter_mut().for_each(|object| {
            object.id += 100;
            object.location = ArtworkLocation::Page(88);
            object.layer_id = 66;
        });
        document.groups[group]
            .member_ids
            .iter_mut()
            .for_each(|id| *id += 100);
        assert_eq!(
            capture_page(&document, &document.groups[group], &roles, &cancel).unwrap(),
            expected
        );
    }

    #[test]
    fn geometry_recipe_membership_and_role_tampering_are_rejected() {
        let (document, group, roles) = fixture();
        let cancel = AtomicBool::new(false);
        let expected = capture_page(&document, &document.groups[group], &roles, &cancel).unwrap();
        let mut geometry = document.clone();
        change_to_next_representable(&mut geometry.objects[0].size[0]);
        assert!(verify_page(&geometry, &geometry.groups[group], &expected, &cancel).is_err());
        let mut recipe = document.clone();
        recipe.layers[0]
            .update_primary_stage(|stage| change_to_next_representable(&mut stage.power_percent))
            .unwrap();
        assert!(verify_page(&recipe, &recipe.groups[group], &expected, &cancel).is_err());
        let mut tool_layer = document.clone();
        tool_layer.layers[0].palette_key = Some(crate::palette::PaletteKey::Tool1);
        assert!(verify_page(&tool_layer, &tool_layer.groups[group], &expected, &cancel).is_err());
        let mut membership = document.clone();
        membership.groups[group].member_ids.swap(0, 1);
        assert!(verify_page(&membership, &membership.groups[group], &expected, &cancel).is_err());
        let mut role = expected.clone();
        role.members.swap(0, 1);
        assert!(verify_page(&document, &document.groups[group], &role, &cancel).is_err());
    }

    #[test]
    fn cancellation_is_checked_before_and_during_streaming_hashes() {
        let (document, group, roles) = fixture();
        let cancel = AtomicBool::new(true);
        assert_eq!(
            capture_page(&document, &document.groups[group], &roles, &cancel).unwrap_err(),
            "Calibration integrity verification cancelled"
        );
    }

    #[test]
    fn saved_definition_and_page_publication_tampering_are_rejected() {
        let (document, group, roles) = fixture();
        let cancel = AtomicBool::new(false);
        let expected = capture_page(&document, &document.groups[group], &roles, &cancel).unwrap();

        let mut config = document.clone();
        change_to_next_representable(&mut stored_mut(&mut config, group).config.label_height_mm);
        assert!(verify_page(&config, &config.groups[group], &expected, &cancel).is_err());

        for mutate in [
            |publication: &mut CalibrationPublication| publication.page_index += 1,
            |publication: &mut CalibrationPublication| publication.page_count += 1,
            |publication: &mut CalibrationPublication| {
                change_to_next_representable(&mut publication.margin_mm)
            },
            |publication: &mut CalibrationPublication| {
                change_to_next_representable(&mut publication.page_size_mm[0])
            },
        ] {
            let mut changed = document.clone();
            mutate(
                stored_mut(&mut changed, group)
                    .publication
                    .as_mut()
                    .unwrap(),
            );
            assert!(verify_page(&changed, &changed.groups[group], &expected, &cancel).is_err());
        }
    }

    #[test]
    fn raster_pixels_and_nondestructive_edit_state_are_bound() {
        let (mut document, group, roles) = fixture();
        let original =
            ImageSource::new(1, 1, Arc::new(vec![10, 20, 30, 255]), [30.0, 40.0]).unwrap();
        document.objects[0].geometry = Geometry::Image {
            width: 1,
            height: 1,
            rgba: Arc::clone(&original.rgba),
        };
        document.objects[0].content_source = Some(ContentSource::Image(Box::new(
            StoredImageEdits::new(original),
        )));
        let cancel = AtomicBool::new(false);
        let expected = capture_page(&document, &document.groups[group], &roles, &cancel).unwrap();

        let mut pixels = document.clone();
        let Geometry::Image { rgba, .. } = &mut pixels.objects[0].geometry else {
            unreachable!()
        };
        Arc::make_mut(rgba)[0] += 1;
        assert!(verify_page(&pixels, &pixels.groups[group], &expected, &cancel).is_err());

        let mut edits = document.clone();
        let Some(ContentSource::Image(source)) = &mut edits.objects[0].content_source else {
            unreachable!()
        };
        source.tone.brightness = 0.25;
        assert!(verify_page(&edits, &edits.groups[group], &expected, &cancel).is_err());

        let mut source_pixels = document.clone();
        let Some(ContentSource::Image(source)) = &mut source_pixels.objects[0].content_source
        else {
            unreachable!()
        };
        Arc::make_mut(&mut source.original.rgba)[1] += 1;
        assert!(verify_page(
            &source_pixels,
            &source_pixels.groups[group],
            &expected,
            &cancel
        )
        .is_err());
    }

    #[test]
    fn non_finite_numbers_are_never_admitted_to_evidence() {
        let (mut document, group, roles) = fixture();
        document.objects[0].origin[0] = f64::NAN;
        let error = capture_page(
            &document,
            &document.groups[group],
            &roles,
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(error.contains("non-finite"));
    }

    #[test]
    fn legacy_publications_fail_closed_before_processing() {
        let (document, _, _) = fixture();
        let cancel = AtomicBool::new(false);
        let error = verify_job(&document, document.active_job, &cancel).unwrap_err();
        assert!(error.contains("Legacy calibration"));
    }

    #[test]
    fn duplicate_pages_cannot_complete_one_publication() {
        let (mut document, group, roles) = fixture();
        publication_mut(&mut document, group).page_count = 2;
        let first = capture_page(
            &document,
            &document.groups[group],
            &roles,
            &AtomicBool::new(false),
        )
        .unwrap();
        let mut duplicate = document.groups[group].clone();
        duplicate.id += 100;
        duplicate.source = document.groups[group].source.clone();
        let Some(GeneratorSource::Calibration(stored)) = &mut duplicate.source else {
            unreachable!()
        };
        stored.schema_version = 3;
        let publication = stored.publication.as_mut().unwrap();
        publication.page_index = 1;
        publication.integrity = None;
        document.groups.push(duplicate);
        let duplicate_index = document.groups.len() - 1;
        let second = capture_page(
            &document,
            &document.groups[duplicate_index],
            &roles,
            &AtomicBool::new(false),
        )
        .unwrap();
        let first_stored = stored_mut(&mut document, group);
        first_stored.schema_version = 3;
        first_stored.publication.as_mut().unwrap().integrity = Some(first);
        stored_mut(&mut document, duplicate_index)
            .publication
            .as_mut()
            .unwrap()
            .integrity = Some(second);

        assert!(verify_job(&document, document.active_job, &AtomicBool::new(false)).is_err());
    }

    #[test]
    fn complete_job_copy_and_json_roundtrip_preserve_evidence() {
        let (mut document, group, roles) = fixture();
        seal(&mut document, group, &roles);
        let original_job = document.active_job;
        verify_job(&document, original_job, &AtomicBool::new(false)).unwrap();

        let copied_job = document.copy_job(original_job, "Calibration copy").unwrap();
        verify_job(&document, copied_job, &AtomicBool::new(false)).unwrap();

        let bytes = serde_json::to_vec(&document).unwrap();
        let reopened: Document = serde_json::from_slice(&bytes).unwrap();
        verify_job(&reopened, original_job, &AtomicBool::new(false)).unwrap();
        verify_job(&reopened, copied_job, &AtomicBool::new(false)).unwrap();
    }

    #[test]
    fn compact_manifest_binds_recipes_and_rejects_foreign_shared_layer_members() {
        let (mut document, group, roles) = fixture();
        let layer = document
            .add_layer(
                "Samples",
                [0, 0, 255],
                crate::document::LayerMode::Fill,
                1000.,
                20.,
            )
            .unwrap();
        document.objects[0].layer_id = layer;
        stored_mut(&mut document, group).schema_version = 4;
        let cancel = AtomicBool::new(false);
        let manifest = capture_page(&document, &document.groups[group], &roles, &cancel).unwrap();
        assert_eq!(manifest.version, 2);
        stored_mut(&mut document, group)
            .publication
            .as_mut()
            .unwrap()
            .integrity = Some(manifest);
        verify_job(&document, document.active_job, &cancel).unwrap();
        let original = document.clone();
        stored_mut(&mut document, group).config.horizontal.values[0] += 0.125;
        assert!(verify_job(&document, document.active_job, &cancel).is_err());
        document = original.clone();
        let extra = document.add("Foreign", Geometry::Rectangle, [80., 80.], [2., 2.]);
        document
            .objects
            .iter_mut()
            .find(|object| object.id == extra)
            .unwrap()
            .layer_id = layer;
        assert!(verify_job(&document, document.active_job, &cancel)
            .unwrap_err()
            .contains("foreign"));
        document = original;
        document.version = 21;
        assert!(document.validate().unwrap_err().contains("version 22"));
    }

    fn seal(document: &mut Document, group: usize, roles: &[String]) {
        let integrity = capture_page(
            document,
            &document.groups[group],
            roles,
            &AtomicBool::new(false),
        )
        .unwrap();
        let stored = stored_mut(document, group);
        stored.schema_version = 3;
        stored.publication.as_mut().unwrap().integrity = Some(integrity);
    }

    fn stored_mut(document: &mut Document, group: usize) -> &mut StoredCalibration {
        let Some(GeneratorSource::Calibration(stored)) = &mut document.groups[group].source else {
            panic!("fixture must contain a calibration source")
        };
        stored
    }

    fn publication_mut(document: &mut Document, group: usize) -> &mut CalibrationPublication {
        stored_mut(document, group).publication.as_mut().unwrap()
    }

    fn change_to_next_representable(value: &mut f64) {
        assert!(value.is_finite() && *value >= 0.0);
        let previous = value.to_bits();
        *value = f64::from_bits(previous + 1);
        assert_ne!(value.to_bits(), previous);
    }
}
