//! Validated, acyclic dependencies for clones, arrays and linked geometry.

use crate::document::{ArtworkProcessingPolicy, Document};
use crate::geometry_services::{self as geometry, GeometryProposal, PlanarOptions};
use crate::placement::AffinePlacement;
use kurbo::{Affine, BezPath, PathEl, Point, Shape};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

pub type LinkId = u64;

const MAX_LINK_DEPTH: usize = 64;
const MAX_INSTANCES: u32 = 4096;
const MAX_OFFSET_COUNT: u32 = 1000;
const MAX_OUTPUT_ELEMENTS: usize = 100_000;
// Fingerprints survive JSON float round-trips without changing source geometry.
// One nanometre is far below every accepted manufacturing/geometry tolerance.
const DIGEST_UNITS_PER_MM: f64 = 1_000_000_000.0;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OffsetDirection {
    Positive,
    Negative,
    Both,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OffsetJoin {
    Round,
    Bevel,
    Miter,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OffsetCap {
    Straight,
    Round,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LinearArraySpec {
    pub columns: u32,
    pub rows: u32,
    /// Source-origin pitch in output-local millimetres. Negative pitch is explicit.
    pub pitch_mm: [f64; 2],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RadialArraySpec {
    pub count: u32,
    /// Rotation centre relative to the source form's top-left local bound.
    pub center_mm: [f64; 2],
    pub start_degrees: f64,
    pub step_degrees: f64,
    pub rotate_items: bool,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LinkedOffsetSpec {
    pub distance_mm: f64,
    pub count: u32,
    pub step_mm: f64,
    pub direction: OffsetDirection,
    pub join: OffsetJoin,
    pub close_open: bool,
    pub cap: OffsetCap,
    pub tolerance_mm: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LinkedPathArraySpec {
    pub guide_id: u64,
    pub creation_frame: crate::placement::AffinePlacement,
    pub layout: crate::path_array::PathArraySpec,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CloneFrame {
    pub coordinate_frame: AffinePlacement,
    pub accepted_primary_placement: AffinePlacement,
}

impl CloneFrame {
    fn validate(&self) -> Result<(), String> {
        self.coordinate_frame.validate()?;
        self.accepted_primary_placement.validate()
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "settings")]
pub enum LinkKind {
    PathArray(LinkedPathArraySpec),
    Clone,
    LinearArray(LinearArraySpec),
    RadialArray(RadialArraySpec),
    Offset(LinkedOffsetSpec),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LinkedArtwork {
    pub id: LinkId,
    pub source_id: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_source_ids: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clone_frame: Option<CloneFrame>,
    pub output_id: u64,
    /// Stable local anchor used when regenerated bounds extend left/up of the source.
    pub output_anchor: [f64; 2],
    pub kind: LinkKind,
    pub resolved_input_sha256: String,
    pub resolved_output_sha256: String,
}

#[derive(Clone, Debug)]
pub struct LinkedResolution {
    pub document: Document,
    pub links: Vec<LinkedArtwork>,
    pub changed_output_ids: Vec<u64>,
}

#[derive(Clone, Debug)]
pub struct LinkedProposal {
    pub document: Document,
    pub links: Vec<LinkedArtwork>,
    pub next_link_id: LinkId,
    pub selection: Vec<u64>,
}

impl LinearArraySpec {
    pub fn validate(&self) -> Result<(), String> {
        let count = self
            .columns
            .checked_mul(self.rows)
            .ok_or("Array instance count overflow")?;
        if self.columns == 0 || self.rows == 0 || !(2..=MAX_INSTANCES).contains(&count) {
            return Err("Linear Array requires between 2 and 4096 instances".into());
        }
        finite_pair(self.pitch_mm, "Array pitch")
    }
}

impl RadialArraySpec {
    pub fn validate(&self) -> Result<(), String> {
        if !(2..=MAX_INSTANCES).contains(&self.count) {
            return Err("Radial Array requires between 2 and 4096 instances".into());
        }
        finite_pair(self.center_mm, "Array centre")?;
        if !self.start_degrees.is_finite()
            || !self.step_degrees.is_finite()
            || self.start_degrees.abs() > 1.0e9
            || self.step_degrees.abs() > 1.0e9
            || self.step_degrees == 0.0
        {
            return Err("Radial Array angles must be finite and step must be non-zero".into());
        }
        Ok(())
    }
}

impl LinkedOffsetSpec {
    pub fn validate(&self) -> Result<(), String> {
        if !self.distance_mm.is_finite()
            || self.distance_mm <= 0.0
            || self.distance_mm > 10_000.0
            || !self.step_mm.is_finite()
            || self.step_mm <= 0.0
            || self.step_mm > 10_000.0
            || !(1..=MAX_OFFSET_COUNT).contains(&self.count)
        {
            return Err("Offset distance, step and count are outside supported bounds".into());
        }
        if !self.tolerance_mm.is_finite() || !(0.000_001..=0.1).contains(&self.tolerance_mm) {
            return Err("Offset tolerance must be between 0.000001 and 0.1 mm".into());
        }
        Ok(())
    }
}

impl LinkKind {
    pub fn validate(&self) -> Result<(), String> {
        match self {
            Self::PathArray(spec) => {
                if spec.guide_id == 0 {
                    return Err("Choose a guide for the Path Array".into());
                }
                spec.creation_frame.validate()?;
                spec.layout
                    .validate()
                    .map_err(|error| format!("Invalid Path Array settings: {error}"))
            }
            Self::Clone => Ok(()),
            Self::LinearArray(value) => value.validate(),
            Self::RadialArray(value) => value.validate(),
            Self::Offset(value) => value.validate(),
        }
    }
}

impl LinkedArtwork {
    pub fn geometry_source_ids(&self) -> Vec<u64> {
        std::iter::once(self.source_id)
            .chain(self.additional_source_ids.iter().copied())
            .collect()
    }
    pub fn input_ids(&self) -> Vec<u64> {
        let mut ids = self.geometry_source_ids();
        if let LinkKind::PathArray(spec) = &self.kind {
            ids.push(spec.guide_id);
        }
        ids
    }
    pub fn endpoint_ids(&self) -> Vec<u64> {
        let mut ids = self.input_ids();
        ids.push(self.output_id);
        ids
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.id == 0 || self.source_id == self.output_id {
            return Err("Linked artwork requires distinct non-zero identities".into());
        }
        let sources = self.geometry_source_ids();
        if sources.len() > 100
            || sources.iter().any(|id| *id == 0 || *id == self.output_id)
            || sources.iter().copied().collect::<HashSet<_>>().len() != sources.len()
            || (!self.additional_source_ids.is_empty() && !matches!(self.kind, LinkKind::Clone))
        {
            return Err("Clone requires at most 100 unique non-zero geometry parents".into());
        }
        match (
            &self.clone_frame,
            self.additional_source_ids.is_empty(),
            &self.kind,
        ) {
            (Some(frame), false, LinkKind::Clone) => frame.validate()?,
            (None, true, _) => {}
            _ => return Err("Only a multi-parent Clone may own a Clone coordinate frame".into()),
        }
        finite_pair(self.output_anchor, "Linked output anchor")?;
        self.kind.validate()?;
        for (label, digest) in [
            ("input", self.resolved_input_sha256.as_str()),
            ("output", self.resolved_output_sha256.as_str()),
        ] {
            if !digest.is_empty()
                && (digest.len() != 64 || !digest.bytes().all(|byte| byte.is_ascii_hexdigit()))
            {
                return Err(format!("Linked artwork {label} digest is invalid"));
            }
        }
        if self.resolved_input_sha256.is_empty() != self.resolved_output_sha256.is_empty() {
            return Err("Linked artwork resolution stamps must be both present or absent".into());
        }
        Ok(())
    }
}

/// Resolve every linked output on a clone. Cached output geometry is accepted only
/// when its stored digest still matches; an externally edited cache fails closed.
pub fn resolve_all(
    document: &Document,
    links: &[LinkedArtwork],
    cancel: &AtomicBool,
) -> Result<LinkedResolution, String> {
    let order = validate_graph(document, links)?;
    let mut draft = document.clone();
    let mut resolved = links.to_vec();
    let by_id = resolved
        .iter()
        .enumerate()
        .map(|(index, link)| (link.id, index))
        .collect::<HashMap<_, _>>();
    let mut changed = Vec::new();
    for link_id in order {
        checkpoint(cancel)?;
        let index = by_id[&link_id];
        let mut link = resolved[index].clone();
        let source = draft
            .objects
            .iter()
            .find(|object| object.id == link.source_id)
            .cloned()
            .ok_or_else(|| format!("Linked source {} is missing", link.source_id))?;
        let output_index = draft
            .objects
            .iter()
            .position(|object| object.id == link.output_id)
            .ok_or_else(|| format!("Linked output {} is missing", link.output_id))?;
        let processing_policy = geometry_processing_policy(&draft, &link)?;
        let actual_output = path_digest(&draft.objects[output_index].local_path());
        if !link.resolved_output_sha256.is_empty() && actual_output != link.resolved_output_sha256 {
            return Err(format!(
                "Linked output {} was edited outside its linked editor; make it independent or restore it",
                link.output_id
            ));
        }
        if let Some(frame) = &mut link.clone_frame {
            let delta = placement_rotation(source.placement)
                - placement_rotation(frame.accepted_primary_placement);
            let delta = delta.sin().atan2(delta.cos());
            if delta != 0.0 {
                draft.objects[output_index].placement = rotate_linear_preserving_translation(
                    draft.objects[output_index].placement,
                    delta,
                )?;
            }
            frame.accepted_primary_placement = source.placement;
        }
        let input_digest = source_digest(&draft, &source, &link)?;
        let policy_changed = draft.objects[output_index].processing_policy != processing_policy;
        if policy_changed {
            draft.objects[output_index].processing_policy = processing_policy;
        }
        if input_digest == link.resolved_input_sha256
            && actual_output == link.resolved_output_sha256
        {
            if policy_changed {
                changed.push(link.output_id);
            }
            continue;
        }
        let path = resolve_path(&draft, &source, &link, cancel)?;
        if path.elements().len() > MAX_OUTPUT_ELEMENTS {
            return Err(format!(
                "Linked output {} exceeds the 100,000-element document limit",
                link.output_id
            ));
        }
        let output = &mut draft.objects[output_index];
        crate::commands::replace_local_path(output, path)?;
        output.content_source = None;
        let output_digest = path_digest(&output.local_path());
        resolved[index].resolved_input_sha256 = input_digest;
        resolved[index].resolved_output_sha256 = output_digest;
        resolved[index].clone_frame = link.clone_frame;
        changed.push(link.output_id);
    }
    Ok(LinkedResolution {
        document: draft,
        links: resolved,
        changed_output_ids: changed,
    })
}

pub fn require_fresh(document: &Document, links: &[LinkedArtwork]) -> Result<(), String> {
    require_fresh_with_checkpoint(document, links, &|| Ok(()))
}
pub(crate) fn require_fresh_with_checkpoint(
    document: &Document,
    links: &[LinkedArtwork],
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    checkpoint()?;
    validate_graph(document, links)?;
    for link in links {
        checkpoint()?;
        let source = document
            .objects
            .iter()
            .find(|object| object.id == link.source_id)
            .ok_or_else(|| format!("Linked source {} is missing", link.source_id))?;
        let output = document
            .objects
            .iter()
            .find(|object| object.id == link.output_id)
            .ok_or_else(|| format!("Linked output {} is missing", link.output_id))?;
        let processing_policy = geometry_processing_policy(document, link)?;
        if link.resolved_input_sha256.is_empty()
            || source_digest(document, source, link)? != link.resolved_input_sha256
            || path_digest(&output.local_path()) != link.resolved_output_sha256
            || output.processing_policy != processing_policy
        {
            return Err(format!(
                "Linked artwork {} is updating or stale; wait for a reviewed result",
                link.output_id
            ));
        }
    }
    checkpoint()?;
    Ok(())
}

fn geometry_processing_policy(
    document: &Document,
    link: &LinkedArtwork,
) -> Result<ArtworkProcessingPolicy, String> {
    ArtworkProcessingPolicy::combine_for_geometry(
        link.geometry_source_ids()
            .into_iter()
            .map(|id| {
                document
                    .objects
                    .iter()
                    .find(|object| object.id == id)
                    .map(|object| object.processing_policy)
                    .ok_or("Clone geometry parent is missing")
            })
            .collect::<Result<Vec<_>, _>>()?,
    )
    .map_err(str::to_owned)
}

pub fn create_linked(
    document: &Document,
    links: &[LinkedArtwork],
    next_link_id: LinkId,
    source_id: u64,
    kind: LinkKind,
    world_offset: [f64; 2],
    cancel: &AtomicBool,
) -> Result<LinkedProposal, String> {
    document.validate()?;
    validate_graph(document, links)?;
    kind.validate()?;
    finite_pair(world_offset, "Linked-copy offset")?;
    if next_link_id == 0 || links.iter().any(|link| link.id == next_link_id) {
        return Err("Linked artwork identity is invalid or already used".into());
    }
    let source = document
        .objects
        .iter()
        .find(|object| object.id == source_id)
        .cloned()
        .ok_or("Linked source does not exist")?;
    if matches!(source.geometry, crate::document::Geometry::Image { .. }) {
        return Err("Linked raster artwork is not supported; use Duplicate".into());
    }
    let mut draft = document.clone();
    let mut output = source.clone();
    output.id = draft.next_id;
    draft.next_id = draft
        .next_id
        .checked_add(1)
        .ok_or("Artwork identity space exhausted")?;
    output.name = format!("{} {}", source.name, link_label(&kind));
    output.placement = output.placement.translate_world(world_offset)?;
    output.content_source = None;
    output.manual_bridge_anchors.clear();
    let output_id = output.id;
    draft.objects.push(output);
    let bounds = source.local_path().bounding_box();
    let mut proposed_links = links.to_vec();
    proposed_links.push(LinkedArtwork {
        id: next_link_id,
        source_id,
        additional_source_ids: Vec::new(),
        clone_frame: None,
        output_id,
        output_anchor: [bounds.x0, bounds.y0],
        kind,
        resolved_input_sha256: String::new(),
        resolved_output_sha256: String::new(),
    });
    let resolved = resolve_all(&draft, &proposed_links, cancel)?;
    let mut resolved_document = resolved.document;
    resolved_document.linked_artwork = resolved.links.clone();
    resolved_document.next_link_id = next_link_id
        .checked_add(1)
        .ok_or("Linked artwork identity space exhausted")?;
    resolved_document.validate()?;
    Ok(LinkedProposal {
        document: resolved_document,
        links: resolved.links,
        next_link_id: next_link_id
            .checked_add(1)
            .ok_or("Linked artwork identity space exhausted")?,
        selection: vec![output_id],
    })
}

pub fn create_in_document(
    document: &Document,
    source_id: u64,
    kind: LinkKind,
    world_offset: [f64; 2],
    cancel: &AtomicBool,
) -> Result<LinkedProposal, String> {
    create_linked(
        document,
        &document.linked_artwork,
        document.next_link_id,
        source_id,
        kind,
        world_offset,
        cancel,
    )
}

pub fn create_multi_clone_in_document(
    document: &Document,
    source_ids: &[u64],
    world_offset: [f64; 2],
    cancel: &AtomicBool,
) -> Result<LinkedProposal, String> {
    document.validate()?;
    validate_graph(document, &document.linked_artwork)?;
    finite_pair(world_offset, "Clone offset")?;
    checkpoint(cancel)?;
    let unique = source_ids.iter().copied().collect::<HashSet<_>>();
    if source_ids.len() < 2 || source_ids.len() > 100 || unique.len() != source_ids.len() {
        return Err("Choose between 2 and 100 unique Clone parents".into());
    }
    let sources = source_ids
        .iter()
        .map(|id| {
            document
                .objects
                .iter()
                .find(|object| object.id == *id)
                .cloned()
                .ok_or("Clone parent does not exist")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let primary = &sources[0];
    if sources.iter().any(|source| {
        source.location != primary.location
            || source.layer_id != primary.layer_id
            || matches!(source.geometry, crate::document::Geometry::Image { .. })
    }) {
        return Err("Clone parents must be vectors on one owner and layer".into());
    }
    document.group_units(&unique.iter().copied().collect::<Vec<_>>())?;
    if document.next_link_id == 0
        || document
            .linked_artwork
            .iter()
            .any(|link| link.id == document.next_link_id)
    {
        return Err("Linked artwork identity is invalid or already used".into());
    }

    let mut draft = document.clone();
    let mut output = primary.clone();
    output.id = draft.next_id;
    draft.next_id = draft
        .next_id
        .checked_add(1)
        .ok_or("Artwork identity space exhausted")?;
    output.name = format!("{} clone", primary.name);
    output.placement = AffinePlacement::identity().translate_world(world_offset)?;
    output.content_source = None;
    output.manual_bridge_anchors.clear();
    output.set_imported_contributors(
        sources
            .iter()
            .flat_map(crate::document::Object::effective_imported_sources),
    )?;
    let output_id = output.id;
    draft.objects.push(output);
    let mut links = draft.linked_artwork.clone();
    links.push(LinkedArtwork {
        id: draft.next_link_id,
        source_id: source_ids[0],
        additional_source_ids: source_ids[1..].to_vec(),
        clone_frame: Some(CloneFrame {
            coordinate_frame: AffinePlacement::identity(),
            accepted_primary_placement: primary.placement,
        }),
        output_id,
        output_anchor: [0.0, 0.0],
        kind: LinkKind::Clone,
        resolved_input_sha256: String::new(),
        resolved_output_sha256: String::new(),
    });
    let resolved = resolve_all(&draft, &links, cancel)?;
    let mut resolved_document = resolved.document;
    resolved_document.linked_artwork = resolved.links.clone();
    resolved_document.next_link_id = document
        .next_link_id
        .checked_add(1)
        .ok_or("Linked artwork identity space exhausted")?;
    resolved_document.validate()?;
    Ok(LinkedProposal {
        document: resolved_document,
        links: resolved.links,
        next_link_id: document
            .next_link_id
            .checked_add(1)
            .ok_or("Linked artwork identity space exhausted")?,
        selection: vec![output_id],
    })
}

pub fn update_in_document(
    document: &Document,
    link_id: LinkId,
    kind: LinkKind,
    cancel: &AtomicBool,
) -> Result<LinkedProposal, String> {
    kind.validate()?;
    let mut links = document.linked_artwork.clone();
    let (output_id, prior_output_digest) = {
        let link = links
            .iter_mut()
            .find(|link| link.id == link_id)
            .ok_or("Linked artwork definition no longer exists")?;
        if !link.additional_source_ids.is_empty() && !matches!(&kind, LinkKind::Clone) {
            return Err("A multi-parent Clone cannot be converted to another linked type".into());
        }
        link.kind = kind;
        let prior_output_digest = link.resolved_output_sha256.clone();
        link.resolved_input_sha256.clear();
        link.resolved_output_sha256.clear();
        (link.output_id, prior_output_digest)
    };
    let output = document
        .objects
        .iter()
        .find(|object| object.id == output_id)
        .ok_or("Linked output no longer exists")?;
    if !prior_output_digest.is_empty() && path_digest(&output.local_path()) != prior_output_digest {
        return Err(format!(
            "Linked output {output_id} was edited outside its linked editor; make it independent or restore it"
        ));
    }
    let resolved = resolve_all(document, &links, cancel)?;
    let mut resolved_document = resolved.document;
    resolved_document.linked_artwork = resolved.links.clone();
    resolved_document.validate()?;
    Ok(LinkedProposal {
        document: resolved_document,
        links: resolved.links,
        next_link_id: document.next_link_id,
        selection: vec![output_id],
    })
}

pub fn resolve_document(
    document: &Document,
    cancel: &AtomicBool,
) -> Result<LinkedResolution, String> {
    let mut resolved = resolve_all(document, &document.linked_artwork, cancel)?;
    resolved.document.linked_artwork = resolved.links.clone();
    resolved.document.validate()?;
    Ok(resolved)
}

pub fn require_document_fresh(document: &Document) -> Result<(), String> {
    require_fresh(document, &document.linked_artwork)
}

pub fn make_independent(
    document: &Document,
    links: &[LinkedArtwork],
    next_link_id: LinkId,
    output_id: u64,
) -> Result<LinkedProposal, String> {
    require_fresh(document, links)?;
    if !links.iter().any(|link| link.output_id == output_id) {
        return Err("Selected artwork is not linked".into());
    }
    Ok(LinkedProposal {
        document: {
            let mut document = document.clone();
            document.linked_artwork = links
                .iter()
                .filter(|link| link.output_id != output_id)
                .cloned()
                .collect();
            document
        },
        links: links
            .iter()
            .filter(|link| link.output_id != output_id)
            .cloned()
            .collect(),
        next_link_id,
        selection: vec![output_id],
    })
}

/// Remap links while copying a complete Page/Job dependency closure. If exactly
/// one endpoint is copied, the operation is rejected instead of retaining an
/// external or accidentally stale reference.
pub fn remap_links(
    links: &[LinkedArtwork],
    object_ids: &HashMap<u64, u64>,
    next_link_id: &mut LinkId,
) -> Result<Vec<LinkedArtwork>, String> {
    let mut remapped = Vec::new();
    for link in links {
        let endpoints = link.endpoint_ids();
        let copied = endpoints
            .iter()
            .filter(|id| object_ids.contains_key(id))
            .count();
        if copied == 0 {
            continue;
        }
        if copied != endpoints.len() {
            return Err("Copy linked source, guide and output together".into());
        }
        if *next_link_id == 0 {
            return Err("Linked artwork identity space exhausted".into());
        }
        let mut copy = link.clone();
        copy.id = *next_link_id;
        *next_link_id = next_link_id
            .checked_add(1)
            .ok_or("Linked artwork identity space exhausted")?;
        copy.source_id = object_ids[&link.source_id];
        copy.additional_source_ids = link
            .additional_source_ids
            .iter()
            .map(|id| object_ids[id])
            .collect();
        copy.output_id = object_ids[&link.output_id];
        if let LinkKind::PathArray(spec) = &mut copy.kind {
            spec.guide_id = object_ids[&spec.guide_id];
        }
        remapped.push(copy);
    }
    Ok(remapped)
}

pub fn dependency_closure(links: &[LinkedArtwork], selected: &[u64]) -> BTreeSet<u64> {
    dependency_closure_with_checkpoint(links, selected, &|| Ok(()))
        .expect("An unset checkpoint cannot fail")
}
pub(crate) fn dependency_closure_with_checkpoint(
    links: &[LinkedArtwork],
    selected: &[u64],
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<BTreeSet<u64>, String> {
    checkpoint()?;
    let mut closure = selected.iter().copied().collect::<BTreeSet<_>>();
    loop {
        let before = closure.len();
        for link in links {
            checkpoint()?;
            let endpoints = link.endpoint_ids();
            if endpoints.iter().any(|id| closure.contains(id)) {
                closure.extend(endpoints);
            }
        }
        if closure.len() == before {
            return Ok(closure);
        }
    }
}

fn link_label(kind: &LinkKind) -> &'static str {
    match kind {
        LinkKind::PathArray(_) => "path array",
        LinkKind::Clone => "clone",
        LinkKind::LinearArray(_) => "linear array",
        LinkKind::RadialArray(_) => "radial array",
        LinkKind::Offset(_) => "linked offset",
    }
}

fn resolve_path(
    document: &Document,
    source: &crate::document::Object,
    link: &LinkedArtwork,
    cancel: &AtomicBool,
) -> Result<BezPath, String> {
    if let Some(frame) = &link.clone_frame {
        let inverse = frame.coordinate_frame.inverse()?;
        let mut combined = BezPath::new();
        for id in link.geometry_source_ids() {
            checkpoint(cancel)?;
            let member = document
                .objects
                .iter()
                .find(|object| object.id == id)
                .ok_or("Clone geometry parent is missing")?;
            let path = inverse.map_path(member.path());
            if path.elements().is_empty() {
                return Err("Clone geometry parent is empty".into());
            }
            let total = combined
                .elements()
                .len()
                .checked_add(path.elements().len())
                .ok_or("Clone output element count overflow")?;
            if total > MAX_OUTPUT_ELEMENTS {
                return Err("Clone exceeds the 100,000-element document limit".into());
            }
            combined.extend(path.elements().iter().copied());
        }
        return Ok(combined);
    }
    let source_path = source.local_path();
    if source_path.elements().is_empty() {
        return Err("Linked source geometry is empty".into());
    }
    let bounds = source_path.bounding_box();
    let collapsed = if !matches!(link.kind, LinkKind::Offset(_)) {
        bounds.width() <= 1e-9 && bounds.height() <= 1e-9
    } else {
        bounds.width() <= 1e-9 || bounds.height() <= 1e-9
    };
    if collapsed {
        return Err("Linked source geometry has collapsed bounds".into());
    }
    let base = Affine::translate((
        link.output_anchor[0] - bounds.x0,
        link.output_anchor[1] - bounds.y0,
    )) * source_path;
    match &link.kind {
        LinkKind::PathArray(spec) => {
            let guide = path_array_guide(document, spec)?;
            crate::path_array::layout_path_array(
                &base,
                Point::new(link.output_anchor[0], link.output_anchor[1]),
                &guide,
                &spec.layout,
                cancel,
            )
            .map(|layout| layout.path)
            .map_err(|error| format!("Path Array failed: {error}"))
        }
        LinkKind::Clone => Ok(base),
        LinkKind::LinearArray(spec) => {
            spec.validate()?;
            ensure_array_capacity(
                base.elements().len(),
                spec.columns
                    .checked_mul(spec.rows)
                    .ok_or("Array instance count overflow")?,
            )?;
            let mut result = BezPath::new();
            for row in 0..spec.rows {
                for column in 0..spec.columns {
                    checkpoint(cancel)?;
                    let transform = Affine::translate((
                        f64::from(column) * spec.pitch_mm[0],
                        f64::from(row) * spec.pitch_mm[1],
                    ));
                    result.extend((transform * base.clone()).elements().iter().copied());
                }
            }
            Ok(result)
        }
        LinkKind::RadialArray(spec) => {
            spec.validate()?;
            ensure_array_capacity(base.elements().len(), spec.count)?;
            let centre = Point::new(
                link.output_anchor[0] + spec.center_mm[0],
                link.output_anchor[1] + spec.center_mm[1],
            );
            let anchor = Point::new(link.output_anchor[0], link.output_anchor[1]);
            let mut result = BezPath::new();
            for index in 0..spec.count {
                checkpoint(cancel)?;
                let radians =
                    (spec.start_degrees + f64::from(index) * spec.step_degrees).to_radians();
                let transform = if spec.rotate_items {
                    Affine::rotate_about(radians, centre)
                } else {
                    let rotated_anchor = Affine::rotate_about(radians, centre) * anchor;
                    Affine::translate((rotated_anchor.x - anchor.x, rotated_anchor.y - anchor.y))
                };
                result.extend((transform * base.clone()).elements().iter().copied());
            }
            Ok(result)
        }
        LinkKind::Offset(spec) => resolve_offset(&base, spec, cancel),
    }
}

fn ensure_array_capacity(elements_per_copy: usize, copies: u32) -> Result<(), String> {
    match elements_per_copy.checked_mul(copies as usize) {
        Some(count) if count <= MAX_OUTPUT_ELEMENTS => Ok(()),
        _ => Err("Array exceeds the 100,000-element document limit".into()),
    }
}

fn resolve_offset(
    source: &BezPath,
    spec: &LinkedOffsetSpec,
    cancel: &AtomicBool,
) -> Result<BezPath, String> {
    use geometry::{offsets::offset_components, OffsetSide, OpenCap};

    spec.validate()?;
    let join = match spec.join {
        OffsetJoin::Round => geometry::LineJoin::Round,
        OffsetJoin::Bevel => geometry::LineJoin::Bevel,
        OffsetJoin::Miter => geometry::LineJoin::Miter,
    };
    let options = PlanarOptions {
        flatten_tolerance_mm: spec.tolerance_mm,
        grid_mm: spec.tolerance_mm.max(0.001),
    };
    let sides: &[OffsetSide] = match spec.direction {
        OffsetDirection::Positive => &[OffsetSide::Left],
        OffsetDirection::Negative => &[OffsetSide::Right],
        OffsetDirection::Both => &[OffsetSide::Left, OffsetSide::Right],
    };
    let cap = spec.close_open.then_some(match spec.cap {
        OffsetCap::Straight => OpenCap::Straight,
        OffsetCap::Round => OpenCap::Round,
    });
    let components = offset_components(source, cancel).map_err(|error| error.to_string())?;
    let mut output = BezPath::new();
    for component in components {
        let directions = if cap.is_some() && component.is_open() {
            &sides[..1]
        } else {
            sides
        };
        for index in 0..spec.count {
            let distance = spec.distance_mm + f64::from(index) * spec.step_mm;
            for &side in directions {
                let proposal = component
                    .calculate(distance, side, join, cap, options, cancel)
                    .map_err(|error| error.to_string())?;
                append_offset_proposal(&mut output, proposal, cancel)?;
            }
        }
    }
    checkpoint(cancel)?;
    if output.elements().is_empty() {
        Err("Linked Offset produced no geometry".into())
    } else {
        Ok(output)
    }
}

fn append_offset_proposal(
    output: &mut BezPath,
    proposal: GeometryProposal,
    cancel: &AtomicBool,
) -> Result<(), String> {
    for path in proposal.paths {
        checkpoint(cancel)?;
        if output
            .elements()
            .len()
            .checked_add(path.elements().len())
            .is_none_or(|count| count > MAX_OUTPUT_ELEMENTS)
        {
            return Err("Linked Offset exceeds the 100,000-element document limit".into());
        }
        output.extend(path.elements().iter().copied());
    }
    Ok(())
}

fn source_digest(
    document: &Document,
    source: &crate::document::Object,
    link: &LinkedArtwork,
) -> Result<String, String> {
    let mut digest = Sha256::new();
    update_kind_digest(&mut digest, &link.kind);
    update_coordinate_digest(&mut digest, link.output_anchor[0]);
    update_coordinate_digest(&mut digest, link.output_anchor[1]);
    if let Some(frame) = &link.clone_frame {
        let inverse = frame.coordinate_frame.inverse()?;
        update_placement_digest(&mut digest, frame.accepted_primary_placement.then(inverse)?);
        let source_ids = link.geometry_source_ids();
        digest.update((source_ids.len() as u64).to_le_bytes());
        for id in source_ids {
            let member = document
                .objects
                .iter()
                .find(|object| object.id == id)
                .ok_or("Clone geometry parent is missing")?;
            update_path_digest(&mut digest, &inverse.map_path(member.path()));
        }
    } else {
        update_path_digest(&mut digest, &source.local_path());
    }
    if let LinkKind::PathArray(spec) = &link.kind {
        update_path_digest(&mut digest, &path_array_guide(document, spec)?);
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn update_placement_digest(digest: &mut Sha256, placement: AffinePlacement) {
    for coordinate in placement.matrix {
        update_coordinate_digest(digest, coordinate);
    }
}

fn placement_rotation(placement: AffinePlacement) -> f64 {
    placement.matrix[1].atan2(placement.matrix[0])
}

fn rotate_linear_preserving_translation(
    placement: AffinePlacement,
    radians: f64,
) -> Result<AffinePlacement, String> {
    let [a, b, c, d, e, f] = placement.matrix;
    let (sin, cos) = radians.sin_cos();
    AffinePlacement::new([
        cos * a - sin * b,
        sin * a + cos * b,
        cos * c - sin * d,
        sin * c + cos * d,
        e,
        f,
    ])
}

fn path_array_guide(document: &Document, spec: &LinkedPathArraySpec) -> Result<BezPath, String> {
    let guide = document
        .objects
        .iter()
        .find(|object| object.id == spec.guide_id)
        .ok_or("Path Array guide is missing")?;
    Ok(spec.creation_frame.inverse()?.map_path(guide.path()))
}

fn update_kind_digest(digest: &mut Sha256, kind: &LinkKind) {
    match kind {
        LinkKind::PathArray(spec) => {
            digest.update([4]);
            // Identity and creation frame are represented by the effective guide path.
            digest.update(
                serde_json::to_vec(&spec.layout).expect("validated finite Path Array settings"),
            );
        }
        LinkKind::Clone => digest.update([0]),
        LinkKind::LinearArray(spec) => {
            digest.update([1]);
            digest.update(spec.columns.to_le_bytes());
            digest.update(spec.rows.to_le_bytes());
            update_coordinate_digest(digest, spec.pitch_mm[0]);
            update_coordinate_digest(digest, spec.pitch_mm[1]);
        }
        LinkKind::RadialArray(spec) => {
            digest.update([2]);
            digest.update(spec.count.to_le_bytes());
            for value in [
                spec.center_mm[0],
                spec.center_mm[1],
                spec.start_degrees,
                spec.step_degrees,
            ] {
                update_coordinate_digest(digest, value);
            }
            digest.update([u8::from(spec.rotate_items)]);
        }
        LinkKind::Offset(spec) => {
            digest.update([3]);
            update_coordinate_digest(digest, spec.distance_mm);
            digest.update(spec.count.to_le_bytes());
            update_coordinate_digest(digest, spec.step_mm);
            digest.update([match spec.direction {
                OffsetDirection::Positive => 0,
                OffsetDirection::Negative => 1,
                OffsetDirection::Both => 2,
            }]);
            digest.update([match spec.join {
                OffsetJoin::Round => 0,
                OffsetJoin::Bevel => 1,
                OffsetJoin::Miter => 2,
            }]);
            digest.update([u8::from(spec.close_open)]);
            digest.update([match spec.cap {
                OffsetCap::Straight => 0,
                OffsetCap::Round => 1,
            }]);
            update_coordinate_digest(digest, spec.tolerance_mm);
        }
    }
}

fn path_digest(path: &BezPath) -> String {
    let mut digest = Sha256::new();
    update_path_digest(&mut digest, path);
    format!("{:x}", digest.finalize())
}

fn update_path_digest(digest: &mut Sha256, path: &BezPath) {
    for element in path.elements() {
        match *element {
            PathEl::MoveTo(point) => update_element(digest, 0, &[point]),
            PathEl::LineTo(point) => update_element(digest, 1, &[point]),
            PathEl::QuadTo(a, b) => update_element(digest, 2, &[a, b]),
            PathEl::CurveTo(a, b, c) => update_element(digest, 3, &[a, b, c]),
            PathEl::ClosePath => digest.update([4]),
        }
    }
}

fn update_element(digest: &mut Sha256, tag: u8, points: &[Point]) {
    digest.update([tag]);
    for point in points {
        for coordinate in [point.x, point.y] {
            update_coordinate_digest(digest, coordinate);
        }
    }
}

fn update_coordinate_digest(digest: &mut Sha256, coordinate: f64) {
    let quantized = (coordinate * DIGEST_UNITS_PER_MM).round() as i64;
    digest.update(quantized.to_le_bytes());
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Linked artwork update cancelled".into())
    } else {
        Ok(())
    }
}

/// Validate identities, Page ownership and graph order. The returned IDs are link
/// records in source-before-output order, not Object IDs.
pub fn validate_graph(document: &Document, links: &[LinkedArtwork]) -> Result<Vec<LinkId>, String> {
    let objects = document
        .objects
        .iter()
        .map(|object| (object.id, object))
        .collect::<HashMap<_, _>>();
    let mut link_ids = HashSet::new();
    let mut outputs = HashMap::new();
    for link in links {
        link.validate()?;
        if !link_ids.insert(link.id) {
            return Err(format!("Duplicate linked artwork identity {}", link.id));
        }
        if outputs.insert(link.output_id, link.id).is_some() {
            return Err(format!(
                "Artwork {} is produced by more than one link",
                link.output_id
            ));
        }
        let source = objects
            .get(&link.source_id)
            .ok_or_else(|| format!("Linked source {} is missing", link.source_id))?;
        let output = objects
            .get(&link.output_id)
            .ok_or_else(|| format!("Linked output {} is missing", link.output_id))?;
        if let LinkKind::PathArray(spec) = &link.kind {
            if spec.guide_id == link.source_id || spec.guide_id == link.output_id {
                return Err("Path Array requires distinct source, guide and output".into());
            }
            let guide = objects
                .get(&spec.guide_id)
                .ok_or("Path Array guide is missing")?;
            if guide.location != output.location
                || matches!(guide.geometry, crate::document::Geometry::Image { .. })
            {
                return Err("Path Array guide must be a vector on the same Page".into());
            }
        }
        for id in &link.additional_source_ids {
            let member = objects.get(id).ok_or("Clone geometry parent is missing")?;
            if member.location != output.location
                || member.layer_id != source.layer_id
                || matches!(member.geometry, crate::document::Geometry::Image { .. })
            {
                return Err("Clone parents must be vectors on one owner and layer".into());
            }
        }
        if source.location != output.location {
            return Err("Linked source and output must remain on the same Page".into());
        }
        if matches!(source.geometry, crate::document::Geometry::Image { .. }) {
            return Err("Linked raster artwork is not supported; use Duplicate".into());
        }
    }

    let mut indegree = links
        .iter()
        .map(|link| (link.id, 0usize))
        .collect::<BTreeMap<_, _>>();
    let mut children = BTreeMap::<LinkId, Vec<LinkId>>::new();
    for link in links {
        for input in link.input_ids() {
            if let Some(parent) = outputs.get(&input) {
                *indegree.get_mut(&link.id).unwrap() += 1;
                children.entry(*parent).or_default().push(link.id);
            }
        }
    }
    let mut ready = indegree
        .iter()
        .filter_map(|(&id, &degree)| (degree == 0).then_some(id))
        .collect::<BTreeSet<_>>();
    let mut order = Vec::with_capacity(links.len());
    let mut depth = HashMap::<LinkId, usize>::new();
    while let Some(id) = ready.pop_first() {
        order.push(id);
        let parent_depth = *depth.entry(id).or_insert(1);
        if parent_depth > MAX_LINK_DEPTH {
            return Err(format!(
                "Linked artwork exceeds the supported depth of {MAX_LINK_DEPTH}"
            ));
        }
        for child in children.get(&id).into_iter().flatten() {
            depth
                .entry(*child)
                .and_modify(|value| *value = (*value).max(parent_depth + 1))
                .or_insert(parent_depth + 1);
            let degree = indegree.get_mut(child).unwrap();
            *degree -= 1;
            if *degree == 0 {
                ready.insert(*child);
            }
        }
    }
    if order.len() != links.len() {
        return Err("Linked artwork contains a circular dependency".into());
    }
    Ok(order)
}

fn finite_pair(value: [f64; 2], label: &str) -> Result<(), String> {
    if value
        .iter()
        .any(|number| !number.is_finite() || number.abs() > 1.0e9)
    {
        Err(format!("{label} must be finite and within document bounds"))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Geometry;

    fn offset185_spec() -> LinkedOffsetSpec {
        LinkedOffsetSpec {
            distance_mm: 2.,
            count: 1,
            step_mm: 1.,
            direction: OffsetDirection::Positive,
            join: OffsetJoin::Round,
            close_open: false,
            cap: OffsetCap::Straight,
            tolerance_mm: 0.001,
        }
    }

    #[test]
    fn compound_linked_offset_matches_independent_region_for_each_direction() {
        let mut region = kurbo::Rect::new(10., 10., 50., 40.).to_path(0.001);
        region.extend(
            kurbo::Rect::new(24., 21., 36., 29.)
                .to_path(0.001)
                .reverse_subpaths(),
        );
        let before = region.clone();
        for direction in [
            OffsetDirection::Positive,
            OffsetDirection::Negative,
            OffsetDirection::Both,
        ] {
            let mut spec = offset185_spec();
            spec.direction = direction;
            let actual = resolve_offset(&region, &spec, &AtomicBool::new(false)).unwrap();
            let mut expected = BezPath::new();
            for distance in match direction {
                OffsetDirection::Positive => vec![2.],
                OffsetDirection::Negative => vec![-2.],
                OffsetDirection::Both => vec![2., -2.],
            } {
                for path in geometry::offset_closed(
                    std::slice::from_ref(&region),
                    distance,
                    geometry::LineJoin::Round,
                    PlanarOptions::default(),
                )
                .unwrap()
                .paths
                {
                    expected.extend(path.elements().iter().copied());
                }
            }
            assert_eq!(actual, expected);
        }
        assert_eq!(region, before);
    }

    #[test]
    fn mixed_offset_retains_region_and_open_component_and_fails_atomically() {
        let mut source = kurbo::Rect::new(0., 0., 20., 20.).to_path(0.001);
        source.move_to((40., 0.));
        source.line_to((60., 0.));
        let before = source.clone();
        let output = resolve_offset(&source, &offset185_spec(), &AtomicBool::new(false)).unwrap();
        assert!(output
            .elements()
            .iter()
            .any(|e| matches!(e, PathEl::ClosePath)));
        assert_eq!(
            output.elements().last().and_then(PathEl::end_point),
            Some(Point::new(60., 2.))
        );
        assert_eq!(source, before);
        let mut invalid = source.clone();
        invalid.move_to((80., 0.));
        invalid.line_to((90., 10.));
        invalid.line_to((80., 10.));
        invalid.line_to((90., 0.));
        assert!(resolve_offset(&invalid, &offset185_spec(), &AtomicBool::new(false)).is_err());
        assert_eq!(source, before);
    }

    #[test]
    fn mixed_linked_offset_keeps_original_component_order_across_repetitions() {
        let first = kurbo::Line::new((80., 0.), (100., 0.)).to_path(0.);
        let second = kurbo::Line::new((100., 10.), (80., 10.)).to_path(0.);
        let outer = kurbo::Rect::new(0., 0., 40., 30.).to_path(0.);
        let hole = kurbo::Rect::new(9., 9., 23., 18.)
            .to_path(0.)
            .reverse_subpaths();
        let mut source = first.clone();
        source.extend(outer.elements().iter().copied());
        source.extend(second.elements().iter().copied());
        source.extend(hole.elements().iter().copied());
        let mut region = outer;
        region.extend(hole.elements().iter().copied());
        let spec = LinkedOffsetSpec {
            count: 2,
            direction: OffsetDirection::Both,
            ..offset185_spec()
        };
        let cancel = AtomicBool::new(false);
        let mut expected = BezPath::new();
        for (piece, closed) in [(&first, false), (&region, true), (&second, false)] {
            for distance in [2., 3.] {
                for (side, signed) in [
                    (geometry::OffsetSide::Left, distance),
                    (geometry::OffsetSide::Right, -distance),
                ] {
                    let options = PlanarOptions::default();
                    let join = geometry::LineJoin::Round;
                    let proposal = if closed {
                        geometry::offset_closed(std::slice::from_ref(piece), signed, join, options)
                    } else {
                        geometry::parallel_open(piece, distance, side, join, options)
                    }
                    .unwrap();
                    for path in proposal.paths {
                        expected.extend(path.elements().iter().copied());
                    }
                }
            }
        }
        assert_eq!(resolve_offset(&source, &spec, &cancel).unwrap(), expected);
    }

    #[test]
    fn linked_offset_output_capacity_refuses_before_appending_a_member() {
        let mut output = BezPath::new();
        output.move_to((0., 0.));
        for i in 1..MAX_OUTPUT_ELEMENTS {
            output.line_to((i as f64, 0.));
        }
        let before = output.clone();
        let path = kurbo::Rect::new(0., 0., 1., 1.).to_path(0.001);
        let proposal = GeometryProposal {
            paths: vec![path],
            bounds: kurbo::Rect::new(0., 0., 1., 1.),
            max_error_mm: 0.,
            diagnostics: vec![],
        };
        assert!(append_offset_proposal(&mut output, proposal, &AtomicBool::new(false)).is_err());
        assert_eq!(output, before);
    }

    fn fixture() -> (Document, u64, u64) {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [10.0, 20.0], [8.0, 4.0]);
        let output = document.add("Output", Geometry::Rectangle, [30.0, 20.0], [8.0, 4.0]);
        (document, source, output)
    }

    fn link(id: LinkId, source_id: u64, output_id: u64, kind: LinkKind) -> LinkedArtwork {
        LinkedArtwork {
            id,
            source_id,
            additional_source_ids: Vec::new(),
            clone_frame: None,
            output_id,
            output_anchor: [30.0, 20.0],
            kind,
            resolved_input_sha256: String::new(),
            resolved_output_sha256: String::new(),
        }
    }

    #[test]
    fn multi_parent_membership_is_bounded_and_lifecycle_closure_is_complete() {
        let (mut document, source, output) = fixture();
        let second = document.add("Second parent", Geometry::Ellipse, [50., 0.], [10., 10.]);
        let mut clone = link(1, source, output, LinkKind::Clone);
        clone.additional_source_ids = vec![second];
        clone.clone_frame = Some(CloneFrame {
            coordinate_frame: AffinePlacement::identity(),
            accepted_primary_placement: AffinePlacement::identity(),
        });
        validate_graph(&document, &[clone.clone()]).unwrap();
        assert_eq!(clone.geometry_source_ids(), vec![source, second]);
        assert_eq!(
            dependency_closure(&[clone.clone()], &[second]),
            [source, second, output].into_iter().collect()
        );
        let mut next = 20;
        let mapping = [(source, 100), (second, 101), (output, 102)]
            .into_iter()
            .collect();
        let copied = remap_links(&[clone.clone()], &mapping, &mut next).unwrap();
        assert_eq!(copied[0].additional_source_ids, vec![101]);
        let incomplete = [(source, 100), (output, 102)].into_iter().collect();
        assert!(remap_links(&[clone.clone()], &incomplete, &mut next).is_err());
        let resolved = resolve_all(&document, &[clone.clone()], &AtomicBool::new(false)).unwrap();
        require_fresh(&resolved.document, &resolved.links).unwrap();
        for invalid in [
            vec![source],
            vec![output],
            vec![0],
            vec![second, second],
            vec![second; 100],
        ] {
            let mut malformed = clone.clone();
            malformed.additional_source_ids = invalid;
            assert!(malformed.validate().is_err());
        }
        let mut missing_frame = clone;
        missing_frame.clone_frame = None;
        assert!(missing_frame.validate().is_err());
    }

    fn line(
        document: &mut Document,
        name: &str,
        origin: [f64; 2],
        size: [f64; 2],
        end: [f64; 2],
    ) -> u64 {
        document.add(
            name,
            Geometry::Path {
                ops: vec![
                    crate::document::Op::M([0.0, 0.0]),
                    crate::document::Op::L(end),
                ],
            },
            origin,
            size,
        )
    }

    fn path_vertices(path: &BezPath) -> Vec<[f64; 2]> {
        path.elements()
            .iter()
            .filter_map(|element| match element {
                PathEl::MoveTo(point) | PathEl::LineTo(point) => Some([point.x, point.y]),
                _ => None,
            })
            .collect()
    }

    fn assert_vertices(actual: &[[f64; 2]], expected: &[[f64; 2]]) {
        assert_eq!(actual.len(), expected.len());
        for (actual, expected) in actual.iter().zip(expected) {
            assert!(
                (actual[0] - expected[0]).abs() < 1e-8 && (actual[1] - expected[1]).abs() < 1e-8,
                "{actual:?} != {expected:?}"
            );
        }
    }

    #[test]
    fn multi_parent_clone_matches_measured_native_frame_updates_without_pose_drift() {
        let mut document = Document::default();
        let primary = line(
            &mut document,
            "Primary",
            [20.0, 30.0],
            [10.0, 1.0],
            [1.0, 0.0],
        );
        let secondary = line(
            &mut document,
            "Secondary",
            [50.0, 40.0],
            [1.0, 5.0],
            [0.0, 1.0],
        );
        let created = create_multi_clone_in_document(
            &document,
            &[primary, secondary],
            [100.0, 200.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        let output_id = created.selection[0];
        let output_path = |document: &Document| {
            document
                .objects
                .iter()
                .find(|object| object.id == output_id)
                .unwrap()
                .path()
        };
        assert_vertices(
            &path_vertices(&output_path(&created.document)),
            &[[120., 230.], [130., 230.], [150., 240.], [150., 245.]],
        );

        let mut translated = created.document.clone();
        translated
            .objects
            .iter_mut()
            .find(|object| object.id == primary)
            .unwrap()
            .placement = AffinePlacement::identity()
            .translate_world([5., 0.])
            .unwrap();
        assert!(require_document_fresh(&translated).is_err());
        let translated = resolve_document(&translated, &AtomicBool::new(false)).unwrap();
        assert_vertices(
            &path_vertices(&output_path(&translated.document)),
            &[[125., 230.], [135., 230.], [150., 240.], [150., 245.]],
        );

        let mut rotated = translated.document.clone();
        rotated
            .objects
            .iter_mut()
            .find(|object| object.id == primary)
            .unwrap()
            .placement = AffinePlacement::new([0., 1., -1., 0., 55., 10.]).unwrap();
        let rotated = resolve_document(&rotated, &AtomicBool::new(false)).unwrap();
        assert_vertices(
            &path_vertices(&output_path(&rotated.document)),
            &[[70., 225.], [60., 225.], [60., 250.], [55., 250.]],
        );
        let pose = rotated
            .document
            .objects
            .iter()
            .find(|object| object.id == output_id)
            .unwrap()
            .placement;
        assert!((pose.matrix[4] - 100.).abs() < 1e-9);
        assert!((pose.matrix[5] - 200.).abs() < 1e-9);

        let stable = resolve_document(&rotated.document, &AtomicBool::new(false)).unwrap();
        assert_eq!(stable.document, rotated.document);
        assert!(stable.changed_output_ids.is_empty());

        let mut secondary_moved = stable.document.clone();
        secondary_moved
            .objects
            .iter_mut()
            .find(|object| object.id == secondary)
            .unwrap()
            .placement = AffinePlacement::identity()
            .translate_world([5., 5.])
            .unwrap();
        assert!(require_document_fresh(&secondary_moved).is_err());
        let secondary_moved = resolve_document(&secondary_moved, &AtomicBool::new(false)).unwrap();
        assert_vertices(
            &path_vertices(&output_path(&secondary_moved.document)),
            &[[70., 225.], [60., 225.], [55., 255.], [50., 255.]],
        );
        require_fresh(&secondary_moved.document, &secondary_moved.links).unwrap();
    }

    #[test]
    fn multi_parent_creation_unions_provenance_and_cancel_is_nonmutating() {
        use crate::document::{ImportedFormat, ImportedSource};

        let mut document = Document::default();
        let first = document.add("First", Geometry::Rectangle, [0., 0.], [2., 2.]);
        let second = document.add("Second", Geometry::Ellipse, [5., 0.], [2., 2.]);
        for (id, marker) in [(first, "a"), (second, "b")] {
            document
                .objects
                .iter_mut()
                .find(|object| object.id == id)
                .unwrap()
                .set_imported_contributors([ImportedSource {
                    format: ImportedFormat::Svg,
                    source_sha256: marker.repeat(64),
                    element_id: Some(marker.into()),
                    group_ids: Vec::new(),
                }])
                .unwrap();
        }
        let before = document.clone();
        let cancelled = AtomicBool::new(true);
        assert!(
            create_multi_clone_in_document(&document, &[first, second], [10., 0.], &cancelled,)
                .unwrap_err()
                .contains("cancelled")
        );
        assert_eq!(document, before);

        let created = create_multi_clone_in_document(
            &document,
            &[first, second],
            [10., 0.],
            &AtomicBool::new(false),
        )
        .unwrap();
        let output = created
            .document
            .objects
            .iter()
            .find(|object| object.id == created.selection[0])
            .unwrap();
        assert_eq!(output.effective_imported_sources().len(), 2);
        assert_eq!(
            output.effective_imported_sources(),
            [
                document.objects[0].effective_imported_sources()[0].clone(),
                document.objects[1].effective_imported_sources()[0].clone(),
            ]
        );
    }

    #[test]
    fn multi_parent_clone_preserves_ordered_line_quad_and_cubic_elements() {
        let mut document = Document::default();
        let line = document.add(
            "Line",
            Geometry::Path {
                ops: vec![
                    crate::document::Op::M([0., 0.]),
                    crate::document::Op::L([1., 1.]),
                ],
            },
            [0., 0.],
            [10., 10.],
        );
        let curves = document.add(
            "Curves",
            Geometry::Path {
                ops: vec![
                    crate::document::Op::M([0., 0.]),
                    crate::document::Op::Q([0.5, 1.], [1., 0.]),
                    crate::document::Op::C([1., 0.25], [0., 0.75], [0., 1.]),
                ],
            },
            [20., 0.],
            [10., 10.],
        );
        let created = create_multi_clone_in_document(
            &document,
            &[line, curves],
            [0., 0.],
            &AtomicBool::new(false),
        )
        .unwrap();
        let output = created
            .document
            .objects
            .iter()
            .find(|object| object.id == created.selection[0])
            .unwrap();
        assert!(matches!(
            output.local_path().elements()[0],
            PathEl::MoveTo(_)
        ));
        assert!(matches!(
            output.local_path().elements()[1],
            PathEl::LineTo(_)
        ));
        assert!(matches!(
            output.local_path().elements()[2],
            PathEl::MoveTo(_)
        ));
        assert!(matches!(
            output.local_path().elements()[3],
            PathEl::QuadTo(..)
        ));
        assert!(matches!(
            output.local_path().elements()[4],
            PathEl::CurveTo(..)
        ));
    }

    #[test]
    fn graph_rejects_missing_duplicate_outputs_and_cycles() {
        let (mut document, source, output) = fixture();
        assert!(validate_graph(&document, &[link(1, 999, output, LinkKind::Clone)]).is_err());
        let duplicate = vec![
            link(1, source, output, LinkKind::Clone),
            link(2, source, output, LinkKind::Clone),
        ];
        assert!(validate_graph(&document, &duplicate).is_err());
        let third = document.add("Third", Geometry::Rectangle, [50.0, 20.0], [8.0, 4.0]);
        let cycle = vec![
            link(1, third, output, LinkKind::Clone),
            link(2, output, third, LinkKind::Clone),
        ];
        assert!(validate_graph(&document, &cycle)
            .unwrap_err()
            .contains("circular"));
    }

    #[test]
    fn arrays_reject_unbounded_output_before_allocating_paths() {
        ensure_array_capacity(50_000, 2).unwrap();
        assert!(ensure_array_capacity(50_001, 2)
            .unwrap_err()
            .contains("100,000"));
    }

    #[test]
    fn affine_links_accept_axis_aligned_lines_without_artificial_thickness() {
        for end in [(25., 0.), (0., 25.)] {
            let (mut document, source, _) = fixture();
            let mut path = BezPath::new();
            path.move_to((0., 0.));
            path.line_to(end);
            crate::commands::replace_path(
                document
                    .objects
                    .iter_mut()
                    .find(|o| o.id == source)
                    .unwrap(),
                path.clone(),
            )
            .unwrap();
            for kind in [
                LinkKind::Clone,
                LinkKind::LinearArray(LinearArraySpec {
                    columns: 2,
                    rows: 1,
                    pitch_mm: [30., 0.],
                }),
                LinkKind::RadialArray(RadialArraySpec {
                    count: 2,
                    center_mm: [0., 0.],
                    start_degrees: 0.,
                    step_degrees: 90.,
                    rotate_items: true,
                }),
            ] {
                let proposal = create_in_document(
                    &document,
                    source,
                    kind,
                    [10., 10.],
                    &AtomicBool::new(false),
                )
                .unwrap();
                require_fresh(&proposal.document, &proposal.links).unwrap();
                let output = proposal
                    .document
                    .objects
                    .iter()
                    .find(|o| o.id == proposal.selection[0])
                    .unwrap();
                assert_eq!(&output.local_path().elements()[..2], path.elements());
                let serialized = serde_json::to_string(&proposal.document).unwrap();
                let restored: Document = serde_json::from_str(&serialized).unwrap();
                restored.validate().unwrap();
                require_fresh(&restored, &restored.linked_artwork).unwrap();
            }
        }
    }

    #[test]
    fn clone_updates_source_form_but_retains_independent_pose() {
        let (document, source, _) = fixture();
        let created = create_linked(
            &document,
            &[],
            1,
            source,
            LinkKind::Clone,
            [20.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        let output_id = created.selection[0];
        let mut changed = created.document.clone();
        let output_pose = changed
            .objects
            .iter()
            .find(|object| object.id == output_id)
            .unwrap()
            .placement
            .rotate_about_world(0.4, Point::new(30.0, 20.0))
            .unwrap();
        changed
            .objects
            .iter_mut()
            .find(|object| object.id == output_id)
            .unwrap()
            .placement = output_pose;
        let source_object = changed
            .objects
            .iter_mut()
            .find(|object| object.id == source)
            .unwrap();
        source_object.size = [12.0, 5.0];

        let resolved = resolve_all(&changed, &created.links, &AtomicBool::new(false)).unwrap();
        let output = resolved
            .document
            .objects
            .iter()
            .find(|object| object.id == output_id)
            .unwrap();
        assert_eq!(output.placement, output_pose);
        assert!((output.local_bounds().width() - 12.0).abs() < 1e-9);
        assert!((output.local_bounds().height() - 5.0).abs() < 1e-9);
        require_fresh(&resolved.document, &resolved.links).unwrap();
    }

    #[test]
    fn linear_and_radial_arrays_keep_exact_curve_instances() {
        let (mut document, source, _) = fixture();
        document
            .objects
            .iter_mut()
            .find(|object| object.id == source)
            .unwrap()
            .geometry = Geometry::Curve {
            points: [[0.0, 0.0], [0.2, 1.0], [0.8, -0.5], [1.0, 1.0]],
        };
        let linear = create_linked(
            &document,
            &[],
            1,
            source,
            LinkKind::LinearArray(LinearArraySpec {
                columns: 3,
                rows: 2,
                pitch_mm: [12.0, 7.0],
            }),
            [20.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        let output = linear
            .document
            .objects
            .iter()
            .find(|object| object.id == linear.selection[0])
            .unwrap();
        assert_eq!(
            output
                .local_path()
                .elements()
                .iter()
                .filter(|element| matches!(element, PathEl::CurveTo(..)))
                .count(),
            6
        );

        let radial = create_linked(
            &document,
            &[],
            1,
            source,
            LinkKind::RadialArray(RadialArraySpec {
                count: 4,
                center_mm: [15.0, 2.0],
                start_degrees: 0.0,
                step_degrees: 90.0,
                rotate_items: true,
            }),
            [20.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        let output = radial
            .document
            .objects
            .iter()
            .find(|object| object.id == radial.selection[0])
            .unwrap();
        assert_eq!(
            output
                .local_path()
                .elements()
                .iter()
                .filter(|element| matches!(element, PathEl::CurveTo(..)))
                .count(),
            4
        );
    }

    #[test]
    fn linked_offset_is_persisted_and_cancelled_work_never_mutates_source() {
        let (document, source, _) = fixture();
        let kind = LinkKind::Offset(LinkedOffsetSpec {
            distance_mm: 1.0,
            count: 2,
            step_mm: 0.5,
            direction: OffsetDirection::Positive,
            join: OffsetJoin::Round,
            close_open: false,
            cap: OffsetCap::Straight,
            tolerance_mm: 0.001,
        });
        let created = create_in_document(
            &document,
            source,
            kind.clone(),
            [20.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(created.document.linked_artwork, created.links);
        require_document_fresh(&created.document).unwrap();

        let json = serde_json::to_vec(&created.document).unwrap();
        let reopened: Document = serde_json::from_slice(&json).unwrap();
        reopened.validate().unwrap();
        require_document_fresh(&reopened).unwrap();

        let cancelled = AtomicBool::new(true);
        assert!(
            create_in_document(&document, source, kind, [20.0, 0.0], &cancelled)
                .unwrap_err()
                .contains("cancelled")
        );
        assert_eq!(document, fixture().0);
    }

    #[test]
    fn make_independent_freezes_a_fresh_cache_and_removes_only_its_link() {
        let (document, source, _) = fixture();
        let created = create_in_document(
            &document,
            source,
            LinkKind::Clone,
            [20.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        let output_id = created.selection[0];
        let frozen_path = created
            .document
            .objects
            .iter()
            .find(|object| object.id == output_id)
            .unwrap()
            .local_path();

        let independent = make_independent(
            &created.document,
            &created.links,
            created.next_link_id,
            output_id,
        )
        .unwrap();
        assert!(independent.links.is_empty());
        assert!(independent.document.linked_artwork.is_empty());
        assert_eq!(
            independent
                .document
                .objects
                .iter()
                .find(|object| object.id == output_id)
                .unwrap()
                .local_path(),
            frozen_path
        );
        independent.document.validate().unwrap();
    }

    #[test]
    fn stale_or_modified_cache_fails_closed_and_independent_requires_freshness() {
        let (document, source, _) = fixture();
        let created = create_linked(
            &document,
            &[],
            1,
            source,
            LinkKind::Clone,
            [20.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        let mut edited = created.document.clone();
        edited
            .objects
            .iter_mut()
            .find(|object| object.id == created.selection[0])
            .unwrap()
            .size[0] += 1.0;
        assert!(require_fresh(&edited, &created.links).is_err());
        assert!(resolve_all(&edited, &created.links, &AtomicBool::new(false)).is_err());
        assert!(make_independent(
            &edited,
            &created.links,
            created.next_link_id,
            created.selection[0]
        )
        .is_err());
    }

    #[test]
    fn remap_requires_and_rekeys_complete_dependency_closure() {
        let (_, source, output) = fixture();
        let links = vec![link(1, source, output, LinkKind::Clone)];
        let mut incomplete = HashMap::new();
        incomplete.insert(source, 100);
        assert!(remap_links(&links, &incomplete, &mut 10).is_err());

        let complete = HashMap::from([(source, 100), (output, 101)]);
        let mut next = 10;
        let remapped = remap_links(&links, &complete, &mut next).unwrap();
        assert_eq!(
            (remapped[0].id, remapped[0].source_id, remapped[0].output_id),
            (10, 100, 101)
        );
        assert_eq!(next, 11);
        assert_eq!(
            dependency_closure(&links, &[output]),
            BTreeSet::from([source, output])
        );
    }
}

#[cfg(test)]
mod path_dependency_tests {
    use super::*;
    use crate::document::Geometry;
    use crate::geometry::Op;
    use crate::job_layers::LayerTransferPolicy;

    fn fixture() -> (LinkedProposal, u64, u64, u64) {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [10.0, 20.0], [8.0, 4.0]);
        let guide = document.add(
            "Guide",
            Geometry::Path {
                ops: vec![Op::M([0.0, 0.0]), Op::L([1.0, 0.0])],
            },
            [0.0, 60.0],
            [100.0, 1.0],
        );
        let proposal = create_linked(
            &document,
            &[],
            1,
            source,
            LinkKind::PathArray(LinkedPathArraySpec {
                guide_id: guide,
                creation_frame: Default::default(),
                layout: Default::default(),
            }),
            [0.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        let output = proposal.selection[0];
        (proposal, source, guide, output)
    }
    #[test]
    fn source_and_guide_changes_invalidate_and_refresh_without_moving_output_pose() {
        let (created, source, guide, output) = fixture();
        require_fresh(&created.document, &created.links).unwrap();
        let mut document = created.document;
        let output_object = document
            .objects
            .iter_mut()
            .find(|o| o.id == output)
            .unwrap();
        output_object.placement = output_object.placement.translate_world([7.0, 9.0]).unwrap();
        let pose = output_object.placement;
        document
            .objects
            .iter_mut()
            .find(|o| o.id == source)
            .unwrap()
            .size[0] = 12.0;
        let guide_object = document.objects.iter_mut().find(|o| o.id == guide).unwrap();
        guide_object.placement = guide_object.placement.translate_world([0.0, 20.0]).unwrap();
        assert!(require_fresh(&document, &document.linked_artwork).is_err());
        let resolved = resolve_document(&document, &AtomicBool::new(false)).unwrap();
        let updated = resolved
            .document
            .objects
            .iter()
            .find(|o| o.id == output)
            .unwrap();
        assert_eq!(updated.placement, pose);
        assert!((updated.local_bounds().y0 - 80.0).abs() < 1e-9);
        assert!((updated.local_bounds().width() - 112.0).abs() < 1e-9);
        require_fresh(&resolved.document, &resolved.links).unwrap();
        let serialized = serde_json::to_string(&resolved.document).unwrap();
        let reopened: Document = serde_json::from_str(&serialized).unwrap();
        reopened.validate().unwrap();
        require_fresh(&reopened, &reopened.linked_artwork).unwrap();
    }
    #[test]
    fn guide_edges_participate_in_order_cycles_missing_checks_and_closure() {
        let (created, source, guide, output) = fixture();
        let mut links = created.links.clone();
        links.push(LinkedArtwork {
            id: 2,
            source_id: output,
            additional_source_ids: Vec::new(),
            clone_frame: None,
            output_id: guide,
            output_anchor: [0.0, 60.0],
            kind: LinkKind::Clone,
            resolved_input_sha256: String::new(),
            resolved_output_sha256: String::new(),
        });
        assert!(validate_graph(&created.document, &links)
            .unwrap_err()
            .contains("circular"));
        let mut missing = created.document.clone();
        missing.objects.retain(|o| o.id != guide);
        assert!(validate_graph(&missing, &created.links)
            .unwrap_err()
            .contains("guide"));
        assert_eq!(
            dependency_closure(&created.links, &[guide]),
            BTreeSet::from([source, guide, output])
        );
        let mut links = created.links.clone();
        if let LinkKind::PathArray(spec) = &mut links[0].kind {
            spec.guide_id = output;
        }
        assert!(validate_graph(&created.document, &links)
            .unwrap_err()
            .contains("distinct"));
    }
    #[test]
    fn duplicate_page_copy_and_delete_preserve_complete_three_endpoint_semantics() {
        let (created, source, guide, output) = fixture();
        let partial = crate::commands::propose(
            &created.document,
            &[source, output],
            crate::commands::ArtworkCommand::Duplicate {
                offset: [20.0, 30.0],
            },
        );
        assert!(partial.is_err());
        let duplicate = crate::commands::propose(
            &created.document,
            &[source, guide, output],
            crate::commands::ArtworkCommand::Duplicate {
                offset: [20.0, 30.0],
            },
        )
        .unwrap();
        require_fresh(&duplicate.document, &duplicate.document.linked_artwork).unwrap();
        let mut page_copy = created.document.clone();
        page_copy
            .copy_page(
                page_copy.active_page,
                page_copy.active_job,
                "Copy",
                LayerTransferPolicy::PreserveRecipes,
            )
            .unwrap();
        require_fresh(&page_copy, &page_copy.linked_artwork).unwrap();
        assert_eq!(page_copy.linked_artwork.len(), 2);
        let guide_ids = page_copy
            .linked_artwork
            .iter()
            .map(|l| match &l.kind {
                LinkKind::PathArray(s) => s.guide_id,
                _ => unreachable!(),
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(guide_ids.len(), 2);
        let deleted = crate::commands::propose(
            &created.document,
            &[source, guide, output],
            crate::commands::ArtworkCommand::Delete,
        )
        .unwrap();
        assert!(deleted.document.objects.is_empty() && deleted.document.linked_artwork.is_empty());
    }
}

#[cfg(test)]
mod path_schema_tests {
    use super::*;
    #[test]
    fn guide_parent_is_resolved_before_the_path_array_and_old_schema_requires_save_as() {
        let mut document = Document::default();
        let source = document.add(
            "Source",
            crate::document::Geometry::Rectangle,
            [0.0, 0.0],
            [8.0, 4.0],
        );
        let guide_source = document.add(
            "Guide source",
            crate::document::Geometry::Ellipse,
            [0.0, 0.0],
            [100.0, 100.0],
        );
        let guide = document.add(
            "Guide",
            crate::document::Geometry::Ellipse,
            [0.0, 0.0],
            [100.0, 100.0],
        );
        let output = document.add(
            "Output",
            crate::document::Geometry::Rectangle,
            [0.0, 0.0],
            [8.0, 4.0],
        );
        let links = vec![
            LinkedArtwork {
                id: 1,
                source_id: source,
                additional_source_ids: Vec::new(),
                clone_frame: None,
                output_id: output,
                output_anchor: [0.0, 0.0],
                kind: LinkKind::PathArray(LinkedPathArraySpec {
                    guide_id: guide,
                    creation_frame: Default::default(),
                    layout: Default::default(),
                }),
                resolved_input_sha256: String::new(),
                resolved_output_sha256: String::new(),
            },
            LinkedArtwork {
                id: 5,
                source_id: guide_source,
                additional_source_ids: Vec::new(),
                clone_frame: None,
                output_id: guide,
                output_anchor: [0.0, 0.0],
                kind: LinkKind::Clone,
                resolved_input_sha256: String::new(),
                resolved_output_sha256: String::new(),
            },
        ];
        assert_eq!(validate_graph(&document, &links).unwrap(), vec![5, 1]);
        document.linked_artwork = links;
        document.next_link_id = 6;
        let resolved = resolve_document(&document, &AtomicBool::new(false)).unwrap();
        require_document_fresh(&resolved.document).unwrap();
        let mut old = document.clone();
        old.version = 6;
        assert!(old.validate().unwrap_err().contains("schema 7"));
        old.linked_artwork.clear();
        old.validate().unwrap();
        assert!(old.requires_save_as());
        assert_eq!(
            old.upgraded_copy().unwrap().version,
            crate::document::CURRENT_VERSION
        );
        assert_eq!(old.version, 6);
    }
}

#[cfg(test)]
mod processing_policy_tests {
    use super::*;
    use crate::document::{ArtworkProcessingPolicy as Policy, Geometry};

    fn source(document: &mut Document, name: &str, x: f64) -> u64 {
        document.add(name, Geometry::Rectangle, [x, 10.0], [8.0, 4.0])
    }

    fn set_unassigned_policy(document: &mut Document, id: u64, policy: Policy) {
        let object = document
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap();
        object.processing_assigned = false;
        object.processing_policy = policy;
    }

    fn policy(document: &Document, id: u64) -> Policy {
        document
            .objects
            .iter()
            .find(|object| object.id == id)
            .unwrap()
            .processing_policy
    }

    #[test]
    fn multi_parent_clone_combines_every_geometry_parent_independent_of_order() {
        for (first, second, expected) in [
            (Policy::Any, Policy::LineOnly, Policy::LineOnly),
            (Policy::LineOnly, Policy::Any, Policy::LineOnly),
            (Policy::Any, Policy::FillOnly, Policy::FillOnly),
            (Policy::FillOnly, Policy::Any, Policy::FillOnly),
            (Policy::LineOnly, Policy::LineOnly, Policy::LineOnly),
            (Policy::FillOnly, Policy::FillOnly, Policy::FillOnly),
        ] {
            let mut document = Document::default();
            let a = source(&mut document, "A", 0.0);
            let b = source(&mut document, "B", 20.0);
            set_unassigned_policy(&mut document, a, first);
            set_unassigned_policy(&mut document, b, second);

            let proposal = create_multi_clone_in_document(
                &document,
                &[a, b],
                [0.0, 30.0],
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(policy(&proposal.document, proposal.selection[0]), expected);
            require_fresh(&proposal.document, &proposal.links).unwrap();

            let bytes = serde_json::to_vec(&proposal.document).unwrap();
            let reopened: Document = serde_json::from_slice(&bytes).unwrap();
            reopened.validate().unwrap();
            assert_eq!(policy(&reopened, proposal.selection[0]), expected);
            require_fresh(&reopened, &reopened.linked_artwork).unwrap();
        }
    }

    #[test]
    fn incompatible_multi_parent_policies_fail_without_allocating_or_mutating() {
        for (first, second, message) in [
            (Policy::LineOnly, Policy::FillOnly, "cannot be combined"),
            (Policy::FillOnly, Policy::LineOnly, "cannot be combined"),
            (Policy::Any, Policy::ReferenceOnly, "cannot contribute"),
            (Policy::ReferenceOnly, Policy::Any, "cannot contribute"),
        ] {
            let mut document = Document::default();
            let a = source(&mut document, "A", 0.0);
            let b = source(&mut document, "B", 20.0);
            set_unassigned_policy(&mut document, a, first);
            set_unassigned_policy(&mut document, b, second);
            let before = document.clone();

            let error = create_multi_clone_in_document(
                &document,
                &[a, b],
                [0.0, 30.0],
                &AtomicBool::new(false),
            )
            .unwrap_err();
            assert!(error.contains(message), "{error}");
            assert_eq!(document, before);
        }
    }

    #[test]
    fn policy_only_source_change_invalidates_and_refreshes_single_and_chained_outputs() {
        let mut document = Document::default();
        let root = source(&mut document, "Root", 0.0);
        let first = create_in_document(
            &document,
            root,
            LinkKind::Clone,
            [0.0, 20.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        document = first.document;
        let first_output = first.selection[0];
        let second = create_in_document(
            &document,
            first_output,
            LinkKind::Clone,
            [0.0, 20.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        document = second.document;
        let second_output = second.selection[0];
        document
            .objects
            .iter_mut()
            .find(|object| object.id == root)
            .unwrap()
            .processing_policy = Policy::LineOnly;

        assert!(require_document_fresh(&document).is_err());
        let resolved = resolve_document(&document, &AtomicBool::new(false)).unwrap();
        assert_eq!(policy(&resolved.document, first_output), Policy::LineOnly);
        assert_eq!(policy(&resolved.document, second_output), Policy::LineOnly);
        assert_eq!(
            resolved.changed_output_ids,
            vec![first_output, second_output]
        );
        require_document_fresh(&resolved.document).unwrap();
    }

    #[test]
    fn path_array_guide_policy_does_not_contribute_to_output_policy() {
        let mut document = Document::default();
        let artwork = source(&mut document, "Artwork", 0.0);
        let guide = document.add("Guide", Geometry::Ellipse, [0.0, 40.0], [80.0, 40.0]);
        set_unassigned_policy(&mut document, artwork, Policy::LineOnly);
        set_unassigned_policy(&mut document, guide, Policy::FillOnly);

        let proposal = create_in_document(
            &document,
            artwork,
            LinkKind::PathArray(LinkedPathArraySpec {
                guide_id: guide,
                creation_frame: Default::default(),
                layout: Default::default(),
            }),
            [0.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            policy(&proposal.document, proposal.selection[0]),
            Policy::LineOnly
        );
        require_fresh(&proposal.document, &proposal.links).unwrap();
    }
}
