//! Immutable native image preparation and generated-pixel adoption.
use crate::document::{ArtworkLocation, ContentSource, Document, Geometry, Object};
use crate::image_tools::{
    self, CropRect, ImageSource, QuarterTurn, StoredImageEdits, ToneSettings,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImageSpec {
    pub crop: Option<CropRect>,
    pub flip_horizontal: bool,
    pub flip_vertical: bool,
    pub quarter_turn: QuarterTurn,
    pub tone: ToneSettings,
}
impl ImageSpec {
    pub fn apply(&self, source: &mut StoredImageEdits) {
        source.crop = self.crop;
        source.flip_horizontal = self.flip_horizontal;
        source.flip_vertical = self.flip_vertical;
        source.quarter_turn = self.quarter_turn;
        source.tone = self.tone;
    }
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ImageAssetRef {
    pub object_id: u64,
    pub content_sha256: String,
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Image preparation cancelled".into())
    } else {
        Ok(())
    }
}
pub fn capture_source(object: &Object) -> Result<StoredImageEdits, String> {
    let Geometry::Image {
        width,
        height,
        rgba,
    } = &object.geometry
    else {
        return Err("Image operation requires raster artwork".into());
    };
    let source = match &object.content_source {
        Some(ContentSource::Image(source)) => source.as_ref().clone(),
        _ => StoredImageEdits::new(
            ImageSource::new(*width, *height, rgba.clone(), object.size)
                .map_err(|e| format!("Native image admission failed: {e:?}"))?,
        ),
    };
    source.validate()?;
    Ok(source)
}
pub fn asset_digest(source: &ImageSource, cancel: &AtomicBool) -> Result<String, String> {
    checkpoint(cancel)?;
    let mut hash = Sha256::new();
    hash.update(b"SparkLineImageSourceV1\0");
    hash.update(source.width.to_le_bytes());
    hash.update(source.height.to_le_bytes());
    for metric in source.physical_mm {
        hash.update(metric.to_bits().to_le_bytes());
    }
    for chunk in source.rgba.chunks(65536) {
        checkpoint(cancel)?;
        hash.update(chunk);
    }
    Ok(format!("{:x}", hash.finalize()))
}
pub fn asset_rows(
    document: &Document,
    query: &str,
    cancel: &AtomicBool,
) -> Result<Vec<serde_json::Value>, String> {
    let query = query.trim().to_lowercase();
    let mut rows = vec![];
    let mut digests = std::collections::HashMap::new();
    for object in &document.objects {
        checkpoint(cancel)?;
        if !matches!(object.geometry, Geometry::Image { .. })
            || !object.name.to_lowercase().contains(&query)
        {
            continue;
        }
        let source = capture_source(object)?;
        let original = &source.original;
        let key = (
            std::sync::Arc::as_ptr(&original.rgba) as usize,
            original.width,
            original.height,
            original.physical_mm[0].to_bits(),
            original.physical_mm[1].to_bits(),
        );
        let digest = if let Some(digest) = digests.get(&key) {
            String::clone(digest)
        } else {
            let digest = asset_digest(original, cancel)?;
            digests.insert(key, digest.clone());
            digest
        };
        rows.push(serde_json::json!({"name":object.name.chars().take(256).collect::<String>(),"reference":ImageAssetRef{object_id:object.id,content_sha256:digest},
            "original_pixels":[source.original.width,source.original.height],"original_physical_mm":source.original.physical_mm,
            "current_size_mm":object.size,"crop":source.crop,"flip_horizontal":source.flip_horizontal,"flip_vertical":source.flip_vertical,"quarter_turn":source.quarter_turn,"tone":source.tone,
            "digest_semantics":"SHA-256 of versioned original dimensions/calibration and RGBA; not a file digest","original_pixels_omitted":true}));
    }
    Ok(rows)
}

/// Same adoption for native Adjust/trace source image and automation. No tone baking.
pub fn adopt_generated(
    object: &mut Object,
    source: StoredImageEdits,
    raw: ImageSource,
) -> Result<(), String> {
    if !matches!(object.geometry, Geometry::Image { .. }) {
        return Err("Image adoption requires raster artwork".into());
    }
    source.validate()?;
    let raw = ImageSource::new(raw.width, raw.height, raw.rgba, raw.physical_mm)
        .map_err(|e| format!("Generated image is invalid: {e:?}"))?;
    let mut pixels = source
        .crop
        .map(|c| [c.width, c.height])
        .unwrap_or([source.original.width, source.original.height]);
    if matches!(
        source.quarter_turn,
        QuarterTurn::Clockwise90 | QuarterTurn::Clockwise270
    ) {
        pixels.swap(0, 1);
    }
    if pixels != [raw.width, raw.height] {
        return Err("Generated image dimensions do not match its editable source".into());
    }
    object.geometry = Geometry::Image {
        width: raw.width,
        height: raw.height,
        rgba: raw.rgba,
    };
    object.node_coupling = None;
    object.size = raw.physical_mm;
    object.content_source = Some(ContentSource::Image(Box::new(source)));
    Ok(())
}
fn generate(
    source: &StoredImageEdits,
    scale: [f64; 2],
    cancel: &AtomicBool,
) -> Result<ImageSource, String> {
    checkpoint(cancel)?;
    let raw = source
        .transformed_source(scale, cancel)
        .map_err(|e| format!("Image transforms failed: {e:?}"))?;
    // Validate the same native working-raster/tone/dither admission; never persist these processed pixels.
    image_tools::process(&raw, &source.tone, cancel)
        .map_err(|e| format!("Image adjustments failed: {e:?}"))?;
    checkpoint(cancel)?;
    Ok(raw)
}
pub fn propose_update(
    document: &Document,
    object_id: u64,
    spec: &ImageSpec,
    cancel: &AtomicBool,
) -> Result<Document, String> {
    checkpoint(cancel)?;
    let object = document
        .objects
        .iter()
        .find(|o| o.id == object_id)
        .ok_or("Image artwork no longer exists")?;
    let mut source = capture_source(object)?;
    let scale = source
        .source_axis_scale_for_placement(object.size)
        .map_err(|e| format!("Image calibration failed: {e:?}"))?;
    spec.apply(&mut source);
    source.validate()?;
    let raw = generate(&source, scale, cancel)?;
    let mut draft = document.clone();
    let object = draft
        .objects
        .iter_mut()
        .find(|o| o.id == object_id)
        .ok_or("Image artwork no longer exists")?;
    adopt_generated(object, source, raw)?;
    draft.validate()?;
    checkpoint(cancel)?;
    Ok(draft)
}
pub struct ImageDestination {
    pub name: String,
    pub location: ArtworkLocation,
    pub layer_id: u64,
    pub origin_mm: [f64; 2],
    pub size_mm: [f64; 2],
}
pub fn propose_create(
    document: &Document,
    asset: &ImageAssetRef,
    spec: &ImageSpec,
    target: &ImageDestination,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    let object = document
        .objects
        .iter()
        .find(|o| o.id == asset.object_id)
        .ok_or("Image asset artwork no longer exists; read image assets again")?;
    let original = capture_source(object)?.original;
    if asset_digest(&original, cancel)? != asset.content_sha256 {
        return Err("Image asset reference changed; read image assets again".into());
    }
    propose_from_source(document, original, spec, target, cancel)
}

pub fn propose_from_source(
    document: &Document,
    original: ImageSource,
    spec: &ImageSpec,
    target: &ImageDestination,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    checkpoint(cancel)?;
    if document.objects.len() >= crate::document::MAX_DOCUMENT_OBJECTS
        || document.next_id.checked_add(1).is_none()
    {
        return Err("Image creation exceeds document capacity".into());
    }
    if target.name.trim().is_empty()
        || target.name.len() > 256
        || target.name.chars().any(char::is_control)
        || target.origin_mm.iter().any(|v| !v.is_finite())
    {
        return Err("Image name or origin is invalid".into());
    }
    let job = document
        .location_job(target.location)
        .ok_or("Image owner does not exist")?;
    let layer = document
        .layers
        .iter()
        .find(|l| l.id == target.layer_id && l.job_id == job)
        .ok_or("Image layer must belong to its owner's Job")?;
    let mut source = StoredImageEdits::new(original);
    spec.apply(&mut source);
    source.validate()?;
    let scale = source
        .source_axis_scale_for_placement(target.size_mm)
        .map_err(|e| format!("Image calibration failed: {e:?}"))?;
    let raw = generate(&source, scale, cancel)?;
    let mut draft = document.clone();
    let id = draft.add(
        &target.name,
        Geometry::Image {
            width: raw.width,
            height: raw.height,
            rgba: raw.rgba.clone(),
        },
        target.origin_mm,
        raw.physical_mm,
    );
    let object = draft
        .objects
        .iter_mut()
        .find(|o| o.id == id)
        .ok_or("Created image identity is missing")?;
    object.layer_id = target.layer_id;
    object.location = target.location;
    object.color = layer.color;
    adopt_generated(object, source, raw)?;
    draft.validate()?;
    checkpoint(cancel)?;
    Ok(super::Proposal {
        document: draft,
        selection: vec![id],
    })
}
