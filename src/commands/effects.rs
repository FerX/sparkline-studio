//! Shared evaluation and adoption of nondestructive effect stacks in object-local mm.
use crate::document::{ContentSource, Document, EffectSource, Geometry, MAX_PATH_OPERATIONS};
use crate::effects::{self, EffectChain, EffectError, EffectProposal};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug)]
pub enum AdoptionError {
    Preparation(String),
    Validation(String),
    PathCapacity { operations: usize, maximum: usize },
}
impl std::fmt::Display for AdoptionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Preparation(message) | Self::Validation(message) => f.write_str(message),
            Self::PathCapacity { operations, maximum } => write!(
                f,
                "The effect produced {operations} path elements, exceeding the per-object limit of {maximum}"
            ),
        }
    }
}

pub(crate) fn check_path_capacity(path: &kurbo::BezPath) -> Result<(), AdoptionError> {
    let operations = path.elements().len();
    if operations > MAX_PATH_OPERATIONS {
        return Err(AdoptionError::PathCapacity {
            operations,
            maximum: MAX_PATH_OPERATIONS,
        });
    }
    Ok(())
}

pub(crate) fn evaluate_for_object(
    source: &kurbo::BezPath,
    chain: &EffectChain,
    cancel: &AtomicBool,
) -> Result<EffectProposal, EffectError> {
    effects::evaluate_with_path_limit(
        std::slice::from_ref(source),
        chain,
        cancel,
        MAX_PATH_OPERATIONS,
    )
}

pub fn adopt(
    source: &Document,
    object_id: u64,
    definition: EffectSource,
    local_path: kurbo::BezPath,
    cancel: &AtomicBool,
) -> Result<super::Proposal, AdoptionError> {
    let checkpoint = || {
        if cancel.load(Ordering::Acquire) {
            Err(AdoptionError::Preparation(
                "Effect adoption cancelled".into(),
            ))
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    check_path_capacity(&local_path)?;
    definition.validate().map_err(AdoptionError::Validation)?;
    let mut draft = source.clone();
    let object = draft
        .objects
        .iter_mut()
        .find(|object| object.id == object_id)
        .ok_or_else(|| AdoptionError::Preparation("Effect source no longer exists".into()))?;
    if matches!(object.geometry, Geometry::Image { .. }) {
        return Err(AdoptionError::Preparation(
            "Vectorize the raster before applying vector effects".into(),
        ));
    }
    super::replace_local_path(object, local_path).map_err(AdoptionError::Preparation)?;
    object.content_source = if definition.stages.is_empty() {
        definition
            .source_content
            .map(|source| *source)
            .or_else(|| definition.source_text.map(ContentSource::Text))
    } else {
        Some(ContentSource::Effects(Box::new(definition)))
    };
    checkpoint()?;
    draft.validate().map_err(AdoptionError::Validation)?;
    checkpoint()?;
    Ok(super::Proposal {
        document: draft,
        selection: vec![object_id],
    })
}

/// Capture the native immutable base; repeated effect updates never bake prior output.
pub fn definition(object: &crate::document::Object) -> Result<EffectSource, String> {
    if matches!(object.geometry, Geometry::Image { .. }) {
        return Err("Vectorize the raster before applying vector effects".into());
    }
    if let Some(ContentSource::Effects(source)) = &object.content_source {
        return Ok((**source).clone());
    }
    if matches!(object.content_source, Some(ContentSource::Image(_))) {
        return Err("Vector effects cannot own an image source".into());
    }
    let source_text = match &object.content_source {
        Some(ContentSource::Text(text)) => Some(text.clone()),
        _ => None,
    };
    Ok(EffectSource {
        enabled: true,
        source_geometry: object.geometry.clone(),
        source_origin: object.origin,
        source_size: object.size,
        source_text,
        source_content: object.content_source.clone().map(Box::new),
        stages: vec![],
        tolerance_mm: 0.01,
    })
}

pub struct Snapshot {
    pub version: String,
    pub definition: EffectSource,
    pub requires_unlink: bool,
    pub source_frame_mm: [f64; 4],
}
pub fn snapshot(
    document: &Document,
    object_id: u64,
    cancel: &AtomicBool,
) -> Result<Snapshot, String> {
    use sha2::{Digest, Sha256};
    if cancel.load(Ordering::Acquire) {
        return Err("Effect read cancelled".into());
    }
    let object = document
        .objects
        .iter()
        .find(|object| object.id == object_id)
        .ok_or("Effect source no longer exists")?;
    let definition = definition(object)?;
    let base = definition
        .source_geometry
        .path(definition.source_origin, definition.source_size);
    use kurbo::Shape;
    let frame =
        crate::effects::Frame::covering_bounds(base.bounding_box(), definition.tolerance_mm)
            .map_err(|_| "Effects need source artwork with at least one finite drawable segment")?;
    let object_hash = crate::variable_text::object_fingerprint_cancel(object, cancel)
        .map_err(|error| error.to_string())?;
    let link = document
        .linked_artwork
        .iter()
        .find(|link| link.output_id == object_id);
    let mut hash = Sha256::new();
    hash.update(b"sparkline-effects-source-v1");
    hash.update(object_hash);
    hash.update(
        serde_json::to_vec(&link.map(|link| link.id)).map_err(|_| "Invalid effect linkage")?,
    );
    Ok(Snapshot {
        version: format!("{:x}", hash.finalize()),
        definition,
        requires_unlink: link.is_some(),
        source_frame_mm: [frame.x, frame.y, frame.width, frame.height],
    })
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateSpec {
    pub enabled: bool,
    pub tolerance_mm: f64,
    pub stages: Vec<crate::effect_stack::StoredStage>,
}

pub fn update(
    document: &Document,
    object_id: u64,
    expected_version: &str,
    spec: &UpdateSpec,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    let snapshot = snapshot(document, object_id, cancel)?;
    if snapshot.version != expected_version {
        return Err("Effect source changed; read fresh effects before updating".into());
    }
    if snapshot.requires_unlink {
        return Err("Unlink generated artwork explicitly before updating effects".into());
    }
    let mut definition = snapshot.definition;
    definition.enabled = spec.enabled;
    definition.tolerance_mm = spec.tolerance_mm;
    definition.stages = spec.stages.clone();
    definition.validate()?;
    let active = if definition.enabled {
        definition.stages.as_slice()
    } else {
        &[]
    };
    let chain = crate::effect_stack::to_chain(active, definition.tolerance_mm)?;
    let original = definition
        .source_geometry
        .path(definition.source_origin, definition.source_size);
    let result = evaluate_for_object(&original, &chain, cancel)
        .map_err(|error| crate::effect_stack::describe_error(&error))?;
    if result.paths.len() != 1 {
        return Err("Effect evaluation did not return one complete source path".into());
    }
    let path = result
        .paths
        .into_iter()
        .next()
        .ok_or("Effect result is empty")?;
    adopt(document, object_id, definition, path, cancel).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_effect_adoption_never_changes_original_or_unrelated_artwork() {
        let mut source = Document::default();
        let id = source.add("Source", Geometry::Rectangle, [10., 20.], [30., 40.]);
        source.add("Peer", Geometry::Rectangle, [70., 20.], [10., 10.]);
        let definition = EffectSource {
            enabled: true,
            source_geometry: source.objects[0].geometry.clone(),
            source_origin: source.objects[0].origin,
            source_size: source.objects[0].size,
            source_text: None,
            source_content: None,
            stages: vec![],
            tolerance_mm: 0.01,
        };
        let original = source.clone();
        let path = source.objects[0].local_path();
        assert!(adopt(
            &source,
            id,
            definition.clone(),
            path.clone(),
            &AtomicBool::new(true)
        )
        .is_err());
        assert!(adopt(
            &source,
            u64::MAX,
            definition.clone(),
            path,
            &AtomicBool::new(false)
        )
        .is_err());
        assert!(adopt(
            &source,
            id,
            definition,
            kurbo::BezPath::new(),
            &AtomicBool::new(false)
        )
        .is_err());
        assert_eq!(source, original);
    }
}
