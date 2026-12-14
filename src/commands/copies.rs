//! Native linked-copy preparation; the host alone publishes proposals.
use crate::document::Document;
use crate::linked_artwork::{
    self, LinearArraySpec, LinkKind, LinkedOffsetSpec, LinkedPathArraySpec, LinkedProposal,
    RadialArraySpec,
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(
    tag = "kind",
    content = "settings",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum CopySpec {
    Clone,
    LinearArray(LinearArraySpec),
    RadialArray(RadialArraySpec),
    Offset(LinkedOffsetSpec),
    PathArray(crate::path_array::PathArraySpec),
}
fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Copy preparation cancelled".into())
    } else {
        Ok(())
    }
}
pub fn fresh(document: &Document, cancel: &AtomicBool) -> Result<Document, String> {
    checkpoint(cancel)?;
    if document.linked_artwork.is_empty() {
        return Ok(document.clone());
    }
    let resolved = linked_artwork::resolve_document(document, cancel)?;
    checkpoint(cancel)?;
    Ok(resolved.document)
}
fn kind(
    document: &Document,
    source_id: u64,
    spec: &CopySpec,
    guide: Option<u64>,
    previous: Option<&LinkKind>,
) -> Result<LinkKind, String> {
    if !matches!(spec, CopySpec::PathArray(_)) && guide.is_some() {
        return Err("Only Path Array accepts a guide".into());
    }
    Ok(match spec {
        CopySpec::Clone => LinkKind::Clone,
        CopySpec::LinearArray(s) => LinkKind::LinearArray(s.clone()),
        CopySpec::RadialArray(s) => LinkKind::RadialArray(s.clone()),
        CopySpec::Offset(s) => LinkKind::Offset(s.clone()),
        CopySpec::PathArray(layout) => {
            let frame = match previous {
                Some(LinkKind::PathArray(s)) => s.creation_frame,
                _ => {
                    document
                        .objects
                        .iter()
                        .find(|o| o.id == source_id)
                        .ok_or("Copy source no longer exists")?
                        .placement
                }
            };
            LinkKind::PathArray(LinkedPathArraySpec {
                guide_id: guide.ok_or("Path Array requires an explicit guide")?,
                creation_frame: frame,
                layout: layout.clone(),
            })
        }
    })
}
pub struct CopyDestination {
    pub name: String,
    pub offset_mm: [f64; 2],
}
pub fn create(
    document: &Document,
    sources: &[u64],
    spec: &CopySpec,
    guide: Option<u64>,
    target: &CopyDestination,
    cancel: &AtomicBool,
) -> Result<LinkedProposal, String> {
    checkpoint(cancel)?;
    if sources.is_empty() || sources.len() > 100 {
        return Err("Choose1–100 copy sources; only Clone supports multiple parents".into());
    }
    if target.name.trim().is_empty()
        || target.name.len() > 256
        || target.name.chars().any(char::is_control)
    {
        return Err("Copy name is invalid".into());
    }
    let document = fresh(document, cancel)?;
    let kind = kind(&document, sources[0], spec, guide, None)?;
    let mut result = if sources.len() > 1 {
        if !matches!(kind, LinkKind::Clone) {
            return Err("Only Clone supports multiple geometry parents".into());
        }
        linked_artwork::create_multi_clone_in_document(
            &document,
            sources,
            target.offset_mm,
            cancel,
        )?
    } else {
        linked_artwork::create_in_document(&document, sources[0], kind, target.offset_mm, cancel)?
    };
    let id = *result
        .selection
        .first()
        .ok_or("Copy generation returned no output identity")?;
    result
        .document
        .objects
        .iter_mut()
        .find(|o| o.id == id)
        .ok_or("Copy output no longer exists")?
        .name = target.name.clone();
    result.document.validate()?;
    checkpoint(cancel)?;
    Ok(result)
}
pub fn update(
    document: &Document,
    output: u64,
    spec: &CopySpec,
    guide: Option<u64>,
    cancel: &AtomicBool,
) -> Result<LinkedProposal, String> {
    let document = fresh(document, cancel)?;
    let link = document
        .linked_artwork
        .iter()
        .find(|l| l.output_id == output)
        .ok_or("Choose an existing linked output, not its source")?;
    let kind = kind(&document, link.source_id, spec, guide, Some(&link.kind))?;
    let result = linked_artwork::update_in_document(&document, link.id, kind, cancel)?;
    checkpoint(cancel)?;
    Ok(result)
}
pub fn unlink(
    document: &Document,
    outputs: &[u64],
    cancel: &AtomicBool,
) -> Result<Document, String> {
    let mut draft = fresh(document, cancel)?;
    let unique: std::collections::HashSet<_> = outputs.iter().copied().collect();
    if outputs.is_empty() || outputs.len() > 1000 || unique.len() != outputs.len() {
        return Err("Choose unique linked output IDs".into());
    }
    for id in outputs {
        checkpoint(cancel)?;
        draft = linked_artwork::make_independent(
            &draft,
            &draft.linked_artwork,
            draft.next_link_id,
            *id,
        )?
        .document;
    }
    draft.validate()?;
    checkpoint(cancel)?;
    Ok(draft)
}
pub fn explode(
    document: &Document,
    output: u64,
    cancel: &AtomicBool,
) -> Result<LinkedProposal, String> {
    let document = fresh(document, cancel)?;
    let link = document
        .linked_artwork
        .iter()
        .find(|l| l.output_id == output)
        .ok_or("Choose an existing Array output")?;
    if !matches!(
        link.kind,
        LinkKind::LinearArray(_) | LinkKind::RadialArray(_) | LinkKind::PathArray(_)
    ) {
        return Err("Explode requires an Array; use unlink_copies for Clone or Offset".into());
    }
    let result = crate::array_independence::propose(&document, output, cancel)?;
    checkpoint(cancel)?;
    Ok(result)
}
pub fn metadata(document: &Document, output: u64) -> Option<serde_json::Value> {
    let link = document
        .linked_artwork
        .iter()
        .find(|l| l.output_id == output)?;
    let (spec, guide) = match &link.kind {
        LinkKind::Clone => (CopySpec::Clone, None),
        LinkKind::LinearArray(s) => (CopySpec::LinearArray(s.clone()), None),
        LinkKind::RadialArray(s) => (CopySpec::RadialArray(s.clone()), None),
        LinkKind::Offset(s) => (CopySpec::Offset(s.clone()), None),
        LinkKind::PathArray(s) => (CopySpec::PathArray(s.layout.clone()), Some(s.guide_id)),
    };
    Some(
        serde_json::json!({"definition_id":link.id,"output_id":output,"source_ids":link.geometry_source_ids(),"guide_id":guide,"spec":spec,
        "source_retained":true,"cache_validation":"Read is metadata only; copy preparation and final publication validate/resolve native graph and cache integrity",
        "count_semantics":"Instances inside the output compound; source artwork remains separate","path_frame":"Host-owned; retained on update"}),
    )
}
