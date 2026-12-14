//! Shared immutable QR/Code128 proposal for native editors and automation.
use crate::document::{ArtworkLocation, ContentSource, Document, Geometry, LayerMode, Op};
use crate::generators::{GeneratedCode, StoredCode};
use crate::placement::AffinePlacement;
use kurbo::PathEl;
use std::sync::atomic::{AtomicBool, Ordering};

pub struct CodeTarget {
    pub object_id: Option<u64>,
    pub name: String,
    pub location: ArtworkLocation,
    pub layer_id: u64,
    pub origin_mm: [f64; 2],
    pub placement: AffinePlacement,
}

/// The native worker has already generated this immutable result; automation calls
/// the same generator before using this adapter. Publication belongs to the host.
pub fn propose_generated(
    source: &Document,
    spec: &StoredCode,
    result: &GeneratedCode,
    target: &CodeTarget,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Code proposal cancelled".into());
    }
    spec.validate().map_err(|e| e.to_string())?;
    if target.name.trim().is_empty()
        || target.name.len() > 256
        || target.name.chars().any(char::is_control)
        || target.origin_mm.iter().any(|v| !v.is_finite())
    {
        return Err("Code name or origin is invalid".into());
    }
    let job_id = source
        .location_job(target.location)
        .ok_or("Code owner does not exist")?;
    let layer = source
        .layers
        .iter()
        .find(|l| l.id == target.layer_id && l.job_id == job_id)
        .ok_or("Code layer must belong to its owner's Job")?;
    if !layer
        .program
        .stages()
        .iter()
        .any(|s| s.enabled && s.recipe.mode == LayerMode::Fill)
    {
        return Err("Code artwork requires an enabled Fill-processing layer".into());
    }
    if let Some(id) = target.object_id {
        let object = source
            .objects
            .iter()
            .find(|o| o.id == id)
            .ok_or("Code artwork no longer exists")?;
        if !matches!(object.content_source, Some(ContentSource::Code(_))) {
            return Err("Code update requires existing editable Code artwork".into());
        }
        if object.location != target.location {
            return Err("Code update cannot relocate artwork".into());
        }
    }
    let geometry = normalized_geometry(result)?;
    let mut draft = source.clone();
    let id = target.object_id.unwrap_or_else(|| {
        draft.add(
            &target.name,
            geometry.clone(),
            target.origin_mm,
            result.footprint_mm,
        )
    });
    let object = draft
        .objects
        .iter_mut()
        .find(|o| o.id == id)
        .ok_or("Code identity was not created")?;
    object.location = target.location;
    object.placement = target.placement;
    object.origin = target.origin_mm;
    object.size = result.footprint_mm;
    object.geometry = geometry;
    object.node_coupling = None;
    object.layer_id = target.layer_id;
    object.stroke_width_mm = 0.;
    object.color = layer.color;
    object.fill = Some(layer.color);
    object.content_source = Some(ContentSource::Code(Box::new(spec.clone())));
    draft.validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err("Code proposal cancelled".into());
    }
    Ok(super::Proposal {
        document: draft,
        selection: vec![id],
    })
}

pub fn normalized_geometry(result: &GeneratedCode) -> Result<Geometry, String> {
    let [width, height] = result.footprint_mm;
    if !width.is_finite() || !height.is_finite() || width <= 0. || height <= 0. {
        return Err("Code footprint is invalid".into());
    }
    let point = |point: kurbo::Point| [point.x / width, point.y / height];
    let mut ops = Vec::new();
    for path in &result.paths {
        for element in path.elements() {
            ops.push(match *element {
                PathEl::MoveTo(v) => Op::M(point(v)),
                PathEl::LineTo(v) => Op::L(point(v)),
                PathEl::QuadTo(a, b) => Op::Q(point(a), point(b)),
                PathEl::CurveTo(a, b, c) => Op::C(point(a), point(b), point(c)),
                PathEl::ClosePath => Op::Z,
            });
        }
    }
    if ops.is_empty() {
        Err("Code geometry is empty".into())
    } else {
        Ok(Geometry::Path { ops })
    }
}
