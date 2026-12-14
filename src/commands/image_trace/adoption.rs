//! Native trace admission/publication shared by UI and automatic proposals.
use super::normalized_geometry;
use crate::document::{ArtworkProcessingPolicy, Document, Geometry, LayerMode};
use crate::image_tools::{
    self, CenterlinePath, CenterlineResult, ColorOutput, ColorRegionResult, ColorRegionSettings,
    ImageSource,
};
use crate::placement::AffinePlacement;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) type NativeGeometry = (Geometry, [f64; 2], [f64; 2]);
pub(crate) type NativeVector = ([u8; 4], Geometry, [f64; 2], [f64; 2]);
#[derive(Default)]
pub(crate) struct Outputs {
    pub(crate) vectors: Vec<NativeVector>,
    pub(crate) centerlines: Vec<NativeGeometry>,
    pub(crate) references: Vec<[f64; 2]>,
    pub(crate) colors: Option<AdmittedColorOutput>,
}
impl Outputs {
    pub(crate) fn vector_count(&self) -> usize {
        self.vectors.len()
            + self.centerlines.len()
            + match &self.colors {
                Some(AdmittedColorOutput::Fill(fills)) => fills.len(),
                Some(AdmittedColorOutput::Shared { .. }) => 1,
                None => 0,
            }
    }
    pub(crate) fn count(&self) -> usize {
        self.vector_count() + self.references.len()
    }
}
pub(crate) struct Names {
    pub(crate) outline: String,
    pub(crate) centerline: String,
    pub(crate) reference: String,
    pub(crate) fill: String,
    pub(crate) shared: String,
}
impl Default for Names {
    fn default() -> Self {
        Self {
            outline: "Vectorized image".into(),
            centerline: "Centerline image".into(),
            reference: "Isolated trace mark {index}".into(),
            fill: "Color region {index}".into(),
            shared: "Shared color outlines".into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TraceMode {
    #[default]
    Outline,
    Centerline,
    Colors,
}

pub(crate) struct AdmittedColorFill {
    pub(crate) palette_index: usize,
    pub(crate) geometry: Geometry,
    pub(crate) origin: [f64; 2],
    pub(crate) size: [f64; 2],
    pub(crate) color: [u8; 3],
    pub(crate) layer_id: Option<crate::document::LayerId>,
}

pub(crate) enum AdmittedColorOutput {
    Fill(Vec<AdmittedColorFill>),
    Shared {
        geometry: Geometry,
        origin: [f64; 2],
        size: [f64; 2],
    },
}

pub(crate) fn trace_layer_eligible(
    layer: &crate::document::Layer,
    owner_job: Option<crate::document::JobId>,
    mode: TraceMode,
) -> bool {
    Some(layer.job_id) == owner_job
        && layer.enabled
        && layer.program.stages().iter().any(|stage| stage.enabled)
        && layer.program.stages().iter().all(|stage| match mode {
            TraceMode::Outline => matches!(stage.recipe.mode, LayerMode::Line | LayerMode::Fill),
            TraceMode::Centerline => stage.recipe.mode == LayerMode::Line,
            TraceMode::Colors => stage.recipe.mode == LayerMode::Fill,
        })
}

pub(crate) fn centerline_path(path: &CenterlinePath) -> kurbo::BezPath {
    let mut output = kurbo::BezPath::new();
    let Some(first) = path.points_mm.first() else {
        return output;
    };
    output.move_to((first[0], first[1]));
    for point in &path.points_mm[1..] {
        output.line_to((point[0], point[1]));
    }
    if path.closed {
        output.close_path();
    }
    output
}

pub(crate) fn color_region_path(path: &image_tools::ColorRegionPath) -> Option<kurbo::BezPath> {
    let minimum = if path.closed { 3 } else { 2 };
    if path.points_mm.len() < minimum
        || path
            .points_mm
            .iter()
            .flatten()
            .any(|value| !value.is_finite())
    {
        return None;
    }
    let mut output = kurbo::BezPath::new();
    output.move_to((path.points_mm[0][0], path.points_mm[0][1]));
    for point in &path.points_mm[1..] {
        output.line_to((point[0], point[1]));
    }
    if path.closed {
        output.close_path();
    }
    Some(output)
}

pub(crate) fn append(
    mut draft: Document,
    source_id: u64,
    outputs: Outputs,
    output_layer: Option<(u64, [u8; 3])>,
    placement: AffinePlacement,
    names: &Names,
    cancel: &AtomicBool,
) -> Result<crate::commands::Proposal, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Image trace cancelled".into());
    }
    let count = outputs.count();
    if draft
        .objects
        .len()
        .checked_add(count)
        .is_none_or(|count| count > crate::document::MAX_DOCUMENT_OBJECTS)
        || u64::try_from(count)
            .ok()
            .and_then(|count| draft.next_id.checked_add(count))
            .is_none()
    {
        return Err("Trace output exceeds document capacity".into());
    }
    let source = draft
        .objects
        .iter()
        .find(|object| object.id == source_id)
        .ok_or("Trace source is missing")?;
    let owner = source.location;
    let source_layer = source.layer_id;
    let Outputs {
        vectors: admitted_vectors,
        centerlines: admitted_centerlines,
        references: admitted_reference_points,
        colors: admitted_colors,
    } = outputs;
    let mut created_ids = Vec::new();
    if !admitted_vectors.is_empty() {
        for (color, geometry, origin, size) in admitted_vectors {
            if cancel.load(Ordering::Acquire) {
                return Err("Image trace cancelled".into());
            }
            let id = draft.add(&names.outline, geometry, origin, size);
            created_ids.push(id);
            if let Some(object) = draft.objects.iter_mut().find(|o| o.id == id) {
                object.location = owner;
                object.layer_id = source_layer;
                object.processing_assigned = output_layer.is_some();
                object.placement = placement;
                object.color = color[..3].try_into().unwrap();
                if let Some((layer_id, layer_color)) = output_layer {
                    object.layer_id = layer_id;
                    object.color = layer_color;
                }
            }
        }
    }
    for (geometry, origin, size) in admitted_centerlines {
        if cancel.load(Ordering::Acquire) {
            return Err("Image trace cancelled".into());
        }
        let id = draft.add(&names.centerline, geometry, origin, size);
        created_ids.push(id);
        if let Some(object) = draft.objects.iter_mut().find(|object| object.id == id) {
            object.location = owner;
            object.layer_id = source_layer;
            object.processing_assigned = false;
            object.processing_policy = ArtworkProcessingPolicy::LineOnly;
            object.placement = placement;
            object.color = [0, 0, 0];
            if let Some((layer_id, color)) = output_layer {
                object.layer_id = layer_id;
                object.color = color;
                object.processing_assigned = true;
            }
        }
    }
    for (index, origin) in admitted_reference_points.into_iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err("Image trace cancelled".into());
        }
        let id = draft.add(
            &names.reference.replace("{index}", &(index + 1).to_string()),
            Geometry::Path {
                ops: vec![crate::document::Op::M([0.0, 0.0])],
            },
            origin,
            [1e-9, 1e-9],
        );
        created_ids.push(id);
        if let Some(object) = draft.objects.iter_mut().find(|object| object.id == id) {
            object.location = owner;
            object.layer_id = source_layer;
            object.processing_assigned = false;
            object.processing_policy = ArtworkProcessingPolicy::ReferenceOnly;
            object.placement = placement;
            object.color = [210, 65, 180];
            object.fill = None;
            object.stroke_width_mm = 0.0;
        }
    }
    if let Some(colors) = admitted_colors {
        match colors {
            AdmittedColorOutput::Fill(fills) => {
                for fill in fills {
                    if cancel.load(Ordering::Acquire) {
                        return Err("Image trace cancelled".into());
                    }
                    let id = draft.add(
                        &names
                            .fill
                            .replace("{index}", &(fill.palette_index + 1).to_string()),
                        fill.geometry,
                        fill.origin,
                        fill.size,
                    );
                    created_ids.push(id);
                    if let Some(object) = draft.objects.iter_mut().find(|object| object.id == id) {
                        object.location = owner;
                        object.layer_id = fill.layer_id.unwrap_or(source_layer);
                        object.processing_assigned = fill.layer_id.is_some();
                        object.processing_policy = ArtworkProcessingPolicy::FillOnly;
                        object.placement = placement;
                        object.color = fill.color;
                        object.fill = Some(fill.color);
                        object.stroke_width_mm = 0.0;
                    }
                }
            }
            AdmittedColorOutput::Shared {
                geometry,
                origin,
                size,
            } => {
                let id = draft.add(&names.shared, geometry, origin, size);
                created_ids.push(id);
                if let Some(object) = draft.objects.iter_mut().find(|object| object.id == id) {
                    object.location = owner;
                    object.layer_id = source_layer;
                    object.processing_assigned = false;
                    object.processing_policy = ArtworkProcessingPolicy::LineOnly;
                    object.placement = placement;
                    object.color = [0, 0, 0];
                    object.fill = None;
                }
            }
        }
    }

    draft.validate()?;
    if cancel.load(Ordering::Acquire) {
        return Err("Image trace cancelled".into());
    }
    Ok(crate::commands::Proposal {
        document: draft,
        selection: created_ids,
    })
}

pub(crate) fn admit_centerline(
    result: &CenterlineResult,
    offset: [f64; 2],
    keep_isolated: bool,
) -> Result<(Vec<NativeGeometry>, Vec<[f64; 2]>), &'static str> {
    if !keep_isolated && !result.isolated_mm.is_empty() {
        return Err("review_isolated");
    }
    let mut paths = Vec::new();
    let mut marks = Vec::new();
    for path in &result.paths {
        paths
            .push(normalized_geometry(&centerline_path(path), offset).ok_or("invalid_centerline")?);
    }
    if keep_isolated {
        for point in &result.isolated_mm {
            let origin = [offset[0] + point[0], offset[1] + point[1]];
            if !point
                .iter()
                .chain(origin.iter())
                .all(|value| value.is_finite())
            {
                return Err("invalid_reference");
            }
            marks.push(origin);
        }
    }
    Ok((paths, marks))
}

pub(crate) fn admit_colors(
    document: &Document,
    owner_job: Option<u64>,
    result: &ColorRegionResult,
    source: &ImageSource,
    settings: &ColorRegionSettings,
    mappings: &[Option<u64>],
    offset: [f64; 2],
) -> Result<AdmittedColorOutput, &'static str> {
    let palette = &settings.palette;
    if !std::sync::Arc::ptr_eq(&result.source.rgba, &source.rgba)
        || result.source.width != source.width
        || result.source.height != source.height
        || result.source.physical_mm != source.physical_mm
        || &result.reviewed_palette != palette
        || result.output != settings.output
        || result.palette != palette.colors
        || palette.included.len() != palette.colors.len()
        || mappings.len() != palette.colors.len()
    {
        return Err("color_stale");
    }
    match settings.output {
        ColorOutput::FillRegions => {
            let mut grouped = std::collections::BTreeMap::<usize, kurbo::BezPath>::new();
            for path in &result.paths {
                let index = path.palette_index.ok_or("color_path")?;
                if index >= palette.colors.len() || !palette.included[index] || !path.closed {
                    return Err("color_path");
                }
                let signed_area2 = path
                    .points_mm
                    .iter()
                    .zip(path.points_mm.iter().cycle().skip(1))
                    .take(path.points_mm.len())
                    .map(|(left, right)| left[0] * right[1] - right[0] * left[1])
                    .sum::<f64>();
                if !signed_area2.is_finite()
                    || signed_area2 == 0.0
                    || (path.depth.is_multiple_of(2) != (signed_area2 > 0.0))
                {
                    return Err("color_path");
                }
                grouped
                    .entry(index)
                    .or_default()
                    .extend(color_region_path(path).ok_or("color_path")?);
            }
            for pair in &result.adjacent_palette_pairs {
                if pair.iter().any(|index| *index >= palette.colors.len()) {
                    return Err("color_path");
                }
                let left = mappings[pair[0]];
                if palette.included[pair[0]]
                    && palette.included[pair[1]]
                    && left.is_some()
                    && left == mappings[pair[1]]
                {
                    return Err("color_adjacent_layer");
                }
            }
            let mut fills = Vec::with_capacity(grouped.len());
            for (palette_index, path) in grouped {
                let (geometry, origin, size) =
                    normalized_geometry(&path, offset).ok_or("color_path")?;
                let layer_id = mappings[palette_index];
                if let Some(id) = layer_id {
                    if !document.layers.iter().any(|layer| {
                        layer.id == id && trace_layer_eligible(layer, owner_job, TraceMode::Colors)
                    }) {
                        return Err("color_fill_layer");
                    }
                }
                fills.push(AdmittedColorFill {
                    palette_index,
                    geometry,
                    origin,
                    size,
                    color: palette.colors[palette_index],
                    layer_id,
                });
            }
            Ok(AdmittedColorOutput::Fill(fills))
        }
        ColorOutput::UniqueSharedOutlines => {
            if mappings.iter().any(Option::is_some)
                || result.paths.iter().any(|path| path.palette_index.is_some())
            {
                return Err("color_shared_mapping");
            }
            let mut compound = kurbo::BezPath::new();
            for path in &result.paths {
                compound.extend(color_region_path(path).ok_or("color_path")?);
            }
            let (geometry, origin, size) =
                normalized_geometry(&compound, offset).ok_or("color_path")?;
            Ok(AdmittedColorOutput::Shared {
                geometry,
                origin,
                size,
            })
        }
    }
}
