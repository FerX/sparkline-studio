//! Complete immutable variable-data generation shared by native UI and automation.
//! This module never publishes artwork or constructs viewport presentation.
use super::{fit_text_cancel, Dataset, FitPolicy, SeriesLayout, VariableBinding, VariableKind};
use crate::{
    commands::replace_local_path,
    document::{ContentSource, Geometry, Object},
    generators,
    geometry::Op,
};
use kurbo::{Affine, PathEl};
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicBool;

#[derive(Clone)]
pub(crate) struct PreparedItem {
    pub(crate) item_key: String,
    pub(crate) row_index: usize,
    pub(super) objects: Vec<Object>,
    pub(super) content_fingerprints: Vec<[u8; 32]>,
    pub(crate) value_fingerprint: [u8; 32],
    pub(crate) bounds: [f64; 4],
}

impl PreparedItem {
    pub(crate) fn objects(&self) -> &[Object] {
        &self.objects
    }

    pub(crate) fn content_fingerprints(&self) -> &[[u8; 32]] {
        &self.content_fingerprints
    }
}

#[derive(Clone)]
pub(crate) struct PreparedGeneration {
    pub(crate) definition_fingerprint: [u8; 32],
    pub(crate) input_fingerprint: [u8; 32],
    pub(crate) included_records: usize,
    pub(crate) cell_size_mm: [f64; 2],
    pub(crate) items: Vec<PreparedItem>,
    pub(crate) destinations: Vec<crate::variable_text::Destination>,
    pub(crate) pages: Vec<Vec<usize>>,
}

#[derive(Debug, Clone)]
pub(crate) struct PreparationFailure {
    pub(crate) message: String,
    pub(crate) required: Option<(usize, String)>,
    pub(crate) target: Option<(usize, u64)>,
}
impl From<String> for PreparationFailure {
    fn from(message: String) -> Self {
        Self {
            message,
            required: None,
            target: None,
        }
    }
}
impl From<&str> for PreparationFailure {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}
impl From<crate::variable_text::VariableError> for PreparationFailure {
    fn from(error: crate::variable_text::VariableError) -> Self {
        let message = error.to_string();
        let required = match error {
            crate::variable_text::VariableError::RequiredValue { row, field } => Some((row, field)),
            _ => None,
        };
        Self {
            message,
            required,
            target: None,
        }
    }
}
impl std::fmt::Display for PreparationFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}
impl std::ops::Deref for PreparationFailure {
    type Target = str;
    fn deref(&self) -> &str {
        &self.message
    }
}

/// Stream the immutable request without allocating another serialized dataset.
pub(crate) fn generation_fingerprint(
    dataset: &Dataset,
    bindings: &[VariableBinding],
    layout: SeriesLayout,
) -> Result<[u8; 32], String> {
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &(dataset, bindings, layout))
        .map_err(|error| format!("Cannot verify variable-data generation: {error}"))?;
    Ok(digest.finalize().into())
}

pub(crate) fn prepare(
    sources: &[Object],
    dataset: &Dataset,
    bindings: &[VariableBinding],
    layout: SeriesLayout,
    cancel: &AtomicBool,
    source_fingerprint: Option<[u8; 32]>,
) -> Result<PreparedGeneration, PreparationFailure> {
    let check_cancel = || {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            Err("Variable generation cancelled".to_string())
        } else {
            Ok(())
        }
    };
    check_cancel()?;
    if bindings.is_empty() {
        return Err("Bind at least one editable Text or Code object.".into());
    }
    let rows = dataset
        .expand_cancel(cancel)
        .map_err(|error| error.to_string())?;
    if rows.is_empty() {
        return Err("Include at least one valid data row".into());
    }
    if rows.len() > crate::document::MAX_DOCUMENT_OBJECTS {
        return Err("Variable output exceeds the document object budget".into());
    }
    let source_indices: std::collections::HashMap<_, _> = sources
        .iter()
        .enumerate()
        .map(|(index, object)| (object.id, index))
        .collect();
    if source_indices.len() != sources.len() {
        return Err("Variable sources have duplicate identities".into());
    }
    let mut bound_ids = std::collections::HashSet::new();
    let binding_indices = bindings
        .iter()
        .map(|binding| {
            if !bound_ids.insert(binding.source_object_id) {
                return Err("Variable bindings have duplicate source identities");
            }
            source_indices
                .get(&binding.source_object_id)
                .copied()
                .ok_or("Variable binding source is unavailable")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut static_fingerprints = std::collections::HashMap::new();
    let mut included_records = 0;
    let mut item_parts = 0usize;
    let mut items: Vec<PreparedItem> = Vec::with_capacity(rows.len());
    for row in &rows {
        check_cancel()?;
        if let Some(previous) = items.last().filter(|item| item.row_index == row.row_index) {
            item_parts = item_parts
                .checked_add(previous.objects.len())
                .filter(|total| *total <= crate::document::MAX_DOCUMENT_OBJECTS)
                .ok_or("Variable output exceeds the document object budget")?;
            let mut copy = previous.clone();
            copy.item_key = format!("{}:{}", row.row_id, row.copy_ordinal);
            items.push(copy);
            continue;
        }
        let mut objects = sources.to_vec();
        for (binding, &source_index) in bindings.iter().zip(&binding_indices) {
            check_cancel()?;
            let text_fit = binding.text_fit(source_index);
            let resolve_binding =
                text_fit
                    .clone()
                    .unwrap_or_else(|_| crate::variable_text::TextBinding {
                        source_index,
                        field_id: binding.field_id.clone(),
                        required: binding.required,
                        prefix: binding.prefix.clone(),
                        suffix: binding.suffix.clone(),
                        policy: FitPolicy::KeepSize,
                        width_mm: 0.0,
                        height_mm: 0.0,
                        minimum_height_mm: 1.0,
                        maximum_lines: 1,
                    });
            let Some(value) = dataset
                .resolve_text(row, &resolve_binding)
                .map_err(|error| PreparationFailure {
                    message: error.to_string(),
                    required: match error {
                        crate::variable_text::VariableError::RequiredValue { row, field } => {
                            Some((row, field))
                        }
                        _ => None,
                    },
                    target: Some((row.row_index.saturating_sub(1), binding.source_object_id)),
                })?
            else {
                // Bindings refer to the immutable source list. Removing by that
                // original index would shift later optional sources and could
                // remove the wrong object. Identity remains stable across the
                // prepared copy, so remove the intended source by id instead.
                objects.retain(|object| object.id != binding.source_object_id);
                continue;
            };
            let object = objects
                .iter_mut()
                .find(|object| object.id == binding.source_object_id)
                .ok_or("Variable source was removed")?;
            match (&object.content_source, binding.kind) {
                (Some(ContentSource::Text(source)), VariableKind::Text) => {
                    let fitted = fit_text_cancel(
                        source,
                        &value,
                        &text_fit.map_err(|error| error.to_string())?,
                        cancel,
                    )
                    .map_err(|error| PreparationFailure {
                        message: error.to_string(),
                        required: None,
                        target: Some((row.row_index.saturating_sub(1), binding.source_object_id)),
                    })?;
                    let mut path = fitted.layout.path.clone();
                    path.apply_affine(Affine::translate((
                        object.origin[0] - fitted.layout.bounds_mm.x0,
                        object.origin[1] - fitted.layout.bounds_mm.y0,
                    )));
                    replace_local_path(object, path)?;
                    object.content_source = Some(ContentSource::Text(fitted.source));
                }
                (Some(ContentSource::Code(source)), VariableKind::Code) => {
                    let mut code = (**source).clone();
                    code.content = value;
                    let generated = generators::generate(&code, cancel).map_err(|error| {
                        PreparationFailure {
                            message: error.to_string(),
                            required: None,
                            target: Some((
                                row.row_index.saturating_sub(1),
                                binding.source_object_id,
                            )),
                        }
                    })?;
                    object.geometry = normalized_code_geometry(&generated)?;
                    object.node_coupling = None;
                    object.size = generated.footprint_mm;
                    object.content_source = Some(ContentSource::Code(Box::new(code)));
                }
                _ => return Err("Variable binding kind no longer matches its source object".into()),
            }
        }
        if objects.is_empty() {
            return Err(format!("Row {} has no visible artwork", row.row_index).into());
        }
        item_parts = item_parts
            .checked_add(objects.len())
            .ok_or("Variable object budget overflow")?;
        if item_parts > crate::document::MAX_DOCUMENT_OBJECTS {
            return Err("Variable output exceeds the document object budget".into());
        }
        let bounds = objects
            .iter()
            .map(Object::bounds)
            .reduce(|left, right| left.union(right))
            .ok_or("Variable item has no bounds")?;
        let value_fingerprint =
            crate::variable_text::value_fingerprint(row.values).map_err(|e| e.to_string())?;
        items.push(PreparedItem {
            value_fingerprint,
            item_key: format!("{}:{}", row.row_id, row.copy_ordinal),
            row_index: row.row_index,
            content_fingerprints: objects
                .iter()
                .map(|object| {
                    if !bound_ids.contains(&object.id) {
                        if let Some(fingerprint) = static_fingerprints.get(&object.id) {
                            return Ok(*fingerprint);
                        }
                    }
                    let fingerprint =
                        crate::variable_text::update::content_fingerprint_cancel(object, cancel)?;
                    if !bound_ids.contains(&object.id) {
                        static_fingerprints.insert(object.id, fingerprint);
                    }
                    Ok(fingerprint)
                })
                .collect::<Result<Vec<_>, crate::variable_text::VariableError>>()
                .map_err(|error| error.to_string())?,
            objects,
            bounds: [bounds.x0, bounds.y0, bounds.x1, bounds.y1],
        });
        included_records += 1;
    }
    let bounds = items.iter().map(|item| item.bounds).collect::<Vec<_>>();
    let destinations = layout
        .positions(&bounds)
        .map_err(|error| error.to_string())?;
    let mut pages = Vec::<Vec<usize>>::new();
    for (index, destination) in destinations.iter().enumerate() {
        pages.resize_with(pages.len().max(destination.page_index + 1), Vec::new);
        pages[destination.page_index].push(index);
    }
    check_cancel()?;
    let cell_size_mm = bounds.iter().fold([0.0_f64; 2], |size, bounds| {
        [
            size[0].max(bounds[2] - bounds[0]),
            size[1].max(bounds[3] - bounds[1]),
        ]
    });
    Ok(PreparedGeneration {
        included_records,
        cell_size_mm,
        definition_fingerprint: crate::variable_text::definition_fingerprint(
            source_fingerprint
                .map(Ok)
                .unwrap_or_else(|| {
                    crate::variable_text::template_fingerprint_cancel(sources, cancel)
                })
                .map_err(|e| e.to_string())?,
            bindings,
        )
        .map_err(|e| e.to_string())?,
        input_fingerprint: generation_fingerprint(dataset, bindings, layout)?,
        items,
        destinations,
        pages,
    })
}

fn normalized_code_geometry(result: &generators::GeneratedCode) -> Result<Geometry, String> {
    let [width, height] = result.footprint_mm;
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err("Code footprint is invalid".into());
    }
    let point = |point: kurbo::Point| [point.x / width, point.y / height];
    let mut ops = Vec::new();
    for path in &result.paths {
        for element in path.elements() {
            ops.push(match *element {
                PathEl::MoveTo(value) => Op::M(point(value)),
                PathEl::LineTo(value) => Op::L(point(value)),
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
