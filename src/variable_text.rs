//! Pure, literal variable-data planning.
//!
//! Parsing and layout planning never edit artwork. Publication helpers operate on private
//! proposals or inside an application-owned atomic transaction. The app owns commit/rollback,
//! so preparing or reviewing a proposal cannot accidentally publish artwork.

pub mod data_input;
pub(crate) mod generation;
pub(crate) mod grouping;
pub(crate) mod import_data;
pub(crate) mod publication;
pub mod source_refresh;
pub mod update;
pub mod update_plan;

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::{atomic::AtomicBool, Arc};

use crate::{
    document::{Object, PageId, TextSource},
    text::{
        layout_outline, layout_single_line, parse_single_line_font, HorizontalAlign,
        SingleLineOptions, TextLayout, TextOptions, VerticalAlign,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) const MAX_FIELDS: usize = 256;
pub(crate) const MAX_ROWS: usize = 100_000;
pub(crate) const MAX_CELL_SCALARS: usize = 16_384;
const MAX_ITEMS: usize = 1_000_000;
const MAX_DATA_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Row {
    pub id: String,
    pub values: Vec<String>,
    pub included: bool,
    /// Literal positive integer. Kept as text to preserve imported data until validation.
    pub quantity: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Dataset {
    pub fields: Vec<Field>,
    pub rows: Vec<Row>,
    pub quantities: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FitPolicy {
    KeepSize,
    Wrap,
    ReduceToFit,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TextBinding {
    pub source_index: usize,
    pub field_id: String,
    pub required: bool,
    pub prefix: String,
    pub suffix: String,
    pub policy: FitPolicy,
    pub width_mm: f64,
    pub height_mm: f64,
    pub minimum_height_mm: f64,
    pub maximum_lines: usize,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DestinationMode {
    Page,
    Matrix,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FillOrder {
    Rows,
    Columns,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SeriesLayout {
    pub mode: DestinationMode,
    pub page_size_mm: [f64; 2],
    pub columns: usize,
    pub rows: usize,
    pub gap_mm: [f64; 2],
    pub margin_mm: f64,
    pub order: FillOrder,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExpandedRow<'a> {
    pub row_index: usize,
    pub row_id: &'a str,
    pub copy_ordinal: u32,
    pub values: &'a [String],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Destination {
    pub page_index: usize,
    pub translation_mm: [f64; 2],
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VariableKind {
    Text,
    Code,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VariableBinding {
    pub source_object_id: u64,
    pub field_id: String,
    pub required: bool,
    pub prefix: String,
    pub suffix: String,
    pub policy: FitPolicy,
    pub width_mm: f64,
    pub height_mm: f64,
    pub minimum_height_mm: f64,
    pub maximum_lines: usize,
    pub kind: VariableKind,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PersistedVariableTemplate {
    pub schema: u32,
    pub id: String,
    pub template_page_id: PageId,
    pub source_object_ids: Vec<u64>,
    /// Immutable authoritative template used for reviewed regeneration even if live sources are
    /// later deleted. IDs above are provenance only and never silently retarget another object.
    pub source_snapshots: Arc<Vec<Object>>,
    pub template_fingerprint: [u8; 32],
    pub dataset: Arc<Dataset>,
    pub bindings: Arc<Vec<VariableBinding>>,
    pub layout: SeriesLayout,
    pub generated_page_ids: Vec<PageId>,
    pub generated_object_ids: Vec<u64>,
    /// Reviewed ownership ledger for safe updates. Older records may have an empty ledger and can
    /// still be reopened or appended, but cannot replace existing output automatically.
    #[serde(default)]
    pub generated: Arc<Vec<GeneratedObjectOwnership>>,
    /// Explicit exclusions retained across later series updates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub detached_item_keys: Vec<String>,
    /// Last explicitly generated inputs; Save-only must preserve these baselines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_definition_fingerprint: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "input_baselines_empty")]
    pub generated_value_fingerprints: Arc<BTreeMap<String, [u8; 32]>>,
}

fn input_baselines_empty(values: &Arc<BTreeMap<String, [u8; 32]>>) -> bool {
    values.is_empty()
}

pub(crate) fn value_fingerprint(values: &[String]) -> Result<[u8; 32], VariableError> {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, values).map_err(|e| VariableError::Invalid(e.to_string()))?;
    Ok(hash.finalize().into())
}

pub(crate) fn definition_fingerprint(
    template: [u8; 32],
    bindings: &[VariableBinding],
) -> Result<[u8; 32], VariableError> {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &(template, bindings))
        .map_err(|e| VariableError::Invalid(e.to_string()))?;
    Ok(hash.finalize().into())
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratedObjectOwnership {
    pub item_key: String,
    pub page_id: PageId,
    pub object_id: u64,
    pub source_object_id: u64,
    pub object_fingerprint: [u8; 32],
    /// Absent in old ledgers: never infer from potentially edited live artwork.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<update::OutputBaseline>,
}

#[derive(Clone, Debug)]
pub struct FittedText {
    pub source: TextSource,
    pub layout: TextLayout,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VariableError {
    Invalid(String),
    Delimited(String),
    MissingField(String),
    RequiredValue { row: usize, field: String },
    DoesNotFit(String),
}

impl fmt::Display for VariableError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message) | Self::Delimited(message) | Self::DoesNotFit(message) => {
                formatter.write_str(message)
            }
            Self::MissingField(field) => write!(formatter, "unknown variable field {field}"),
            Self::RequiredValue { row, field } => {
                write!(formatter, "row {row}: required field {field} is empty")
            }
        }
    }
}

impl std::error::Error for VariableError {}

impl Dataset {
    pub fn validate(&self) -> Result<(), VariableError> {
        if self.fields.is_empty() || self.fields.len() > MAX_FIELDS {
            return Err(VariableError::Invalid(format!(
                "dataset must contain 1 to {MAX_FIELDS} fields"
            )));
        }
        if self.rows.len() > MAX_ROWS {
            return Err(VariableError::Invalid(format!(
                "dataset exceeds {MAX_ROWS} rows"
            )));
        }
        let mut field_ids = HashSet::new();
        let mut labels = HashSet::new();
        for field in &self.fields {
            if field.id.trim().is_empty() || field.label.trim().is_empty() {
                return Err(VariableError::Invalid(
                    "fields need stable IDs and nonempty labels".into(),
                ));
            }
            if matches!(field.label.as_str(), "_row_id" | "_included" | "_quantity") {
                return Err(VariableError::Invalid(format!(
                    "{} is a reserved field label",
                    field.label
                )));
            }
            if !field_ids.insert(field.id.as_str()) || !labels.insert(field.label.as_str()) {
                return Err(VariableError::Invalid(
                    "duplicate field identity or label".into(),
                ));
            }
        }
        let mut row_ids = HashSet::new();
        let mut data_bytes = self
            .fields
            .iter()
            .try_fold(0usize, |total, field| {
                total
                    .checked_add(field.id.len())?
                    .checked_add(field.label.len())
            })
            .ok_or_else(|| VariableError::Invalid("dataset size overflow".into()))?;
        for (index, row) in self.rows.iter().enumerate() {
            if row.id.is_empty() || !row_ids.insert(row.id.as_str()) {
                return Err(VariableError::Invalid(format!(
                    "row {} has a missing or duplicate identity",
                    index + 1
                )));
            }
            if row.values.len() != self.fields.len() {
                return Err(VariableError::Invalid(format!(
                    "row {} width differs from the field mapping",
                    index + 1
                )));
            }
            if row
                .values
                .iter()
                .any(|value| value.chars().count() > MAX_CELL_SCALARS)
            {
                return Err(VariableError::Invalid(format!(
                    "row {} contains a cell longer than {MAX_CELL_SCALARS} characters",
                    index + 1
                )));
            }
            data_bytes = row
                .values
                .iter()
                .try_fold(
                    data_bytes
                        .checked_add(row.id.len())
                        .and_then(|total| total.checked_add(row.quantity.len()))
                        .ok_or_else(|| VariableError::Invalid("dataset size overflow".into()))?,
                    |total, value| total.checked_add(value.len()),
                )
                .ok_or_else(|| VariableError::Invalid("dataset size overflow".into()))?;
            if data_bytes > MAX_DATA_BYTES {
                return Err(VariableError::Invalid(format!(
                    "literal dataset exceeds the {} MiB budget",
                    MAX_DATA_BYTES / 1024 / 1024
                )));
            }
            if self.quantities && row.included && row.values.iter().any(|value| !value.is_empty()) {
                positive_quantity(&row.quantity, index + 1)?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn expand(&self) -> Result<Vec<ExpandedRow<'_>>, VariableError> {
        self.expand_cancel(&std::sync::atomic::AtomicBool::new(false))
    }

    pub fn expand_cancel(
        &self,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Vec<ExpandedRow<'_>>, VariableError> {
        check_cancel(cancel)?;
        self.validate()?;
        let mut result = Vec::new();
        let mut expanded_bytes = 0usize;
        for (index, row) in self.rows.iter().enumerate() {
            check_cancel(cancel)?;
            if !row.included || row.values.iter().all(String::is_empty) {
                continue;
            }
            let count = if self.quantities {
                positive_quantity(&row.quantity, index + 1)?
            } else {
                1
            };
            if result.len().saturating_add(count as usize) > MAX_ITEMS {
                return Err(VariableError::Invalid(format!(
                    "expanded dataset exceeds {MAX_ITEMS} items"
                )));
            }
            let row_bytes = row
                .values
                .iter()
                .try_fold(row.id.len(), |total, value| total.checked_add(value.len()))
                .ok_or_else(|| VariableError::Invalid("expanded dataset size overflow".into()))?;
            expanded_bytes = row_bytes
                .checked_mul(count as usize)
                .and_then(|bytes| expanded_bytes.checked_add(bytes))
                .filter(|bytes| *bytes <= MAX_DATA_BYTES)
                .ok_or_else(|| {
                    VariableError::Invalid(
                        "expanded literal dataset exceeds the 64 MiB budget".into(),
                    )
                })?;
            for ordinal in 1..=count {
                check_cancel(cancel)?;
                result.push(ExpandedRow {
                    row_index: index + 1,
                    row_id: &row.id,
                    copy_ordinal: ordinal,
                    values: &row.values,
                });
            }
        }
        Ok(result)
    }

    pub fn resolve_text(
        &self,
        row: &ExpandedRow<'_>,
        binding: &TextBinding,
    ) -> Result<Option<String>, VariableError> {
        binding.validate()?;
        let field_index = self
            .fields
            .iter()
            .position(|field| field.id == binding.field_id)
            .ok_or_else(|| VariableError::MissingField(binding.field_id.clone()))?;
        let value = row
            .values
            .get(field_index)
            .ok_or_else(|| VariableError::Invalid("expanded row width changed".into()))?;
        if value.trim().is_empty() {
            return if binding.required {
                Err(VariableError::RequiredValue {
                    row: row.row_index,
                    field: self.fields[field_index].label.clone(),
                })
            } else {
                Ok(None)
            };
        }
        Ok(Some(format!(
            "{}{}{}",
            binding.prefix, value, binding.suffix
        )))
    }
}

impl TextBinding {
    pub fn validate(&self) -> Result<(), VariableError> {
        if self.field_id.is_empty() || self.maximum_lines == 0 {
            return Err(VariableError::Invalid(
                "text binding needs a field and at least one line".into(),
            ));
        }
        if ![self.width_mm, self.height_mm, self.minimum_height_mm]
            .into_iter()
            .all(f64::is_finite)
            || self.width_mm < 0.0
            || self.height_mm < 0.0
            || self.minimum_height_mm <= 0.0
        {
            return Err(VariableError::Invalid(
                "fit dimensions must be finite; limits are nonnegative and minimum height is positive"
                    .into(),
            ));
        }
        Ok(())
    }
}

impl VariableBinding {
    pub fn text_fit(&self, source_index: usize) -> Result<TextBinding, VariableError> {
        if self.kind != VariableKind::Text {
            return Err(VariableError::Invalid(
                "a code binding cannot be evaluated as text".into(),
            ));
        }
        let binding = TextBinding {
            source_index,
            field_id: self.field_id.clone(),
            required: self.required,
            prefix: self.prefix.clone(),
            suffix: self.suffix.clone(),
            policy: self.policy,
            width_mm: self.width_mm,
            height_mm: self.height_mm,
            minimum_height_mm: self.minimum_height_mm,
            maximum_lines: self.maximum_lines,
        };
        binding.validate()?;
        Ok(binding)
    }

    fn validate(&self) -> Result<(), VariableError> {
        if self.source_object_id == 0 {
            return Err(VariableError::Invalid(
                "variable binding source object is invalid".into(),
            ));
        }
        if self.kind == VariableKind::Code && self.policy != FitPolicy::KeepSize {
            return Err(VariableError::Invalid(
                "code bindings support Keep size only; code sizing remains explicit".into(),
            ));
        }
        TextBinding {
            source_index: 0,
            field_id: self.field_id.clone(),
            required: self.required,
            prefix: self.prefix.clone(),
            suffix: self.suffix.clone(),
            policy: self.policy,
            width_mm: self.width_mm,
            height_mm: self.height_mm,
            minimum_height_mm: self.minimum_height_mm,
            maximum_lines: self.maximum_lines,
        }
        .validate()
    }
}

impl PersistedVariableTemplate {
    pub const SCHEMA: u32 = 1;

    pub fn validate(&self) -> Result<(), VariableError> {
        self.validate_cancel(&AtomicBool::new(false))
    }

    pub(crate) fn validate_cancel(&self, cancel: &AtomicBool) -> Result<(), VariableError> {
        self.validate_structure()?;
        if template_fingerprint_cancel(&self.source_snapshots, cancel)? != self.template_fingerprint
        {
            return Err(VariableError::Invalid(
                "variable template fingerprint does not match its immutable snapshot".into(),
            ));
        }
        Ok(())
    }

    /// Cheap validation suitable for the document's frequent command checks. It deliberately
    /// does not serialize embedded fonts/images. Call `validate` on admission, load and save.
    pub fn validate_structure(&self) -> Result<(), VariableError> {
        if self.schema != Self::SCHEMA || self.id.trim().is_empty() {
            return Err(VariableError::Invalid(
                "unsupported or unnamed variable template".into(),
            ));
        }
        self.dataset.validate()?;
        self.layout.validate()?;
        if self.source_object_ids.is_empty()
            || self.source_object_ids.len() > 256
            || self.bindings.is_empty()
            || self.bindings.len() > 256
        {
            return Err(VariableError::Invalid(
                "variable template needs 1 to 256 source objects and bindings".into(),
            ));
        }
        let sources: HashSet<_> = self.source_object_ids.iter().copied().collect();
        if sources.len() != self.source_object_ids.len()
            || self.source_snapshots.len() != self.source_object_ids.len()
            || self
                .source_snapshots
                .iter()
                .map(|object| object.id)
                .collect::<Vec<_>>()
                != self.source_object_ids
            || self
                .bindings
                .iter()
                .any(|binding| !sources.contains(&binding.source_object_id))
        {
            return Err(VariableError::Invalid(
                "variable bindings must target unique template source objects".into(),
            ));
        }
        for object in self.source_snapshots.iter() {
            if !object.location.is_page(self.template_page_id)
                || object.origin.into_iter().any(|value| !value.is_finite())
                || object
                    .size
                    .into_iter()
                    .any(|value| !value.is_finite() || value <= 0.0)
                || object.placement.validate().is_err()
                || object
                    .content_source
                    .as_ref()
                    .is_some_and(|source| source.validate().is_err())
            {
                return Err(VariableError::Invalid(
                    "variable template contains invalid source artwork".into(),
                ));
            }
        }
        let field_ids: HashSet<_> = self.dataset.fields.iter().map(|field| &field.id).collect();
        let mut targets = HashSet::new();
        for binding in self.bindings.iter() {
            binding.validate()?;
            if !field_ids.contains(&binding.field_id) || !targets.insert(binding.source_object_id) {
                return Err(VariableError::Invalid(
                    "variable binding has an unknown field or duplicate source".into(),
                ));
            }
        }
        if self
            .generated_page_ids
            .iter()
            .copied()
            .collect::<HashSet<_>>()
            .len()
            != self.generated_page_ids.len()
            || self
                .generated_object_ids
                .iter()
                .copied()
                .collect::<HashSet<_>>()
                .len()
                != self.generated_object_ids.len()
        {
            return Err(VariableError::Invalid(
                "generated page or object identities are duplicated".into(),
            ));
        }
        if self.generated_page_ids.len() > MAX_ITEMS || self.generated_object_ids.len() > MAX_ITEMS
        {
            return Err(VariableError::Invalid(
                "variable template provenance exceeds the item budget".into(),
            ));
        }
        if self.generated.len() > MAX_ITEMS {
            return Err(VariableError::Invalid(
                "variable output ownership exceeds the item budget".into(),
            ));
        }
        let mut detached = HashSet::new();
        if self.detached_item_keys.len() > MAX_ITEMS
            || self
                .detached_item_keys
                .iter()
                .any(|key| key.is_empty() || key.len() > 1024 || !detached.insert(key.as_str()))
        {
            return Err(VariableError::Invalid(
                "Invalid detached variable item identities".into(),
            ));
        }
        let item_keys: HashSet<_> = self
            .generated
            .iter()
            .map(|part| part.item_key.as_str())
            .collect();
        if self.generated_value_fingerprints.len() > MAX_ITEMS
            || self
                .generated_value_fingerprints
                .keys()
                .any(|key| !item_keys.contains(key.as_str()))
            || (self.generated.is_empty() && self.generated_definition_fingerprint.is_some())
        {
            return Err(VariableError::Invalid(
                "Generated input baselines do not match owned copies".into(),
            ));
        }
        let generated_ids: HashSet<_> = self.generated_object_ids.iter().copied().collect();
        let generated_pages: HashSet<_> = self.generated_page_ids.iter().copied().collect();
        let mut owned_ids = HashSet::new();
        for owned in self.generated.iter() {
            if let Some(baseline) = &owned.baseline {
                baseline.validate()?;
            }
            if detached.contains(owned.item_key.as_str())
                || owned.item_key.len() > 1024
                || owned.item_key.trim().is_empty()
                || !generated_ids.contains(&owned.object_id)
                || !generated_pages.contains(&owned.page_id)
                || !sources.contains(&owned.source_object_id)
                || !owned_ids.insert(owned.object_id)
            {
                return Err(VariableError::Invalid(
                    "variable output ownership does not match its reviewed series".into(),
                ));
            }
        }
        Ok(())
    }
}

struct FingerprintWriter<'a> {
    digest: Sha256,
    bytes: usize,
    limit: usize,
    cancel: &'a std::sync::atomic::AtomicBool,
}
impl std::io::Write for FingerprintWriter<'_> {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        if self.cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err(std::io::Error::other("fingerprint cancelled"));
        }
        let next = self
            .bytes
            .checked_add(buffer.len())
            .filter(|n| *n <= self.limit)
            .ok_or_else(|| std::io::Error::other("fingerprint work budget exceeded"))?;
        self.digest.update(buffer);
        self.bytes = next;
        Ok(buffer.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
pub(crate) fn bounded_fingerprint<T: Serialize + ?Sized>(
    value: &T,
    limit: usize,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<[u8; 32], VariableError> {
    let mut writer = FingerprintWriter {
        digest: Sha256::new(),
        bytes: 0,
        limit,
        cancel,
    };
    {
        use std::io::Write;
        let mut buffer = std::io::BufWriter::with_capacity(16 * 1024, &mut writer);
        serde_json::to_writer(&mut buffer, value).map_err(|error| {
            VariableError::Invalid(format!("cannot fingerprint snapshot: {error}"))
        })?;
        buffer.flush().map_err(|error| {
            VariableError::Invalid(format!("cannot fingerprint snapshot: {error}"))
        })?;
    }
    Ok(writer.digest.finalize().into())
}
pub fn template_fingerprint(objects: &[Object]) -> Result<[u8; 32], VariableError> {
    template_fingerprint_cancel(objects, &std::sync::atomic::AtomicBool::new(false))
}
pub fn template_fingerprint_cancel(
    objects: &[Object],
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<[u8; 32], VariableError> {
    bounded_fingerprint(objects, 128 * 1024 * 1024, cancel)
}
pub fn object_fingerprint(object: &Object) -> Result<[u8; 32], VariableError> {
    object_fingerprint_cancel(object, &std::sync::atomic::AtomicBool::new(false))
}
pub(crate) fn object_fingerprint_cancel(
    object: &Object,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<[u8; 32], VariableError> {
    bounded_fingerprint(object, 64 * 1024 * 1024, cancel)
}

fn check_cancel(cancel: &std::sync::atomic::AtomicBool) -> Result<(), VariableError> {
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        Err(VariableError::Invalid(
            "Variable generation cancelled".into(),
        ))
    } else {
        Ok(())
    }
}

impl SeriesLayout {
    pub fn positions(&self, bounds: &[[f64; 4]]) -> Result<Vec<Destination>, VariableError> {
        self.validate()?;
        if bounds.is_empty() {
            return Ok(Vec::new());
        }
        if bounds.iter().flatten().any(|value| !value.is_finite())
            || bounds
                .iter()
                .any(|bounds| bounds[2] < bounds[0] || bounds[3] < bounds[1])
        {
            return Err(VariableError::Invalid("item bounds are invalid".into()));
        }
        let cell_width = bounds
            .iter()
            .map(|bounds| bounds[2] - bounds[0])
            .fold(0.0, f64::max);
        let cell_height = bounds
            .iter()
            .map(|bounds| bounds[3] - bounds[1])
            .fold(0.0, f64::max);
        if self.mode == DestinationMode::Matrix {
            let needed_width = self.columns as f64 * cell_width
                + self.columns.saturating_sub(1) as f64 * self.gap_mm[0]
                + 2.0 * self.margin_mm;
            let needed_height = self.rows as f64 * cell_height
                + self.rows.saturating_sub(1) as f64 * self.gap_mm[1]
                + 2.0 * self.margin_mm;
            if needed_width > self.page_size_mm[0] + 1e-7
                || needed_height > self.page_size_mm[1] + 1e-7
            {
                return Err(VariableError::DoesNotFit(
                    "complete item matrix does not fit; items are never scaled implicitly".into(),
                ));
            }
        }
        let slots = self.rows * self.columns;
        bounds
            .iter()
            .enumerate()
            .map(|(index, bounds)| {
                if self.mode == DestinationMode::Page {
                    if bounds[0] < -1e-7
                        || bounds[1] < -1e-7
                        || bounds[2] > self.page_size_mm[0] + 1e-7
                        || bounds[3] > self.page_size_mm[1] + 1e-7
                    {
                        return Err(VariableError::DoesNotFit(format!(
                            "item {} exceeds the output page",
                            index + 1
                        )));
                    }
                    return Ok(Destination {
                        page_index: index,
                        translation_mm: [0.0, 0.0],
                    });
                }
                let page_index = index / slots;
                let slot = index % slots;
                let (row, column) = match self.order {
                    FillOrder::Rows => (slot / self.columns, slot % self.columns),
                    FillOrder::Columns => (slot % self.rows, slot / self.rows),
                };
                Ok(Destination {
                    page_index,
                    translation_mm: [
                        self.margin_mm + column as f64 * (cell_width + self.gap_mm[0]) - bounds[0],
                        self.margin_mm + row as f64 * (cell_height + self.gap_mm[1]) - bounds[1],
                    ],
                })
            })
            .collect()
    }

    fn validate(&self) -> Result<(), VariableError> {
        if self.columns == 0 || self.rows == 0 {
            return Err(VariableError::Invalid(
                "matrix rows and columns must be positive".into(),
            ));
        }
        if !self
            .page_size_mm
            .into_iter()
            .chain(self.gap_mm)
            .chain([self.margin_mm])
            .all(f64::is_finite)
            || self.page_size_mm[0] <= 0.0
            || self.page_size_mm[1] <= 0.0
            || self.gap_mm[0] < 0.0
            || self.gap_mm[1] < 0.0
            || self.margin_mm < 0.0
        {
            return Err(VariableError::Invalid(
                "page dimensions and spacing are invalid".into(),
            ));
        }
        Ok(())
    }
}

pub fn serial_values(
    start: i64,
    step: i64,
    count: usize,
    digits: usize,
    prefix: &str,
    suffix: &str,
) -> Result<Vec<String>, VariableError> {
    serial_values_cancel(
        start,
        step,
        count,
        digits,
        (prefix, suffix),
        &std::sync::atomic::AtomicBool::new(false),
    )
}

pub fn serial_values_cancel(
    start: i64,
    step: i64,
    count: usize,
    digits: usize,
    affixes: (&str, &str),
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Vec<String>, VariableError> {
    let (prefix, suffix) = affixes;
    if count > MAX_ROWS || digits > 32 {
        return Err(VariableError::Invalid(
            "serial count or digit width exceeds the bounded limit".into(),
        ));
    }
    check_cancel(cancel)?;
    if count == 0 {
        return Ok(Vec::new());
    }
    if prefix
        .chars()
        .count()
        .saturating_add(suffix.chars().count())
        > MAX_CELL_SCALARS
    {
        return Err(VariableError::Invalid(
            "Serial affixes exceed the cell budget".into(),
        ));
    }
    let mut bytes = 0usize;
    (0..count)
        .map(|index| {
            check_cancel(cancel)?;
            let offset = step
                .checked_mul(index as i64)
                .ok_or_else(|| VariableError::Invalid("serial arithmetic overflowed".into()))?;
            let number = start
                .checked_add(offset)
                .ok_or_else(|| VariableError::Invalid("serial arithmetic overflowed".into()))?;
            let sign = if number < 0 { "-" } else { "" };
            let magnitude = number.unsigned_abs();
            let value = format!(
                "{prefix}{sign}{magnitude:0digits$}{suffix}",
                digits = digits
            );
            if value.chars().count() > MAX_CELL_SCALARS {
                return Err(VariableError::Invalid(
                    "Serial value exceeds the cell budget".into(),
                ));
            }
            bytes = bytes
                .checked_add(value.len())
                .ok_or_else(|| VariableError::Invalid("Serial size overflow".into()))?;
            if bytes > MAX_DATA_BYTES {
                return Err(VariableError::Invalid(
                    "Serial values exceed the native data-byte budget".into(),
                ));
            }
            Ok(value)
        })
        .collect()
}

/// Resolves one literal text value against an immutable editable-text source.
///
/// `KeepSize` never scales. `Wrap` inserts line breaks at spaces and rejects bent text.
/// `ReduceToFit` scales capital height, baseline distance and absolute letter spacing together,
/// retaining their proportions and the exact embedded physical font face.
pub fn fit_text(
    source: &TextSource,
    value: &str,
    binding: &TextBinding,
) -> Result<FittedText, VariableError> {
    fit_text_cancel(
        source,
        value,
        binding,
        &std::sync::atomic::AtomicBool::new(false),
    )
}

pub fn fit_text_cancel(
    source: &TextSource,
    value: &str,
    binding: &TextBinding,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<FittedText, VariableError> {
    check_cancel(cancel)?;
    binding.validate()?;
    let mut candidate = source.clone();
    candidate.content = value.to_owned();
    let mut layout = layout_source(&candidate)?;
    check_cancel(cancel)?;
    if fits(&layout, binding) {
        return Ok(FittedText {
            source: candidate,
            layout,
        });
    }
    match binding.policy {
        FitPolicy::KeepSize => {}
        FitPolicy::Wrap => {
            if candidate.bend_angle_degrees != 0.0 {
                return Err(VariableError::DoesNotFit(
                    "wrapping circular bent text is unsupported".into(),
                ));
            }
            if binding.width_mm <= 0.0 {
                return Err(VariableError::DoesNotFit(
                    "Wrap needs a positive fit width".into(),
                ));
            }
            candidate.content = wrap_content(&candidate, value, binding.width_mm, cancel)?;
            layout = layout_source(&candidate)?;
        }
        FitPolicy::ReduceToFit => {
            let ratio = [
                (binding.width_mm > 0.0).then_some(binding.width_mm / layout.width_mm),
                (binding.height_mm > 0.0).then_some(binding.height_mm / layout.height_mm),
            ]
            .into_iter()
            .flatten()
            .fold(1.0, f64::min);
            if !ratio.is_finite() || ratio <= 0.0 {
                return Err(VariableError::DoesNotFit(
                    "text cannot be reduced into the requested area".into(),
                ));
            }
            if candidate.height_mm * ratio < binding.minimum_height_mm - 1e-7 {
                return Err(VariableError::DoesNotFit(
                    "text would be smaller than the minimum height".into(),
                ));
            }
            candidate.height_mm *= ratio;
            candidate.line_height_mm *= ratio;
            candidate.letter_spacing_mm *= ratio;
            layout = layout_source(&candidate)?;
        }
    }
    check_cancel(cancel)?;
    if !fits(&layout, binding) {
        return Err(VariableError::DoesNotFit(
            "text exceeds its fit area or maximum line count".into(),
        ));
    }
    Ok(FittedText {
        source: candidate,
        layout,
    })
}

fn wrap_content(
    source: &TextSource,
    value: &str,
    width_mm: f64,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<String, VariableError> {
    let mut output = Vec::new();
    for paragraph in value.split('\n') {
        let mut line = String::new();
        for word in paragraph.split_inclusive(' ') {
            check_cancel(cancel)?;
            let trial = format!("{line}{word}");
            let mut trial_source = source.clone();
            trial_source.content = trial.clone();
            let too_wide = layout_source(&trial_source)?.width_mm > width_mm + 1e-7;
            if too_wide && !line.trim().is_empty() {
                output.push(line.trim_end().to_owned());
                line = word.trim_start().to_owned();
            } else {
                line = trial;
            }
        }
        output.push(line.trim_end().to_owned());
    }
    Ok(output.join("\n"))
}

fn layout_source(source: &TextSource) -> Result<TextLayout, VariableError> {
    let options = TextOptions {
        height_mm: source.height_mm,
        line_height_mm: source.line_height_mm,
        letter_spacing_mm: source.letter_spacing_mm,
        horizontal_align: match source.horizontal_align {
            1 => HorizontalAlign::Center,
            2 => HorizontalAlign::Right,
            _ => HorizontalAlign::Left,
        },
        vertical_align: match source.vertical_align {
            1 => VerticalAlign::Middle,
            2 => VerticalAlign::Top,
            _ => VerticalAlign::Bottom,
        },
        uppercase: source.uppercase,
        welded: source.welded,
        bend_angle_degrees: source.bend_angle_degrees,
    };
    let result = if source.monoline {
        parse_single_line_font(&source.font_data).and_then(|font| {
            layout_single_line(
                &font,
                &source.content,
                SingleLineOptions {
                    text: options,
                    connect_touching_glyphs: true,
                },
            )
        })
    } else {
        layout_outline(
            &source.font_data,
            source.face_index,
            &source.content,
            options,
        )
    };
    result.map_err(|error| VariableError::DoesNotFit(error.to_string()))
}

fn fits(layout: &TextLayout, binding: &TextBinding) -> bool {
    (binding.width_mm <= 0.0 || layout.width_mm <= binding.width_mm + 1e-7)
        && (binding.height_mm <= 0.0 || layout.height_mm <= binding.height_mm + 1e-7)
        && layout.line_count <= binding.maximum_lines
}

/// Parses RFC-4180-style quoted comma, semicolon or tab data with one header row.
pub fn parse_delimited(text: &str, delimiter: char) -> Result<Dataset, VariableError> {
    parse_delimited_cancellable(text, delimiter, &std::sync::atomic::AtomicBool::new(false))
}

pub(crate) fn parse_delimited_cancellable(
    text: &str,
    delimiter: char,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Dataset, VariableError> {
    if text.len() > MAX_DATA_BYTES {
        return Err(VariableError::Delimited(
            "Delimited input exceeds the 64 MiB limit".into(),
        ));
    }
    if !matches!(delimiter, ',' | ';' | '\t') {
        return Err(VariableError::Delimited(
            "delimiter must be comma, semicolon or tab".into(),
        ));
    }
    let table = parse_rows_cancellable(
        text.strip_prefix('\u{feff}').unwrap_or(text),
        delimiter,
        cancel,
    )?;
    let Some((header, body)) = table.split_first() else {
        return Err(VariableError::Delimited("no data rows".into()));
    };
    if header.is_empty() {
        return Err(VariableError::Delimited("header is empty".into()));
    }
    let fields = header
        .iter()
        .enumerate()
        .map(|(index, label)| Field {
            id: format!("field-{}", index + 1),
            label: label.clone(),
        })
        .collect::<Vec<_>>();
    let mut rows = Vec::new();
    for (index, values) in body.iter().enumerate() {
        if values.len() != fields.len() {
            return Err(VariableError::Delimited(format!(
                "row {} has {} cells; expected {}",
                index + 2,
                values.len(),
                fields.len()
            )));
        }
        rows.push(Row {
            id: format!("row-{}", index + 1),
            values: values.clone(),
            included: true,
            quantity: "1".into(),
        });
    }
    while rows
        .last()
        .is_some_and(|row| row.values.iter().all(String::is_empty))
    {
        rows.pop();
    }
    let dataset = Dataset {
        fields,
        rows,
        quantities: false,
    };
    dataset.validate()?;
    Ok(dataset)
}

pub(crate) fn parse_rows(text: &str, delimiter: char) -> Result<Vec<Vec<String>>, VariableError> {
    parse_rows_cancellable(text, delimiter, &std::sync::atomic::AtomicBool::new(false))
}

fn parse_rows_cancellable(
    text: &str,
    delimiter: char,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Vec<Vec<String>>, VariableError> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut characters = text.chars().peekable();
    let mut quoted = false;
    let mut checked = 0usize;
    while let Some(character) = characters.next() {
        checked += 1;
        if checked % 1024 == 1 && cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(VariableError::Delimited("Import cancelled".into()));
        }
        if row.len() > MAX_FIELDS || rows.len() > MAX_ROWS + 1 || cell.len() > MAX_CELL_SCALARS * 4
        {
            return Err(VariableError::Delimited(
                "Delimited input exceeds row, field or cell limits".into(),
            ));
        }
        if quoted {
            if character == '"' {
                if characters.peek() == Some(&'"') {
                    characters.next();
                    cell.push('"');
                } else {
                    quoted = false;
                }
            } else {
                cell.push(character);
            }
            continue;
        }
        match character {
            '"' if cell.is_empty() => quoted = true,
            value if value == delimiter => row.push(std::mem::take(&mut cell)),
            '\n' => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            '\r' if characters.peek() == Some(&'\n') => {}
            '\r' => {
                row.push(std::mem::take(&mut cell));
                rows.push(std::mem::take(&mut row));
            }
            value => cell.push(value),
        }
    }
    if quoted {
        return Err(VariableError::Delimited("unterminated quoted cell".into()));
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell);
        rows.push(row);
    }
    Ok(rows)
}

fn positive_quantity(value: &str, row: usize) -> Result<u32, VariableError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(VariableError::Invalid(format!(
            "row {row}: quantity must be a positive whole number"
        )));
    }
    let quantity = value
        .parse::<u32>()
        .map_err(|_| VariableError::Invalid(format!("row {row}: quantity is too large")))?;
    if quantity == 0 {
        return Err(VariableError::Invalid(format!(
            "row {row}: quantity must be positive"
        )));
    }
    Ok(quantity)
}

#[cfg(test)]
mod tests {

    #[test]
    fn streamed_fingerprints_match_old_bytes_enforce_limit_and_cancel() {
        let value = serde_json::json!({"text":"Caffè \n 漢字".repeat(80_000),"numbers":[0.123456789,-0.0,2.5]});
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let start = std::time::Instant::now();
        let encoded = serde_json::to_vec(&value).unwrap();
        let expected: [u8; 32] = Sha256::digest(&encoded).into();
        let old = start.elapsed();
        let start = std::time::Instant::now();
        let actual = bounded_fingerprint(&value, encoded.len(), &cancel).unwrap();
        eprintln!(
            "fingerprint corpus bytes={} previous_buffer={} stream_buffer=16384 old={:?} new={:?}",
            encoded.len(),
            encoded.len(),
            old,
            start.elapsed()
        );
        assert_eq!(expected, actual);
        assert!(bounded_fingerprint(&value, encoded.len() - 1, &cancel).is_err());
        cancel.store(true, std::sync::atomic::Ordering::Release);
        assert!(bounded_fingerprint(&value, encoded.len(), &cancel)
            .unwrap_err()
            .to_string()
            .contains("cancelled"));
    }
    use super::*;

    #[test]
    fn expanded_literals_are_bounded_and_cancellable() {
        let mut dataset = parse_delimited("Value\nhello", '\t').unwrap();
        dataset.quantities = true;
        dataset.rows[0].quantity = "100000".into();
        dataset.rows[0].values[0] = "a".repeat(1024);
        assert!(dataset
            .expand()
            .err()
            .unwrap()
            .to_string()
            .contains("64 MiB"));
        dataset.rows[0].quantity = "2".into();
        assert!(dataset
            .expand_cancel(&std::sync::atomic::AtomicBool::new(true))
            .is_err());
        let expanded = dataset.expand().unwrap();
        assert_eq!(expanded.len(), 2);
        assert_eq!(expanded[0].values, expanded[1].values);
        assert_eq!(expanded[1].copy_ordinal, 2);
    }

    #[test]
    #[ignore = "manual profile of synthetic quantities and literal copies"]
    fn profile_literal_expansion() {
        use std::{sync::atomic::AtomicBool, time::Instant};

        let dataset = Dataset {
            fields: (0..6)
                .map(|column| Field {
                    id: format!("field-{column}"),
                    label: format!("Field {column}"),
                })
                .collect(),
            rows: (0..1_000)
                .map(|index| Row {
                    id: format!("row-{index:04}"),
                    values: (0..6)
                        .map(|column| format!("{index:04}-{column:02} {}", "Caffè".repeat(126)))
                        .collect(),
                    included: true,
                    quantity: "8".into(),
                })
                .collect(),
            quantities: true,
        };
        let cancel = AtomicBool::new(false);
        for run in 0..=5 {
            let start = Instant::now();
            let expanded = dataset.expand_cancel(&cancel).unwrap();
            let expansion_time = start.elapsed();
            let start = Instant::now();
            let materialized: Vec<_> = expanded
                .iter()
                .map(|row| {
                    (
                        row.row_index,
                        row.row_id.to_owned(),
                        row.copy_ordinal,
                        row.values.to_vec(),
                    )
                })
                .collect();
            let duplicate_time = start.elapsed();
            assert_eq!(expanded.len(), 8_000);
            let mut copied_bytes = 0;
            for (row, (index, id, ordinal, values)) in expanded.iter().zip(&materialized) {
                assert_eq!(row.row_index, *index);
                assert_eq!(row.row_id, id.as_str());
                assert_eq!(row.copy_ordinal, *ordinal);
                assert_eq!(row.values, values.as_slice());
                copied_bytes += id.len() + values.iter().map(String::len).sum::<usize>();
            }
            assert_eq!(copied_bytes, 36_736_000);
            println!(
                "run={run} expansion_ms={:.3} duplicate_ms={:.3} copied_bytes={copied_bytes}",
                expansion_time.as_secs_f64() * 1000.0,
                duplicate_time.as_secs_f64() * 1000.0
            );
        }
    }

    #[test]
    fn cancelled_output_hash_and_text_fit_preserve_input() {
        let source = text_source("Original");
        let cancelled = std::sync::atomic::AtomicBool::new(true);
        assert!(fit_text_cancel(
            &source,
            "words",
            &binding(FitPolicy::Wrap, 10., 100.),
            &cancelled
        )
        .is_err());
        let mut doc = crate::document::Document::default();
        doc.add(
            "box",
            crate::geometry::Geometry::Rectangle,
            [0., 0.],
            [10., 10.],
        );
        let object = &doc.objects[0];
        assert!(object_fingerprint_cancel(object, &cancelled).is_err());
        assert!(update::content_fingerprint_cancel(object, &cancelled).is_err());
        assert_eq!(
            object_fingerprint_cancel(object, &std::sync::atomic::AtomicBool::new(false)).unwrap(),
            object_fingerprint(object).unwrap()
        );
    }

    const ROBOTO: &[u8] = include_bytes!("../assets/fonts/text/Roboto-Regular.ttf");

    fn text_source(content: &str) -> TextSource {
        TextSource {
            content: content.into(),
            font_family: "Roboto".into(),
            font_style: "Regular".into(),
            font_weight: 400,
            italic: false,
            welded: false,
            bend_angle_degrees: 0.0,
            font_data: std::sync::Arc::new(ROBOTO.to_vec()),
            face_index: 0,
            monoline: false,
            height_mm: 10.0,
            line_height_mm: 12.0,
            letter_spacing_mm: 0.0,
            horizontal_align: 0,
            vertical_align: 0,
            uppercase: false,
        }
    }

    fn binding(policy: FitPolicy, width_mm: f64, height_mm: f64) -> TextBinding {
        TextBinding {
            source_index: 0,
            field_id: "name".into(),
            required: true,
            prefix: String::new(),
            suffix: String::new(),
            policy,
            width_mm,
            height_mm,
            minimum_height_mm: 2.0,
            maximum_lines: 4,
        }
    }

    #[test]
    fn quoted_unicode_import_rejects_duplicate_headers() {
        let data = parse_delimited("Name;City\n\"Già; pronto\";Bergamo\n", ';').unwrap();
        assert_eq!(data.rows[0].values, ["Già; pronto", "Bergamo"]);
        let error = parse_delimited("Name;Name\nA;B", ';').unwrap_err();
        assert!(error.to_string().contains("duplicate"));
    }

    #[test]
    fn quantities_expand_stable_rows_and_skip_excluded() {
        let dataset = Dataset {
            fields: vec![Field {
                id: "name".into(),
                label: "Name".into(),
            }],
            rows: vec![
                Row {
                    id: "a".into(),
                    values: vec!["Anna".into()],
                    included: true,
                    quantity: "2".into(),
                },
                Row {
                    id: "b".into(),
                    values: vec!["Luca".into()],
                    included: false,
                    quantity: "99".into(),
                },
            ],
            quantities: true,
        };
        let rows = dataset.expand().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!((rows[1].row_id, rows[1].copy_ordinal), ("a", 2));
        for copy in &rows {
            assert!(std::ptr::eq(copy.values, dataset.rows[0].values.as_slice()));
        }
    }

    #[test]
    fn blank_records_are_retained_but_never_expanded() {
        let mut data = parse_delimited("Name\tRole\nAnna\t\n\t\n\tOffice", '\t').unwrap();
        data.quantities = true;
        data.rows[1].quantity = "invalid but unused".into();
        data.validate().unwrap();
        let expanded = data.expand().unwrap();
        assert_eq!(data.rows.len(), 3);
        assert_eq!(expanded.len(), 2);
        assert_eq!(expanded[0].row_id, data.rows[0].id);
        assert_eq!(expanded[1].row_id, data.rows[2].id);
    }

    #[test]
    fn serial_numbers_keep_sign_padding_and_detect_overflow() {
        assert_eq!(
            serial_values(-2, 2, 3, 3, "A-", "-Z").unwrap(),
            ["A--002-Z", "A-000-Z", "A-002-Z"]
        );
        assert!(serial_values(i64::MAX, 1, 2, 3, "", "").is_err());
    }

    #[test]
    fn matrix_order_is_deterministic_and_never_scales() {
        let layout = SeriesLayout {
            mode: DestinationMode::Matrix,
            page_size_mm: [100.0, 60.0],
            columns: 2,
            rows: 2,
            gap_mm: [2.0, 3.0],
            margin_mm: 5.0,
            order: FillOrder::Rows,
        };
        let bounds = [[1.0, 2.0, 21.0, 12.0]; 5];
        let positions = layout.positions(&bounds).unwrap();
        assert_eq!(
            positions[0],
            Destination {
                page_index: 0,
                translation_mm: [4.0, 3.0]
            }
        );
        assert_eq!(positions[1].translation_mm, [26.0, 3.0]);
        assert_eq!(positions[4].page_index, 1);

        let impossible = SeriesLayout {
            columns: 5,
            ..layout
        };
        assert!(matches!(
            impossible.positions(&bounds),
            Err(VariableError::DoesNotFit(_))
        ));
    }

    #[test]
    fn matrix_rows_follow_the_document_top_left_y_down_contract() {
        let layout = SeriesLayout {
            mode: DestinationMode::Matrix,
            page_size_mm: [100., 60.],
            columns: 2,
            rows: 2,
            gap_mm: [2., 3.],
            margin_mm: 5.,
            order: FillOrder::Rows,
        };
        let bounds = [[1., 2., 21., 12.]; 5];
        let positions = layout.positions(&bounds).unwrap();
        assert_eq!(
            bounds[0][1] + positions[0].translation_mm[1],
            layout.margin_mm
        );
        assert!(positions[2].translation_mm[1] > positions[0].translation_mm[1]);
        let columns = SeriesLayout {
            order: FillOrder::Columns,
            ..layout
        }
        .positions(&bounds)
        .unwrap();
        assert!(columns[1].translation_mm[1] > columns[0].translation_mm[1]);
        assert_eq!(columns[2].translation_mm[1], columns[0].translation_mm[1]);
    }

    #[test]
    fn required_bindings_do_not_publish_empty_values() {
        let dataset = Dataset {
            fields: vec![Field {
                id: "name".into(),
                label: "Name".into(),
            }],
            rows: vec![Row {
                id: "a".into(),
                values: vec!["  ".into()],
                included: true,
                quantity: "1".into(),
            }],
            quantities: false,
        };
        let row = dataset.expand().unwrap().remove(0);
        let binding = TextBinding {
            source_index: 0,
            field_id: "name".into(),
            required: true,
            prefix: "[".into(),
            suffix: "]".into(),
            policy: FitPolicy::KeepSize,
            width_mm: 0.0,
            height_mm: 0.0,
            minimum_height_mm: 1.0,
            maximum_lines: 1,
        };
        assert!(matches!(
            dataset.resolve_text(&row, &binding),
            Err(VariableError::RequiredValue { .. })
        ));
    }

    #[test]
    fn reduce_to_fit_scales_metrics_without_changing_physical_face() {
        let source = text_source("Wide personalized name");
        let original = layout_source(&source).unwrap();
        let fit = fit_text(
            &source,
            &source.content,
            &binding(FitPolicy::ReduceToFit, original.width_mm * 0.5, 0.0),
        )
        .unwrap();
        assert!((fit.source.height_mm - 5.0).abs() < 1e-6);
        assert!((fit.source.line_height_mm - 6.0).abs() < 1e-6);
        assert_eq!(fit.source.font_data, source.font_data);
        assert_eq!(fit.source.face_index, source.face_index);
        assert!(fit.layout.width_mm <= original.width_mm * 0.5 + 1e-7);
    }

    #[test]
    fn wrapping_is_word_bounded_and_bent_text_is_rejected() {
        let source = text_source("Alpha Beta Gamma");
        let fit = fit_text(
            &source,
            &source.content,
            &binding(FitPolicy::Wrap, 60.0, 100.0),
        )
        .unwrap();
        assert!(fit.source.content.contains('\n'));
        assert!(fit.layout.line_count >= 2);

        let mut bent = source;
        bent.bend_angle_degrees = 30.0;
        assert!(
            fit_text(&bent, &bent.content, &binding(FitPolicy::Wrap, 10.0, 100.0))
                .unwrap_err()
                .to_string()
                .contains("bent")
        );
    }

    #[test]
    fn missing_glyph_and_minimum_height_fail_atomically() {
        let source = text_source("Text");
        assert!(fit_text(&source, "🛸", &binding(FitPolicy::KeepSize, 100.0, 100.0)).is_err());

        let mut too_small = binding(FitPolicy::ReduceToFit, 1.0, 1.0);
        too_small.minimum_height_mm = 9.0;
        assert!(fit_text(&source, "Very wide text", &too_small)
            .unwrap_err()
            .to_string()
            .contains("minimum"));
    }
}
