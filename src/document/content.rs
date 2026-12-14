use serde::{Deserialize, Serialize};
use std::sync::Arc;

const MAX_FONT_BYTES: usize = 16 * 1024 * 1024;
const MAX_TEXT_SCALARS: usize = 4_096;
const MAX_TEXT_LINES: usize = 128;
const MAX_TEXT_METRIC_MM: f64 = 10_000.;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub enum ContentSource {
    Text(TextSource),
    TextOnPath(Box<TextOnPathSource>),
    Effects(Box<EffectSource>),
    Image(Box<crate::image_tools::StoredImageEdits>),
    Code(Box<crate::generators::StoredCode>),
    Symbol(Box<crate::symbols::StoredSymbol>),
    Drawing(Box<crate::drawing::DrawingSource>),
}

impl ContentSource {
    pub(crate) fn validate(&self) -> Result<(), String> {
        match self {
            Self::Text(source) => source.validate(),
            Self::TextOnPath(source) => source.validate(),
            Self::Effects(source) => source.validate(),
            Self::Image(source) => source.validate().map_err(|e| e.to_string()),
            Self::Code(source) => source.validate().map_err(|e| e.to_string()),
            Self::Symbol(source) => source.validate(),
            Self::Drawing(source) => source.validate().map_err(|error| error.to_string()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TextSource {
    pub content: String,
    pub font_family: String,
    #[serde(default = "default_font_style")]
    pub font_style: String,
    #[serde(default = "default_font_weight")]
    pub font_weight: u16,
    #[serde(default)]
    pub italic: bool,
    #[serde(default)]
    pub welded: bool,
    #[serde(default)]
    pub bend_angle_degrees: f64,
    pub font_data: Arc<Vec<u8>>,
    pub face_index: u32,
    pub monoline: bool,
    pub height_mm: f64,
    pub line_height_mm: f64,
    pub letter_spacing_mm: f64,
    pub horizontal_align: u8,
    pub vertical_align: u8,
    pub uppercase: bool,
}

impl TextSource {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.content.chars().count() > MAX_TEXT_SCALARS {
            return Err("Text content exceeds 4,096 Unicode scalars".into());
        }
        if self.content.split('\n').count() > MAX_TEXT_LINES {
            return Err("Text content exceeds 128 lines".into());
        }
        if self.font_style.trim().is_empty()
            || !(1..=1000).contains(&self.font_weight)
            || !self.bend_angle_degrees.is_finite()
            || !(-300.0..=300.0).contains(&self.bend_angle_degrees)
            || (self.monoline && (self.welded || self.bend_angle_degrees != 0.0))
        {
            return Err("Invalid text style or curvature settings".into());
        }
        if self.font_family.trim().is_empty() {
            return Err("Text font family cannot be empty".into());
        }
        if self.font_data.is_empty() || self.font_data.len() > MAX_FONT_BYTES {
            return Err("Embedded font must contain at most 16 MiB".into());
        }
        if !valid_positive_metric(self.height_mm) || !valid_positive_metric(self.line_height_mm) {
            return Err("Text height and line height must be finite and positive".into());
        }
        if !self.letter_spacing_mm.is_finite() || self.letter_spacing_mm.abs() > MAX_TEXT_METRIC_MM
        {
            return Err("Text letter spacing must be finite and within 10,000 mm".into());
        }
        if self.horizontal_align > 2 || self.vertical_align > 2 {
            return Err("Text alignment value is unsupported".into());
        }
        Ok(())
    }
}

fn valid_positive_metric(value: f64) -> bool {
    value.is_finite() && value > 0. && value <= MAX_TEXT_METRIC_MM
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct EffectSource {
    #[serde(default = "default_effects_enabled")]
    pub enabled: bool,
    pub source_geometry: crate::geometry::Geometry,
    pub source_origin: [f64; 2],
    pub source_size: [f64; 2],
    pub source_text: Option<TextSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_content: Option<Box<ContentSource>>,
    pub stages: Vec<crate::effect_stack::StoredStage>,
    pub tolerance_mm: f64,
}
fn default_effects_enabled() -> bool {
    true
}

impl EffectSource {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self
            .source_origin
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 100_000.)
            || self
                .source_size
                .iter()
                .any(|v| !v.is_finite() || *v <= 0. || *v > 10_000.)
        {
            return Err("Invalid effect source coordinates".into());
        }
        if matches!(
            self.source_geometry,
            crate::geometry::Geometry::Image { .. }
        ) {
            return Err("Vector effects cannot own a raster source".into());
        }
        let path = self
            .source_geometry
            .path(self.source_origin, self.source_size);
        if path.elements().len() > 100_000 {
            return Err("Effect source exceeds path budget".into());
        }
        crate::geometry_services::validate_path(&path).map_err(|e| e.to_string())?;
        if let Some(content) = &self.source_content {
            if matches!(
                content.as_ref(),
                ContentSource::Effects(_) | ContentSource::Image(_)
            ) {
                return Err("Effect source cannot recursively own effects or images".into());
            }
            content.validate()?;
        }
        if let Some(text) = &self.source_text {
            text.validate()?;
        }
        crate::effect_stack::to_chain(&self.stages, self.tolerance_mm)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TextOnPathSource {
    pub text: TextSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_anchor: Option<[f64; 2]>,
    pub path_ops: Vec<crate::document::Op>,
    pub path_origin: [f64; 2],
    pub path_size: [f64; 2],
    pub source_text_id: Option<u64>,
    pub source_path_id: Option<u64>,
    pub alignment: u8,
    pub start_offset_mm: f64,
    pub baseline_offset_mm: f64,
    pub extra_spacing_mm: f64,
    pub reverse_path: bool,
    #[serde(
        default = "default_text_kerning",
        skip_serializing_if = "text_kerning_is_default"
    )]
    pub use_kerning: bool,
    pub tolerance_mm: f64,
}
impl TextOnPathSource {
    pub(crate) fn validate(&self) -> Result<(), String> {
        self.text.validate()?;
        if self.text_anchor.is_some_and(|anchor| {
            anchor
                .iter()
                .any(|value| !value.is_finite() || value.abs() > 100_000.)
        }) || self.text.content.contains(['\n', '\r'])
            || self.path_ops.len() > 100_000
            || self.alignment > 2
            || !self.start_offset_mm.is_finite()
            || !self.baseline_offset_mm.is_finite()
            || !self.extra_spacing_mm.is_finite()
            || !self.tolerance_mm.is_finite()
            || !(1e-6..=10.).contains(&self.tolerance_mm)
            || self
                .path_origin
                .iter()
                .any(|v| !v.is_finite() || v.abs() > 100_000.)
            || self
                .path_size
                .iter()
                .any(|v| !v.is_finite() || *v <= 0. || *v > 100_000.)
        {
            return Err("Invalid text-on-path source settings".into());
        }
        let path = crate::geometry::Geometry::Path {
            ops: self.path_ops.clone(),
        }
        .path(self.path_origin, self.path_size);
        crate::geometry_services::validate_path(&path).map_err(|e| e.to_string())?;
        if path
            .elements()
            .iter()
            .filter(|el| matches!(el, kurbo::PathEl::MoveTo(_)))
            .count()
            != 1
            || path.segments().next().is_none()
        {
            return Err("Text on path requires one nondegenerate guide".into());
        }
        Ok(())
    }
}

fn default_text_kerning() -> bool {
    true
}
fn text_kerning_is_default(value: &bool) -> bool {
    *value
}

fn default_font_style() -> String {
    "Regular".into()
}
fn default_font_weight() -> u16 {
    400
}
