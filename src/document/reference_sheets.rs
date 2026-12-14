use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_REFERENCE_SHEETS: usize = 128;
pub const MAX_REFERENCE_POLYLINES: usize = 16_384;
pub const MAX_REFERENCE_LABELS: usize = 8_192;
pub const MAX_REFERENCE_POINTS: usize = 1_000_000;
pub const MAX_REFERENCE_TEXT_BYTES: usize = 512 * 1024;
const MAX_ID_BYTES: usize = 256;
const MAX_NAME_BYTES: usize = 512;
const MAX_LABEL_BYTES: usize = 4_096;
const MAX_SHEET_DIMENSION_MM: f64 = 10_000.0;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReferencePolyline {
    pub points: Vec<[f64; 2]>,
    pub color: [u8; 3],
    pub width_mm: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReferenceLabel {
    pub position: [f64; 2],
    pub text: String,
    pub height_mm: f64,
    pub color: [u8; 3],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ReferenceSheet {
    pub id: String,
    pub owner_id: String,
    pub name: String,
    pub size_mm: [f64; 2],
    pub polylines: Vec<ReferencePolyline>,
    pub labels: Vec<ReferenceLabel>,
}

pub(crate) fn validate_reference_sheets(sheets: &[ReferenceSheet]) -> Result<(), String> {
    if sheets.len() > MAX_REFERENCE_SHEETS {
        return Err("Reference sheet count exceeds the document limit".into());
    }
    let mut ids = HashSet::new();
    let (mut polyline_count, mut label_count, mut point_count, mut text_bytes) =
        (0usize, 0usize, 0usize, 0usize);
    for sheet in sheets {
        validate_identity("Reference sheet ID", &sheet.id, MAX_ID_BYTES)?;
        validate_identity("Reference sheet owner", &sheet.owner_id, MAX_ID_BYTES)?;
        validate_text("Reference sheet name", &sheet.name, MAX_NAME_BYTES, false)?;
        if !ids.insert(sheet.id.as_str()) {
            return Err("Reference sheet identifiers must be unique".into());
        }
        if !sheet
            .size_mm
            .iter()
            .all(|value| value.is_finite() && *value > 0.0 && *value <= MAX_SHEET_DIMENSION_MM)
        {
            return Err("Reference sheet dimensions are invalid".into());
        }
        polyline_count = polyline_count
            .checked_add(sheet.polylines.len())
            .ok_or("Reference polyline count overflow")?;
        label_count = label_count
            .checked_add(sheet.labels.len())
            .ok_or("Reference label count overflow")?;
        if polyline_count > MAX_REFERENCE_POLYLINES || label_count > MAX_REFERENCE_LABELS {
            return Err("Reference sheet vector or label count exceeds the document limit".into());
        }
        for polyline in &sheet.polylines {
            if polyline.points.len() < 2
                || !polyline.width_mm.is_finite()
                || polyline.width_mm <= 0.0
            {
                return Err("Reference polyline geometry is invalid".into());
            }
            point_count = point_count
                .checked_add(polyline.points.len())
                .ok_or("Reference point count overflow")?;
            if point_count > MAX_REFERENCE_POINTS {
                return Err("Reference point count exceeds the document limit".into());
            }
            for point in &polyline.points {
                validate_position(*point, sheet.size_mm, "Reference polyline point")?;
            }
        }
        for label in &sheet.labels {
            validate_position(label.position, sheet.size_mm, "Reference label position")?;
            validate_text("Reference label", &label.text, MAX_LABEL_BYTES, true)?;
            if !label.height_mm.is_finite() || label.height_mm <= 0.0 {
                return Err("Reference label height is invalid".into());
            }
            text_bytes = text_bytes
                .checked_add(label.text.len())
                .ok_or("Reference text size overflow")?;
            if text_bytes > MAX_REFERENCE_TEXT_BYTES {
                return Err("Reference text exceeds the document limit".into());
            }
        }
    }
    Ok(())
}

fn validate_identity(kind: &str, value: &str, max: usize) -> Result<(), String> {
    if value.trim().is_empty() || value.len() > max || value.chars().any(char::is_control) {
        return Err(format!("{kind} is invalid"));
    }
    Ok(())
}

fn validate_text(kind: &str, value: &str, max: usize, multiline: bool) -> Result<(), String> {
    let forbidden = |character: char| {
        character.is_control() && !(multiline && matches!(character, '\n' | '\t'))
    };
    if value.trim().is_empty() || value.len() > max || value.chars().any(forbidden) {
        return Err(format!("{kind} is invalid"));
    }
    Ok(())
}

fn validate_position(position: [f64; 2], size: [f64; 2], kind: &str) -> Result<(), String> {
    if !position.iter().all(|value| value.is_finite())
        || position[0] < 0.0
        || position[1] < 0.0
        || position[0] > size[0]
        || position[1] > size[1]
    {
        return Err(format!("{kind} is outside its sheet"));
    }
    Ok(())
}
