//! Native editable text-path preparation shared by sidebar and automation.
use crate::document::{
    ContentSource, Document, Geometry, Object, Op, TextOnPathSource, TextSource,
};
use crate::text_on_path::{self, PathAlignment, PathTextFont, TextPathLayout, TextPathOptions};
use kurbo::{BezPath, PathEl, Shape};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TextPathSpec {
    pub alignment: PathAlignment,
    pub start_offset_mm: f64,
    pub baseline_offset_mm: f64,
    pub extra_spacing_mm: f64,
    pub reverse_path: bool,
    pub use_kerning: bool,
    pub tolerance_mm: f64,
}
impl TextPathSpec {
    pub fn apply(&self, source: &mut TextOnPathSource) {
        source.alignment = match self.alignment {
            PathAlignment::Start => 0,
            PathAlignment::Center => 1,
            PathAlignment::End => 2,
        };
        source.start_offset_mm = self.start_offset_mm;
        source.baseline_offset_mm = self.baseline_offset_mm;
        source.extra_spacing_mm = self.extra_spacing_mm;
        source.reverse_path = self.reverse_path;
        source.use_kerning = self.use_kerning;
        source.tolerance_mm = self.tolerance_mm;
    }
}
fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Text-on-path operation cancelled".into())
    } else {
        Ok(())
    }
}

pub fn guide_eligible(document: &Document, text: &Object, guide: &Object) -> bool {
    guide.id != text.id && guide.location == text.location && guide_candidate(document, guide)
}

pub fn guide_candidate(document: &Document, guide: &Object) -> bool {
    document.artwork_visible(guide)
        && !matches!(guide.geometry, Geometry::Image { .. })
        && !matches!(
            guide.content_source,
            Some(ContentSource::Text(_) | ContentSource::TextOnPath(_))
        )
        && crate::reference_points::reference_point(guide).is_none()
        && !document
            .linked_artwork
            .iter()
            .any(|link| link.endpoint_ids().contains(&guide.id))
}

pub struct GuideSnapshot {
    pub ops: Vec<Op>,
    pub origin: [f64; 2],
    pub size: [f64; 2],
}
pub fn snapshot_path(path: &BezPath) -> Result<GuideSnapshot, String> {
    crate::geometry_services::validate_path(path).map_err(|error| error.to_string())?;
    if path
        .elements()
        .iter()
        .filter(|e| matches!(e, PathEl::MoveTo(_)))
        .count()
        != 1
        || path.segments().next().is_none()
    {
        return Err("Text on path requires one nondegenerate guide".into());
    }
    let bounds = path.bounding_box();
    let size = [bounds.width().max(1e-9), bounds.height().max(1e-9)];
    let normalize = |p: kurbo::Point| [(p.x - bounds.x0) / size[0], (p.y - bounds.y0) / size[1]];
    let ops = path
        .elements()
        .iter()
        .map(|e| match *e {
            PathEl::MoveTo(p) => Op::M(normalize(p)),
            PathEl::LineTo(p) => Op::L(normalize(p)),
            PathEl::QuadTo(c, p) => Op::Q(normalize(c), normalize(p)),
            PathEl::CurveTo(a, b, p) => Op::C(normalize(a), normalize(b), normalize(p)),
            PathEl::ClosePath => Op::Z,
        })
        .collect();
    Ok(GuideSnapshot {
        ops,
        origin: [bounds.x0, bounds.y0],
        size,
    })
}

pub fn attach_source(
    document: &Document,
    object_id: u64,
    guide_id: u64,
    spec: &TextPathSpec,
    cancel: &AtomicBool,
) -> Result<TextOnPathSource, String> {
    checkpoint(cancel)?;
    let object = document
        .objects
        .iter()
        .find(|o| o.id == object_id)
        .ok_or("Text artwork no longer exists")?;
    let guide = document
        .objects
        .iter()
        .find(|o| o.id == guide_id)
        .ok_or("Guide artwork no longer exists")?;
    if !document.artwork_visible(object) || !guide_eligible(document, object, guide) {
        return Err(
            "Text attachment requires visible text and an eligible same-owner vector guide".into(),
        );
    }
    let (text, anchor, source_text_id) = match &object.content_source {
        Some(ContentSource::Text(text)) => (text.clone(), object.origin, Some(object.id)),
        Some(ContentSource::TextOnPath(source)) => (
            source.text.clone(),
            source.text_anchor.unwrap_or(object.origin),
            source.source_text_id,
        ),
        _ => return Err("Text attachment requires editable Text or TextOnPath artwork".into()),
    };
    let path = object.placement.inverse()?.map_path(guide.path());
    let snapshot = snapshot_path(&path)?;
    let mut source = TextOnPathSource {
        text,
        text_anchor: Some(anchor),
        path_ops: snapshot.ops,
        path_origin: snapshot.origin,
        path_size: snapshot.size,
        source_text_id,
        source_path_id: Some(guide.id),
        alignment: 0,
        start_offset_mm: 0.,
        baseline_offset_mm: 0.,
        extra_spacing_mm: 0.,
        reverse_path: false,
        use_kerning: true,
        tolerance_mm: 0.001,
    };
    spec.apply(&mut source);
    source.validate()?;
    checkpoint(cancel)?;
    Ok(source)
}

pub fn layout(source: &TextOnPathSource, cancel: &AtomicBool) -> Result<TextPathLayout, String> {
    checkpoint(cancel)?;
    source.validate()?;
    let guide = Geometry::Path {
        ops: source.path_ops.clone(),
    }
    .path(source.path_origin, source.path_size);
    let options = TextPathOptions {
        height_mm: source.text.height_mm,
        letter_spacing_mm: source.text.letter_spacing_mm + source.extra_spacing_mm,
        alignment: match source.alignment {
            1 => PathAlignment::Center,
            2 => PathAlignment::End,
            _ => PathAlignment::Start,
        },
        start_offset_mm: source.start_offset_mm,
        baseline_offset_mm: source.baseline_offset_mm,
        reverse_path: source.reverse_path,
        use_kerning: source.use_kerning,
        tolerance_mm: source.tolerance_mm,
        uppercase: source.text.uppercase,
    };
    if source.text.monoline {
        let font = crate::text::parse_single_line_font(&source.text.font_data)
            .map_err(|e| e.to_string())?;
        text_on_path::layout_text_on_path_cancellable(
            PathTextFont::SingleLine(&font),
            &source.text.content,
            &guide,
            options,
            cancel,
        )
    } else {
        text_on_path::layout_text_on_path_cancellable(
            PathTextFont::Outline {
                bytes: &source.text.font_data,
                face_index: source.text.face_index,
            },
            &source.text.content,
            &guide,
            options,
            cancel,
        )
    }
    .map_err(|e| e.to_string())
}

pub fn detached_source(object: &Object) -> Result<(TextSource, [f64; 2]), String> {
    let Some(ContentSource::TextOnPath(source)) = &object.content_source else {
        return Err("Detach requires editable TextOnPath artwork".into());
    };
    let mut text = source.text.clone();
    text.bend_angle_degrees = 0.;
    Ok((text, source.text_anchor.unwrap_or(object.origin)))
}

/// Adopt an already prepared local path; retain stable identity, pose, ownership and name.
pub fn propose_generated(
    document: &Document,
    object_id: u64,
    source: ContentSource,
    path: BezPath,
    cancel: &AtomicBool,
) -> Result<Document, String> {
    checkpoint(cancel)?;
    source.validate()?;
    if !matches!(
        source,
        ContentSource::Text(_) | ContentSource::TextOnPath(_)
    ) {
        return Err("Expected editable text source".into());
    }
    let mut draft = document.clone();
    let object = draft
        .objects
        .iter_mut()
        .find(|o| o.id == object_id)
        .ok_or("Text artwork no longer exists")?;
    if !matches!(
        object.content_source,
        Some(ContentSource::Text(_) | ContentSource::TextOnPath(_))
    ) {
        return Err("Expected editable text artwork".into());
    }
    super::replace_local_path(object, path)?;
    object.content_source = Some(source);
    draft.validate()?;
    checkpoint(cancel)?;
    Ok(draft)
}
