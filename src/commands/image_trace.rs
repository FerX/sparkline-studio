//! Native tracing into atomic, source-preserving document proposals.
pub(crate) mod adoption;
mod modes;
use crate::document::{Document, Geometry};
use crate::image_tools::{self, SmoothTracePreset, SmoothTraceSettings};
use kurbo::{PathEl, Point};
pub use modes::{palette_read, propose_centerline, propose_colors};
pub(crate) use modes::{DEFAULT_ALPHA_CUTOFF, DEFAULT_PALETTE_COUNT};
use std::sync::atomic::{AtomicBool, Ordering};

pub fn propose(
    document: &Document,
    object_id: u64,
    layer_id: u64,
    settings: &SmoothTraceSettings,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Image trace cancelled".into());
    }
    let object = document
        .objects
        .iter()
        .find(|o| o.id == object_id)
        .ok_or("Trace source no longer exists")?;
    let job = document
        .location_job(object.location)
        .ok_or("Trace owner no longer exists")?;
    let layer = document
        .layers
        .iter()
        .find(|l| l.id == layer_id && l.job_id == job)
        .ok_or("Trace layer must belong to the source Job")?;
    if !layer.enabled
        || !layer.program.stages().iter().any(|s| s.enabled)
        || !layer.program.stages().iter().all(|s| {
            matches!(
                s.recipe.mode,
                crate::document::LayerMode::Line | crate::document::LayerMode::Fill
            )
        })
    {
        return Err("Trace requires an enabled native Line/Fill layer".into());
    }
    let source = super::image::capture_source(object)?;
    let scale = source
        .source_axis_scale_for_placement(object.size)
        .map_err(|e| format!("Image scale failed: {e:?}"))?;
    let raw = source
        .transformed_source(scale, cancel)
        .map_err(|e| format!("Image transform failed: {e:?}"))?;
    let input = if settings.preset == SmoothTracePreset::Binary {
        image_tools::process(&raw, &source.tone, cancel)
            .map_err(|e| format!("Image tone failed: {e:?}"))?
            .as_source()
    } else {
        raw
    };
    let traced = image_tools::smooth_vectorize(&input, settings, cancel)
        .map_err(|e| format!("Native outline trace failed: {e:?}"))?;
    let mut admitted = Vec::new();
    for shape in &traced.shapes {
        for path in &shape.paths {
            if cancel.load(Ordering::Acquire) {
                return Err("Image trace cancelled".into());
            }
            admitted.push(
                normalized_geometry(path, object.origin)
                    .ok_or("Native trace produced an invalid path")?,
            );
        }
    }
    if admitted.is_empty() {
        return Err("Native outline trace produced no paths; original is unchanged".into());
    }
    if document
        .objects
        .len()
        .checked_add(admitted.len())
        .is_none_or(|n| n > crate::document::MAX_DOCUMENT_OBJECTS)
        || document
            .next_id
            .checked_add(admitted.len() as u64)
            .is_none()
    {
        return Err("Trace output exceeds document capacity".into());
    }
    let mut draft = document.clone();
    let mut selection = Vec::new();
    for (geometry, origin, size) in admitted {
        let id = draft.add("Image trace", geometry, origin, size);
        let output = draft
            .objects
            .iter_mut()
            .find(|o| o.id == id)
            .ok_or("Trace output identity missing")?;
        output.location = object.location;
        output.placement = object.placement;
        output.layer_id = layer_id;
        output.color = layer.color;
        output.imported_source = object.imported_source.clone();
        selection.push(id);
    }
    draft.validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err("Image trace cancelled".into());
    }
    Ok(super::Proposal {
        document: draft,
        selection,
    })
}

pub fn normalized_geometry(
    path: &kurbo::BezPath,
    offset: [f64; 2],
) -> Option<(Geometry, [f64; 2], [f64; 2])> {
    use kurbo::Shape;
    let b = path.bounding_box();
    let finite = |point: Point| point.x.is_finite() && point.y.is_finite();
    let valid_elements = path.elements().iter().all(|element| match *element {
        PathEl::MoveTo(p) | PathEl::LineTo(p) => finite(p),
        PathEl::QuadTo(a, b) => finite(a) && finite(b),
        PathEl::CurveTo(a, b, c) => finite(a) && finite(b) && finite(c),
        PathEl::ClosePath => true,
    });
    if path.elements().is_empty()
        || path.elements().len() > crate::document::MAX_PATH_OPERATIONS
        || !valid_elements
        || !b.is_finite()
    {
        return None;
    }
    // A zero extent is a valid horizontal/vertical stroke. Keep the same
    // normalized-zero convention used by commands::replace_local_path.
    let size = [b.width().max(1e-9), b.height().max(1e-9)];
    let norm = |p: kurbo::Point| [(p.x - b.x0) / size[0], (p.y - b.y0) / size[1]];
    let ops = path
        .elements()
        .iter()
        .map(|el| match *el {
            PathEl::MoveTo(p) => crate::document::Op::M(norm(p)),
            PathEl::LineTo(p) => crate::document::Op::L(norm(p)),
            PathEl::QuadTo(a, b) => crate::document::Op::Q(norm(a), norm(b)),
            PathEl::CurveTo(a, b, c) => crate::document::Op::C(norm(a), norm(b), norm(c)),
            PathEl::ClosePath => crate::document::Op::Z,
        })
        .collect();
    Some((
        Geometry::Path { ops },
        [offset[0] + b.x0, offset[1] + b.y0],
        size,
    ))
}

#[cfg(test)]
pub(crate) mod modes_tests;
