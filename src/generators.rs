//! Pure, cancellable generators for editable QR Code and Code 128 artwork.

use barcoders::sym::code128::Code128;
use kurbo::{BezPath, Point, Shape};
use qrcodegen::{QrCode, QrCodeEcc, QrSegment, Version};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

const CODE_SCHEMA: u32 = 1;
const MAX_CONTENT_BYTES: usize = 4096;
const MAX_BOUNDARY_EDGES: usize = 1_000_000;
const MIN_MODULE_MM: f64 = 0.001;
const MAX_METRIC_MM: f64 = 10_000.0;
const CAPTION_FONT: &[u8] = include_bytes!("../assets/fonts/text/Roboto-Regular.ttf");

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeKind {
    Qr,
    Code128,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeSizing {
    OverallWidthMm(f64),
    ModuleWidthMm(f64),
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QrCorrection {
    Low,
    #[default]
    Medium,
    Quartile,
    High,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct QrSettings {
    pub correction: QrCorrection,
    /// None selects the smallest standard Model 2 version which fits.
    pub version: Option<u8>,
    pub quiet_modules: u8,
}

impl Default for QrSettings {
    fn default() -> Self {
        Self {
            correction: QrCorrection::Medium,
            version: None,
            quiet_modules: 4,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LinearSettings {
    pub bar_height_mm: f64,
    pub quiet_modules: u8,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CaptionSettings {
    pub enabled: bool,
    pub use_payload: bool,
    pub text: String,
    pub height_mm: f64,
    /// Explicit bundled face identity. External font discovery is not implicit.
    pub font_family: String,
}

impl Default for CaptionSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            use_payload: false,
            text: String::new(),
            height_mm: 3.0,
            font_family: "Roboto".into(),
        }
    }
}

impl Default for LinearSettings {
    fn default() -> Self {
        Self {
            bar_height_mm: 15.0,
            quiet_modules: 10,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoredCode {
    pub schema: u32,
    pub kind: CodeKind,
    pub content: String,
    pub sizing: CodeSizing,
    pub qr: QrSettings,
    pub linear: LinearSettings,
    #[serde(default)]
    pub caption: CaptionSettings,
}

impl StoredCode {
    pub fn qr(content: impl Into<String>) -> Self {
        Self {
            schema: CODE_SCHEMA,
            kind: CodeKind::Qr,
            content: content.into(),
            sizing: CodeSizing::OverallWidthMm(30.0),
            qr: QrSettings::default(),
            linear: LinearSettings::default(),
            caption: CaptionSettings::default(),
        }
    }

    pub fn code128(content: impl Into<String>) -> Self {
        Self {
            schema: CODE_SCHEMA,
            kind: CodeKind::Code128,
            content: content.into(),
            sizing: CodeSizing::OverallWidthMm(50.0),
            qr: QrSettings::default(),
            linear: LinearSettings::default(),
            caption: CaptionSettings::default(),
        }
    }

    pub fn validate(&self) -> Result<(), CodeError> {
        if self.schema != CODE_SCHEMA {
            return Err(CodeError::InvalidSettings(format!(
                "Unsupported code schema {}",
                self.schema
            )));
        }
        if self.content.is_empty() {
            return Err(CodeError::InvalidContent(
                "Code content cannot be empty; spaces and leading zeros are preserved".into(),
            ));
        }
        if self.content.len() > MAX_CONTENT_BYTES {
            return Err(CodeError::InvalidContent(format!(
                "Code content exceeds the {MAX_CONTENT_BYTES}-byte work budget"
            )));
        }
        let metric = match self.sizing {
            CodeSizing::OverallWidthMm(value) | CodeSizing::ModuleWidthMm(value) => value,
        };
        if !valid_metric(metric) {
            return Err(CodeError::InvalidSettings(
                "Code width/module size must be finite and between 0.001 and 10,000 mm".into(),
            ));
        }
        if self.qr.quiet_modules < 4 {
            return Err(CodeError::InvalidSettings(
                "Standard QR requires a quiet zone of at least four modules".into(),
            ));
        }
        if self
            .qr
            .version
            .is_some_and(|version| !(1..=40).contains(&version))
        {
            return Err(CodeError::InvalidSettings(
                "QR version must be automatic or between 1 and 40".into(),
            ));
        }
        if !valid_metric(self.linear.bar_height_mm) || self.linear.quiet_modules == 0 {
            return Err(CodeError::InvalidSettings(
                "Code 128 bar height and quiet zone must be positive and bounded".into(),
            ));
        }
        if self.caption.enabled {
            let caption = self.caption_text();
            if caption.is_empty() {
                return Err(CodeError::InvalidContent(
                    "Enabled code caption cannot be empty".into(),
                ));
            }
            if caption.contains('\0') {
                return Err(CodeError::InvalidContent(
                    "Code caption cannot contain U+0000".into(),
                ));
            }
            if !valid_metric(self.caption.height_mm) || self.caption.font_family != "Roboto" {
                return Err(CodeError::InvalidSettings(
                    "Caption requires a supported bundled font and physical height".into(),
                ));
            }
        }
        if self.kind == CodeKind::Code128
            && (!self.content.is_ascii()
                || self.content.bytes().any(|byte| byte == 0 || byte > 127))
        {
            return Err(CodeError::InvalidContent(
                "Code 128 supports exact ASCII U+0001–U+007F; use QR for Unicode".into(),
            ));
        }
        Ok(())
    }

    fn caption_text(&self) -> &str {
        if self.caption.use_payload {
            &self.content
        } else {
            &self.caption.text
        }
    }
}

fn valid_metric(value: f64) -> bool {
    value.is_finite() && (MIN_MODULE_MM..=MAX_METRIC_MM).contains(&value)
}

#[derive(Clone, Debug, PartialEq)]
pub struct GeneratedCode {
    pub paths: Vec<BezPath>,
    pub footprint_mm: [f64; 2],
    pub occupied_bounds_mm: [f64; 4],
    pub module_mm: f64,
    pub qr_version: Option<u8>,
    pub encoded_content: String,
    pub modules: [usize; 2],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodeError {
    Cancelled,
    InvalidContent(String),
    InvalidSettings(String),
    Capacity(String),
    Geometry(String),
    WorkLimit(String),
}

impl fmt::Display for CodeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Cancelled => formatter.write_str("Code generation cancelled"),
            Self::InvalidContent(message)
            | Self::InvalidSettings(message)
            | Self::Capacity(message)
            | Self::Geometry(message)
            | Self::WorkLimit(message) => formatter.write_str(message),
        }
    }
}

impl std::error::Error for CodeError {}

pub fn generate(spec: &StoredCode, cancel: &AtomicBool) -> Result<GeneratedCode, CodeError> {
    spec.validate()?;
    checkpoint(cancel)?;
    match spec.kind {
        CodeKind::Qr => generate_qr(spec, cancel),
        CodeKind::Code128 => generate_code128(spec, cancel),
    }
}

fn generate_qr(spec: &StoredCode, cancel: &AtomicBool) -> Result<GeneratedCode, CodeError> {
    let correction = match spec.qr.correction {
        QrCorrection::Low => QrCodeEcc::Low,
        QrCorrection::Medium => QrCodeEcc::Medium,
        QrCorrection::Quartile => QrCodeEcc::Quartile,
        QrCorrection::High => QrCodeEcc::High,
    };
    // ECI assignment 26 identifies UTF-8. Byte mode preserves the exact string bytes.
    let segments = [
        QrSegment::make_eci(26),
        QrSegment::make_bytes(spec.content.as_bytes()),
    ];
    let (minimum, maximum) = spec
        .qr
        .version
        .map_or((Version::MIN, Version::MAX), |value| {
            let version = Version::new(value);
            (version, version)
        });
    let qr = QrCode::encode_segments_advanced(&segments, correction, minimum, maximum, None, false)
        .map_err(|error| {
            CodeError::Capacity(format!(
                "QR content does not fit the selected version and correction level: {error:?}"
            ))
        })?;
    checkpoint(cancel)?;
    let width = usize::try_from(qr.size())
        .map_err(|_| CodeError::Geometry("QR encoder returned an invalid module count".into()))?;
    let mut modules = vec![false; width * width];
    for y in 0..width {
        if y.is_multiple_of(16) {
            checkpoint(cancel)?;
        }
        for x in 0..width {
            modules[y * width + x] = qr.get_module(x as i32, y as i32);
        }
    }
    build_geometry(
        spec,
        &modules,
        width,
        width,
        Some(qr.version().value()),
        cancel,
    )
}

fn generate_code128(spec: &StoredCode, cancel: &AtomicBool) -> Result<GeneratedCode, CodeError> {
    let adapted = code128_library_input(spec.content.as_bytes())?;
    checkpoint(cancel)?;
    let encoded = Code128::new(adapted)
        .map_err(|error| {
            CodeError::InvalidContent(format!("Code 128 content is invalid: {error}"))
        })?
        .encode();
    let modules: Vec<bool> = encoded.into_iter().map(|value| value != 0).collect();
    build_geometry(spec, &modules, modules.len(), 1, None, cancel)
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum CodeSet {
    A,
    B,
    C,
}

impl CodeSet {
    fn marker(self) -> char {
        match self {
            Self::A => 'À',
            Self::B => 'Ɓ',
            Self::C => 'Ć',
        }
    }
}

#[derive(Clone)]
struct EncodingState {
    cost: usize,
    encoded: String,
}

/// Adapts literal ASCII to Barcoders' explicit set markers using a bounded dynamic
/// program. Markers exist only in the private encoder input, never in StoredCode.
fn code128_library_input(content: &[u8]) -> Result<String, CodeError> {
    if content.is_empty() || content.iter().any(|&byte| byte == 0 || byte > 127) {
        return Err(CodeError::InvalidContent(
            "Code 128 supports exact ASCII U+0001–U+007F".into(),
        ));
    }
    let mut states: BTreeMap<(usize, CodeSet), EncodingState> = BTreeMap::new();
    for set in [CodeSet::A, CodeSet::B, CodeSet::C] {
        states.insert(
            (0, set),
            EncodingState {
                cost: 1,
                encoded: set.marker().to_string(),
            },
        );
    }
    for index in 0..=content.len() {
        let current: Vec<_> = states
            .range((index, CodeSet::A)..=(index, CodeSet::C))
            .map(|(&(position, set), value)| ((position, set), value.clone()))
            .collect();
        for ((_, set), state) in current {
            for target in [CodeSet::A, CodeSet::B, CodeSet::C] {
                let switched = usize::from(target != set);
                let Some((consumed, token)) = encode_token(content, index, target) else {
                    continue;
                };
                let mut encoded = state.encoded.clone();
                if target != set {
                    encoded.push(target.marker());
                }
                encoded.push_str(&token);
                let candidate = EncodingState {
                    cost: state.cost + switched + 1,
                    encoded,
                };
                let key = (index + consumed, target);
                if states.get(&key).is_none_or(|old| {
                    candidate.cost < old.cost
                        || (candidate.cost == old.cost && candidate.encoded < old.encoded)
                }) {
                    states.insert(key, candidate);
                }
            }
        }
    }
    [CodeSet::A, CodeSet::B, CodeSet::C]
        .into_iter()
        .filter_map(|set| states.remove(&(content.len(), set)))
        .min_by(|left, right| {
            left.cost
                .cmp(&right.cost)
                .then_with(|| left.encoded.cmp(&right.encoded))
        })
        .map(|state| state.encoded)
        .ok_or_else(|| {
            CodeError::InvalidContent("Code 128 content cannot be represented exactly".into())
        })
}

fn encode_token(content: &[u8], index: usize, set: CodeSet) -> Option<(usize, String)> {
    let byte = *content.get(index)?;
    match set {
        CodeSet::A if byte <= 95 => Some((1, char::from(byte).to_string())),
        CodeSet::B if (32..=127).contains(&byte) => Some((
            1,
            if byte == 127 { '÷' } else { char::from(byte) }.to_string(),
        )),
        CodeSet::C
            if index + 1 < content.len()
                && byte.is_ascii_digit()
                && content[index + 1].is_ascii_digit() =>
        {
            Some((
                2,
                String::from_utf8(content[index..index + 2].to_vec()).ok()?,
            ))
        }
        _ => None,
    }
}

fn build_geometry(
    spec: &StoredCode,
    modules: &[bool],
    width: usize,
    height: usize,
    qr_version: Option<u8>,
    cancel: &AtomicBool,
) -> Result<GeneratedCode, CodeError> {
    if width == 0 || height == 0 || modules.len() != width.saturating_mul(height) {
        return Err(CodeError::Geometry(
            "Encoder returned an invalid module grid".into(),
        ));
    }
    let quiet = match spec.kind {
        CodeKind::Qr => usize::from(spec.qr.quiet_modules),
        CodeKind::Code128 => usize::from(spec.linear.quiet_modules),
    };
    let total_width_modules = width
        .checked_add(quiet.checked_mul(2).ok_or_else(|| {
            CodeError::WorkLimit("Code quiet-zone width exceeds the work budget".into())
        })?)
        .ok_or_else(|| CodeError::WorkLimit("Code width exceeds the work budget".into()))?;
    let module_mm = match spec.sizing {
        CodeSizing::OverallWidthMm(value) => value / total_width_modules as f64,
        CodeSizing::ModuleWidthMm(value) => value,
    };
    if !valid_metric(module_mm) {
        return Err(CodeError::InvalidSettings(
            "The selected overall width makes modules smaller than 0.001 mm".into(),
        ));
    }
    let footprint_width = module_mm * total_width_modules as f64;
    let (cell_height, y_offset, footprint_height) = match spec.kind {
        CodeKind::Qr => {
            let total = height + quiet * 2;
            (
                module_mm,
                quiet as f64 * module_mm,
                total as f64 * module_mm,
            )
        }
        CodeKind::Code128 => (spec.linear.bar_height_mm, 0.0, spec.linear.bar_height_mm),
    };
    if !valid_metric(footprint_width) || !valid_metric(footprint_height) {
        return Err(CodeError::InvalidSettings(
            "Generated code footprint exceeds supported physical dimensions".into(),
        ));
    }
    let rings = trace_occupied_regions(modules, width, height, cancel)?;
    let x_offset = quiet as f64 * module_mm;
    let mut paths = Vec::with_capacity(rings.len());
    for ring in rings {
        checkpoint(cancel)?;
        let mut path = BezPath::new();
        for (index, [x, y]) in ring.into_iter().enumerate() {
            let point = Point::new(
                x_offset + x as f64 * module_mm,
                y_offset + y as f64 * cell_height,
            );
            if index == 0 {
                path.move_to(point);
            } else {
                path.line_to(point);
            }
        }
        path.close_path();
        paths.push(path);
    }
    if paths.is_empty() {
        return Err(CodeError::Geometry(
            "Encoder returned no marked modules".into(),
        ));
    }
    verify_regions(
        modules,
        &paths,
        RegionGrid {
            width,
            height,
            offset: [x_offset, y_offset],
            cell: [module_mm, cell_height],
        },
    )?;
    checkpoint(cancel)?;
    if spec.caption.enabled {
        let layout = crate::text::layout_outline(
            CAPTION_FONT,
            0,
            spec.caption_text(),
            crate::text::TextOptions {
                height_mm: spec.caption.height_mm,
                line_height_mm: spec.caption.height_mm * 1.2,
                horizontal_align: crate::text::HorizontalAlign::Center,
                vertical_align: crate::text::VerticalAlign::Top,
                ..crate::text::TextOptions::default()
            },
        )
        .map_err(|error| CodeError::Geometry(format!("Caption cannot be generated: {error}")))?;
        let mut caption = layout.path;
        caption.apply_affine(kurbo::Affine::translate((
            footprint_width * 0.5,
            footprint_height + module_mm * 2.0,
        )));
        paths.push(caption);
    }
    checkpoint(cancel)?;
    let bounds = paths
        .iter()
        .map(Shape::bounding_box)
        .reduce(|left, right| left.union(right))
        .ok_or_else(|| CodeError::Geometry("Code has no occupied bounds".into()))?;
    let footprint_left = bounds.x0.min(0.0);
    let footprint_right = bounds.x1.max(footprint_width);
    let footprint_bottom = bounds.y1.max(footprint_height);
    if footprint_left < 0.0 {
        let shift = -footprint_left;
        for path in &mut paths {
            path.apply_affine(kurbo::Affine::translate((shift, 0.0)));
        }
    }
    let complete_footprint = [footprint_right - footprint_left, footprint_bottom];
    if !valid_metric(complete_footprint[0]) || !valid_metric(complete_footprint[1]) {
        return Err(CodeError::InvalidSettings(
            "Generated code and caption footprint exceeds supported physical dimensions".into(),
        ));
    }
    let bounds = paths
        .iter()
        .map(Shape::bounding_box)
        .reduce(|left, right| left.union(right))
        .ok_or_else(|| CodeError::Geometry("Code has no occupied bounds".into()))?;
    Ok(GeneratedCode {
        paths,
        footprint_mm: complete_footprint,
        occupied_bounds_mm: [bounds.x0, bounds.y0, bounds.x1, bounds.y1],
        module_mm,
        qr_version,
        encoded_content: spec.content.clone(),
        modules: [width, height],
    })
}

type GridPoint = [i32; 2];

fn trace_occupied_regions(
    modules: &[bool],
    width: usize,
    height: usize,
    cancel: &AtomicBool,
) -> Result<Vec<Vec<GridPoint>>, CodeError> {
    let mut edges = BTreeSet::new();
    for y in 0..height {
        if y.is_multiple_of(16) {
            checkpoint(cancel)?;
        }
        for x in 0..width {
            if !modules[y * width + x] {
                continue;
            }
            let x = i32::try_from(x)
                .map_err(|_| CodeError::WorkLimit("Code grid is too wide".into()))?;
            let y = i32::try_from(y)
                .map_err(|_| CodeError::WorkLimit("Code grid is too tall".into()))?;
            for edge in [
                ([x, y], [x + 1, y]),
                ([x + 1, y], [x + 1, y + 1]),
                ([x + 1, y + 1], [x, y + 1]),
                ([x, y + 1], [x, y]),
            ] {
                let reverse = (edge.1, edge.0);
                if !edges.remove(&reverse) {
                    edges.insert(edge);
                }
            }
        }
    }
    if edges.len() > MAX_BOUNDARY_EDGES {
        return Err(CodeError::WorkLimit(format!(
            "Code boundary exceeds {MAX_BOUNDARY_EDGES} edges"
        )));
    }
    let mut outgoing: BTreeMap<GridPoint, BTreeSet<GridPoint>> = BTreeMap::new();
    for &(start, end) in &edges {
        outgoing.entry(start).or_default().insert(end);
    }
    let mut remaining = edges;
    let mut rings = Vec::new();
    while let Some(&(start, first_end)) = remaining.iter().next() {
        checkpoint(cancel)?;
        let mut ring = vec![start];
        let (mut previous, mut current) = (start, first_end);
        remaining.remove(&(previous, current));
        while current != start {
            ring.push(current);
            let candidates = outgoing.get(&current).ok_or_else(|| {
                CodeError::Geometry("Code boundary contains an open chain".into())
            })?;
            let next = candidates
                .iter()
                .copied()
                .filter(|candidate| remaining.contains(&(current, *candidate)))
                .min_by_key(|candidate| turn_rank(previous, current, *candidate))
                .ok_or_else(|| {
                    CodeError::Geometry("Code boundary cannot be closed exactly".into())
                })?;
            previous = current;
            current = next;
            remaining.remove(&(previous, current));
            if ring.len() > MAX_BOUNDARY_EDGES {
                return Err(CodeError::WorkLimit(
                    "Code contour exceeds the boundary work budget".into(),
                ));
            }
        }
        for simple in split_repeated_vertices(ring)? {
            let compact = compact_ring(&simple);
            if compact.len() < 4 {
                return Err(CodeError::Geometry(
                    "Code contour collapsed during exact compaction".into(),
                ));
            }
            rings.push(compact);
        }
    }
    Ok(rings)
}

/// Splits a boundary walk at pinch vertices without changing or approximating an
/// edge. Pixel unions can have a mathematically valid point contact where two
/// otherwise simple boundary cycles share one grid vertex. Keeping that as one
/// figure-eight contour makes downstream topology validation correctly reject it;
/// emitting the two exact cycles preserves the occupied module set instead.
fn split_repeated_vertices(mut ring: Vec<GridPoint>) -> Result<Vec<Vec<GridPoint>>, CodeError> {
    let mut simple = Vec::new();
    loop {
        let mut first_index = BTreeMap::new();
        let repeated = ring.iter().copied().enumerate().find_map(|(index, point)| {
            first_index.insert(point, index).map(|first| (first, index))
        });
        let Some((first, second)) = repeated else {
            if ring.len() < 4 {
                return Err(CodeError::Geometry(
                    "Code boundary cycle has fewer than four grid edges".into(),
                ));
            }
            simple.push(ring);
            return Ok(simple);
        };
        let cycle = ring[first..second].to_vec();
        if cycle.len() < 4 {
            return Err(CodeError::Geometry(
                "Code boundary contains a collapsed pinch cycle".into(),
            ));
        }
        simple.push(cycle);
        ring.drain(first..second);
        if simple.len() > MAX_BOUNDARY_EDGES {
            return Err(CodeError::WorkLimit(
                "Code boundary decomposition exceeds the work budget".into(),
            ));
        }
    }
}

fn turn_rank(previous: GridPoint, current: GridPoint, next: GridPoint) -> usize {
    let direction = |a: GridPoint, b: GridPoint| match [b[0] - a[0], b[1] - a[1]] {
        [1, 0] => 0,
        [0, 1] => 1,
        [-1, 0] => 2,
        [0, -1] => 3,
        _ => 4,
    };
    let incoming = direction(previous, current);
    let outgoing = direction(current, next);
    if incoming > 3 || outgoing > 3 {
        return usize::MAX;
    }
    match (outgoing + 4 - incoming) % 4 {
        1 => 0, // clockwise/right: keep occupied cells on the inside at point contacts
        0 => 1,
        3 => 2,
        _ => 3,
    }
}

fn compact_ring(points: &[GridPoint]) -> Vec<GridPoint> {
    (0..points.len())
        .filter_map(|index| {
            let previous = points[(index + points.len() - 1) % points.len()];
            let current = points[index];
            let next = points[(index + 1) % points.len()];
            let first = [current[0] - previous[0], current[1] - previous[1]];
            let second = [next[0] - current[0], next[1] - current[1]];
            (first[0] * second[1] != first[1] * second[0]).then_some(current)
        })
        .collect()
}

#[derive(Clone, Copy)]
struct RegionGrid {
    width: usize,
    height: usize,
    offset: [f64; 2],
    cell: [f64; 2],
}

fn verify_regions(expected: &[bool], paths: &[BezPath], grid: RegionGrid) -> Result<(), CodeError> {
    for y in 0..grid.height {
        for x in 0..grid.width {
            let point = Point::new(
                grid.offset[0] + (x as f64 + 0.5) * grid.cell[0],
                grid.offset[1] + (y as f64 + 0.5) * grid.cell[1],
            );
            let occupied = paths.iter().filter(|path| path.contains(point)).count() % 2 == 1;
            if occupied != expected[y * grid.width + x] {
                return Err(CodeError::Geometry(format!(
                    "Code vector geometry changed module ({x}, {y})"
                )));
            }
        }
    }
    Ok(())
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), CodeError> {
    if cancel.load(Ordering::Relaxed) {
        Err(CodeError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_fillable(code: &GeneratedCode) {
        let mut compound = BezPath::new();
        for path in &code.paths {
            compound.extend(path.elements().iter().copied());
        }
        crate::fill::generate(
            &[compound],
            &crate::fill::FillSettings::default(),
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap();
    }

    #[test]
    fn qr_preserves_utf8_eci_version_quiet_zone_and_exact_regions() {
        let mut spec = StoredCode::qr("Caffè 00123 ☕");
        spec.qr.version = Some(3);
        spec.qr.correction = QrCorrection::Quartile;
        spec.sizing = CodeSizing::ModuleWidthMm(0.5);
        let result = generate(&spec, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.qr_version, Some(3));
        assert_eq!(result.modules, [29, 29]);
        assert_eq!(result.footprint_mm, [18.5, 18.5]);
        assert_eq!(result.encoded_content, spec.content);
        assert!(result.occupied_bounds_mm[0] >= 2.0);
        assert!(result.occupied_bounds_mm[1] >= 2.0);
        assert!(result.occupied_bounds_mm[2] <= 16.5);
        assert!(result.occupied_bounds_mm[3] <= 16.5);
        assert!(result.paths.len() < 29 * 29);
    }

    #[test]
    fn qr_correction_and_capacity_are_not_silently_changed() {
        let mut spec = StoredCode::qr("This content cannot fit a version one high QR code");
        spec.qr.version = Some(1);
        spec.qr.correction = QrCorrection::High;
        assert!(matches!(
            generate(&spec, &AtomicBool::new(false)),
            Err(CodeError::Capacity(_))
        ));
    }

    #[test]
    fn code128_preserves_leading_zeros_controls_and_known_bits() {
        let spec = StoredCode::code128("00001234");
        let result = generate(&spec, &AtomicBool::new(false)).unwrap();
        assert_eq!(result.encoded_content, "00001234");
        assert_eq!(result.modules[1], 1);
        assert_eq!(result.footprint_mm[1], 15.0);

        let adapted = code128_library_input(b"HELLO").unwrap();
        let bits = Code128::new(adapted).unwrap().encode();
        assert_eq!(
            bits,
            "110100001001100010100010001101000100011011101000110111010001110110110100010001100011101011"
                .bytes()
                .map(|byte| byte - b'0')
                .collect::<Vec<_>>()
        );
        let mixed = generate(
            &StoredCode::code128("a\u{0006}z127"),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(mixed.encoded_content, "a\u{0006}z127");
    }

    #[test]
    fn cancellation_and_invalid_content_return_no_geometry() {
        assert_eq!(
            generate(&StoredCode::qr("hello"), &AtomicBool::new(true)),
            Err(CodeError::Cancelled)
        );
        assert!(matches!(
            generate(&StoredCode::code128("José"), &AtomicBool::new(false)),
            Err(CodeError::InvalidContent(_))
        ));
    }

    #[test]
    fn point_touching_modules_remain_exact_separate_regions() {
        let modules = [true, false, false, true];
        let paths = trace_occupied_regions(&modules, 2, 2, &AtomicBool::new(false)).unwrap();
        assert_eq!(paths.len(), 2);
        let paths: Vec<_> = paths
            .into_iter()
            .map(|ring| {
                let mut path = BezPath::new();
                path.move_to((ring[0][0] as f64, ring[0][1] as f64));
                for point in &ring[1..] {
                    path.line_to((point[0] as f64, point[1] as f64));
                }
                path.close_path();
                path
            })
            .collect();
        verify_regions(
            &modules,
            &paths,
            RegionGrid {
                width: 2,
                height: 2,
                offset: [0.0, 0.0],
                cell: [1.0, 1.0],
            },
        )
        .unwrap();
    }

    #[test]
    fn every_nonempty_three_by_three_module_pattern_decomposes_to_fillable_cycles() {
        for mask in 1_u16..(1 << 9) {
            let modules = (0..9).map(|bit| mask & (1 << bit) != 0).collect::<Vec<_>>();
            let rings = trace_occupied_regions(&modules, 3, 3, &AtomicBool::new(false)).unwrap();
            let paths = rings
                .into_iter()
                .map(|ring| {
                    let mut path = BezPath::new();
                    path.move_to((ring[0][0] as f64, ring[0][1] as f64));
                    for point in &ring[1..] {
                        path.line_to((point[0] as f64, point[1] as f64));
                    }
                    path.close_path();
                    path
                })
                .collect::<Vec<_>>();
            verify_regions(
                &modules,
                &paths,
                RegionGrid {
                    width: 3,
                    height: 3,
                    offset: [0.0, 0.0],
                    cell: [1.0, 1.0],
                },
            )
            .unwrap();
            let mut compound = BezPath::new();
            for path in paths {
                compound.extend(path.elements().iter().copied());
            }
            crate::fill::generate(
                &[compound],
                &crate::fill::FillSettings {
                    spacing_mm: 0.25,
                    ..crate::fill::FillSettings::default()
                },
                0.001,
                &AtomicBool::new(false),
            )
            .unwrap_or_else(|error| panic!("module mask {mask:#011b} failed: {error}"));
        }
    }

    #[test]
    fn default_qr_regions_are_fillable_without_weakening_topology_checks() {
        let generated = generate(&StoredCode::qr("https://"), &AtomicBool::new(false)).unwrap();
        assert_fillable(&generated);
    }

    #[test]
    fn fixed_qr_versions_and_code128_produce_simple_fillable_regions() {
        for (version, content) in [(1, "A"), (3, "Caffè QR"), (7, "SparkLine 2026")] {
            let mut spec = StoredCode::qr(content);
            spec.qr.version = Some(version);
            let generated = generate(&spec, &AtomicBool::new(false)).unwrap();
            assert_eq!(generated.qr_version, Some(version));
            assert_fillable(&generated);
        }
        for content in ["00001234", "SPARKLINE-128", "a\u{0006}z127"] {
            let generated =
                generate(&StoredCode::code128(content), &AtomicBool::new(false)).unwrap();
            assert_fillable(&generated);
        }
    }

    #[test]
    fn optional_caption_uses_bundled_vector_font_and_expands_only_full_footprint() {
        let mut spec = StoredCode::code128("00001234");
        spec.caption.enabled = true;
        spec.caption.text = "Lotto già 00001234".into();
        spec.caption.height_mm = 3.0;
        let result = generate(&spec, &AtomicBool::new(false)).unwrap();
        let caption_bounds = result.paths.last().unwrap().bounding_box();
        assert!(caption_bounds.y0 >= spec.linear.bar_height_mm + result.module_mm * 2.0 - 1e-9);
        assert!(result.footprint_mm[1] > spec.linear.bar_height_mm);
        assert_eq!(result.encoded_content, "00001234");

        let serialized = serde_json::to_vec(&spec).unwrap();
        let restored: StoredCode = serde_json::from_slice(&serialized).unwrap();
        assert_eq!(restored, spec);
    }

    #[test]
    fn caption_payload_and_invalid_caption_fail_atomically() {
        let mut spec = StoredCode::qr("Caffè QR");
        spec.caption.enabled = true;
        spec.caption.use_payload = true;
        assert!(generate(&spec, &AtomicBool::new(false)).is_ok());

        spec.caption.use_payload = false;
        spec.caption.text.clear();
        assert!(matches!(
            generate(&spec, &AtomicBool::new(false)),
            Err(CodeError::InvalidContent(_))
        ));
    }
}
