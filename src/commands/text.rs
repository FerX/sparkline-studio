//! Editable native typography; font bytes remain host-owned immutable assets.
use crate::document::{ArtworkLocation, ContentSource, Document, Geometry, TextSource};
use crate::text::{
    self, BundledSingleLineFont, HorizontalAlign, SingleLineOptions, TextLayout, TextOptions,
    VerticalAlign,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, OnceLock,
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TextFont {
    System {
        content_sha256: String,
        face_index: u32,
    },
    BundledOutline,
    BundledSingleLine {
        family: String,
    },
    DocumentText {
        object_id: u64,
        content_sha256: String,
        face_index: u32,
        monoline: bool,
    },
    Current,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextSpec {
    pub content: String,
    pub font: TextFont,
    pub height_mm: f64,
    pub line_height_mm: f64,
    pub letter_spacing_mm: f64,
    pub horizontal_align: HorizontalAlign,
    pub vertical_align: VerticalAlign,
    pub uppercase: bool,
    pub welded: bool,
    pub bend_angle_degrees: f64,
}

pub enum TextTarget {
    Create {
        name: String,
        location: ArtworkLocation,
        layer_id: u64,
        origin_mm: [f64; 2],
    },
    Update {
        object_id: u64,
    },
}

pub fn font_digest(bytes: &[u8], cancel: &AtomicBool) -> Result<String, String> {
    let mut hasher = Sha256::new();
    for chunk in bytes.chunks(65536) {
        checkpoint(cancel)?;
        hasher.update(chunk);
    }
    Ok(format!("{:x}", hasher.finalize()))
}
fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Text operation cancelled".into())
    } else {
        Ok(())
    }
}

pub fn resolve_source(
    document: &Document,
    spec: &TextSpec,
    existing: Option<&TextSource>,
    cancel: &AtomicBool,
    fonts: Option<&crate::font_catalog::FontCatalog>,
) -> Result<TextSource, String> {
    checkpoint(cancel)?;
    let (family, style, weight, italic, bytes, face_index, monoline) = match &spec.font {
        TextFont::System {
            content_sha256,
            face_index,
        } => {
            let catalog = fonts.ok_or("Read system fonts before selecting a system face")?;
            let entry = catalog
                .entries()
                .iter()
                .find(|entry| {
                    entry.id.content_sha256() == *content_sha256 && entry.face_index == *face_index
                })
                .ok_or("System font reference is not in the admitted catalog; read fonts again")?;
            let loaded = catalog
                .load_cancellable(entry.id, cancel)
                .map_err(|_| "System font could not be adopted; read fonts again")?;
            (
                entry.family.clone(),
                entry.style_name.clone(),
                entry.weight,
                entry.style != crate::font_catalog::FontStyle::Normal,
                loaded.bytes,
                loaded.face_index,
                false,
            )
        }
        TextFont::BundledOutline => {
            static ROBOTO: OnceLock<Arc<Vec<u8>>> = OnceLock::new();
            (
                "Roboto".into(),
                "Regular".into(),
                400,
                false,
                Arc::clone(ROBOTO.get_or_init(|| {
                    Arc::new(include_bytes!("../../assets/fonts/text/Roboto-Regular.ttf").to_vec())
                })),
                0,
                false,
            )
        }
        TextFont::BundledSingleLine { family } => {
            let font = BundledSingleLineFont::ALL
                .into_iter()
                .find(|f| f.family() == family)
                .ok_or("Unknown bundled single-line font; read fonts first")?;
            (
                family.clone(),
                "Regular".into(),
                400,
                false,
                Arc::new(font.bytes().to_vec()),
                0,
                true,
            )
        }
        TextFont::DocumentText {
            object_id,
            content_sha256,
            face_index,
            monoline,
        } => {
            let source = document
                .objects
                .iter()
                .find(|o| o.id == *object_id)
                .and_then(|o| match &o.content_source {
                    Some(ContentSource::Text(source)) => Some(source),
                    Some(ContentSource::TextOnPath(source)) => Some(&source.text),
                    _ => None,
                })
                .ok_or("Font reference requires existing editable Text artwork")?;
            if font_digest(&source.font_data, cancel)? != *content_sha256
                || source.face_index != *face_index
                || source.monoline != *monoline
            {
                return Err("Document font changed; read fonts again".into());
            }
            font_parts(source)
        }
        TextFont::Current => {
            font_parts(existing.ok_or("Current font is valid only when updating Text artwork")?)
        }
    };
    let source = TextSource {
        content: spec.content.clone(),
        font_family: family,
        font_style: style,
        font_weight: weight,
        italic,
        welded: spec.welded,
        bend_angle_degrees: spec.bend_angle_degrees,
        font_data: bytes,
        face_index,
        monoline,
        height_mm: spec.height_mm,
        line_height_mm: spec.line_height_mm,
        letter_spacing_mm: spec.letter_spacing_mm,
        horizontal_align: match spec.horizontal_align {
            HorizontalAlign::Left => 0,
            HorizontalAlign::Center => 1,
            HorizontalAlign::Right => 2,
        },
        vertical_align: match spec.vertical_align {
            VerticalAlign::Bottom => 0,
            VerticalAlign::Middle => 1,
            VerticalAlign::Top => 2,
        },
        uppercase: spec.uppercase,
    };
    source.validate()?;
    Ok(source)
}

type FontParts = (String, String, u16, bool, Arc<Vec<u8>>, u32, bool);
fn font_parts(source: &TextSource) -> FontParts {
    (
        source.font_family.clone(),
        source.font_style.clone(),
        source.font_weight,
        source.italic,
        Arc::clone(&source.font_data),
        source.face_index,
        source.monoline,
    )
}

pub fn layout(source: &TextSource, cancel: &AtomicBool) -> Result<TextLayout, String> {
    checkpoint(cancel)?;
    source.validate()?;
    let options = TextOptions {
        height_mm: source.height_mm,
        line_height_mm: source.line_height_mm,
        letter_spacing_mm: source.letter_spacing_mm,
        horizontal_align: match source.horizontal_align {
            0 => HorizontalAlign::Left,
            1 => HorizontalAlign::Center,
            _ => HorizontalAlign::Right,
        },
        vertical_align: match source.vertical_align {
            0 => VerticalAlign::Bottom,
            1 => VerticalAlign::Middle,
            _ => VerticalAlign::Top,
        },
        uppercase: source.uppercase,
        welded: source.welded,
        bend_angle_degrees: source.bend_angle_degrees,
    };
    let result = if source.monoline {
        let font = text::parse_single_line_font(&source.font_data).map_err(|e| e.to_string())?;
        text::layout_single_line_cancellable(
            &font,
            &source.content,
            SingleLineOptions {
                text: options,
                connect_touching_glyphs: true,
            },
            cancel,
        )
    } else {
        text::layout_outline_cancellable(
            &source.font_data,
            source.face_index,
            &source.content,
            options,
            cancel,
        )
    }
    .map_err(|e| e.to_string())?;
    checkpoint(cancel)?;
    Ok(result)
}

pub fn place_layout(layout: &TextLayout, origin_mm: [f64; 2]) -> kurbo::BezPath {
    let mut path = layout.path.clone();
    path.apply_affine(kurbo::Affine::translate((
        origin_mm[0] - layout.bounds_mm.x0,
        origin_mm[1] - layout.bounds_mm.y0,
    )));
    path
}

pub fn artwork_name(content: &str) -> String {
    let first = content.lines().next().unwrap_or("");
    if first.trim().is_empty() {
        "Text".into()
    } else {
        first.chars().take(32).collect()
    }
}

/// Native preview paths and AI layout both enter here before canonical publication.
pub fn propose_generated(
    document: &Document,
    source: TextSource,
    path: kurbo::BezPath,
    target: &TextTarget,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    checkpoint(cancel)?;
    source.validate()?;
    let mut draft = document.clone();
    let id = match target {
        TextTarget::Create {
            name,
            location,
            layer_id,
            origin_mm,
        } => {
            if name.trim().is_empty()
                || name.len() > 256
                || name.chars().any(char::is_control)
                || origin_mm.iter().any(|x| !x.is_finite())
            {
                return Err("Text name or origin is invalid".into());
            }
            let job = document
                .location_job(*location)
                .ok_or("Text owner does not exist")?;
            let layer = document
                .layers
                .iter()
                .find(|l| l.id == *layer_id && l.job_id == job)
                .ok_or("Text layer must belong to its owner's Job")?;
            let id = draft.add(name, Geometry::Rectangle, *origin_mm, [1., 1.]);
            let object = draft
                .objects
                .iter_mut()
                .find(|o| o.id == id)
                .ok_or("Text identity was not created")?;
            object.location = *location;
            object.layer_id = *layer_id;
            object.color = layer.color;
            super::replace_path(object, path)?;
            id
        }
        TextTarget::Update { object_id } => {
            let object = draft
                .objects
                .iter_mut()
                .find(|o| o.id == *object_id)
                .ok_or("Text artwork no longer exists")?;
            let Some(ContentSource::Text(previous)) = &object.content_source else {
                return Err("Text update requires editable Text artwork".into());
            };
            let follows_content = object.name == artwork_name(&previous.content);
            super::replace_local_path(object, path)?;
            if follows_content {
                object.name = artwork_name(&source.content)
            }
            *object_id
        }
    };
    draft
        .objects
        .iter_mut()
        .find(|o| o.id == id)
        .ok_or("Text identity is missing")?
        .content_source = Some(ContentSource::Text(source));
    draft.validate()?;
    checkpoint(cancel)?;
    Ok(super::Proposal {
        document: draft,
        selection: vec![id],
    })
}

/// Admitted bundled/embedded metadata only; system enumeration belongs to the
/// explicit cancellable catalog adapter, never implicit filesystem access here.
pub fn font_rows(
    document: &Document,
    query: &str,
    cancel: &AtomicBool,
) -> Result<Vec<serde_json::Value>, String> {
    use serde_json::json;
    let query = query.trim().to_lowercase();
    let mut rows = vec![];
    if "roboto regular".contains(&query) {
        rows.push(json!({"family":"Roboto","style":"Regular","weight":400,"monoline":false,"origin":"bundled","reference":TextFont::BundledOutline}));
    }
    for font in BundledSingleLineFont::ALL {
        checkpoint(cancel)?;
        if font.family().to_lowercase().contains(&query) {
            rows.push(json!({"family":font.family(),"style":"Regular","weight":400,"monoline":true,"origin":"bundled","reference":TextFont::BundledSingleLine {family:font.family().into()}}));
        }
    }
    let mut digests = std::collections::HashMap::new();
    let mut seen = std::collections::BTreeSet::new();
    for object in &document.objects {
        checkpoint(cancel)?;
        let source = match &object.content_source {
            Some(ContentSource::Text(source)) => source,
            Some(ContentSource::TextOnPath(source)) => &source.text,
            _ => continue,
        };
        if !format!("{} {}", source.font_family, source.font_style)
            .to_lowercase()
            .contains(&query)
        {
            continue;
        }
        let key = Arc::as_ptr(&source.font_data) as usize;
        let digest = if let Some(digest) = digests.get(&key) {
            String::clone(digest)
        } else {
            let digest = font_digest(&source.font_data, cancel)?;
            digests.insert(key, digest.clone());
            digest
        };
        if !seen.insert((digest.clone(), source.face_index, source.monoline)) {
            continue;
        }
        rows.push(json!({"family":source.font_family.chars().take(256).collect::<String>(),"style":source.font_style.chars().take(128).collect::<String>(),"weight":source.font_weight,"monoline":source.monoline,"origin":"document","reference":TextFont::DocumentText {object_id:object.id,content_sha256:digest,face_index:source.face_index,monoline:source.monoline}}));
    }
    Ok(rows)
}

/// Merge only metadata from a host-admitted immutable catalog snapshot.
pub fn font_rows_with_system(
    document: &Document,
    query: &str,
    cancel: &AtomicBool,
    fonts: Option<&crate::font_catalog::FontCatalog>,
) -> Result<Vec<serde_json::Value>, String> {
    let mut rows = font_rows(document, query, cancel)?;
    if let Some(catalog) = fonts {
        let query = query.trim().to_lowercase();
        for entry in catalog.entries() {
            checkpoint(cancel)?;
            if !format!("{} {}", entry.family, entry.style_name)
                .to_lowercase()
                .contains(&query)
            {
                continue;
            }
            rows.push(serde_json::json!({"family":entry.family.chars().take(256).collect::<String>(),"style":entry.style_name.chars().take(128).collect::<String>(),"weight":entry.weight,"monoline":false,"origin":"system","reference":TextFont::System {content_sha256:entry.id.content_sha256(),face_index:entry.face_index}}));
        }
    }
    Ok(rows)
}
