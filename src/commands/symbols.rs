//! Shared native/chat symbol insertion proposal. No catalog downloads or publication.
use crate::document::{ContentSource, Document, Geometry, LayerMode};
use crate::symbols::SymbolPlacementProposal;
use kurbo::{Affine, BezPath, Shape};
use std::sync::atomic::{AtomicBool, Ordering};

pub fn propose(
    source: &Document,
    proposal: &SymbolPlacementProposal,
    page_id: u64,
    layer_id: u64,
    center_mm: [f64; 2],
    rotation_degrees: f64,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Symbol insertion cancelled".into());
    }
    if center_mm.iter().any(|v| !v.is_finite()) || !rotation_degrees.is_finite() {
        return Err("Symbol center and rotation must be finite".into());
    }
    proposal.stored.validate()?;
    let page = source
        .pages
        .iter()
        .find(|p| p.id == page_id)
        .ok_or("Symbol Page does not exist")?;
    let layer = source
        .layers
        .iter()
        .find(|l| l.id == layer_id && l.job_id == page.job_id)
        .ok_or("Symbol layer must belong to its Page's Job")?;
    if !layer
        .program
        .stages()
        .iter()
        .any(|s| s.enabled && s.recipe.mode == LayerMode::Line)
    {
        return Err("Symbol insertion requires a line-processing layer".into());
    }
    let transform = Affine::translate((
        -proposal.footprint_mm[0] / 2.,
        -proposal.footprint_mm[1] / 2.,
    ))
    .then_rotate(rotation_degrees.to_radians())
    .then_translate((center_mm[0], center_mm[1]).into());
    let mut merged = BezPath::new();
    for path in &proposal.paths {
        if cancel.load(Ordering::Acquire) {
            return Err("Symbol insertion cancelled".into());
        }
        merged.extend((transform * path.clone()).elements().iter().copied());
    }
    if merged.is_empty() {
        return Err("Symbol contains no usable geometry".into());
    }
    let bounds = merged.bounding_box();
    if bounds.x0 < -1e-9
        || bounds.y0 < -1e-9
        || bounds.x1 > page.size[0] + 1e-9
        || bounds.y1 > page.size[1] + 1e-9
    {
        return Err("Place the complete symbol inside its Page".into());
    }
    let mut draft = source.clone();
    let id = draft.add(
        &proposal.stored.title,
        Geometry::Rectangle,
        [bounds.x0, bounds.y0],
        [bounds.width(), bounds.height()],
    );
    let object = draft.objects.iter_mut().find(|o| o.id == id).unwrap();
    super::replace_local_path(object, merged)?;
    object.location = page_id.into();
    object.layer_id = layer_id;
    object.color = layer.color;
    object.content_source = Some(ContentSource::Symbol(Box::new(proposal.stored.clone())));
    draft.validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err("Symbol insertion cancelled".into());
    }
    Ok(super::Proposal {
        document: draft,
        selection: vec![id],
    })
}
