//! Pure, bounded material-test and calibration coupon generation.

mod labels;
pub use labels::OutputLanguage;

use crate::text::{
    layout_single_line, BundledSingleLineFont, HorizontalAlign, SingleLineOptions, TextOptions,
    VerticalAlign,
};
use kurbo::{Affine, BezPath, Point};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

pub const PRESET_NAMESPACE: &str = "material-tests";
pub const DEFAULT_MARGIN_MM: f64 = 8.0;
pub const MAX_AXIS_VALUES: usize = 256;
pub const MAX_CELLS: usize = 4_096;
const MAX_PATH_ELEMENTS: usize = 1_000_000;
const MAX_RASTER_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CalibrationKind {
    Engrave,
    Cut,
    Score,
    Interval,
    Kerf,
    Fit,
    Detail,
    Dimensions,
    Repeatability,
    Uniformity,
    ManualFocus,
    ScanAlignment,
    Overscan,
    Passes,
    CutTaper,
    FillAngle,
    Grayscale,
    Dither,
    ImageInterval,
}

impl CalibrationKind {
    pub const ALL: [Self; 19] = [
        Self::Engrave,
        Self::Cut,
        Self::Score,
        Self::Interval,
        Self::Kerf,
        Self::Fit,
        Self::Detail,
        Self::Dimensions,
        Self::Repeatability,
        Self::Uniformity,
        Self::ManualFocus,
        Self::ScanAlignment,
        Self::Overscan,
        Self::Passes,
        Self::CutTaper,
        Self::FillAngle,
        Self::Grayscale,
        Self::Dither,
        Self::ImageInterval,
    ];

    pub const FAMILIES: [&'static [Self]; 3] = [
        &[
            Self::Engrave,
            Self::Cut,
            Self::Score,
            Self::Interval,
            Self::Passes,
            Self::FillAngle,
            Self::Grayscale,
            Self::Dither,
            Self::ImageInterval,
        ],
        &[
            Self::Kerf,
            Self::Fit,
            Self::Detail,
            Self::Dimensions,
            Self::CutTaper,
        ],
        &[
            Self::ScanAlignment,
            Self::Overscan,
            Self::Repeatability,
            Self::Uniformity,
            Self::ManualFocus,
        ],
    ];

    pub fn family(self) -> usize {
        Self::FAMILIES
            .iter()
            .position(|types| types.contains(&self))
            .expect("every kind has a family")
    }

    pub const fn required_mode(self) -> ProcessMode {
        match self {
            Self::Grayscale | Self::Dither | Self::ImageInterval => ProcessMode::Image,
            Self::Engrave
            | Self::Interval
            | Self::Uniformity
            | Self::ScanAlignment
            | Self::Overscan
            | Self::FillAngle => ProcessMode::Fill,
            _ => ProcessMode::Line,
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AxisParameter {
    Speed,
    Power,
    Passes,
    Interval,
    Angle,
    Overscan,
    Clearance,
    FocusHeight,
    Algorithm,
    Position,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessMode {
    Line,
    Fill,
    Image,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DitherAlgorithm {
    None,
    Threshold,
    Ordered,
    FloydSteinberg,
    Atkinson,
    Stucki,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Sweep {
    pub parameter: AxisParameter,
    pub values: Vec<f64>,
}

impl Sweep {
    pub fn explicit(parameter: AxisParameter, values: Vec<f64>) -> Result<Self, CalibrationError> {
        let sweep = Self { parameter, values };
        sweep.validate()?;
        Ok(sweep)
    }

    pub fn linear(
        parameter: AxisParameter,
        minimum: f64,
        maximum: f64,
        count: usize,
    ) -> Result<Self, CalibrationError> {
        finite(minimum, "sweep minimum")?;
        finite(maximum, "sweep maximum")?;
        if count == 0 || count > MAX_AXIS_VALUES {
            return invalid("axis count must be between 1 and 256");
        }
        if count == 1 && minimum != maximum {
            return invalid("a one-sample axis requires equal endpoints");
        }
        let values = if count == 1 {
            vec![minimum]
        } else {
            (0..count)
                .map(|index| minimum + (maximum - minimum) * index as f64 / (count - 1) as f64)
                .collect()
        };
        Self::explicit(parameter, values)
    }

    fn validate(&self) -> Result<(), CalibrationError> {
        if self.values.is_empty() || self.values.len() > MAX_AXIS_VALUES {
            return invalid("an axis requires between 1 and 256 values");
        }
        for (index, value) in self.values.iter().copied().enumerate() {
            finite(value, "axis value")?;
            match self.parameter {
                AxisParameter::Clearance | AxisParameter::FocusHeight | AxisParameter::Angle => {}
                AxisParameter::Overscan | AxisParameter::Algorithm if value >= 0.0 => {}
                _ if value > 0.0 => {}
                _ => return invalid("axis values must satisfy the selected parameter range"),
            }
            if matches!(
                self.parameter,
                AxisParameter::Passes | AxisParameter::Algorithm | AxisParameter::Position
            ) && value.fract() != 0.0
            {
                return invalid("passes, algorithm and position values must be integers");
            }
            if self.parameter == AxisParameter::Algorithm && !(0.0..=5.0).contains(&value) {
                return invalid("algorithm index must be between 0 and 5");
            }
            if self.values[..index].contains(&value) {
                return invalid("axis values must be distinct");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub speed_mm_min: f64,
    pub power_percent: f64,
    pub passes: u32,
    pub mode: ProcessMode,
    pub interval_mm: f64,
    pub angle_degrees: f64,
    pub overscan_mm: f64,
    pub bidirectional: bool,
    pub cross_hatch: bool,
    pub dither: DitherAlgorithm,
}

impl Recipe {
    /// Build the exact machining program shared by publication and planning.
    pub fn processing_program(&self) -> Result<crate::document::ProcessingProgram, String> {
        use crate::document::{LayerMode, ProcessingProgram, ProcessingStage, StageRecipe};
        let mut recipe = StageRecipe::line(self.speed_mm_min, self.power_percent);
        recipe.mode = match self.mode {
            ProcessMode::Fill => LayerMode::Fill,
            ProcessMode::Image => LayerMode::Image,
            _ => LayerMode::Line,
        };
        recipe.image_tone = self.image_tone();
        recipe.passes = self.passes;
        recipe.sample_interval_mm = self.interval_mm;
        recipe.fill.spacing_mm = self.interval_mm;
        recipe.fill.angle_degrees = self.angle_degrees;
        recipe.fill.overscan_mm = self.overscan_mm;
        recipe.fill.bidirectional = self.bidirectional;
        recipe.fill.cross_hatch = self.cross_hatch;
        ProcessingProgram::single(ProcessingStage {
            id: 1,
            name: match self.mode {
                ProcessMode::Fill => "Fill",
                ProcessMode::Image => "Image",
                _ => "Line",
            }
            .into(),
            enabled: true,
            recipe,
        })
    }

    pub fn image_tone(&self) -> Option<crate::image_tools::ToneSettings> {
        use crate::image_tools::{Dither, ToneSettings};
        (self.mode == ProcessMode::Image).then_some(ToneSettings {
            dither: match self.dither {
                DitherAlgorithm::None => Dither::None,
                DitherAlgorithm::Threshold => Dither::Threshold,
                DitherAlgorithm::Ordered => Dither::Ordered4x4,
                DitherAlgorithm::FloydSteinberg => Dither::FloydSteinberg,
                DitherAlgorithm::Atkinson => Dither::Atkinson,
                DitherAlgorithm::Stucki => Dither::Stucki,
            },
            ..ToneSettings::default()
        })
    }

    fn validate(&self) -> Result<(), CalibrationError> {
        range(self.speed_mm_min, 0.001, 1_000_000.0, "speed")?;
        range(self.power_percent, 0.0, 100.0, "power")?;
        if !(1..=1_000).contains(&self.passes) {
            return invalid("passes must be between 1 and 1000");
        }
        range(self.interval_mm, 0.001, 100.0, "interval")?;
        finite(self.angle_degrees, "angle")?;
        range(self.overscan_mm, 0.0, 10_000.0, "overscan")
    }
}

impl Default for Recipe {
    fn default() -> Self {
        Self {
            speed_mm_min: 1_000.0,
            power_percent: 20.0,
            passes: 1,
            mode: ProcessMode::Fill,
            interval_mm: 0.1,
            angle_degrees: 0.0,
            overscan_mm: 0.0,
            bidirectional: true,
            cross_hatch: false,
            dither: DitherAlgorithm::None,
        }
    }
}

/// Independent annotation processing, fixed to one Line pass.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AnnotationRecipe {
    pub speed_mm_min: f64,
    pub power_percent: f64,
}
impl Default for AnnotationRecipe {
    fn default() -> Self {
        Self {
            speed_mm_min: 1_000.,
            power_percent: 10.,
        }
    }
}
impl AnnotationRecipe {
    fn validate(self) -> Result<(), CalibrationError> {
        range(self.speed_mm_min, 0.001, 1_000_000., "annotation speed")?;
        range(self.power_percent, 0., 100., "annotation power")
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct CalibrationConfig {
    #[serde(default, skip_serializing_if = "OutputLanguage::is_english")]
    pub output_language: OutputLanguage,
    pub kind: CalibrationKind,
    pub horizontal: Sweep,
    pub vertical: Option<Sweep>,
    pub fixed_recipe: Recipe,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_annotation_recipe"
    )]
    pub annotation_recipe: Option<AnnotationRecipe>,
    pub sample_size_mm: f64,
    pub gap_mm: f64,
    pub label_height_mm: f64,
    pub material_thickness_mm: f64,
    pub measured_kerf_mm: f64,
    pub headers: bool,
    pub grid_lines: bool,
}

fn deserialize_annotation_recipe<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<AnnotationRecipe>, D::Error> {
    AnnotationRecipe::deserialize(deserializer).map(Some)
}

impl Default for CalibrationConfig {
    fn default() -> Self {
        Self {
            kind: CalibrationKind::Engrave,
            output_language: OutputLanguage::English,
            horizontal: Sweep::linear(AxisParameter::Power, 10.0, 100.0, 10).unwrap(),
            vertical: Some(Sweep::linear(AxisParameter::Speed, 250.0, 2_000.0, 8).unwrap()),
            fixed_recipe: Recipe::default(),
            annotation_recipe: None,
            sample_size_mm: 12.0,
            gap_mm: 4.0,
            label_height_mm: 5.0,
            material_thickness_mm: 3.0,
            measured_kerf_mm: 0.0,
            headers: true,
            grid_lines: false,
        }
    }
}

impl CalibrationConfig {
    /// Mirror existing validator restrictions without evaluating a Cartesian product.
    pub fn axis_allowed(&self, parameter: AxisParameter, vertical: bool) -> bool {
        if vertical
            && matches!(
                self.kind,
                CalibrationKind::Interval | CalibrationKind::ManualFocus
            )
        {
            return false;
        }
        if !vertical
            && self.kind == CalibrationKind::Interval
            && parameter != AxisParameter::Interval
        {
            return false;
        }
        match parameter {
            AxisParameter::Algorithm => self.kind == CalibrationKind::Dither,
            AxisParameter::Clearance => self.kind == CalibrationKind::Fit,
            AxisParameter::FocusHeight => self.kind == CalibrationKind::ManualFocus,
            AxisParameter::Interval => self.kind.required_mode() != ProcessMode::Line,
            _ => true,
        }
    }

    pub fn parameter_swept(&self, parameter: AxisParameter) -> bool {
        self.horizontal.parameter == parameter
            || self
                .vertical
                .as_ref()
                .is_some_and(|axis| axis.parameter == parameter)
    }

    pub fn grid_allowed(&self) -> bool {
        self.vertical.is_some()
            && self.gap_mm > 0.0
            && !matches!(
                self.kind,
                CalibrationKind::ManualFocus | CalibrationKind::Uniformity
            )
    }

    pub fn annotation_recipe(&self) -> AnnotationRecipe {
        self.annotation_recipe.unwrap_or_default()
    }

    /// Legacy type changes deliberately choose valid axes, preserving fixed inputs.
    pub fn select_kind(&mut self, kind: CalibrationKind) {
        self.kind = kind;
        self.fixed_recipe.mode = kind.required_mode();
        let (parameter, low, high, count, vertical) = match kind {
            CalibrationKind::Interval | CalibrationKind::ImageInterval => {
                (AxisParameter::Interval, 0.05, 0.25, 5, false)
            }
            CalibrationKind::Fit => (AxisParameter::Clearance, -0.2, 0.2, 5, false),
            CalibrationKind::ManualFocus => (AxisParameter::FocusHeight, -2., 2., 5, false),
            CalibrationKind::Dither => (AxisParameter::Algorithm, 0., 5., 6, false),
            CalibrationKind::FillAngle => (AxisParameter::Angle, 0., 90., 4, false),
            CalibrationKind::Overscan => (AxisParameter::Overscan, 0., 5., 6, false),
            CalibrationKind::ScanAlignment => (AxisParameter::Speed, 250., 2_000., 8, false),
            CalibrationKind::Passes => (AxisParameter::Passes, 1., 5., 5, true),
            CalibrationKind::Kerf
            | CalibrationKind::Detail
            | CalibrationKind::Dimensions
            | CalibrationKind::Repeatability
            | CalibrationKind::Uniformity
            | CalibrationKind::CutTaper => (AxisParameter::Position, 1., 5., 5, false),
            _ => (AxisParameter::Power, 10., 100., 10, true),
        };
        self.horizontal =
            Sweep::linear(parameter, low, high, count).expect("valid legacy defaults");
        self.vertical =
            vertical.then(|| Sweep::linear(AxisParameter::Speed, 250., 2_000., 8).unwrap());
        if !vertical
            || matches!(
                kind,
                CalibrationKind::Uniformity | CalibrationKind::ManualFocus
            )
        {
            self.grid_lines = false;
        }
    }

    pub fn validate(&self) -> Result<(), CalibrationError> {
        self.horizontal.validate()?;
        if let Some(vertical) = &self.vertical {
            vertical.validate()?;
            if vertical.parameter == self.horizontal.parameter {
                return invalid("horizontal and vertical axes must use different parameters");
            }
        }
        self.fixed_recipe.validate()?;
        self.annotation_recipe().validate()?;
        if self.fixed_recipe.mode != self.kind.required_mode() {
            return invalid("coupon kind and processing mode do not match");
        }
        range(self.sample_size_mm, 0.1, 10_000.0, "sample size")?;
        range(self.gap_mm, 0.0, 10_000.0, "sample gap")?;
        range(self.label_height_mm, 0.0, 1_000.0, "label height")?;
        range(
            self.material_thickness_mm,
            0.001,
            10_000.0,
            "material thickness",
        )?;
        range(self.measured_kerf_mm, 0.0, 1_000.0, "measured kerf")?;
        if self.kind == CalibrationKind::Interval
            && (self.horizontal.parameter != AxisParameter::Interval || self.vertical.is_some())
        {
            return invalid("interval tests require one interval axis");
        }
        for axis in std::iter::once(&self.horizontal).chain(self.vertical.iter()) {
            match axis.parameter {
                AxisParameter::Algorithm if self.kind != CalibrationKind::Dither => {
                    return invalid("algorithm belongs to dither tests")
                }
                AxisParameter::Clearance if self.kind != CalibrationKind::Fit => {
                    return invalid("clearance belongs to fit tests")
                }
                AxisParameter::FocusHeight if self.kind != CalibrationKind::ManualFocus => {
                    return invalid("focus height belongs to manual focus tests")
                }
                AxisParameter::Interval if self.kind.required_mode() == ProcessMode::Line => {
                    return invalid("line tests cannot vary fill interval")
                }
                _ => {}
            }
        }
        if self.grid_lines && (self.vertical.is_none() || self.gap_mm <= 0.0) {
            return invalid("grid lines require a two-axis grid with positive spacing");
        }
        if self.kind == CalibrationKind::ManualFocus && self.vertical.is_some() {
            return invalid("manual focus tests use one explicit height sweep");
        }
        if self.grid_lines
            && matches!(
                self.kind,
                CalibrationKind::ManualFocus | CalibrationKind::Uniformity
            )
        {
            return invalid("this coupon layout does not support matrix grid lines");
        }
        let cells = self
            .horizontal
            .values
            .len()
            .checked_mul(self.vertical.as_ref().map_or(1, |axis| axis.values.len()))
            .ok_or_else(|| CalibrationError::BudgetExceeded("cell count overflow".into()))?;
        if cells > MAX_CELLS {
            return Err(CalibrationError::BudgetExceeded(format!(
                "{cells} cells exceed the {MAX_CELLS} cell limit"
            )));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultStatus {
    #[default]
    NotTried,
    Accepted,
    Rejected,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct KerfMeasurement {
    pub nominal_mm: f64,
    pub plug_x_mm: f64,
    pub opening_x_mm: f64,
    pub plug_y_mm: f64,
    pub opening_y_mm: f64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ManualResult {
    pub cell_id: String,
    pub status: ResultStatus,
    pub notes: String,
    pub kerf: Option<KerfMeasurement>,
}

impl ManualResult {
    pub fn validate(&self) -> Result<(), CalibrationError> {
        if !valid_cell_id(&self.cell_id) {
            return invalid("manual result has an invalid cell id");
        }
        if self.notes.contains('\0') || self.notes.len() > 16_384 {
            return invalid("result notes are invalid or too long");
        }
        if let Some(value) = &self.kerf {
            for number in [
                value.nominal_mm,
                value.plug_x_mm,
                value.opening_x_mm,
                value.plug_y_mm,
                value.opening_y_mm,
            ] {
                range(number, 0.001, 10_000.0, "kerf measurement")?;
            }
            if value.opening_x_mm < value.plug_x_mm || value.opening_y_mm < value.plug_y_mm {
                return invalid("measured opening cannot be smaller than its plug");
            }
        }
        Ok(())
    }
}

/// Job-scoped identity of one generated test, shared by its ordinary Page groups.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationPublication {
    pub instance_id: u64,
    pub page_index: usize,
    pub page_count: usize,
    pub page_size_mm: [f64; 2],
    pub margin_mm: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub integrity: Option<crate::calibration_integrity::Manifest>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StoredCalibration {
    pub schema_version: u32,
    pub config: CalibrationConfig,
    pub results: Vec<ManualResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication: Option<CalibrationPublication>,
}

impl StoredCalibration {
    /// Resolve exact saved sample parameters without generating geometry.
    pub fn recipe_for_cell(&self, id: &str) -> Result<Recipe, CalibrationError> {
        self.validate()?;
        let (row, column) = parse_cell_id(id)
            .ok_or_else(|| CalibrationError::Invalid("Invalid sample identity".into()))?;
        let horizontal = *self
            .config
            .horizontal
            .values
            .get(column - 1)
            .ok_or_else(|| {
                CalibrationError::Invalid("Sample column is outside this test".into())
            })?;
        let vertical = self
            .config
            .vertical
            .as_ref()
            .map(|axis| {
                axis.values.get(row - 1).copied().ok_or_else(|| {
                    CalibrationError::Invalid("Sample row is outside this test".into())
                })
            })
            .transpose()?;
        if vertical.is_none() && row != 1 {
            return invalid("Sample row is outside this test");
        }
        recipe_at(&self.config, horizontal, vertical)
    }

    pub fn validate(&self) -> Result<(), CalibrationError> {
        match (self.schema_version, &self.publication) {
            (1, None) => {}
            (2..=4, Some(publication)) => {
                if self.schema_version >= 3 {
                    publication
                        .integrity
                        .as_ref()
                        .ok_or_else(|| {
                            CalibrationError::Invalid(
                                "Calibration integrity manifest is missing".into(),
                            )
                        })?
                        .validate()
                        .map_err(CalibrationError::Invalid)?;
                    let expected_version = if self.schema_version == 4 { 2 } else { 1 };
                    if publication.integrity.as_ref().unwrap().version != expected_version {
                        return invalid("Calibration schema and integrity version disagree");
                    }
                } else if publication.integrity.is_some() {
                    return invalid("Legacy calibration cannot carry a current integrity manifest");
                }
                if publication.instance_id == 0
                    || publication.page_count == 0
                    || publication.page_count > MAX_CELLS
                    || publication.page_index >= publication.page_count
                    || publication
                        .page_size_mm
                        .iter()
                        .any(|v| !v.is_finite() || *v <= 0.)
                    || !publication.margin_mm.is_finite()
                    || publication.margin_mm < 0.
                    || publication
                        .page_size_mm
                        .iter()
                        .any(|v| 2. * publication.margin_mm >= *v)
                {
                    return invalid("invalid calibration publication membership or layout");
                }
            }
            _ => return invalid("unsupported calibration schema or publication metadata"),
        }
        self.config.validate()?;
        let mut ids = std::collections::BTreeSet::new();
        for result in &self.results {
            result.validate()?;
            if !ids.insert(&result.cell_id) {
                return invalid("manual result cell ids must be unique");
            }
            let (row, column) = parse_cell_id(&result.cell_id).expect("validated cell id");
            let rows = self
                .config
                .vertical
                .as_ref()
                .map_or(1, |axis| axis.values.len());
            if row > rows || column > self.config.horizontal.values.len() {
                return invalid("manual result references a cell outside this calibration");
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum CalibrationArtwork {
    Vector(Vec<BezPath>),
    Raster {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationCell {
    pub id: String,
    pub row: usize,
    pub column: usize,
    pub page: usize,
    pub origin_mm: [f64; 2],
    pub size_mm: [f64; 2],
    pub color: [u8; 3],
    pub recipe: Recipe,
    /// Operator-applied setup values that are intentionally not machine commands.
    pub manual_setup: ManualSetup,
    pub artwork: CalibrationArtwork,
    pub swept_values: Vec<(AxisParameter, f64)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ManualSetup {
    pub clearance_mm: Option<f64>,
    pub focus_height_mm: Option<f64>,
    pub position: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationPage {
    pub index: usize,
    pub size_mm: [f64; 2],
    pub header_paths: Vec<BezPath>,
    pub grid_paths: Vec<BezPath>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GeneratedCalibration {
    pub pages: Vec<CalibrationPage>,
    pub cells: Vec<CalibrationCell>,
    pub footprint_mm: [f64; 2],
    pub margin_mm: f64,
    pub stored: StoredCalibration,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CalibrationError {
    Invalid(String),
    BudgetExceeded(String),
    Cancelled,
    Text(String),
}

impl fmt::Display for CalibrationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(value) => write!(f, "invalid calibration: {value}"),
            Self::BudgetExceeded(value) => write!(f, "calibration budget exceeded: {value}"),
            Self::Cancelled => f.write_str("calibration generation cancelled"),
            Self::Text(value) => write!(f, "calibration label failed: {value}"),
        }
    }
}

impl std::error::Error for CalibrationError {}

pub fn generate(
    config: &CalibrationConfig,
    page_size_mm: [f64; 2],
    margin_mm: f64,
    cancelled: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> Result<GeneratedCalibration, CalibrationError> {
    config.validate()?;
    range(page_size_mm[0], 1.0, 1_000_000.0, "page width")?;
    range(page_size_mm[1], 1.0, 1_000_000.0, "page height")?;
    range(
        margin_mm,
        0.0,
        page_size_mm[0].min(page_size_mm[1]) / 2.0,
        "page margin",
    )?;
    checkpoint(cancelled)?;
    let columns_total = config.horizontal.values.len();
    let rows_total = config.vertical.as_ref().map_or(1, |axis| axis.values.len());
    let total = columns_total * rows_total;
    let reserve_top = if config.headers { 12.0 } else { 0.0 };
    let reserve_left = if config.headers && config.vertical.is_some() {
        28.0
    } else {
        0.0
    };
    let max_overscan = max_overscan(config)?;
    let pitch_x = config.sample_size_mm + 2.0 * max_overscan[0] + config.gap_mm;
    let pitch_y = config.sample_size_mm + 2.0 * max_overscan[1] + config.gap_mm;
    let per_page_columns =
        ((page_size_mm[0] - 2.0 * margin_mm - reserve_left) / pitch_x).floor() as usize;
    let per_page_rows =
        ((page_size_mm[1] - 2.0 * margin_mm - reserve_top) / pitch_y).floor() as usize;
    if config.kind != CalibrationKind::Uniformity && (per_page_columns == 0 || per_page_rows == 0) {
        return invalid("a sample including headers and overscan does not fit the page");
    }
    let one_sample_per_page = config.kind == CalibrationKind::ManualFocus;
    let per_page_columns = if one_sample_per_page {
        1
    } else {
        per_page_columns
    };
    let per_page_rows = if one_sample_per_page {
        1
    } else {
        per_page_rows
    };
    let uniformity_layout = if config.kind == CalibrationKind::Uniformity {
        let envelope_width = config.sample_size_mm + 2.0 * max_overscan[0];
        let envelope_height =
            config.sample_size_mm + config.label_height_mm + 2.0 * max_overscan[1];
        let usable_width = page_size_mm[0] - 2.0 * margin_mm;
        let usable_height = page_size_mm[1] - 2.0 * margin_mm;
        let maximum_columns =
            ((usable_width + config.gap_mm) / (envelope_width + config.gap_mm)).floor() as usize;
        let maximum_rows =
            ((usable_height + config.gap_mm) / (envelope_height + config.gap_mm)).floor() as usize;
        if maximum_columns == 0 || maximum_rows == 0 {
            return invalid(
                "a uniformity sample including labels and overscan does not fit the page",
            );
        }
        let target_columns = (total as f64).sqrt().ceil() as usize;
        let columns = target_columns.min(maximum_columns).max(1);
        let rows = total.div_ceil(columns).min(maximum_rows).max(1);
        Some((columns, rows, envelope_width, envelope_height))
    } else {
        None
    };
    let pages_x = if uniformity_layout.is_some() {
        1
    } else {
        columns_total.div_ceil(per_page_columns)
    };
    let font = if config.headers {
        Some(
            BundledSingleLineFont::Sans
                .parse()
                .map_err(|error| CalibrationError::Text(error.to_string()))?,
        )
    } else {
        None
    };
    let mut pages = Vec::<CalibrationPage>::new();
    let mut cells = Vec::with_capacity(total);
    let mut path_elements = 0usize;
    let mut raster_bytes = 0usize;
    progress(0, total);
    for row in 0..rows_total {
        for column in 0..columns_total {
            checkpoint(cancelled)?;
            let offset = row * columns_total + column;
            let (page_index, x, y) = if let Some((
                uniformity_columns,
                uniformity_rows,
                envelope_width,
                envelope_height,
            )) = uniformity_layout
            {
                let capacity = uniformity_columns * uniformity_rows;
                let page_index = offset / capacity;
                let local_index = offset % capacity;
                let local_column = local_index % uniformity_columns;
                let local_row = local_index / uniformity_columns;
                let usable_width = page_size_mm[0] - 2.0 * margin_mm;
                let usable_height = page_size_mm[1] - 2.0 * margin_mm;
                let envelope_x = if uniformity_columns > 1 {
                    margin_mm
                        + local_column as f64 * (usable_width - envelope_width)
                            / (uniformity_columns - 1) as f64
                } else {
                    (page_size_mm[0] - envelope_width) / 2.0
                };
                let envelope_y = if uniformity_rows > 1 {
                    margin_mm
                        + local_row as f64 * (usable_height - envelope_height)
                            / (uniformity_rows - 1) as f64
                } else {
                    (page_size_mm[1] - envelope_height) / 2.0
                };
                (
                    page_index,
                    envelope_x + max_overscan[0],
                    envelope_y + config.label_height_mm + max_overscan[1],
                )
            } else {
                let page_row = row / per_page_rows;
                let page_column = column / per_page_columns;
                let page_index = page_row * pages_x + page_column;
                let local_row = row % per_page_rows;
                let local_column = column % per_page_columns;
                (
                    page_index,
                    margin_mm
                        + reserve_left
                        + local_column as f64 * pitch_x
                        + config.gap_mm / 2.0
                        + max_overscan[0],
                    margin_mm
                        + reserve_top
                        + local_row as f64 * pitch_y
                        + config.gap_mm / 2.0
                        + max_overscan[1],
                )
            };
            while pages.len() <= page_index {
                pages.push(CalibrationPage {
                    index: pages.len(),
                    size_mm: page_size_mm,
                    header_paths: vec![],
                    grid_paths: vec![],
                });
            }
            let horizontal = config.horizontal.values[column];
            let vertical = config.vertical.as_ref().map(|axis| axis.values[row]);
            let recipe = recipe_at(config, horizontal, vertical)?;
            let id = format!("R{}C{}", row + 1, column + 1);
            let artwork = artwork(config, vertical, horizontal)?;
            match &artwork {
                CalibrationArtwork::Vector(paths) => {
                    path_elements = path_elements.saturating_add(
                        paths
                            .iter()
                            .map(|path| path.elements().len())
                            .sum::<usize>(),
                    )
                }
                CalibrationArtwork::Raster { rgba, .. } => {
                    raster_bytes = raster_bytes.saturating_add(rgba.len())
                }
            }
            if path_elements > MAX_PATH_ELEMENTS {
                return Err(CalibrationError::BudgetExceeded(
                    "vector path budget exceeded".into(),
                ));
            }
            if raster_bytes > MAX_RASTER_BYTES {
                return Err(CalibrationError::BudgetExceeded(
                    "raster memory budget exceeded".into(),
                ));
            }
            let mut swept_values = vec![(config.horizontal.parameter, horizontal)];
            if let (Some(axis), Some(value)) = (&config.vertical, vertical) {
                swept_values.push((axis.parameter, value));
            }
            cells.push(CalibrationCell {
                id,
                row,
                column,
                page: page_index,
                origin_mm: [x, y],
                size_mm: [config.sample_size_mm, config.sample_size_mm],
                color: cell_color(row, column, columns_total),
                recipe,
                manual_setup: manual_setup(config, horizontal, vertical),
                artwork,
                swept_values,
            });
            progress(cells.len(), total);
        }
    }
    if config.kind == CalibrationKind::Uniformity {
        // Uniformity samples are distributed across the usable sheet and do not
        // form a parameter matrix. Matrix headings would misrepresent their role.
    } else if let Some(font) = font.as_ref() {
        add_annotations(
            config,
            &cells,
            &mut pages,
            font,
            AnnotationLayout {
                pitch: [pitch_x, pitch_y],
                reserve: [reserve_left, reserve_top],
            },
        )?;
    } else if config.grid_lines {
        add_grid_lines(config, &cells, &mut pages);
    }
    checkpoint(cancelled)?;
    let (used_width, used_height) = if uniformity_layout.is_some() {
        // Publication centers generated work from its footprint. Uniformity
        // already owns full-sheet coordinates, so its footprint must suppress a
        // second centering translation.
        (page_size_mm[0], page_size_mm[1])
    } else {
        (
            (columns_total.min(per_page_columns) as f64 * pitch_x + reserve_left + 2.0 * margin_mm)
                .min(page_size_mm[0]),
            (rows_total.min(per_page_rows) as f64 * pitch_y + reserve_top + 2.0 * margin_mm)
                .min(page_size_mm[1]),
        )
    };
    Ok(GeneratedCalibration {
        pages,
        cells,
        footprint_mm: [used_width, used_height],
        margin_mm,
        stored: StoredCalibration {
            schema_version: 1,
            publication: None,
            config: config.clone(),
            results: vec![],
        },
    })
}

fn manual_setup(config: &CalibrationConfig, horizontal: f64, vertical: Option<f64>) -> ManualSetup {
    let value = |parameter| {
        if config.horizontal.parameter == parameter {
            Some(horizontal)
        } else if config
            .vertical
            .as_ref()
            .is_some_and(|axis| axis.parameter == parameter)
        {
            vertical
        } else {
            None
        }
    };
    ManualSetup {
        clearance_mm: value(AxisParameter::Clearance),
        focus_height_mm: value(AxisParameter::FocusHeight),
        position: value(AxisParameter::Position).map(|value| value as u32),
    }
}

fn recipe_at(
    config: &CalibrationConfig,
    horizontal: f64,
    vertical: Option<f64>,
) -> Result<Recipe, CalibrationError> {
    let mut recipe = config.fixed_recipe.clone();
    apply_axis(&mut recipe, config.horizontal.parameter, horizontal)?;
    if let (Some(axis), Some(value)) = (&config.vertical, vertical) {
        apply_axis(&mut recipe, axis.parameter, value)?;
    }
    recipe.validate()?;
    Ok(recipe)
}

fn apply_axis(
    recipe: &mut Recipe,
    parameter: AxisParameter,
    value: f64,
) -> Result<(), CalibrationError> {
    match parameter {
        AxisParameter::Speed => recipe.speed_mm_min = value,
        AxisParameter::Power => recipe.power_percent = value,
        AxisParameter::Passes => recipe.passes = value as u32,
        AxisParameter::Interval => recipe.interval_mm = value,
        AxisParameter::Angle => recipe.angle_degrees = value,
        AxisParameter::Overscan => recipe.overscan_mm = value,
        AxisParameter::Algorithm => {
            recipe.dither = match value as u32 {
                0 => DitherAlgorithm::None,
                1 => DitherAlgorithm::Threshold,
                2 => DitherAlgorithm::Ordered,
                3 => DitherAlgorithm::FloydSteinberg,
                4 => DitherAlgorithm::Atkinson,
                5 => DitherAlgorithm::Stucki,
                _ => return invalid("algorithm index must be between 0 and 5"),
            }
        }
        AxisParameter::Clearance | AxisParameter::FocusHeight | AxisParameter::Position => {}
    }
    Ok(())
}

fn artwork(
    config: &CalibrationConfig,
    vertical: Option<f64>,
    horizontal: f64,
) -> Result<CalibrationArtwork, CalibrationError> {
    if config.kind.required_mode() == ProcessMode::Image {
        let mut rgba = Vec::with_capacity(128 * 64 * 4);
        for y in 0..64 {
            for x in 0..128 {
                let mut value = (255.0 * x as f64 / 127.0).round() as u8;
                if y < 16 && (x / 4) % 2 == 1 {
                    value = 255 - value;
                }
                rgba.extend_from_slice(&[value, value, value, 255]);
            }
        }
        return Ok(CalibrationArtwork::Raster {
            width: 128,
            height: 64,
            rgba,
        });
    }
    let axis_value = |parameter| {
        if config.horizontal.parameter == parameter {
            Some(horizontal)
        } else if config
            .vertical
            .as_ref()
            .is_some_and(|axis| axis.parameter == parameter)
        {
            vertical
        } else {
            None
        }
    };
    let size = config.sample_size_mm;
    let mut paths = vec![];
    match config.kind {
        CalibrationKind::Score => {
            paths.push(polyline(&[(0., 0.), (size, 0.), (size, size)], false))
        }
        CalibrationKind::Fit => {
            let clearance = axis_value(AxisParameter::Clearance).unwrap_or(0.0);
            let slot = config.material_thickness_mm + clearance - config.measured_kerf_mm;
            if !(0.0 < slot && slot < size * 0.6) {
                return invalid("fit slot must be positive and fit inside the sample");
            }
            let (a, b) = ((size - slot) / 2.0, (size + slot) / 2.0);
            paths.push(polyline(
                &[
                    (0., 0.),
                    (size, 0.),
                    (size, size),
                    (b, size),
                    (b, size * 0.4),
                    (a, size * 0.4),
                    (a, size),
                    (0., size),
                ],
                true,
            ));
        }
        CalibrationKind::Detail => {
            paths.push(rect_path(0., 0., size, size));
            for index in 1..6 {
                let value = index as f64;
                paths.push(polyline(
                    &[
                        (size * 0.1, size * value / 7.),
                        (size * 0.9, size * value / 7.),
                    ],
                    false,
                ));
                paths.push(polyline(
                    &[
                        (size * value / 7., size * 0.8),
                        (size * value / 7., size * 0.95),
                    ],
                    false,
                ));
            }
        }
        CalibrationKind::Dimensions => {
            paths.push(rect_path(0., 0., size, size));
            let circle: Vec<_> = (0..=64)
                .map(|index| {
                    let angle = index as f64 * std::f64::consts::TAU / 64.0;
                    (
                        size / 2.0 + size * 0.25 * angle.cos(),
                        size / 2.0 + size * 0.25 * angle.sin(),
                    )
                })
                .collect();
            paths.push(polyline(&circle, false));
            paths.push(polyline(&[(0., 0.), (size, size)], false));
            paths.push(polyline(&[(0., size), (size, 0.)], false));
        }
        CalibrationKind::Repeatability => {
            paths.extend([
                rect_path(0., 0., size, size),
                rect_path(size * 0.2, size * 0.2, size * 0.6, size * 0.6),
            ]);
            paths.push(polyline(&[(0., size / 2.), (size, size / 2.)], false));
            paths.push(polyline(&[(size / 2., 0.), (size / 2., size)], false));
        }
        _ => paths.push(rect_path(0., 0., size, size)),
    }
    Ok(CalibrationArtwork::Vector(paths))
}

#[derive(Clone, Copy)]
struct AnnotationLayout {
    pitch: [f64; 2],
    reserve: [f64; 2],
}

fn add_annotations(
    config: &CalibrationConfig,
    cells: &[CalibrationCell],
    pages: &mut [CalibrationPage],
    font: &crate::text::SingleLineFont,
    layout: AnnotationLayout,
) -> Result<(), CalibrationError> {
    add_grid_lines(config, cells, pages);
    for page in pages {
        let page_cells: Vec<_> = cells
            .iter()
            .filter(|cell| cell.page == page.index)
            .collect();
        let Some(first) = page_cells.first() else {
            continue;
        };
        let first_origin = first.origin_mm;
        let first_row = page_cells.iter().map(|cell| cell.row).min().unwrap();
        let first_column = page_cells.iter().map(|cell| cell.column).min().unwrap();
        for cell in page_cells {
            if cell.row == first_row {
                page.header_paths.push(label_path(
                    font,
                    &format_number(config.horizontal.values[cell.column]),
                    cell.origin_mm[0],
                    first_origin[1] - layout.reserve[1] + 2.0,
                    (layout.pitch[0] - 2.0).max(0.1),
                    2.2,
                )?);
            }
            if let Some(vertical) = &config.vertical {
                if cell.column == first_column {
                    page.header_paths.push(label_path(
                        font,
                        &format_number(vertical.values[cell.row]),
                        cell.origin_mm[0] - layout.reserve[0],
                        cell.origin_mm[1] + layout.pitch[1] / 2.0,
                        layout.reserve[0] - 2.0,
                        2.2,
                    )?);
                }
            }
        }
        page.header_paths.push(label_path(
            font,
            &config.output_language.axis(config.horizontal.parameter),
            first_origin[0],
            2.0,
            100.0,
            1.7,
        )?);
        if let Some(vertical) = &config.vertical {
            page.header_paths.push(label_path(
                font,
                &config.output_language.axis(vertical.parameter),
                2.0,
                first_origin[1] - layout.reserve[1] + 2.0,
                layout.reserve[0] - 2.0,
                1.7,
            )?);
        }
    }
    Ok(())
}

fn add_grid_lines(
    config: &CalibrationConfig,
    cells: &[CalibrationCell],
    pages: &mut [CalibrationPage],
) {
    if !config.grid_lines {
        return;
    }
    for page in pages {
        let page_cells: Vec<_> = cells
            .iter()
            .filter(|cell| cell.page == page.index)
            .collect();
        let Some(first_row) = page_cells.iter().map(|cell| cell.row).min() else {
            continue;
        };
        let first_column = page_cells.iter().map(|cell| cell.column).min().unwrap();
        for cell in page_cells {
            let x0 = cell.origin_mm[0] - config.gap_mm / 2.0;
            let y0 = cell.origin_mm[1] - config.gap_mm / 2.0;
            let x1 = cell.origin_mm[0] + config.sample_size_mm + config.gap_mm / 2.0;
            let y1 = cell.origin_mm[1] + config.sample_size_mm + config.gap_mm / 2.0;
            page.grid_paths
                .push(polyline(&[(x0, y0), (x1, y0), (x1, y1)], false));
            if cell.column == first_column {
                page.grid_paths.push(polyline(&[(x0, y0), (x0, y1)], false));
            }
            if cell.row == first_row {
                page.grid_paths.push(polyline(&[(x0, y1), (x1, y1)], false));
            }
        }
    }
}

fn label_path(
    font: &crate::text::SingleLineFont,
    text: &str,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<BezPath, CalibrationError> {
    let layout = layout_single_line(
        font,
        text,
        SingleLineOptions {
            text: TextOptions {
                height_mm: height,
                line_height_mm: height * 1.2,
                letter_spacing_mm: 0.0,
                horizontal_align: HorizontalAlign::Left,
                vertical_align: VerticalAlign::Bottom,
                uppercase: false,
                ..TextOptions::default()
            },
            connect_touching_glyphs: true,
        },
    )
    .map_err(|error| CalibrationError::Text(error.to_string()))?;
    let ink_width = layout.width_mm.max(layout.bounds_mm.width());
    let scale = if ink_width > width {
        width / ink_width
    } else {
        1.0
    };
    let mut path = layout.path;
    path.apply_affine(Affine::new([
        scale,
        0.0,
        0.0,
        scale,
        x - layout.bounds_mm.x0 * scale,
        y - layout.bounds_mm.y0 * scale,
    ]));
    Ok(path)
}

fn max_overscan(config: &CalibrationConfig) -> Result<[f64; 2], CalibrationError> {
    let mut maximum = [0.0_f64; 2];
    for row in 0..config.vertical.as_ref().map_or(1, |axis| axis.values.len()) {
        for column in 0..config.horizontal.values.len() {
            let recipe = recipe_at(
                config,
                config.horizontal.values[column],
                config.vertical.as_ref().map(|axis| axis.values[row]),
            )?;
            if recipe.mode == ProcessMode::Line {
                continue;
            }
            let angle = (recipe.angle_degrees % 180.0).to_radians();
            let mut value = [
                angle.cos().abs() * recipe.overscan_mm,
                angle.sin().abs() * recipe.overscan_mm,
            ];
            if recipe.cross_hatch {
                value = [value[0].max(value[1]); 2];
            }
            maximum[0] = maximum[0].max(value[0]);
            maximum[1] = maximum[1].max(value[1]);
        }
    }
    Ok(maximum)
}

fn rect_path(x: f64, y: f64, width: f64, height: f64) -> BezPath {
    polyline(
        &[
            (x, y),
            (x + width, y),
            (x + width, y + height),
            (x, y + height),
        ],
        true,
    )
}

fn polyline(points: &[(f64, f64)], close: bool) -> BezPath {
    let mut path = BezPath::new();
    if let Some((first, rest)) = points.split_first() {
        path.move_to(Point::new(first.0, first.1));
        for point in rest {
            path.line_to(Point::new(point.0, point.1));
        }
        if close {
            path.close_path();
        }
    }
    path
}

fn cell_color(row: usize, column: usize, width: usize) -> [u8; 3] {
    let index = row * width + column;
    let hue = (index as f64 * 0.618_033_988_749_895) % 1.0;
    let sector = (hue * 6.0).floor() as u8;
    let fraction = hue * 6.0 - f64::from(sector);
    let (p, q, t) = (
        48,
        (220.0 - 172.0 * fraction) as u8,
        (48.0 + 172.0 * fraction) as u8,
    );
    match sector % 6 {
        0 => [220, t, p],
        1 => [q, 220, p],
        2 => [p, 220, t],
        3 => [p, q, 220],
        4 => [t, p, 220],
        _ => [220, p, q],
    }
}

fn format_number(value: f64) -> String {
    let value = format!("{value:.6}");
    value.trim_end_matches('0').trim_end_matches('.').to_owned()
}

fn checkpoint(cancelled: &AtomicBool) -> Result<(), CalibrationError> {
    if cancelled.load(Ordering::Relaxed) {
        Err(CalibrationError::Cancelled)
    } else {
        Ok(())
    }
}

fn valid_cell_id(value: &str) -> bool {
    parse_cell_id(value).is_some()
}

fn parse_cell_id(value: &str) -> Option<(usize, usize)> {
    let (row, column) = value
        .strip_prefix('R')
        .and_then(|value| value.split_once('C'))?;
    let row = row.parse::<usize>().ok().filter(|value| *value > 0)?;
    let column = column.parse::<usize>().ok().filter(|value| *value > 0)?;
    Some((row, column))
}

fn finite(value: f64, label: &str) -> Result<(), CalibrationError> {
    if value.is_finite() {
        Ok(())
    } else {
        invalid(format!("{label} must be finite"))
    }
}

fn range(value: f64, minimum: f64, maximum: f64, label: &str) -> Result<(), CalibrationError> {
    finite(value, label)?;
    if (minimum..=maximum).contains(&value) {
        Ok(())
    } else {
        invalid(format!("{label} must be between {minimum} and {maximum}"))
    }
}

fn invalid<T>(message: impl Into<String>) -> Result<T, CalibrationError> {
    Err(CalibrationError::Invalid(message.into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Shape;
    use std::time::{Duration, Instant};

    #[test]
    fn every_family_and_type_transition_produces_valid_legacy_axes() {
        let mut config = CalibrationConfig::default();
        let mut kinds = Vec::new();
        for family in CalibrationKind::FAMILIES {
            kinds.extend_from_slice(family);
        }
        assert_eq!(kinds.len(), 19);
        kinds.sort_by_key(|kind| format!("{kind:?}"));
        kinds.dedup();
        assert_eq!(kinds.len(), 19);
        for previous in CalibrationKind::ALL {
            config.select_kind(previous);
            for next in CalibrationKind::ALL {
                config.select_kind(next);
                assert!(config.validate().is_ok(), "{previous:?} to {next:?}");
                assert!(CalibrationKind::FAMILIES[next.family()].contains(&next));
            }
        }
    }

    #[test]
    fn annotation_fallback_is_exact_and_present_malformed_records_are_not_repaired() {
        let config = CalibrationConfig::default();
        let old = serde_json::to_value(&config).unwrap();
        assert!(old.get("annotation_recipe").is_none());
        let decoded: CalibrationConfig = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(
            decoded.annotation_recipe(),
            AnnotationRecipe {
                speed_mm_min: 1_000.,
                power_percent: 10.
            }
        );
        for malformed in [
            serde_json::Value::Null,
            serde_json::json!({"speed_mm_min":100.}),
            serde_json::json!({"speed_mm_min":100.,"power_percent":10.,"unexpected":0}),
        ] {
            let mut value = old.clone();
            value["annotation_recipe"] = malformed;
            assert!(serde_json::from_value::<CalibrationConfig>(value).is_err());
        }
        let custom = CalibrationConfig {
            annotation_recipe: Some(AnnotationRecipe {
                speed_mm_min: 1234.567891,
                power_percent: 7.123456789,
            }),
            ..config
        };
        assert_eq!(
            serde_json::from_slice::<CalibrationConfig>(&serde_json::to_vec(&custom).unwrap())
                .unwrap(),
            custom
        );
        for bad in [
            AnnotationRecipe {
                speed_mm_min: 0.,
                power_percent: 10.,
            },
            AnnotationRecipe {
                speed_mm_min: 100.,
                power_percent: 101.,
            },
            AnnotationRecipe {
                speed_mm_min: f64::NAN,
                power_percent: 10.,
            },
        ] {
            let bad = CalibrationConfig {
                annotation_recipe: Some(bad),
                ..custom.clone()
            };
            assert!(bad.validate().is_err());
        }
    }

    #[test]
    fn long_exact_headers_keep_a_physical_gap_between_adjacent_columns() {
        let config = CalibrationConfig {
            horizontal: Sweep::explicit(AxisParameter::Power, vec![10.125, 42.987654321, 99.5])
                .unwrap(),
            vertical: Some(Sweep::explicit(AxisParameter::Speed, vec![251.5, 1000.125]).unwrap()),
            ..CalibrationConfig::default()
        };
        let output = generate(
            &config,
            [400., 400.],
            8.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        let paths = &output.pages[0].header_paths;
        // Row-major annotation order includes the first row's vertical value at1.
        let middle = paths[2].bounding_box();
        let next = paths[3].bounding_box();
        assert!(next.x0 - middle.x1 >= 1.9, "{middle:?} then {next:?}");
        assert_eq!(output.stored.config, config);
        assert_eq!(output.cells[1].recipe.power_percent, 42.987654321);
    }

    #[test]
    fn default_coupon_has_exact_recipes_and_finishes_below_five_seconds() {
        let started = Instant::now();
        let mut reported = vec![];
        let output = generate(
            &CalibrationConfig::default(),
            [400.0, 400.0],
            8.0,
            &AtomicBool::new(false),
            |done, total| reported.push((done, total)),
        )
        .unwrap();
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(output.cells.len(), 80);
        assert_eq!(output.cells[0].id, "R1C1");
        assert_eq!(output.cells[0].recipe.power_percent, 10.0);
        assert_eq!(output.cells[0].recipe.speed_mm_min, 250.0);
        assert_eq!(output.cells[79].recipe.power_percent, 100.0);
        assert_eq!(output.cells[79].recipe.speed_mm_min, 2_000.0);
        assert!(reported.windows(2).all(|pair| pair[0].0 <= pair[1].0));
        assert_eq!(reported.last(), Some(&(80, 80)));
    }

    #[test]
    fn all_legacy_kinds_generate_their_required_artwork() {
        for kind in CalibrationKind::ALL {
            let mut config = CalibrationConfig {
                kind,
                ..CalibrationConfig::default()
            };
            config.fixed_recipe.mode = kind.required_mode();
            config.horizontal = match kind {
                CalibrationKind::Interval => {
                    Sweep::linear(AxisParameter::Interval, 0.05, 0.2, 3).unwrap()
                }
                CalibrationKind::Fit => {
                    Sweep::linear(AxisParameter::Clearance, -0.1, 0.1, 3).unwrap()
                }
                CalibrationKind::ManualFocus => {
                    Sweep::linear(AxisParameter::FocusHeight, -1.0, 1.0, 3).unwrap()
                }
                CalibrationKind::Dither => {
                    Sweep::linear(AxisParameter::Algorithm, 0.0, 5.0, 6).unwrap()
                }
                _ => Sweep::linear(AxisParameter::Power, 10.0, 30.0, 3).unwrap(),
            };
            config.vertical = None;
            let output = generate(
                &config,
                [200.0, 100.0],
                5.0,
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap();
            assert_eq!(
                output.cells.len(),
                config.horizontal.values.len(),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn cancellation_returns_no_partial_proposal() {
        let flag = AtomicBool::new(false);
        let result = generate(
            &CalibrationConfig::default(),
            [400.0, 400.0],
            8.0,
            &flag,
            |done, _| {
                if done == 4 {
                    flag.store(true, Ordering::Relaxed);
                }
            },
        );
        assert_eq!(result, Err(CalibrationError::Cancelled));
    }

    #[test]
    fn matrix_headers_and_grid_are_page_local() {
        let config = CalibrationConfig {
            grid_lines: true,
            ..CalibrationConfig::default()
        };
        let output = generate(
            &config,
            [180.0, 120.0],
            8.0,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert!(output.pages.len() > 1);
        assert!(output
            .pages
            .iter()
            .all(|page| !page.header_paths.is_empty() && !page.grid_paths.is_empty()));
        for page in &output.pages {
            for path in page.header_paths.iter().chain(&page.grid_paths) {
                let bounds = path.bounding_box();
                assert!(bounds.x0 >= -1e-9 && bounds.y0 >= -1e-9);
                assert!(bounds.x1 <= page.size_mm[0] + 1e-9 && bounds.y1 <= page.size_mm[1] + 1e-9);
            }
        }
    }

    #[test]
    fn stored_results_are_manual_data_not_recipe_inputs() {
        let config = CalibrationConfig::default();
        let stored = StoredCalibration {
            schema_version: 1,
            publication: None,
            config: config.clone(),
            results: vec![ManualResult {
                cell_id: "R1C1".into(),
                status: ResultStatus::Accepted,
                notes: "Clean engraving".into(),
                kerf: None,
            }],
        };
        stored.validate().unwrap();
        let encoded = serde_json::to_vec(&stored).unwrap();
        let decoded: StoredCalibration = serde_json::from_slice(&encoded).unwrap();
        assert_eq!(decoded.config, config);
        assert_eq!(decoded.results[0].status, ResultStatus::Accepted);
    }

    #[test]
    fn manual_focus_is_explicit_metadata_not_an_automatic_machine_move() {
        let config = CalibrationConfig {
            kind: CalibrationKind::ManualFocus,
            fixed_recipe: Recipe {
                mode: ProcessMode::Line,
                ..Recipe::default()
            },
            horizontal: Sweep::linear(AxisParameter::FocusHeight, -1.0, 1.0, 3).unwrap(),
            vertical: None,
            ..CalibrationConfig::default()
        };
        let output = generate(
            &config,
            [200.0, 100.0],
            5.0,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(
            output
                .cells
                .iter()
                .map(|cell| cell.manual_setup.focus_height_mm.unwrap())
                .collect::<Vec<_>>(),
            vec![-1.0, 0.0, 1.0]
        );
        assert!(output.cells.iter().all(|cell| cell.recipe
            == Recipe {
                mode: ProcessMode::Line,
                ..config.fixed_recipe.clone()
            }));
        assert_eq!(output.pages.len(), 3);
    }

    fn uniformity_config(values: Vec<f64>) -> CalibrationConfig {
        let mut config = CalibrationConfig::default();
        config.select_kind(CalibrationKind::Uniformity);
        config.horizontal = Sweep::explicit(AxisParameter::Position, values).unwrap();
        config
    }

    #[test]
    fn uniformity_distributes_samples_across_the_full_usable_sheet() {
        let mut config = uniformity_config(vec![1., 2., 3., 4., 5.]);
        config.sample_size_mm = 20.;
        config.label_height_mm = 5.;
        config.gap_mm = 4.;
        let output = generate(
            &config,
            [400., 300.],
            10.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();

        assert_eq!(output.pages.len(), 1);
        assert_eq!(output.footprint_mm, [400., 300.]);
        assert_eq!(
            output
                .cells
                .iter()
                .map(|cell| (cell.id.as_str(), cell.page, cell.origin_mm))
                .collect::<Vec<_>>(),
            vec![
                ("R1C1", 0, [10., 15.]),
                ("R1C2", 0, [190., 15.]),
                ("R1C3", 0, [370., 15.]),
                ("R1C4", 0, [10., 270.]),
                ("R1C5", 0, [190., 270.]),
            ]
        );
        assert!(output.pages[0].header_paths.is_empty());
        assert!(output.pages[0].grid_paths.is_empty());
    }

    #[test]
    fn a_single_uniformity_sample_is_centered_with_its_label_envelope() {
        let mut config = uniformity_config(vec![1.]);
        config.sample_size_mm = 20.;
        config.label_height_mm = 5.;
        let output = generate(
            &config,
            [400., 300.],
            10.,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();

        assert_eq!(output.cells[0].origin_mm, [190., 142.5]);
        assert_eq!(output.footprint_mm, [400., 300.]);
    }

    #[test]
    fn uniformity_paginates_deterministically_without_exceeding_its_envelopes() {
        let mut config = uniformity_config(vec![1., 2., 3., 4., 5.]);
        config.sample_size_mm = 20.;
        config.label_height_mm = 5.;
        config.gap_mm = 4.;
        config.fixed_recipe.overscan_mm = 3.;
        config.fixed_recipe.angle_degrees = 0.;
        let output =
            generate(&config, [70., 70.], 10., &AtomicBool::new(false), |_, _| {}).unwrap();

        assert_eq!(output.pages.len(), 5);
        assert_eq!(
            output
                .cells
                .iter()
                .map(|cell| cell.page)
                .collect::<Vec<_>>(),
            vec![0, 1, 2, 3, 4]
        );
        assert_eq!(
            output
                .cells
                .iter()
                .map(|cell| cell.id.as_str())
                .collect::<Vec<_>>(),
            vec!["R1C1", "R1C2", "R1C3", "R1C4", "R1C5"]
        );
        for cell in &output.cells {
            let envelope_x0 = cell.origin_mm[0] - 3.;
            let envelope_y0 = cell.origin_mm[1] - config.label_height_mm;
            let envelope_x1 = cell.origin_mm[0] + config.sample_size_mm + 3.;
            let envelope_y1 = cell.origin_mm[1] + config.sample_size_mm;
            assert!(envelope_x0 >= 10. && envelope_y0 >= 10.);
            assert!(envelope_x1 <= 60. && envelope_y1 <= 60.);
        }
    }
}
