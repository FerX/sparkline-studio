//! Existing native trace services on immutable current image sources.
use super::adoption::{self, Names, Outputs, TraceMode};
use crate::{
    document::{Document, Object},
    image_tools::{self, CenterlineSettings, ColorRegionLimits, ColorRegionSettings, ImageSource},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) const DEFAULT_PALETTE_COUNT: usize = 8;
pub(crate) const DEFAULT_ALPHA_CUTOFF: u8 = 1;
fn source(
    document: &Document,
    id: u64,
    cancel: &AtomicBool,
    color: bool,
) -> Result<ImageSource, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Image trace cancelled".into());
    }
    let object = document
        .objects
        .iter()
        .find(|object| object.id == id)
        .ok_or("Image source is missing")?;
    let edits = crate::commands::image::capture_source(object)?;
    let scale = edits
        .source_axis_scale_for_placement(object.size)
        .map_err(|error| format!("Image calibration failed: {error:?}"))?;
    let raw = edits
        .transformed_source(scale, cancel)
        .map_err(|error| format!("Image transform failed: {error:?}"))?;
    if color {
        image_tools::process_color(&raw, &edits.tone, cancel)
            .map_err(|error| format!("Native color adjustment failed: {error:?}"))
    } else {
        image_tools::process(&raw, &edits.tone, cancel)
            .map(|processed| processed.as_source())
            .map_err(|error| format!("Native grayscale adjustment failed: {error:?}"))
    }
}
fn output_layer(
    document: &Document,
    object: &Object,
    id: Option<u64>,
    mode: TraceMode,
) -> Result<Option<(u64, [u8; 3])>, String> {
    let Some(id) = id else { return Ok(None) };
    let owner = document.location_job(object.location);
    let layer = document
        .layers
        .iter()
        .find(|layer| layer.id == id && adoption::trace_layer_eligible(layer, owner, mode))
        .ok_or("Trace destination must be an enabled compatible native layer in the same Job")?;
    Ok(Some((layer.id, layer.color)))
}
pub fn propose_centerline(
    document: &Document,
    id: u64,
    layer: Option<u64>,
    settings: &CenterlineSettings,
    keep_isolated: bool,
    cancel: &AtomicBool,
) -> Result<crate::commands::Proposal, String> {
    let object = document
        .objects
        .iter()
        .find(|object| object.id == id)
        .ok_or("Image source is missing")?;
    let layer = output_layer(document, object, layer, TraceMode::Centerline)?;
    let input = source(document, id, cancel, false)?;
    let result = image_tools::trace_centerline(&input, settings, cancel)
        .map_err(|error| format!("Native centerline failed: {error:?}"))?;
    let (centerlines, references) =
        adoption::admit_centerline(&result, object.origin, keep_isolated)
            .map_err(|code| format!("Native centerline admission refused: {code}"))?;
    let outputs = Outputs {
        centerlines,
        references,
        ..Default::default()
    };
    if outputs.count() == 0 {
        return Err("Native centerline produced no outputs; source is unchanged".into());
    }
    adoption::append(
        document.clone(),
        id,
        outputs,
        layer,
        object.placement,
        &Names::default(),
        cancel,
    )
}
pub fn propose_colors(
    document: &Document,
    id: u64,
    settings: &ColorRegionSettings,
    mappings: &[Option<u64>],
    cancel: &AtomicBool,
) -> Result<crate::commands::Proposal, String> {
    let object = document
        .objects
        .iter()
        .find(|object| object.id == id)
        .ok_or("Image source is missing")?;
    let input = source(document, id, cancel, true)?;
    let result =
        image_tools::trace_color_regions(&input, settings, &ColorRegionLimits::default(), cancel)
            .map_err(|error| format!("Native color trace failed: {error:?}"))?;
    let colors = adoption::admit_colors(
        document,
        document.location_job(object.location),
        &result,
        &input,
        settings,
        mappings,
        object.origin,
    )
    .map_err(|code| format!("Native color admission refused: {code}"))?;
    let outputs = Outputs {
        colors: Some(colors),
        ..Default::default()
    };
    if outputs.count() == 0 {
        return Err("Native color trace produced no outputs; source is unchanged".into());
    }
    adoption::append(
        document.clone(),
        id,
        outputs,
        None,
        object.placement,
        &Names::default(),
        cancel,
    )
}

pub fn palette_read(
    document: &Document,
    query: &str,
    offset: usize,
    limit: usize,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Image palette observation cancelled".into());
    }
    if query.is_empty() {
        return Ok(
            json!({"query_fields":{"object_id":"existing raster artwork ID","count":DEFAULT_PALETTE_COUNT,"alpha_cutoff":DEFAULT_ALPHA_CUTOFF},"native_limits":ColorRegionLimits::default(),"instructions":"Read image_palette with query containing exactly these fields as JSON data. Suggestion observes native adjusted color pixels; it does not modify or upload an image."}),
        );
    }
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Query {
        object_id: u64,
        count: usize,
        alpha_cutoff: u8,
    }
    let request: Query = serde_json::from_str(query)
        .map_err(|_| "Image palette query requires JSON data {object_id,count,alpha_cutoff}")?;
    let input = source(document, request.object_id, cancel, true)?;
    let colors = image_tools::suggest_color_palette(
        &input,
        request.count,
        request.alpha_cutoff,
        &ColorRegionLimits::default(),
        cancel,
    )
    .map_err(|error| format!("Native palette suggestion failed: {error:?}"))?;
    let items = colors
        .iter()
        .enumerate()
        .skip(offset)
        .take(limit)
        .map(|(index, color)| json!({"index":index,"color":color}))
        .collect::<Vec<_>>();
    let next = offset.saturating_add(items.len());
    let result = json!({"object_id":request.object_id,"source_sha256":crate::commands::image::asset_digest(&input,cancel)?,"processed_pixels":[input.width,input.height],"physical_mm":input.physical_mm,"alpha_cutoff":request.alpha_cutoff,"items":items,"offset":offset,"total":colors.len(),"next_offset":if next<colors.len(){Some(next)}else{None},"scope":"Native current adjusted-color source palette only, no pixels/files/uploads or document changes. Keep identical source_sha256 across pages. Choose explicit colors/included flags and optional compatible layer mappings for native region tracing."});
    if cancel.load(Ordering::Acquire) {
        return Err("Image palette observation cancelled".into());
    }
    Ok(result)
}
