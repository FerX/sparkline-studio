//! Reviewed variable Text/Code series editor.
mod data_fields;
mod entry;
pub(super) use entry::EntryHelp;
mod data_history;
use super::dataset_import as import_review;
mod input;
mod page_preview;
mod sample;
mod series_review;
mod sheet;
mod source_refresh;
mod table_paste;
mod template_record;
mod view;
mod workflow;

use super::*;
use crate::variable_text::generation::{generation_fingerprint, PreparationFailure, PreparedItem};
#[cfg(test)]
use crate::{
    commands::replace_local_path,
    generators,
    variable_text::{fit_text_cancel, parse_delimited},
};
use crate::{
    document::{ContentSource, Object},
    variable_text::{
        template_fingerprint, Dataset, DestinationMode, FillOrder, FitPolicy,
        PersistedVariableTemplate, SeriesLayout, VariableBinding, VariableKind,
    },
};
#[cfg(test)]
use kurbo::Affine;
use sha2::{Digest, Sha256};
use std::sync::{atomic::AtomicBool, mpsc, Arc};

const VARIABLE_SCHEMA: u32 = PersistedVariableTemplate::SCHEMA;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PublicationMode {
    Append,
    ReviewReplace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SavedOutput {
    None,
    Untracked,
    Tracked,
}

impl SavedOutput {
    fn from_record(saved: &PersistedVariableTemplate) -> Self {
        // The explicit update review checks the current artwork before proposing changes.
        if !saved.generated.is_empty() {
            Self::Tracked
        } else if !saved.generated_object_ids.is_empty() || !saved.generated_page_ids.is_empty() {
            Self::Untracked
        } else {
            Self::None
        }
    }
}

#[derive(Clone)]
struct PreparedBatch {
    overview: std::sync::Arc<page_preview::Overview>,
    definition_fingerprint: [u8; 32],
    input_fingerprint: [u8; 32],
    included_records: usize,
    cell_size_mm: [f64; 2],
    items: Vec<PreparedItem>,
    destinations: Vec<crate::variable_text::Destination>,
    pages: Vec<Vec<usize>>,
}

struct VariableJob {
    cancel: std::sync::Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<PreparedBatch, PreparationFailure>>,
    revision: u64,
    generation: u64,
}
impl Drop for VariableJob {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

pub(super) struct VariableTextEditor {
    revision: u64,
    generation: u64,
    template_page_id: u64,
    sources: Arc<Vec<Object>>,
    source_fingerprint: [u8; 32],
    saved_source_fingerprint: Option<[u8; 32]>,
    source_refresh_job: Option<source_refresh::RefreshJob>,
    source_refresh_error: Option<source_refresh::Failure>,
    persisted_id: Option<String>,
    saved_output: SavedOutput,
    saved_template_choice: Option<String>,
    publication_mode: PublicationMode,
    parsed_literal: Option<[u8; 32]>,
    settings_page: u8,
    input: input::State,
    sample: sample::State,
    close_after_save: bool,
    reviewed_generation: Option<u64>,
    review_pending: bool,
    expired: bool,
    focused_target: Option<u64>,
    selected_data_row: usize,
    table_tail: Option<crate::variable_text::Row>,
    data_history: data_history::History,
    field_draft: FieldDraft,
    import_review: Option<import_review::Review>,
    series_review: Option<series_review::SeriesReview>,
    relayout: bool,
    raw_data: String,
    delimiter: char,
    dataset: Option<Dataset>,
    multiline_cells: bool,
    bindings: Vec<VariableBinding>,
    layout: SeriesLayout,
    quantity_field: Option<String>,
    serial_field: Option<String>,
    serial_start: i64,
    serial_step: i64,
    serial_count: usize,
    serial_digits: usize,
    serial_prefix: String,
    serial_suffix: String,
    preview_row: usize,
    preview_pages: bool,
    save_job: Option<template_record::SaveJob>,
    feedback: Option<String>,
    result: Option<std::sync::Arc<PreparedBatch>>,
    last_preview: Option<PreparedItem>,
    last_page_preview: Option<std::sync::Arc<page_preview::Overview>>,
    last_preview_count: usize,
    job: Option<VariableJob>,
    error: Option<String>,
    required_error: Option<(usize, String)>,
    target_error: Option<(usize, u64)>,
}

#[derive(Default)]
struct FieldDraft {
    open: bool,
    selected: Option<String>,
    label: String,
}

fn is_bindable(object: &Object) -> bool {
    matches!(
        object.content_source,
        Some(ContentSource::Text(_)) | Some(ContentSource::Code(_))
    )
}

fn dataset_has_multiline(dataset: &Dataset) -> bool {
    dataset
        .rows
        .iter()
        .any(|row| row.values.iter().any(|value| value.contains('\n')))
}

fn default_binding(object: &Object, field_id: String) -> VariableBinding {
    VariableBinding {
        source_object_id: object.id,
        field_id,
        required: false,
        prefix: String::new(),
        suffix: String::new(),
        policy: FitPolicy::KeepSize,
        width_mm: 0.,
        height_mm: 0.,
        minimum_height_mm: 1.,
        maximum_lines: 1,
        kind: if matches!(object.content_source, Some(ContentSource::Code(_))) {
            VariableKind::Code
        } else {
            VariableKind::Text
        },
    }
}

impl VariableTextEditor {
    fn new(
        revision: u64,
        template_page_id: u64,
        sources: Vec<Object>,
        page_size: [f64; 2],
    ) -> Result<Self, String> {
        let source_fingerprint =
            template_fingerprint(&sources).map_err(|error| error.to_string())?;
        let editable = sources
            .iter()
            .filter(|object| is_bindable(object))
            .cloned()
            .collect::<Vec<_>>();
        if editable.is_empty() {
            return Err("Bind at least one editable Text or Code object.".into());
        }
        let mut headers = Vec::<String>::new();
        let mut values = Vec::new();
        for object in &editable {
            let value = match &object.content_source {
                Some(ContentSource::Text(text)) => text.content.clone(),
                Some(ContentSource::Code(code)) => code.content.clone(),
                _ => String::new(),
            };
            let base = if value.trim().is_empty() {
                "Value".to_owned()
            } else {
                value.clone()
            };
            let mut label = base.clone();
            let mut suffix = 2;
            while headers.contains(&label)
                || matches!(label.as_str(), "_row_id" | "_included" | "_quantity")
            {
                label = format!("{base} ({suffix})");
                suffix += 1;
            }
            headers.push(label);
            values.push(value);
        }
        let dataset = Dataset {
            fields: headers
                .into_iter()
                .enumerate()
                .map(|(index, label)| crate::variable_text::Field {
                    id: format!("field-{}", index + 1),
                    label,
                })
                .collect(),
            rows: vec![crate::variable_text::Row {
                id: "row-1".into(),
                values,
                included: true,
                quantity: "1".into(),
            }],
            quantities: false,
        };
        dataset.validate().map_err(|e| e.to_string())?;
        let raw_data = encode_dataset(&dataset, '\t');
        let first_field = dataset.fields.first().map(|field| field.id.clone());
        let bindings = editable
            .iter()
            .zip(&dataset.fields)
            .map(|(object, field)| default_binding(object, field.id.clone()))
            .collect();
        Ok(Self {
            revision,
            generation: 1,
            template_page_id,
            sources: Arc::new(sources),
            source_fingerprint,
            saved_source_fingerprint: None,
            source_refresh_job: None,
            source_refresh_error: None,
            persisted_id: None,
            saved_output: SavedOutput::None,
            saved_template_choice: None,
            publication_mode: PublicationMode::Append,
            parsed_literal: Some(literal_fingerprint(&raw_data, '\t')),
            settings_page: 1,
            input: input::State::default(),
            sample: sample::State::default(),
            close_after_save: false,
            reviewed_generation: None,
            review_pending: false,
            expired: false,
            focused_target: None,
            selected_data_row: 0,
            table_tail: None,
            data_history: data_history::History::default(),
            field_draft: FieldDraft::default(),
            import_review: None,
            series_review: None,
            relayout: false,
            raw_data,
            delimiter: '\t',
            multiline_cells: dataset_has_multiline(&dataset),
            dataset: Some(dataset),
            bindings,
            layout: SeriesLayout {
                mode: DestinationMode::Page,
                page_size_mm: page_size,
                columns: 2,
                rows: 2,
                gap_mm: [2.0, 2.0],
                margin_mm: 2.0,
                order: FillOrder::Rows,
            },
            quantity_field: None,
            serial_field: first_field,
            serial_start: 1,
            serial_step: 1,
            serial_count: 10,
            serial_digits: 3,
            serial_prefix: String::new(),
            serial_suffix: String::new(),
            preview_row: 0,
            preview_pages: false,
            save_job: None,
            feedback: None,
            result: None,
            last_preview: None,
            last_page_preview: None,
            last_preview_count: 0,
            job: None,
            error: None,
            required_error: None,
            target_error: None,
        })
    }

    fn from_persisted(revision: u64, saved: &PersistedVariableTemplate) -> Result<Self, String> {
        saved.validate().map_err(|error| error.to_string())?;
        let saved_output = SavedOutput::from_record(saved);
        let sources = Arc::clone(&saved.source_snapshots);
        let dataset = saved.dataset.as_ref().clone();
        let first_field = dataset.fields.first().map(|field| field.id.clone());
        Ok(Self {
            revision,
            generation: 1,
            template_page_id: saved.template_page_id,
            source_fingerprint: saved.template_fingerprint,
            saved_source_fingerprint: Some(saved.template_fingerprint),
            source_refresh_job: None,
            source_refresh_error: None,
            persisted_id: Some(saved.id.clone()),
            saved_output,
            saved_template_choice: Some(saved.id.clone()),
            publication_mode: if saved_output == SavedOutput::Tracked {
                PublicationMode::ReviewReplace
            } else {
                PublicationMode::Append
            },
            parsed_literal: Some(literal_fingerprint(&encode_dataset(&dataset, '\t'), '\t')),
            settings_page: 1,
            input: input::State::default(),
            sample: sample::State::default(),
            close_after_save: false,
            reviewed_generation: None,
            review_pending: false,
            expired: false,
            focused_target: None,
            selected_data_row: 0,
            table_tail: None,
            data_history: data_history::History::default(),
            field_draft: FieldDraft::default(),
            import_review: None,
            series_review: None,
            relayout: false,
            raw_data: encode_dataset(&dataset, '\t'),
            delimiter: '\t',
            multiline_cells: dataset_has_multiline(&dataset),
            dataset: Some(dataset),
            bindings: sources
                .iter()
                .filter(|object| is_bindable(object))
                .map(|object| {
                    saved
                        .bindings
                        .iter()
                        .find(|binding| binding.source_object_id == object.id)
                        .cloned()
                        .unwrap_or_else(|| default_binding(object, String::new()))
                })
                .collect(),
            layout: saved.layout,
            quantity_field: None,
            serial_field: first_field,
            serial_start: 1,
            serial_step: 1,
            serial_count: 10,
            serial_digits: 3,
            serial_prefix: String::new(),
            serial_suffix: String::new(),
            preview_row: 0,
            preview_pages: false,
            save_job: None,
            feedback: None,
            sources,
            result: None,
            last_preview: None,
            last_page_preview: None,
            last_preview_count: 0,
            job: None,
            error: None,
            required_error: None,
            target_error: None,
        })
    }

    // Fixture initialization only; user imports always use explicit Review.
    #[cfg(test)]
    fn parse(&mut self) {
        self.data_history.clear();
        match parse_delimited(&self.raw_data, self.delimiter) {
            Ok(dataset) => {
                let fallback = dataset.fields.first().map(|field| field.id.clone());
                for binding in &mut self.bindings {
                    if !binding.field_id.is_empty()
                        && !dataset
                            .fields
                            .iter()
                            .any(|field| field.id == binding.field_id)
                    {
                        if let Some(field) = &fallback {
                            binding.field_id = field.clone();
                        }
                    }
                }
                self.parsed_literal = Some(literal_fingerprint(&self.raw_data, self.delimiter));
                self.multiline_cells = dataset_has_multiline(&dataset);
                self.dataset = Some(dataset);
                self.field_draft = FieldDraft::default();
                self.preview_row = 0;
                self.mark_changed();
            }
            Err(error) => {
                self.parsed_literal = None;
                self.dataset = None;
                self.result = None;
                self.error = Some(error.to_string());
            }
        }
    }

    fn mark_table_changed(&mut self) {
        self.input.pending = false;
        self.input.due = None;
        self.invalidate_input();
        // Raw CSV/TSV remains a separate import draft. The edited dataset is
        // authoritative; re-encoding the whole table per keystroke is unnecessary.
        self.mark_changed();
    }

    fn mark_changed(&mut self) {
        self.invalidate_input();
        self.sample.invalidate();
        self.close_after_save = false;
        self.reviewed_generation = None;
        self.review_pending = false;
        if let Some(job) = &self.source_refresh_job {
            job.cancel();
        }
        self.source_refresh_error = None;
        if let Some(job) = &self.job {
            job.cancel.store(true, std::sync::atomic::Ordering::Release);
        }
        if let Some(job) = &self.save_job {
            job.cancel.store(true, std::sync::atomic::Ordering::Release);
        }
        self.generation = self.generation.wrapping_add(1);
        if let Some(previous) = self.result.take() {
            self.last_preview_count = previous.items.len();
            self.last_page_preview = Some(previous.overview.clone());
            if !previous.items.is_empty() {
                self.last_preview = previous
                    .items
                    .get(self.preview_row.min(previous.items.len() - 1))
                    .cloned();
            }
        }
        self.error = None;
        self.required_error = None;
        self.target_error = None;
        self.feedback = None;
    }

    fn effective_bindings(&self) -> Vec<VariableBinding> {
        self.bindings
            .iter()
            .filter(|binding| !binding.field_id.is_empty())
            .cloned()
            .collect()
    }

    fn start_job(&mut self) {
        if self.expired
            || self.job.is_some()
            || self.save_job.is_some()
            || self.source_refresh_job.is_some()
            || self.parsed_literal.is_none()
            || self.input.pending
            || self.input.job.is_some()
        {
            return;
        }
        let Some(dataset) = self.effective_dataset() else {
            self.error =
                Some("Choose an available quantity field before updating the preview.".into());
            return;
        };
        let sources = self.sources.clone();
        let source_fingerprint = self.source_fingerprint;
        let bindings = self.effective_bindings();
        let layout = self.layout;
        let revision = self.revision;
        let generation = self.generation;
        let (sender, receiver) = mpsc::channel();
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                prepare_batch_cancel(
                    &sources,
                    &dataset,
                    &bindings,
                    layout,
                    &stop,
                    Some(source_fingerprint),
                )
            }))
            .unwrap_or_else(|_| {
                Err("Variable generation stopped unexpectedly. Review and retry.".into())
            });
            let _ = sender.send(result);
        });
        self.job = Some(VariableJob {
            cancel,
            receiver,
            revision,
            generation,
        });
    }

    fn effective_dataset(&self) -> Option<Dataset> {
        let mut dataset = self.dataset.clone()?;
        if let Some(field_id) = &self.quantity_field {
            let index = dataset
                .fields
                .iter()
                .position(|field| &field.id == field_id)?;
            dataset.quantities = true;
            for row in &mut dataset.rows {
                row.quantity = row.values[index].clone();
            }
        }
        Some(dataset)
    }

    fn adopt_import(&mut self, candidate: import_review::Candidate) {
        let mut data = candidate.dataset;
        if let Some(old) = self.dataset.take() {
            if let Err(error) = self
                .data_history
                .record(data_history::Change::ReplacedData(Box::new(old)), &mut data)
            {
                self.dataset = Some(data);
                self.error = Some(error);
                return;
            }
        }
        self.multiline_cells = dataset_has_multiline(&data);
        self.dataset = Some(data);
        self.raw_data = candidate.text;
        self.delimiter = candidate.delimiter;
        self.parsed_literal = Some(literal_fingerprint(&self.raw_data, self.delimiter));
        self.selected_data_row = 0;
        self.preview_row = 0;
        self.field_draft = FieldDraft::default();
        self.input.pending = false;
        self.input.due = None;
        self.input.field = None;
        self.serial_field = None;
        self.input.mode = input::Mode::Table;
        self.table_tail = None;
        // Fresh imported identities deliberately require explicit mapping review.
        self.mark_changed();
    }

    #[cfg(test)]
    fn generate_serials(&mut self) {
        let Some(dataset) = &mut self.dataset else {
            return;
        };
        let Some(field_id) = self
            .serial_field
            .clone()
            .or_else(|| dataset.fields.first().map(|field| field.id.clone()))
        else {
            return;
        };
        let Some(field_index) = dataset.fields.iter().position(|field| field.id == field_id) else {
            self.error =
                Some("Choose an available serial field before generating serial numbers.".into());
            return;
        };
        match crate::variable_text::serial_values(
            self.serial_start,
            self.serial_step,
            self.serial_count,
            self.serial_digits,
            &self.serial_prefix,
            &self.serial_suffix,
        ) {
            Ok(values) => {
                let old_rows = dataset.rows.len();
                let old = dataset
                    .rows
                    .iter()
                    .take(values.len())
                    .enumerate()
                    .map(|(row, record)| (row, field_index, record.values[field_index].clone()))
                    .collect();
                let change = data_history::Change::Cells { old, old_rows };
                let mut used = dataset
                    .rows
                    .iter()
                    .map(|row| row.id.clone())
                    .collect::<std::collections::HashSet<_>>();
                while dataset.rows.len() < values.len() {
                    let mut bytes = [0u8; 16];
                    if let Err(error) = getrandom::fill(&mut bytes) {
                        change.reverse(dataset);
                        self.error = Some(error.to_string());
                        return;
                    }
                    let id = format!(
                        "serial-{}",
                        bytes.iter().map(|b| format!("{b:02x}")).collect::<String>()
                    );
                    if !used.insert(id.clone()) {
                        change.reverse(dataset);
                        self.error = Some("Could not allocate a unique serial row identity".into());
                        return;
                    }
                    dataset.rows.push(crate::variable_text::Row {
                        id,
                        values: vec![String::new(); dataset.fields.len()],
                        included: true,
                        quantity: "1".into(),
                    });
                }
                for (row, value) in dataset.rows.iter_mut().zip(values) {
                    row.values[field_index] = value;
                }
                if let Err(error) = self.data_history.record(change, dataset) {
                    self.error = Some(error);
                    return;
                }
                self.serial_field = Some(field_id);
                self.mark_changed();
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn poll(&mut self, ctx: &egui::Context, revision: u64) {
        if let Some(job) = self.job.take() {
            if job.cancel.load(std::sync::atomic::Ordering::Acquire) {
                // User cancellation and superseded drafts are not validation failures.
                // Dropping the receiver rejects late replies without a restart.
                return;
            }
            if job.revision != revision || job.generation != self.generation {
                self.required_error = None;
                self.error = Some(super::localization::text(ctx, "variable.review_again"));
                return;
            }
            match job.receiver.try_recv() {
                Ok(result) => {
                    if job.revision == self.revision && job.generation == self.generation {
                        match result {
                            Ok(batch) => {
                                self.preview_row =
                                    self.preview_row.min(batch.items.len().saturating_sub(1));
                                self.last_preview = None;
                                self.last_page_preview = None;
                                self.result = Some((batch).into());
                            }
                            Err(error) => {
                                self.required_error = error.required;
                                self.target_error = error.target;
                                self.error = Some(error.message);
                            }
                        }
                    } else {
                        self.error = Some(super::localization::text(ctx, "variable.review_again"));
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.job = Some(job);
                    ctx.request_repaint_after(std::time::Duration::from_millis(30));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("Variable-data preview stopped unexpectedly".into());
                }
            }
        }
    }
}

impl Studio {
    pub(super) fn open_variable_text_editor(&mut self) {
        if self.machine_busy() {
            self.notice = self.notice_text("variable.flow.machine_busy");
            return;
        }
        if self.editing_pool.is_some() {
            self.notice = self.notice_text("variable.adopt_before_open");
            return;
        }
        let mut sources = self
            .doc
            .objects
            .iter()
            .filter(|object| {
                self.selection.contains(&object.id) || self.selected == Some(object.id)
            })
            .cloned()
            .collect::<Vec<_>>();
        sources.sort_by_key(|object| object.id);
        let owners: Vec<_> = self
            .doc
            .variable_templates
            .iter()
            .filter(|saved| {
                template_belongs_to_active_job(&self.doc, saved)
                    && sources
                        .iter()
                        .any(|object| saved.generated_object_ids.contains(&object.id))
            })
            .collect();
        if !owners.is_empty() {
            if owners.len() == 1
                && sources
                    .iter()
                    .all(|object| owners[0].generated_object_ids.contains(&object.id))
            {
                let id = owners[0].id.clone();
                self.begin_editor(EditorKind::VariableText);
                self.load_variable_template(&id);
            } else {
                self.notice = self.notice_text("variable.flow.ambiguous");
            }
            return;
        }
        if sources
            .iter()
            .any(|object| !object.location.is_page(self.doc.active_page))
        {
            self.notice = self.notice_text("variable.keep_on_active_page");
            return;
        }
        if !sources
            .iter()
            .any(|object| matches!(object.content_source, Some(ContentSource::Text(_))))
        {
            self.variable_text_help = Some(EntryHelp::default());
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        self.begin_editor(EditorKind::VariableText);
        match VariableTextEditor::new(
            self.revision,
            self.doc.active_page,
            sources,
            self.doc.page_size(),
        ) {
            Ok(mut editor) => {
                editor.sample.invalidate();
                self.variable_text_editor = Some(editor);
                self.set_tool(Tool::Select);
            }
            Err(error) => self.fail_notice("variable.open_failed", error),
        }
    }

    fn load_variable_template(&mut self, id: &str) {
        let Some(saved) = self
            .doc
            .variable_templates
            .iter()
            .find(|saved| saved.id == id)
            .cloned()
        else {
            self.notice = self.notice_text("variable.saved_missing");
            return;
        };
        if !template_belongs_to_active_job(&self.doc, &saved) {
            self.notice = self.notice_text("variable.saved_other_job");
            return;
        }
        match VariableTextEditor::from_persisted(self.revision, &saved) {
            Ok(mut editor) => {
                editor.sample.invalidate();
                self.variable_text_editor = Some(editor);
                self.notice = self.notice_text("variable.opened_snapshot");
            }
            Err(error) => self.fail_notice("variable.open_failed", error),
        }
    }

    fn detach_variable_template(&mut self, id: &str) {
        let before = self.doc.clone();
        self.doc.variable_templates.retain(|saved| saved.id != id);
        if self.commit_change(before) {
            self.variable_text_editor = None;
            self.notice = self.notice_text("variable.detached");
        }
    }

    pub(super) fn variable_preview_objects(&self) -> Option<&[Object]> {
        let editor = self.variable_text_editor.as_ref()?;
        let result = editor.result.as_ref()?;
        result
            .items
            .get(editor.preview_row.min(result.items.len().saturating_sub(1)))
            .map(PreparedItem::objects)
    }

    pub(super) fn variable_text_editor_modal(&mut self, ctx: &egui::Context) {
        if self.variable_text_help.is_some() {
            self.variable_text_entry_help(ctx);
            return;
        }
        self.poll_variable_source_refresh(ctx);
        self.poll_variable_save(ctx);
        let saved_templates = self
            .doc
            .variable_templates
            .iter()
            .filter(|saved| template_belongs_to_active_job(&self.doc, saved))
            .enumerate()
            .map(|(index, saved)| {
                (
                    saved.id.clone(),
                    saved.dataset.rows.len(),
                    series_label(ctx, saved, index),
                )
            })
            .collect::<Vec<_>>();
        let Some(editor) = &mut self.variable_text_editor else {
            return;
        };
        if editor.revision != self.revision && !editor.expired {
            editor.mark_changed();
            editor.sample.stop();
            editor.expired = true;
        }
        if editor.expired {
            editor.error = Some(localization::text(ctx, "variable.review_again"));
        }
        editor.poll_input(ctx, self.revision);
        editor.poll(ctx, self.revision);
        editor.poll_review_request();
        editor.poll_sample(ctx, self.revision);
        if let Some(review) = &mut editor.series_review {
            if !review.matches(self.revision, editor.generation) {
                editor.series_review = None;
                editor.error = Some(super::localization::text(ctx, "variable.review_again"));
                return;
            }
            match review.show(ctx) {
                series_review::Action::None => {}
                series_review::Action::Cancel => editor.series_review = None,
                series_review::Action::Apply(proposal) => self.finish_variable_update(*proposal),
            }
            return;
        }
        if let Some(review) = &mut editor.import_review {
            match review.show(ctx) {
                import_review::Action::None => {}
                import_review::Action::Cancel => editor.import_review = None,
                import_review::Action::Accept(candidate) => {
                    editor.import_review = None;
                    editor.adopt_import(candidate);
                }
            }
            return;
        }
        let settings_before = (
            editor.bindings.clone(),
            editor.layout,
            editor.quantity_field.clone(),
        );
        let mut cancel = ctx.input(|input| input.key_pressed(Key::Escape));
        let mut apply = false;
        let actions = view::show(ctx, editor, &saved_templates);
        cancel |= actions.cancel;
        apply |= actions.apply;
        let load_file = actions.load_file;
        let load_saved = actions.load_saved;
        let detach_saved = actions.detach_saved;
        let generate_serials = actions.generate_serials;
        let save_data = actions.save_data;
        let refresh_source = actions.refresh_source;
        let stop_refresh = actions.stop_refresh;
        if settings_before
            != (
                editor.bindings.clone(),
                editor.layout,
                editor.quantity_field.clone(),
            )
        {
            editor.mark_changed();
            apply = false;
        }
        if let Some(id) = load_saved {
            self.load_variable_template(&id);
            return;
        }
        if let Some(id) = detach_saved {
            self.detach_variable_template(&id);
            return;
        }
        if load_file {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter(
                    super::localization::text(ctx, "file_filter.variable_data"),
                    &["csv", "tsv", "txt"],
                )
                .pick_file()
            {
                editor.import_review = Some(import_review::Review::new(path));
            }
        }
        if actions.review_text {
            editor.import_review = Some(import_review::Review::from_text(
                editor.raw_data.clone(),
                editor.delimiter,
            ));
        }
        if generate_serials {
            editor.input.field = editor.serial_field.clone();
            editor.start_input(input::Values::Sequence {
                start: editor.serial_start,
                step: editor.serial_step,
                count: editor.serial_count,
                digits: editor.serial_digits,
                prefix: editor.serial_prefix.clone(),
                suffix: editor.serial_suffix.clone(),
            });
        }
        if actions.use_list {
            editor.start_input(input::Values::List(editor.input.list.clone()));
        }
        if actions.check_all {
            editor.start_review();
        }
        if actions.save_terminal {
            editor.close_after_save = true;
        }
        if cancel {
            self.variable_text_editor = None;
            self.notice = self.notice_text("variable.cancelled");
        } else if stop_refresh {
            self.cancel_variable_source_refresh();
        } else if refresh_source {
            self.start_variable_source_refresh();
        } else if save_data {
            self.start_variable_save();
        } else if apply {
            self.apply_variable_text_editor();
        }
    }

    fn finish_variable_update(&mut self, mut proposal: Document) {
        let Some(mut editor) = self.variable_text_editor.take() else {
            return;
        };
        let current = editor
            .series_review
            .as_ref()
            .is_some_and(|review| review.matches(self.revision, editor.generation));
        if !current || template_record::review_source(&self.doc, self.revision, &editor).is_err() {
            editor.series_review = None;
            self.fail_notice(
                "variable.source_invalid",
                "The document changed. Review the series again.",
            );
            editor.error = Some(self.notice.clone());
            self.variable_text_editor = Some(editor);
            return;
        }
        let Some(id) = editor.persisted_id.as_ref() else {
            return;
        };
        let Some(record) = proposal
            .variable_templates
            .iter()
            .find(|record| &record.id == id)
        else {
            editor.series_review = None;
            self.fail_notice(
                "variable.publish_failed",
                "Updated series definition is missing.",
            );
            editor.error = Some(self.notice.clone());
            self.variable_text_editor = Some(editor);
            return;
        };
        let target_page = record.generated.first().map(|part| part.page_id);
        let ids = record.generated_object_ids.clone();
        let items = record
            .generated
            .iter()
            .map(|part| part.item_key.as_str())
            .collect::<std::collections::HashSet<_>>()
            .len();
        if let Some(page) = target_page {
            proposal.active_page = page;
        }
        let before = std::mem::replace(&mut self.doc, proposal);
        if self.doc == before || self.commit_change(before) {
            self.fit = target_page.is_some();
            self.selection = ids.iter().copied().collect();
            self.selected = ids.first().copied();
            self.notice = localization::counted_for(
                localization::locale_for_preference(self.preferences.display.language),
                "variable.update.done",
                items,
            );
        } else {
            editor.series_review = None;
            editor.error = Some(self.notice.clone());
            self.variable_text_editor = Some(editor);
        }
    }

    fn apply_variable_text_editor(&mut self) {
        let Some(mut editor) = self.variable_text_editor.take() else {
            return;
        };
        if editor.input.pending || editor.input.job.is_some() {
            editor.error = Some(localization::text_for(
                localization::UiLocale::English,
                "variable.flow.pending_input",
            ));
            self.variable_text_editor = Some(editor);
            return;
        }
        let saved_record = match template_record::review_source(&self.doc, self.revision, &editor) {
            Ok(saved) => saved,
            Err(error) => {
                self.fail_notice("variable.source_invalid", error);
                self.variable_text_editor = Some(editor);
                return;
            }
        };
        let Some(batch) = editor.result.take() else {
            self.notice = self.notice_text("variable.wait_preview");
            self.variable_text_editor = Some(editor);
            return;
        };
        let Some(dataset) = editor.effective_dataset() else {
            return;
        };
        let bindings = editor.effective_bindings();
        let current_input = generation_fingerprint(&dataset, &bindings, editor.layout);
        let current_definition =
            crate::variable_text::definition_fingerprint(editor.source_fingerprint, &bindings);
        if editor.job.is_some()
            || editor.source_refresh_job.is_some()
            || current_definition.as_ref().ok() != Some(&batch.definition_fingerprint)
            || editor.save_job.is_some()
            || editor.parsed_literal
                != Some(literal_fingerprint(&editor.raw_data, editor.delimiter))
            || current_input.as_ref().ok() != Some(&batch.input_fingerprint)
        {
            editor.mark_changed();
            let notice = self.notice_text("variable.review_again");
            editor.error = Some(notice.clone());
            self.notice = notice;
            self.variable_text_editor = Some(editor);
            return;
        }
        if batch
            .items
            .iter()
            .any(|item| item.objects().len() != item.content_fingerprints().len())
        {
            self.fail_notice(
                "variable.publish_failed",
                "Generated content baseline is incomplete. Refresh the preview.",
            );
            editor.error = Some(self.notice.clone());
            self.variable_text_editor = Some(editor);
            return;
        }
        if editor.publication_mode == PublicationMode::ReviewReplace {
            let Some(saved) = saved_record else {
                let notice = self.notice_text("variable.saved_missing");
                editor.error = Some(notice.clone());
                self.notice = notice;
                editor.result = Some(batch);
                self.variable_text_editor = Some(editor);
                return;
            };
            if saved.generated.is_empty() {
                self.fail_notice(
                    "variable.ownership_incomplete",
                    "This older series has no complete ownership ledger. Append or detach it.",
                );
                editor.error = Some(self.notice.clone());
                editor.result = Some(batch);
                self.variable_text_editor = Some(editor);
                return;
            }
            let mut definition = saved.clone();
            definition.source_snapshots = Arc::clone(&editor.sources);
            definition.source_object_ids = editor.sources.iter().map(|source| source.id).collect();
            definition.template_fingerprint = editor.source_fingerprint;
            definition.dataset = std::sync::Arc::new(dataset);
            definition.bindings = std::sync::Arc::new(bindings);
            definition.layout = editor.layout;
            editor.series_review = Some(series_review::SeriesReview::new(
                self.doc.clone(),
                saved,
                definition,
                batch.clone(),
                editor.relayout,
                self.revision,
                editor.generation,
            ));
            editor.result = Some(batch);
            self.variable_text_editor = Some(editor);
            return;
        }
        let batch = match std::sync::Arc::try_unwrap(batch) {
            Ok(batch) => batch,
            Err(shared) => {
                editor.result = Some(shared);
                editor.error = Some(super::localization::text_for(
                    super::localization::locale_for_preference(self.preferences.display.language),
                    "variable.update.stopping",
                ));
                self.variable_text_editor = Some(editor);
                return;
            }
        };
        let empty_record = saved_record
            .as_ref()
            .filter(|saved| saved.generated.is_empty());
        let record_id = if let Some(saved) = empty_record {
            saved.id.clone()
        } else {
            match template_record::new_identity(&self.doc) {
                Ok(id) => id,
                Err(error) => {
                    editor.result = Some((batch).into());
                    self.fail_notice("variable.publish_failed", error);
                    editor.error = Some(self.notice.clone());
                    self.variable_text_editor = Some(editor);
                    return;
                }
            }
        };
        let item_count = batch.items.len();
        let before = self.doc.clone();
        let generated = crate::variable_text::generation::PreparedGeneration {
            definition_fingerprint: batch.definition_fingerprint,
            input_fingerprint: batch.input_fingerprint,
            included_records: batch.included_records,
            cell_size_mm: batch.cell_size_mm,
            items: batch.items,
            destinations: batch.destinations,
            pages: batch.pages,
        };
        let request = crate::variable_text::publication::Append {
            template_page_id: editor.template_page_id,
            source_fingerprint: editor.source_fingerprint,
            input_fingerprint: current_input.expect("Generation input was validated above"),
            sources: &editor.sources,
            dataset: &dataset,
            bindings: &bindings,
            layout: editor.layout,
            record_id,
            batch: generated,
        };
        let proposal = match crate::variable_text::publication::append(
            &self.doc,
            request,
            &AtomicBool::new(false),
        ) {
            Ok(proposal) => proposal,
            Err(error) => {
                self.fail_notice("variable.publish_failed", error);
                return;
            }
        };
        self.doc = proposal.document;
        let generated_ids = proposal.generated_ids;
        if self.commit_change(before) {
            self.fit = true;
            self.selection = generated_ids.iter().copied().collect();
            self.selected = generated_ids.first().copied();
            self.notice =
                self.notice_with("variable.created", &[("count", item_count.to_string())]);
        }
    }
}

fn series_label(ctx: &egui::Context, saved: &PersistedVariableTemplate, index: usize) -> String {
    let number = localization::text_with(
        ctx,
        "variable.template_number",
        &[("number", (index + 1).to_string())],
    );
    let name = saved
        .source_snapshots
        .iter()
        .find(|object| is_bindable(object))
        .map(|object| object.name.as_str())
        .unwrap_or("");
    if name.is_empty() {
        number
    } else {
        format!("{number} · {name}")
    }
}

fn template_belongs_to_active_job(
    document: &Document,
    template: &PersistedVariableTemplate,
) -> bool {
    document
        .pages
        .iter()
        .any(|page| page.id == template.template_page_id && page.job_id == document.active_job)
}

fn literal_fingerprint(raw: &str, delimiter: char) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update((delimiter as u32).to_le_bytes());
    digest.update(raw.as_bytes());
    digest.finalize().into()
}

#[cfg(test)]
fn prepare_batch(
    sources: &[Object],
    dataset: &Dataset,
    bindings: &[VariableBinding],
    layout: SeriesLayout,
) -> Result<PreparedBatch, String> {
    prepare_batch_cancel(
        sources,
        dataset,
        bindings,
        layout,
        &AtomicBool::new(false),
        None,
    )
    .map_err(|error| error.to_string())
}

fn prepare_batch_cancel(
    sources: &[Object],
    dataset: &Dataset,
    bindings: &[VariableBinding],
    layout: SeriesLayout,
    cancel: &AtomicBool,
    source_fingerprint: Option<[u8; 32]>,
) -> Result<PreparedBatch, PreparationFailure> {
    let generated = crate::variable_text::generation::prepare(
        sources,
        dataset,
        bindings,
        layout,
        cancel,
        source_fingerprint,
    )?;
    let overview = std::sync::Arc::new(page_preview::Overview::prepare(
        &generated.items,
        &generated.destinations,
        &generated.pages,
        layout,
    ));
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        return Err("Variable generation cancelled".into());
    }
    Ok(PreparedBatch {
        overview,
        definition_fingerprint: generated.definition_fingerprint,
        input_fingerprint: generated.input_fingerprint,
        included_records: generated.included_records,
        cell_size_mm: generated.cell_size_mm,
        items: generated.items,
        destinations: generated.destinations,
        pages: generated.pages,
    })
}

fn encode_dataset(dataset: &Dataset, delimiter: char) -> String {
    fn cell(value: &str, delimiter: char) -> String {
        if value.contains(delimiter)
            || value.contains('"')
            || value.contains('\n')
            || value.contains('\r')
        {
            format!("\"{}\"", value.replace('"', "\"\""))
        } else {
            value.to_owned()
        }
    }
    let separator = delimiter.to_string();
    let mut rows = Vec::with_capacity(dataset.rows.len() + 1);
    rows.push(
        dataset
            .fields
            .iter()
            .map(|field| cell(&field.label, delimiter))
            .collect::<Vec<_>>()
            .join(&separator),
    );
    rows.extend(dataset.rows.iter().map(|row| {
        row.values
            .iter()
            .map(|value| cell(value, delimiter))
            .collect::<Vec<_>>()
            .join(&separator)
    }));
    format!("{}\n", rows.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const ROBOTO: &[u8] = include_bytes!("../../assets/fonts/text/Roboto-Regular.ttf");
    const WORKER_WAIT_LIMIT: Duration = Duration::from_secs(15);
    const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(10);

    fn mixed_template_sources() -> Vec<Object> {
        let draw_text = |id, name: &str, content: &str, origin| {
            let mut source = text_template();
            source.id = id;
            source.name = name.into();
            source.origin = origin;
            let data = parse_delimited(&format!("Value\n{content}"), '\t').unwrap();
            let binding = default_binding(&source, "field-1".into());
            prepare_batch(&[source], &data, &[binding], page_layout())
                .unwrap()
                .items[0]
                .objects()[0]
                .clone()
        };
        let variable = draw_text(1, "Name", "Template", [15., 15.]);
        let brand = draw_text(2, "Brand", "SparkLine", [15., 50.]);
        let mut doc = Document::default();
        let border = doc.add("Border", Geometry::Rectangle, [5., 5.], [140., 80.]);
        let mut border = doc
            .objects
            .iter()
            .find(|object| object.id == border)
            .unwrap()
            .clone();
        border.id = 3;
        vec![variable, brand, border]
    }

    pub(super) fn mixed_editor(studio: &mut Studio) -> VariableTextEditor {
        let sources = mixed_template_sources();
        studio.doc.objects = sources.clone();
        studio.doc.next_id = 4;
        studio.doc.pages[0].size = [400., 400.];
        let mut editor = VariableTextEditor::new(
            studio.revision,
            studio.doc.active_page,
            sources,
            [400., 400.],
        )
        .unwrap();
        editor.raw_data = "Name\tCode\n\"Già\nCaffè\"\t0001\n0007\t0002\nÉléonore\t0003".into();
        editor.parse();
        editor
            .bindings
            .iter_mut()
            .find(|binding| binding.source_object_id == 1)
            .unwrap()
            .required = true;
        editor
            .bindings
            .iter_mut()
            .find(|binding| binding.source_object_id == 2)
            .unwrap()
            .field_id
            .clear();
        editor
            .bindings
            .iter_mut()
            .find(|binding| binding.source_object_id == 1)
            .unwrap()
            .maximum_lines = 8;
        let data = editor.dataset.as_mut().unwrap();
        data.quantities = true;
        data.rows[0].quantity = "003".into();
        data.rows[1].included = false;
        data.rows[2].quantity = "2".into();
        editor.layout.mode = DestinationMode::Matrix;
        editor.layout.columns = 2;
        editor.layout.rows = 2;
        editor
    }

    #[track_caller]
    fn wait_for_save(studio: &mut Studio, ctx: &egui::Context) {
        let started = Instant::now();
        loop {
            studio.poll_variable_save(ctx);
            if studio
                .variable_text_editor
                .as_ref()
                .is_none_or(|editor| editor.save_job.is_none())
            {
                eprintln!(
                    "Variable data save wait completed after {:?}",
                    started.elapsed()
                );
                return;
            }
            let elapsed = started.elapsed();
            assert!(
                elapsed < WORKER_WAIT_LIMIT,
                "Variable data save worker still pending after {elapsed:?}"
            );
            std::thread::sleep(WORKER_POLL_INTERVAL);
        }
    }

    #[test]
    #[ignore = "Explicit variable worker and UI responsiveness qualification"]
    fn variable_worker_ui_resource_qualification_265() {
        use std::time::Instant;
        let source = text_template();
        let cancel = AtomicBool::new(false);
        let start = Instant::now();
        for _ in 0..100 {
            crate::variable_text::update::content_fingerprint_cancel(&source, &cancel).unwrap();
        }
        let hash_ms = start.elapsed().as_secs_f64() * 1000.0;
        let mut editor = VariableTextEditor::new(1, 0, vec![source], [400., 400.]).unwrap();
        let mut input = String::from("Name,Note\n");
        for index in 0..10_000 {
            use std::fmt::Write;
            writeln!(
                input,
                "000{index:05} — Caffè sample {index:05},Literal; {index:05}"
            )
            .unwrap();
        }
        editor.raw_data = input;
        editor.delimiter = ',';
        editor.parse();
        assert_eq!(editor.dataset.as_ref().unwrap().rows.len(), 10_000);
        let original = editor.dataset.clone();
        let start = Instant::now();
        editor.start_job();
        let admission_ms = start.elapsed().as_secs_f64() * 1000.0;
        let ctx = egui::Context::default();
        let mut frame_ms = Vec::new();
        for _ in 0..20 {
            let start = Instant::now();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1710., 1017.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    view::show(ctx, &mut editor, &[]);
                },
            );
            frame_ms.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let job = editor.job.as_ref().unwrap();
        let start = Instant::now();
        job.cancel.store(true, std::sync::atomic::Ordering::Release);
        let result = job
            .receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let cancel_ms = start.elapsed().as_secs_f64() * 1000.0;
        assert!(result.is_err());
        editor.poll(&ctx, 1);
        assert!(editor.job.is_none() && editor.result.is_none());
        assert_eq!(editor.dataset, original);
        eprintln!(
            "VARIABLE265 {}",
            serde_json::json!({
                "profile": if cfg!(debug_assertions) {"debug"} else {"release"},
                "rows":10000,"hash100_ms":hash_ms,"admission_ms":admission_ms,
                "headless_frame_ms":frame_ms,"cancel_worker_terminal_ms":cancel_ms,
                "native_frame_latency_claim":false
            })
        );
    }

    #[test]
    #[ignore = "Explicit serial-command latency qualification"]
    fn serial_command_resource_qualification_236() {
        for (initial_rows, target_rows) in [(1_000, 1_000), (100_000, 100_000), (1, 100_000)] {
            let mut editor =
                VariableTextEditor::new(1, 0, vec![text_template()], [400., 400.]).unwrap();
            let mut data = parse_delimited("Name,Note\nOriginal,Keep\n", ',').unwrap();
            data.rows = (0..initial_rows)
                .map(|index| crate::variable_text::Row {
                    id: format!("fixture-{index}"),
                    values: vec![format!("old-{index}"), "Keep é".into()],
                    included: index % 2 == 0,
                    quantity: "003".into(),
                })
                .collect();
            let original = data.clone();
            editor.dataset = Some(data);
            editor.serial_field = Some("field-1".into());
            editor.serial_count = target_rows;
            editor.serial_start = 7;
            editor.serial_digits = 6;
            let start = std::time::Instant::now();
            editor.generate_serials();
            let elapsed = start.elapsed();
            assert!(editor.error.is_none(), "{:?}", editor.error);
            let current = editor.dataset.as_ref().unwrap();
            assert_eq!(current.rows.len(), target_rows);
            assert_eq!(current.rows[0].values[0], "000007");
            assert_eq!(
                current.rows[target_rows - 1].values[0],
                format!("{:06}", target_rows + 6)
            );
            for (before, after) in original.rows.iter().zip(&current.rows) {
                assert_eq!(before.id, after.id);
                assert_eq!(before.values[1], after.values[1]);
                assert_eq!(before.included, after.included);
                assert_eq!(before.quantity, after.quantity);
            }
            let undo = std::time::Instant::now();
            assert!(editor.data_history.undo(editor.dataset.as_mut().unwrap()));
            let undo_elapsed = undo.elapsed();
            assert_eq!(editor.dataset.as_ref(), Some(&original));
            println!("SERIAL236 initial={initial_rows} target={target_rows} command_ms={:.3} undo_ms={:.3}",elapsed.as_secs_f64()*1000.,undo_elapsed.as_secs_f64()*1000.);
        }
    }

    #[test]
    fn required_failure_retains_typed_row_and_field_and_visible_localized_feedback() {
        use super::super::localization::{set_locale, UiLocale};
        for locale in [UiLocale::English, UiLocale::Italian] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                let mut studio = Studio::initialize(&ctx, false, None);
                set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let mut editor = mixed_editor(&mut studio);
                let document = studio.doc.clone();
                editor.dataset.as_mut().unwrap().rows[0].values[0].clear();
                let failure = prepare_batch_cancel(
                    &editor.sources,
                    &editor.effective_dataset().unwrap(),
                    &editor.effective_bindings(),
                    editor.layout,
                    &AtomicBool::new(false),
                    None,
                )
                .err()
                .expect("required empty value must refuse");
                let expected_field = editor.dataset.as_ref().unwrap().fields[0].label.clone();
                assert_eq!(failure.required, Some((1, expected_field)));
                editor.required_error = failure.required;
                editor.error = Some(failure.message);
                for _ in 0..3 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                Vec2::new(1710., 1017.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            view::show(ctx, &mut editor, &[]);
                        },
                    );
                }
                let feedback = ctx.data_mut(|data| {
                    data.get_temp::<egui::Rect>(egui::Id::new("variable-required-feedback"))
                        .unwrap()
                });
                assert!(
                    feedback.top() < 250. && feedback.bottom() < 350.,
                    "required error below fold: {feedback:?}"
                );
                assert!(editor.result.is_none());
                assert_eq!(studio.doc, document);
                editor.mark_changed();
                assert!(editor.required_error.is_none());
            }
        }
    }

    #[test]
    fn reviewed_import_and_serial_changes_restore_the_exact_original_draft() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let mut editor = mixed_editor(&mut studio);
        let original = editor.dataset.as_ref().unwrap().clone();
        let document = studio.doc.clone();
        let bindings = editor.bindings.clone();
        let mut imported = parse_delimited("NewName,NewCode\nCaffè,0009\n", ',').unwrap();
        for field in &mut imported.fields {
            field.id = format!("new-{}", field.id);
        }
        imported.rows[0].id = "new-row".into();
        editor.adopt_import(import_review::Candidate {
            text: "NewName,NewCode\nCaffè,0009\n".into(),
            delimiter: ',',
            dataset: imported.clone(),
            encoding: crate::variable_text::import_data::Encoding::Utf8,
            original_bytes: 29,
            display_name: "data.csv".into(),
        });
        assert_eq!(editor.dataset.as_ref(), Some(&imported));
        assert_eq!(editor.bindings, bindings);
        assert_eq!(studio.doc, document);
        assert!(editor.data_history.undo(editor.dataset.as_mut().unwrap()));
        assert_eq!(editor.dataset.as_ref(), Some(&original));
        editor.serial_field = Some(original.fields[1].id.clone());
        editor.serial_count = 7;
        editor.generate_serials();
        assert_eq!(editor.dataset.as_ref().unwrap().rows.len(), 7);
        assert_eq!(editor.dataset.as_ref().unwrap().rows[0].values[1], "001");
        assert!(!editor.dataset.as_ref().unwrap().rows[1].included);
        assert_eq!(editor.dataset.as_ref().unwrap().rows[0].quantity, "003");
        assert!(editor.data_history.undo(editor.dataset.as_mut().unwrap()));
        assert_eq!(editor.dataset.as_ref(), Some(&original));
        assert_eq!(studio.doc, document);
    }

    #[test]
    fn a_new_save_after_reopen_cannot_overwrite_a_revision_named_record() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let editor = mixed_editor(&mut studio);
        studio.variable_text_editor = Some(editor);
        studio.start_variable_save();
        wait_for_save(&mut studio, &ctx);
        let history = studio.history.undo.len();
        studio.start_variable_save();
        wait_for_save(&mut studio, &ctx);
        assert_eq!(
            studio.history.undo.len(),
            history,
            "unchanged explicit Save is a no-op"
        );
        let legacy_id = format!("variable-{}-2", studio.doc.active_page);
        studio.doc.variable_templates[0].id = legacy_id;
        let original = studio.doc.variable_templates[0].clone();
        studio.revision = 1;
        let editor = mixed_editor(&mut studio);
        studio.variable_text_editor = Some(editor);
        studio.start_variable_save();
        wait_for_save(&mut studio, &ctx);
        assert_eq!(studio.doc.variable_templates.len(), 2);
        assert_eq!(studio.doc.variable_templates[0], original);
        assert_ne!(studio.doc.variable_templates[1].id, original.id);
    }

    #[test]
    fn source_failure_is_visible_beside_its_command_in_both_languages_and_themes() {
        use super::super::localization::{set_locale, UiLocale};
        for locale in [UiLocale::English, UiLocale::Italian] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                let mut studio = Studio::initialize(&ctx, false, None);
                set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let mut editor = mixed_editor(&mut studio);
                editor.settings_page = 0;
                editor.persisted_id = Some("test-snapshot".into());
                editor.source_refresh_error = Some(source_refresh::Failure {
                    key: "variable.source.missing",
                    detail: String::new(),
                });
                for _ in 0..3 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                Vec2::new(1710., 1017.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            view::show(ctx, &mut editor, &[]);
                        },
                    );
                }
                let (command, feedback) = ctx.data_mut(|data| {
                    (
                        data.get_temp::<egui::Rect>(egui::Id::new("variable-source-command"))
                            .unwrap(),
                        data.get_temp::<egui::Rect>(egui::Id::new("variable-source-feedback"))
                            .unwrap(),
                    )
                });
                assert!(feedback.top() >= command.bottom());
                assert!(feedback.top() - command.bottom() < 20.);
                assert!(
                    feedback.bottom() < 600.,
                    "source error must stay above the fold: {feedback:?}"
                );
                assert!(feedback.left() >= command.left() - 1.);
            }
        }
    }

    #[test]
    fn page_overview_builds_only_visible_tiles_and_changes_no_input() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let mut editor = mixed_editor(&mut studio);
        let mut batch = prepare_batch(
            &editor.sources,
            &editor.effective_dataset().unwrap(),
            &editor.effective_bindings(),
            editor.layout,
        )
        .unwrap();
        // Adversarial empty page tiles exercise viewport cost, not generation throughput.
        batch.pages.resize_with(10_000, Vec::new);
        batch.overview = std::sync::Arc::new(page_preview::Overview::prepare(
            &batch.items,
            &batch.destinations,
            &batch.pages,
            editor.layout,
        ));
        editor.result = Some(batch.into());
        for stale in [false, true] {
            if stale {
                editor.mark_changed();
            }
            let before = (
                editor.dataset.clone(),
                editor.bindings.clone(),
                editor.layout,
                editor.generation,
            );
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            Vec2::new(1710., 1017.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            page_preview::show(ui, &editor, 500.);
                        });
                    },
                );
            }
            let count = ctx
                .data_mut(|data| data.get_temp::<usize>(egui::Id::new("variable-visible-pages")))
                .unwrap();
            assert!(
                count > 0 && count < 6,
                "built {count} page tiles (stale={stale})"
            );
            assert_eq!(
                (
                    editor.dataset.clone(),
                    editor.bindings.clone(),
                    editor.layout,
                    editor.generation
                ),
                before
            );
        }
    }

    #[test]
    fn save_only_mixed_template_survives_cancel_reopen_and_first_generation_reuses_its_record() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let editor = mixed_editor(&mut studio);
        let original = studio.doc.clone();
        studio.variable_text_editor = Some(editor);
        studio.start_variable_save();
        assert!(
            studio
                .variable_text_editor
                .as_ref()
                .unwrap()
                .save_job
                .is_some(),
            "{:?}",
            studio.variable_text_editor.as_ref().unwrap().error
        );
        wait_for_save(&mut studio, &ctx);
        let saved = studio.doc.variable_templates[0].clone();
        saved.validate().unwrap();
        assert!(saved
            .validate_cancel(&AtomicBool::new(true))
            .unwrap_err()
            .to_string()
            .contains("fingerprint cancelled"));
        assert!(Arc::ptr_eq(
            &studio.variable_text_editor.as_ref().unwrap().sources,
            &saved.source_snapshots
        ));
        assert_eq!(studio.doc.objects, original.objects);
        assert_eq!(studio.doc.pages, original.pages);
        assert!(saved.generated.is_empty());
        let mut legacy = saved.clone();
        legacy.generated_object_ids.push(99999);
        let legacy_editor = VariableTextEditor::from_persisted(studio.revision, &legacy).unwrap();
        assert_eq!(legacy_editor.saved_output, SavedOutput::Untracked);
        assert_eq!(legacy_editor.publication_mode, PublicationMode::Append);

        assert_eq!(saved.source_snapshots.len(), 3);
        assert_eq!(saved.bindings.len(), 1);
        assert_eq!(saved.dataset.rows[0].quantity, "003");
        assert!(!saved.dataset.rows[1].included);
        assert_eq!(saved.dataset.rows[1].values[0], "0007");
        assert_eq!(saved.dataset.rows[0].values[0], "Già\nCaffè");
        studio.variable_text_editor = None;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("saved-data.spark");
        studio.doc.save(&path).unwrap();
        let loaded = Document::load(&path).unwrap();
        assert_eq!(loaded.variable_templates[0].dataset, saved.dataset);
        let after_save = studio.doc.clone();
        if let Some(path) = std::env::var_os("SPARKLINE_VARIABLE_FIXTURE93") {
            studio.doc.save(std::path::Path::new(&path)).unwrap();
        }
        let mut reopened = VariableTextEditor::from_persisted(studio.revision, &saved).unwrap();
        assert_eq!(reopened.saved_output, SavedOutput::None);
        assert_eq!(reopened.publication_mode, PublicationMode::Append);
        assert!(Arc::ptr_eq(&reopened.sources, &saved.source_snapshots));
        reopened.source_fingerprint[0] ^= 1;
        assert!(template_record::review_source(&studio.doc, studio.revision, &reopened).is_err());
        reopened.source_fingerprint[0] ^= 1;
        let mut corrupt = saved.clone();
        corrupt.template_fingerprint[0] ^= 1;
        assert!(VariableTextEditor::from_persisted(studio.revision, &corrupt).is_err());
        assert!(reopened.multiline_cells);
        assert_eq!(
            reopened
                .bindings
                .iter()
                .find(|binding| binding.source_object_id == 2)
                .unwrap()
                .field_id,
            ""
        );
        assert_eq!(
            reopened.effective_bindings(),
            saved.bindings.as_ref().clone()
        );
        reopened.result = Some(
            (prepare_batch(
                &reopened.sources,
                &reopened.effective_dataset().unwrap(),
                &reopened.effective_bindings(),
                reopened.layout,
            )
            .unwrap())
            .into(),
        );
        assert_eq!(reopened.result.as_ref().unwrap().pages.len(), 2);
        studio.variable_text_editor = Some(reopened);
        studio.apply_variable_text_editor();
        studio.doc.validate().unwrap();
        assert_eq!(studio.doc.variable_templates.len(), 1);
        assert_eq!(studio.doc.variable_templates[0].id, saved.id);
        assert_eq!(studio.doc.objects.len(), 18);
        for owned in studio.doc.variable_templates[0]
            .generated
            .iter()
            .filter(|owned| owned.source_object_id != 1)
        {
            let source = saved
                .source_snapshots
                .iter()
                .find(|source| source.id == owned.source_object_id)
                .unwrap();
            let output = studio
                .doc
                .objects
                .iter()
                .find(|object| object.id == owned.object_id)
                .unwrap();
            assert_eq!(output.geometry, source.geometry);
            assert_eq!(output.content_source, source.content_source);
            assert_eq!(output.layer_id, source.layer_id);
        }
        studio.undo_action();
        assert_eq!(studio.doc, after_save);
        studio.undo_action();
        assert_eq!(studio.doc, original);
    }

    #[test]
    fn quantity_reuse_matches_independently_prepared_rows_and_hash_bytes() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let editor = mixed_editor(&mut studio);
        let dataset = editor.effective_dataset().unwrap();
        let combined = prepare_batch(
            &editor.sources,
            &dataset,
            &editor.effective_bindings(),
            editor.layout,
        )
        .unwrap();
        assert_eq!((combined.included_records, combined.items.len()), (2, 5));
        for row in dataset.rows.iter().filter(|row| row.included) {
            let mut single = dataset.clone();
            single.rows = vec![row.clone()];
            single.rows[0].quantity = "1".into();
            let expected = prepare_batch(
                &editor.sources,
                &single,
                &editor.effective_bindings(),
                editor.layout,
            )
            .unwrap();
            let copies: Vec<_> = combined
                .items
                .iter()
                .filter(|item| item.item_key.starts_with(&format!("{}:", row.id)))
                .collect();
            assert_eq!(copies.len(), row.quantity.parse::<usize>().unwrap());
            for (ordinal, actual) in copies.iter().enumerate() {
                assert_eq!(actual.item_key, format!("{}:{}", row.id, ordinal + 1));
                assert_eq!(actual.objects(), expected.items[0].objects());
                assert_eq!(actual.bounds, expected.items[0].bounds);
                assert_eq!(
                    actual.value_fingerprint,
                    expected.items[0].value_fingerprint
                );
                assert_eq!(
                    actual.content_fingerprints(),
                    expected.items[0].content_fingerprints()
                );
                for (object, digest) in actual.objects().iter().zip(actual.content_fingerprints()) {
                    assert_eq!(
                        *digest,
                        crate::variable_text::update::content_fingerprint(object).unwrap()
                    );
                }
            }
        }
    }

    #[test]
    fn duplicate_source_and_binding_identities_are_rejected() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let editor = mixed_editor(&mut studio);
        let source = editor.sources[0].clone();
        let data = editor.effective_dataset().unwrap();
        let binding = editor.effective_bindings()[0].clone();
        assert!(prepare_batch(
            &[source.clone(), source.clone()],
            &data,
            std::slice::from_ref(&binding),
            editor.layout
        )
        .err()
        .unwrap()
        .contains("duplicate"));
        assert!(
            prepare_batch(&[source], &data, &[binding.clone(), binding], editor.layout)
                .err()
                .unwrap()
                .contains("duplicate")
        );
    }

    #[test]
    fn cancelled_or_obsolete_preview_is_released_without_automatic_restart() {
        for mode in 0..3 {
            let ctx = egui::Context::default();
            let mut editor =
                VariableTextEditor::new(1, 0, vec![text_template()], [400., 400.]).unwrap();
            let (sender, receiver) = mpsc::channel();
            let stop = Arc::new(AtomicBool::new(mode == 0));
            editor.job = Some(VariableJob {
                receiver,
                cancel: stop.clone(),
                revision: 1,
                generation: editor.generation,
            });
            if mode == 1 {
                editor.generation += 1;
            }
            editor.poll(&ctx, if mode == 2 { 2 } else { 1 });
            assert!(editor.job.is_none());
            assert!(editor.result.is_none());
            assert!(stop.load(std::sync::atomic::Ordering::Acquire));
            assert!(sender.send(Err("late".into())).is_err());
        }
    }

    #[test]
    fn cancelled_refresh_retains_exact_ready_result_and_can_retry() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        studio.variable_text_editor = Some(mixed_editor(&mut studio));
        studio.start_variable_save();
        wait_for_save(&mut studio, &ctx);
        let editor = studio.variable_text_editor.as_mut().unwrap();
        let result = Arc::new(
            prepare_batch(
                &editor.sources,
                &editor.effective_dataset().unwrap(),
                &editor.effective_bindings(),
                editor.layout,
            )
            .unwrap(),
        );
        editor.result = Some(result.clone());
        let before = studio.doc.clone();
        studio.start_variable_source_refresh();
        assert!(Arc::ptr_eq(
            studio
                .variable_text_editor
                .as_ref()
                .unwrap()
                .result
                .as_ref()
                .unwrap(),
            &result
        ));
        studio.cancel_variable_source_refresh();
        assert!(Arc::ptr_eq(
            studio
                .variable_text_editor
                .as_ref()
                .unwrap()
                .result
                .as_ref()
                .unwrap(),
            &result
        ));
        studio.start_variable_source_refresh();
        wait_for_source_refresh(&mut studio, &ctx);
        assert!(studio
            .variable_text_editor
            .as_ref()
            .unwrap()
            .source_refresh_error
            .is_none());
        assert_eq!(studio.doc, before);
    }

    #[track_caller]
    fn wait_for_source_refresh(studio: &mut Studio, ctx: &egui::Context) {
        let started = Instant::now();
        loop {
            studio.poll_variable_source_refresh(ctx);
            let Some(job) = studio
                .variable_text_editor
                .as_ref()
                .and_then(|editor| editor.source_refresh_job.as_ref())
            else {
                eprintln!(
                    "Variable source refresh wait completed after {:?}",
                    started.elapsed()
                );
                return;
            };
            let elapsed = started.elapsed();
            assert!(
                elapsed < WORKER_WAIT_LIMIT,
                "Variable source refresh worker still pending after {elapsed:?} in {} ({:.3}s since launch)",
                job.phase_key(),
                job.elapsed_seconds()
            );
            std::thread::sleep(WORKER_POLL_INTERVAL);
        }
    }

    #[test]
    fn live_model_adoption_is_explicit_and_save_only_keeps_generated_input_baselines() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let editor = mixed_editor(&mut studio);
        studio.variable_text_editor = Some(editor);
        studio.start_variable_save();
        wait_for_save(&mut studio, &ctx);
        let editor = studio.variable_text_editor.as_mut().unwrap();
        editor.result = Some(
            prepare_batch(
                &editor.sources,
                &editor.effective_dataset().unwrap(),
                &editor.effective_bindings(),
                editor.layout,
            )
            .unwrap()
            .into(),
        );
        studio.apply_variable_text_editor();
        let saved = studio.doc.variable_templates[0].clone();
        let source = studio.doc.objects.iter_mut().find(|o| o.id == 3).unwrap();
        source.size[0] -= 1.;
        let before = studio.doc.clone();
        let editor = VariableTextEditor::from_persisted(studio.revision, &saved).unwrap();
        assert_eq!(editor.sources[2].size[0], saved.source_snapshots[2].size[0]);
        studio.variable_text_editor = Some(editor);
        studio.start_variable_source_refresh();
        wait_for_source_refresh(&mut studio, &ctx);
        assert_eq!(studio.doc, before);
        let editor = studio.variable_text_editor.as_ref().unwrap();
        assert!(
            editor.source_refresh_error.is_none(),
            "{:?}",
            editor.source_refresh_error
        );
        assert_eq!(
            editor.sources[2].size[0],
            saved.source_snapshots[2].size[0] - 1.
        );
        assert_eq!(
            editor.saved_source_fingerprint,
            Some(saved.template_fingerprint)
        );
        assert_ne!(editor.source_fingerprint, saved.template_fingerprint);
        assert!(!Arc::ptr_eq(&editor.sources, &saved.source_snapshots));
        assert!(template_record::review_source(&studio.doc, studio.revision, editor).is_ok());
        let editor = studio.variable_text_editor.as_mut().unwrap();
        let adopted_fingerprint = editor.source_fingerprint;
        editor.source_fingerprint = saved.template_fingerprint;
        assert!(template_record::review_source(&studio.doc, studio.revision, editor).is_err());
        editor.source_fingerprint = adopted_fingerprint;
        studio.start_variable_save();
        wait_for_save(&mut studio, &ctx);
        let now = &studio.doc.variable_templates[0];
        assert_eq!(studio.doc.objects, before.objects);
        assert_eq!(studio.doc.groups, before.groups);
        assert_eq!(now.generated, saved.generated);
        assert_eq!(
            now.generated_definition_fingerprint,
            saved.generated_definition_fingerprint
        );
        assert_eq!(
            now.generated_value_fingerprints,
            saved.generated_value_fingerprints
        );
        assert_ne!(now.template_fingerprint, saved.template_fingerprint);
        assert_eq!(
            studio
                .variable_text_editor
                .as_ref()
                .unwrap()
                .saved_source_fingerprint,
            Some(now.template_fingerprint)
        );
        studio.doc.validate().unwrap();
    }

    #[test]
    fn missing_wrong_page_or_incompatible_live_artwork_preserves_snapshot_and_document() {
        for mode in 0..3 {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            let editor = mixed_editor(&mut studio);
            studio.variable_text_editor = Some(editor);
            studio.start_variable_save();
            wait_for_save(&mut studio, &ctx);
            let saved = studio.doc.variable_templates[0].clone();
            if mode == 0 {
                studio.doc.objects.retain(|o| o.id != 1);
            }
            if mode == 1 {
                let page = studio
                    .doc
                    .add_page(studio.doc.active_job, "Other", [400., 400.], [420., 0.])
                    .unwrap();
                studio.doc.objects[0].location = page.into();
            }
            if mode == 2 {
                studio.doc.objects[0].content_source = None;
            }
            let before = studio.doc.clone();
            let mut editor = VariableTextEditor::from_persisted(studio.revision, &saved).unwrap();
            editor.result = Some(
                prepare_batch(
                    &editor.sources,
                    &editor.effective_dataset().unwrap(),
                    &editor.effective_bindings(),
                    editor.layout,
                )
                .unwrap()
                .into(),
            );
            let preview = editor.result.clone().unwrap();
            studio.variable_text_editor = Some(editor);
            studio.start_variable_source_refresh();
            let editor = studio.variable_text_editor.as_ref().unwrap();
            assert!(editor.source_refresh_job.is_none());
            assert_eq!(
                editor.source_refresh_error.as_ref().unwrap().key,
                [
                    "variable.source.missing",
                    "variable.source.page",
                    "variable.source.kind"
                ][mode]
            );
            assert!(Arc::ptr_eq(&editor.sources, &saved.source_snapshots));
            assert!(std::sync::Arc::ptr_eq(
                editor.result.as_ref().unwrap(),
                &preview
            ));
            assert_eq!(studio.doc, before);
        }
    }

    #[test]
    fn newly_editable_originals_are_exposed_without_automatic_field_mapping() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let editor = mixed_editor(&mut studio);
        studio.variable_text_editor = Some(editor);
        studio.start_variable_save();
        wait_for_save(&mut studio, &ctx);
        let saved = studio.doc.variable_templates[0].clone();
        let mut text = studio.doc.objects[1].clone();
        text.id = 3;
        text.name = "New label".into();
        studio.doc.objects[2] = text;
        let before = studio.doc.clone();
        studio.variable_text_editor =
            Some(VariableTextEditor::from_persisted(studio.revision, &saved).unwrap());
        studio.start_variable_source_refresh();
        wait_for_source_refresh(&mut studio, &ctx);
        let editor = studio.variable_text_editor.as_ref().unwrap();
        assert!(
            editor.source_refresh_error.is_none(),
            "{:?}",
            editor.source_refresh_error
        );
        assert!(editor
            .bindings
            .iter()
            .find(|binding| binding.source_object_id == 3)
            .unwrap()
            .field_id
            .is_empty());
        assert_eq!(editor.effective_bindings(), *saved.bindings);
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn preview_update_action_stays_in_place_for_ready_stale_and_empty_states() {
        use super::super::localization::{set_locale, UiLocale};
        for locale in [UiLocale::English, UiLocale::Italian] {
            for dark in [false, true] {
                for pages in [false, true] {
                    let ctx = egui::Context::default();
                    super::super::typography::configure(&ctx);
                    set_locale(&ctx, locale);
                    ctx.set_visuals(if dark {
                        egui::Visuals::dark()
                    } else {
                        egui::Visuals::light()
                    });
                    let mut studio = Studio::initialize(&ctx, false, None);
                    set_locale(&ctx, locale);
                    ctx.set_visuals(if dark {
                        egui::Visuals::dark()
                    } else {
                        egui::Visuals::light()
                    });
                    let mut editor = mixed_editor(&mut studio);
                    editor.preview_pages = pages;
                    let batch = prepare_batch(
                        &editor.sources,
                        &editor.effective_dataset().unwrap(),
                        &editor.effective_bindings(),
                        editor.layout,
                    )
                    .unwrap();
                    editor.result = Some(batch.into());
                    let mut bounds = Vec::new();
                    for state in 0..3 {
                        if state == 1 {
                            editor.mark_changed();
                        }
                        if state == 2 {
                            editor.last_preview = None;
                            editor.last_page_preview = None;
                            editor.last_preview_count = 0;
                        }
                        for _ in 0..3 {
                            let _ = ctx.run(
                                egui::RawInput {
                                    screen_rect: Some(egui::Rect::from_min_size(
                                        egui::Pos2::ZERO,
                                        Vec2::new(1710., 1017.),
                                    )),
                                    ..Default::default()
                                },
                                |ctx| {
                                    view::show(ctx, &mut editor, &[]);
                                },
                            );
                        }
                        bounds.push(
                            ctx.data_mut(|data| {
                                data.get_temp::<egui::Rect>(egui::Id::new("variable-update-button"))
                            })
                            .unwrap(),
                        );
                    }
                    for rect in &bounds[1..] {
                        assert!(
                            (rect.top() - bounds[0].top()).abs() < 1.,
                            "{locale:?} dark={dark} pages={pages}: {bounds:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn stale_or_cancelled_source_refresh_never_adopts_a_candidate() {
        for mode in 0..4 {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            let editor = mixed_editor(&mut studio);
            studio.variable_text_editor = Some(editor);
            studio.start_variable_save();
            wait_for_save(&mut studio, &ctx);
            let saved = studio.doc.variable_templates[0].clone();
            studio.variable_text_editor =
                Some(VariableTextEditor::from_persisted(studio.revision, &saved).unwrap());
            studio.doc.objects[2].size[0] -= 1.;
            let before = studio.doc.clone();
            studio.start_variable_source_refresh();
            if mode == 0 {
                studio.revision += 1;
            }
            if mode == 1 {
                studio.variable_text_editor.as_mut().unwrap().generation += 1;
            }
            if mode == 2 {
                studio.variable_text_editor.as_mut().unwrap().mark_changed();
            }
            if mode == 3 {
                studio.cancel_variable_source_refresh();
                assert!(studio
                    .variable_text_editor
                    .as_ref()
                    .unwrap()
                    .source_refresh_job
                    .is_none());
                assert_eq!(
                    studio
                        .variable_text_editor
                        .as_ref()
                        .unwrap()
                        .source_refresh_error
                        .as_ref()
                        .unwrap()
                        .key,
                    "variable.source.cancelled"
                );
            }
            wait_for_source_refresh(&mut studio, &ctx);
            assert!(Arc::ptr_eq(
                &studio.variable_text_editor.as_ref().unwrap().sources,
                &saved.source_snapshots
            ));
            assert_eq!(studio.doc, before);
            if mode < 2 {
                assert_eq!(
                    studio
                        .variable_text_editor
                        .as_ref()
                        .unwrap()
                        .source_refresh_error
                        .as_ref()
                        .unwrap()
                        .key,
                    "variable.source.stale"
                );
            }
        }
        let source = text_template();
        let editor = VariableTextEditor::new(1, 0, vec![source], [400., 400.]).unwrap();
        assert!(prepare_batch_cancel(
            &editor.sources,
            &editor.effective_dataset().unwrap(),
            &editor.bindings,
            editor.layout,
            &AtomicBool::new(true),
            None
        )
        .err()
        .unwrap()
        .contains("cancelled"));
    }

    #[test]
    fn cancelled_or_stale_save_worker_does_not_publish_any_record() {
        for stale_document in [false, true] {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            let editor = mixed_editor(&mut studio);
            let original = studio.doc.clone();
            studio.variable_text_editor = Some(editor);
            studio.start_variable_save();
            assert!(
                studio
                    .variable_text_editor
                    .as_ref()
                    .unwrap()
                    .save_job
                    .is_some(),
                "{:?}",
                studio.variable_text_editor.as_ref().unwrap().error
            );
            if stale_document {
                studio.revision += 1;
            } else {
                studio.variable_text_editor.as_mut().unwrap().mark_changed();
            }
            wait_for_save(&mut studio, &ctx);
            assert_eq!(studio.doc, original);
            assert!(studio
                .variable_text_editor
                .as_ref()
                .unwrap()
                .error
                .is_some());
        }
    }

    #[test]
    fn complete_selection_includes_static_artwork_and_all_static_is_explicitly_rejected() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let _ = mixed_editor(&mut studio);
        studio.selection = [1, 2, 3].into_iter().collect();
        studio.selected = Some(1);
        studio.open_variable_text_editor();
        let editor = studio.variable_text_editor.as_mut().unwrap();
        assert_eq!(editor.sources.len(), 3);
        assert_eq!(editor.bindings.len(), 2);
        for binding in &mut editor.bindings {
            binding.field_id.clear();
        }
        assert!(prepare_batch(
            &editor.sources,
            &parse_delimited("Name\nA", '\t').unwrap(),
            &editor.effective_bindings(),
            editor.layout
        )
        .err()
        .unwrap()
        .contains("Bind at least one"));
    }

    #[test]
    fn field_rename_and_draft_undo_preserve_binding_identity_and_invalidate_reviewed_geometry() {
        let mut editor =
            VariableTextEditor::new(1, 1, vec![text_template()], [300., 220.]).unwrap();
        editor.raw_data = "Name\tCode\nCaffè\t0007".into();
        editor.parse();
        let dataset = editor.effective_dataset().unwrap();
        let original = editor.dataset.clone().unwrap();
        let bindings = editor.bindings.clone();
        editor.result = Some(
            (prepare_batch(&editor.sources, &dataset, &bindings, editor.layout).unwrap()).into(),
        );
        let id = bindings[0].field_id.clone();
        let data = editor.dataset.as_mut().unwrap();
        let change = data_fields::edit(data, Some(&id), "Nome").unwrap().unwrap();
        editor.data_history.record(change, data).unwrap();
        editor.mark_table_changed();
        assert_eq!(editor.bindings, bindings);
        assert!(editor.result.is_none());
        let renamed = editor.effective_dataset().unwrap();
        assert_eq!(renamed.fields[0].id, id);
        assert_eq!(renamed.rows[0].values, ["Caffè", "0007"]);
        assert!(editor.data_history.undo(editor.dataset.as_mut().unwrap()));
        editor.mark_table_changed();
        assert_eq!(editor.dataset.as_ref().unwrap(), &original);
        assert_eq!(editor.bindings, bindings);
    }

    #[test]
    fn undo_removed_quantity_field_reports_recovery_instead_of_starting_or_silent_rebinding() {
        let mut editor =
            VariableTextEditor::new(1, 1, vec![text_template()], [300., 220.]).unwrap();
        editor.quantity_field = Some("removed-field".into());
        editor.start_job();
        assert!(editor.job.is_none());
        assert!(editor.error.as_deref().unwrap().contains("quantity field"));
    }

    fn text_source(content: &str) -> crate::document::TextSource {
        crate::document::TextSource {
            content: content.into(),
            font_family: "Roboto".into(),
            font_style: "Regular".into(),
            font_weight: 400,
            italic: false,
            welded: false,
            bend_angle_degrees: 0.0,
            font_data: Arc::new(ROBOTO.to_vec()),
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

    fn text_template() -> Object {
        let mut document = Document::default();
        let id = document.add("Name", Geometry::Rectangle, [10.0, 10.0], [40.0, 12.0]);
        let object = document
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap();
        object.content_source = Some(ContentSource::Text(text_source("Template")));
        object.clone()
    }

    fn page_layout() -> SeriesLayout {
        SeriesLayout {
            mode: DestinationMode::Page,
            page_size_mm: [300.0, 220.0],
            columns: 1,
            rows: 1,
            gap_mm: [0.0, 0.0],
            margin_mm: 0.0,
            order: FillOrder::Rows,
        }
    }

    #[test]
    fn draft_change_keeps_display_snapshot_without_a_publishable_result() {
        let mut editor =
            VariableTextEditor::new(1, 1, vec![text_template()], [300., 220.]).unwrap();
        editor.raw_data = "Name\nAnna\nLuca\n".into();
        editor.parse();
        let dataset = editor.effective_dataset().unwrap();
        editor.result = Some(
            (prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout).unwrap())
                .into(),
        );
        editor.preview_row = 1;
        let overview = editor.result.as_ref().unwrap().overview.clone();
        let batch_weak = std::sync::Arc::downgrade(editor.result.as_ref().unwrap());
        editor.mark_table_changed();
        assert!(
            batch_weak.upgrade().is_none(),
            "stale display must not retain the batch"
        );
        assert!(std::sync::Arc::ptr_eq(
            editor.last_page_preview.as_ref().unwrap(),
            &overview
        ));
        assert!(editor.result.is_none());
        let previous = editor.last_preview.as_ref().unwrap();
        let Some(ContentSource::Text(source)) = &previous.objects()[0].content_source else {
            panic!("text expected")
        };
        assert_eq!(source.content, "Luca");
        editor.dataset.as_mut().unwrap().rows[0].values[0] = "Edited".into();
        editor.mark_table_changed();
        assert!(std::sync::Arc::ptr_eq(
            editor.last_page_preview.as_ref().unwrap(),
            &overview
        ));
        assert!(editor.last_preview.is_some());
        assert!(editor.result.is_none());
    }

    #[test]
    fn personalization_tabs_preserve_exact_draft_and_generation() {
        use super::super::localization::{set_locale, UiLocale};
        for locale in [UiLocale::English, UiLocale::Italian] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                super::super::typography::configure(&ctx);
                set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let mut editor =
                    VariableTextEditor::new(1, 1, vec![text_template()], [300., 220.]).unwrap();
                editor.raw_data = "Name\nAnna\nLuca\n".into();
                editor.parse();
                let dataset = editor.effective_dataset().unwrap();
                editor.result = Some(
                    (prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout)
                        .unwrap())
                    .into(),
                );
                let before = (
                    editor.dataset.clone(),
                    editor.bindings.clone(),
                    editor.layout,
                    editor.generation,
                );
                for page in [0, 1, 2, 0] {
                    editor.settings_page = page;
                    for _ in 0..3 {
                        let _ = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    Vec2::new(1710., 1017.),
                                )),
                                ..Default::default()
                            },
                            |ctx| {
                                let action = view::show(ctx, &mut editor, &[]);
                                assert!(!action.apply && !action.cancel);
                            },
                        );
                    }
                    assert_eq!(
                        (
                            editor.dataset.clone(),
                            editor.bindings.clone(),
                            editor.layout,
                            editor.generation
                        ),
                        before
                    );
                    assert!(editor.job.is_none());
                }
            }
        }
    }

    #[test]
    fn table_edit_preserves_metadata_and_rebuilds_from_the_edited_dataset() {
        let mut editor =
            VariableTextEditor::new(1, 1, vec![text_template()], [300., 220.]).unwrap();
        editor.raw_data = "Name\nAnna\nLuca\n".into();
        editor.parse();
        let literal = editor.raw_data.clone();
        let data = editor.dataset.as_mut().unwrap();
        data.rows[0].included = false;
        data.rows[1].values[0] = "0007 Caffè".into();
        data.rows[1].quantity = "003".into();
        data.quantities = true;
        editor.mark_table_changed();
        assert_eq!(editor.raw_data, literal);
        let dataset = editor.effective_dataset().unwrap();
        let batch =
            prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout).unwrap();
        assert_eq!(batch.items.len(), 3);
        for item in batch.items {
            let Some(ContentSource::Text(source)) = &item.objects()[0].content_source else {
                panic!("text expected")
            };
            assert_eq!(source.content, "0007 Caffè");
        }
    }

    #[test]
    fn native_personalization_fixture_is_editable_and_reopens_saved_data() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let mut editor =
            VariableTextEditor::new(1, 1, vec![text_template()], [300., 220.]).unwrap();
        editor.raw_data = "Name\nTemplate\n".into();
        editor.parse();
        let dataset = editor.effective_dataset().unwrap();
        let batch =
            prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout).unwrap();
        let source = batch.items[0].objects()[0].clone();
        studio.doc.objects = vec![source.clone()];
        studio.doc.next_id = source.id + 1;
        studio.selected = Some(source.id);
        studio.selection.insert(source.id);
        studio.open_variable_text_editor();
        let editor = studio.variable_text_editor.as_mut().unwrap();
        editor.job = None;
        editor.raw_data = "Name\nAnna\nLuca\nCaffè\n".into();
        editor.parse();
        let dataset = editor.effective_dataset().unwrap();
        editor.result = Some(
            (prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout).unwrap())
                .into(),
        );
        studio.apply_variable_text_editor();
        studio.doc.validate().unwrap();
        assert_eq!(studio.doc.variable_templates.len(), 1);
        if let Ok(path) = std::env::var("SPARKLINE_VARIABLE_FIXTURE") {
            studio.doc.save(std::path::Path::new(&path)).unwrap();
        }
    }

    #[test]
    fn streaming_generation_identity_matches_serialized_reference() {
        let source = text_template();
        let editor = VariableTextEditor::new(1, 1, vec![source], [400., 400.]).unwrap();
        let mut raw = String::from("Name\n");
        for row in 0..10_000 {
            raw.push_str(&format!("Name {row}\n"));
        }
        let dataset = parse_delimited(&raw, '\t').unwrap();
        let bytes = serde_json::to_vec(&(&dataset, &editor.bindings, editor.layout)).unwrap();
        let expected: [u8; 32] = Sha256::digest(&bytes).into();
        let mut timings = Vec::new();
        for _ in 0..5 {
            let start = std::time::Instant::now();
            assert_eq!(
                generation_fingerprint(&dataset, &editor.bindings, editor.layout).unwrap(),
                expected
            );
            timings.push(start.elapsed().as_secs_f64() * 1000.);
        }
        timings.sort_by(f64::total_cmp);
        eprintln!(
            "variable fingerprint: rows=10000 median_ms={:.3} serialized_buffer_bytes_avoided={}",
            timings[2],
            bytes.len()
        );
        assert_ne!(
            literal_fingerprint(&raw, ','),
            literal_fingerprint(&raw, '\t')
        );
    }

    #[test]
    fn unparsed_literal_does_not_start_background_generation() {
        let mut editor =
            VariableTextEditor::new(1, 1, vec![text_template()], [400., 400.]).unwrap();
        editor.parsed_literal = None;
        editor.start_job();
        assert!(editor.job.is_none());
    }

    #[test]
    fn changed_layout_cannot_publish_previous_variable_geometry() {
        for change in 0..4 {
            let context = egui::Context::default();
            let mut studio = Studio::initialize(&context, false, None);
            let source = text_template();
            studio.doc.objects = vec![source.clone()];
            studio.doc.next_id = source.id + 1;
            studio.selected = Some(source.id);
            studio.selection.insert(source.id);
            studio.open_variable_text_editor();
            let editor = studio.variable_text_editor.as_mut().unwrap();
            editor.job = None;
            editor.raw_data = "Name\nAnna\nLuca\n".into();
            editor.parse();
            let dataset = editor.effective_dataset().unwrap();
            editor.result = Some(
                (prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout)
                    .unwrap())
                .into(),
            );
            match change {
                0 => editor.layout.margin_mm += 7.125,
                1 => editor.bindings[0].prefix = "Changed".into(),
                2 => editor.raw_data.push_str("Mario\n"),
                _ => editor.dataset.as_mut().unwrap().rows[0].values[0] = "Changed".into(),
            }
            let before = studio.doc.clone();
            studio.apply_variable_text_editor();
            assert_eq!(studio.doc, before);
            assert!(studio.history.undo.is_empty());
            assert!(studio.variable_text_editor.is_some());
        }
    }

    #[test]
    fn prepares_all_rows_without_mutating_template() {
        let source = text_template();
        let before = source.clone();
        let dataset = parse_delimited("Name\nAnna\nGià\n", ',').unwrap();
        let binding = VariableBinding {
            source_object_id: source.id,
            field_id: dataset.fields[0].id.clone(),
            required: true,
            prefix: String::new(),
            suffix: String::new(),
            policy: FitPolicy::KeepSize,
            width_mm: 0.0,
            height_mm: 0.0,
            minimum_height_mm: 1.0,
            maximum_lines: 1,
            kind: VariableKind::Text,
        };
        let batch = prepare_batch(
            std::slice::from_ref(&source),
            &dataset,
            &[binding],
            page_layout(),
        )
        .unwrap();
        assert_eq!(batch.items.len(), 2);
        assert_eq!(batch.destinations[1].page_index, 1);
        let contents = batch
            .items
            .iter()
            .map(|item| {
                let ContentSource::Text(source) =
                    item.objects()[0].content_source.as_ref().unwrap()
                else {
                    panic!("expected text")
                };
                source.content.as_str()
            })
            .collect::<Vec<_>>();
        assert_eq!(contents, ["Anna", "Già"]);
        assert_eq!(source, before);
    }

    #[test]
    fn code_binding_regenerates_exact_literal_payload() {
        let mut document = Document::default();
        let id = document.add("QR", Geometry::Rectangle, [20.0, 20.0], [30.0, 30.0]);
        let source = document
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap();
        source.content_source = Some(ContentSource::Code(Box::new(generators::StoredCode::qr(
            "Template",
        ))));
        let source = source.clone();
        let dataset = parse_delimited("Code\n000123\n", ',').unwrap();
        let binding = VariableBinding {
            source_object_id: source.id,
            field_id: dataset.fields[0].id.clone(),
            required: true,
            prefix: String::new(),
            suffix: String::new(),
            policy: FitPolicy::KeepSize,
            width_mm: 0.0,
            height_mm: 0.0,
            minimum_height_mm: 1.0,
            maximum_lines: 1,
            kind: VariableKind::Code,
        };
        let batch = prepare_batch(&[source], &dataset, &[binding], page_layout()).unwrap();
        let ContentSource::Code(code) =
            batch.items[0].objects()[0].content_source.as_ref().unwrap()
        else {
            panic!("expected code")
        };
        assert_eq!(code.content, "000123");
    }

    #[test]
    fn applying_series_is_one_history_change_and_persists_reviewed_template() {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        let source = text_template();
        studio.doc.objects = vec![source.clone()];
        studio.doc.next_id = source.id + 1;
        studio.selected = Some(source.id);
        studio.selection.insert(source.id);
        let before = studio.doc.clone();

        studio.open_variable_text_editor();
        let editor = studio.variable_text_editor.as_mut().unwrap();
        editor.job = None;
        editor.raw_data = "Name\nAnna\nLuca\n".into();
        editor.parse();
        let dataset = editor.effective_dataset().unwrap();
        editor.result = Some(
            (prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout).unwrap())
                .into(),
        );

        studio.apply_variable_text_editor();
        assert_eq!(studio.history.undo.len(), 1);
        assert!(studio.fit);
        assert_eq!(studio.doc.variable_templates.len(), 1);
        let template = &studio.doc.variable_templates[0];
        assert_eq!(template.generated_page_ids.len(), 2);
        assert_eq!(template.generated_object_ids.len(), 2);
        assert_eq!(template.generated.len(), 2);
        assert!(template
            .generated
            .iter()
            .all(|part| part.baseline.is_some()));
        let generated_pages = template
            .generated_page_ids
            .iter()
            .map(|id| studio.doc.pages.iter().find(|page| page.id == *id).unwrap())
            .collect::<Vec<_>>();
        for (index, page) in generated_pages.iter().enumerate() {
            assert!(page.origin[0] >= before.pages[0].origin[0] + before.pages[0].size[0]);
            for other in generated_pages.iter().skip(index + 1) {
                assert!(
                    page.origin[0] + page.size[0] <= other.origin[0]
                        || other.origin[0] + other.size[0] <= page.origin[0]
                );
            }
        }
        template.validate().unwrap();
        let mut legacy_value = serde_json::to_value(template).unwrap();
        legacy_value.as_object_mut().unwrap().remove("generated");
        legacy_value
            .as_object_mut()
            .unwrap()
            .remove("generated_definition_fingerprint");
        legacy_value
            .as_object_mut()
            .unwrap()
            .remove("generated_value_fingerprints");
        let legacy: PersistedVariableTemplate = serde_json::from_value(legacy_value).unwrap();
        assert!(legacy.generated.is_empty());
        legacy.validate().unwrap();

        studio.undo_action();
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn multipart_publication_groups_each_copy_and_undo_restores_everything() {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        let text = text_template();
        let mut decoration = text.clone();
        decoration.id = 2;
        decoration.name = "Decoration".into();
        decoration.content_source = None;
        decoration.placement = decoration.placement.translate_world([0., 20.]).unwrap();
        studio.doc.objects = vec![text, decoration];
        studio.doc.next_id = 3;
        studio.selection = [1, 2].into_iter().collect();
        studio.selected = Some(1);
        let before = studio.doc.clone();
        studio.open_variable_text_editor();
        let editor = studio.variable_text_editor.as_mut().unwrap();
        editor.job = None;
        editor.raw_data = "Name\nAnna\nLuca\n".into();
        editor.parse();
        let dataset = editor.effective_dataset().unwrap();
        editor.result = Some(
            prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout)
                .unwrap()
                .into(),
        );
        studio.apply_variable_text_editor();
        studio.doc.validate().unwrap();
        assert_eq!(studio.doc.groups.len(), 2);
        assert!(studio
            .doc
            .groups
            .iter()
            .all(|group| group.member_ids.len() == 2));
        let record = &studio.doc.variable_templates[0];
        assert_eq!(record.generated.len(), 4);
        assert!(record
            .generated
            .iter()
            .all(|part| part.baseline.as_ref().unwrap().groups.len() == 1));
        let inspected =
            crate::variable_text::update::inspect(&studio.doc, record, &AtomicBool::new(false))
                .unwrap();
        assert!(inspected
            .iter()
            .all(|item| !item.moved && item.conflict.is_none()));
        let reopened: Document =
            serde_json::from_slice(&serde_json::to_vec(&studio.doc).unwrap()).unwrap();
        reopened.validate().unwrap();
        assert_eq!(reopened, studio.doc);
        assert_eq!(studio.history.undo.len(), 1);
        studio.undo_action();
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn saved_template_reopens_from_snapshot_after_live_source_is_deleted() {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        let source = text_template();
        studio.doc.objects = vec![source.clone()];
        studio.doc.next_id = source.id + 1;
        studio.selected = Some(source.id);
        studio.open_variable_text_editor();
        let editor = studio.variable_text_editor.as_mut().unwrap();
        editor.job = None;
        editor.raw_data = "Name\nAnna\n".into();
        editor.parse();
        let dataset = editor.effective_dataset().unwrap();
        editor.result = Some(
            (prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout).unwrap())
                .into(),
        );
        studio.apply_variable_text_editor();

        studio.doc.objects.retain(|object| object.id != source.id);
        studio.selected = None;
        studio.selection.clear();
        let saved_id = studio.doc.variable_templates[0].id.clone();
        studio.load_variable_template(&saved_id);
        let reopened = studio.variable_text_editor.as_ref().unwrap();
        assert!(reopened.persisted_id.is_some());
        assert_eq!(reopened.sources.len(), 1);
        let ContentSource::Text(text) = reopened.sources[0].content_source.as_ref().unwrap() else {
            panic!("expected text snapshot")
        };
        assert_eq!(text.content, "Template");
    }

    #[test]
    fn saved_template_cannot_reopen_or_publish_in_another_job() {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        let source = text_template();
        studio.doc.objects = vec![source.clone()];
        studio.doc.next_id = source.id + 1;
        studio.selected = Some(source.id);
        studio.open_variable_text_editor();
        let editor = studio.variable_text_editor.as_mut().unwrap();
        editor.job = None;
        editor.raw_data = "Name\nAnna\n".into();
        editor.parse();
        let dataset = editor.effective_dataset().unwrap();
        editor.result = Some(
            (prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout).unwrap())
                .into(),
        );
        studio.apply_variable_text_editor();
        let saved_id = studio.doc.variable_templates[0].id.clone();

        let other_job = studio.doc.add_job("Other Job").unwrap();
        assert_eq!(studio.doc.active_job, other_job);
        studio.selected = None;
        studio.selection.clear();
        studio.variable_text_editor = None;

        studio.open_variable_text_editor();
        assert!(studio.variable_text_editor.is_none());
        assert!(studio.variable_text_help.is_some());

        studio.load_variable_template(&saved_id);
        assert!(studio.variable_text_editor.is_none());
        assert_eq!(
            studio.notice,
            studio.notice_text("variable.saved_other_job")
        );
    }

    #[test]
    fn reviewed_update_requires_explicit_choices_and_preserves_unchanged_item_ids() {
        for decision in [
            crate::variable_text::update_plan::Decision::Detach,
            crate::variable_text::update_plan::Decision::Replace,
        ] {
            let context = egui::Context::default();
            let mut studio = Studio::initialize(&context, false, None);
            let source = text_template();
            studio.doc.objects = vec![source.clone()];
            studio.doc.next_id = source.id + 1;
            studio.selected = Some(source.id);
            studio.open_variable_text_editor();
            let editor = studio.variable_text_editor.as_mut().unwrap();
            editor.job = None;
            editor.raw_data = "Name\nAnna\nLuca\n".into();
            editor.parse();
            let dataset = editor.effective_dataset().unwrap();
            editor.result = Some(
                (prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout)
                    .unwrap())
                .into(),
            );
            studio.apply_variable_text_editor();
            let first_record = studio.doc.variable_templates[0].clone();
            let edited_id = first_record.generated[0].object_id;
            let unchanged_id = first_record.generated[1].object_id;
            studio
                .doc
                .objects
                .iter_mut()
                .find(|object| object.id == edited_id)
                .unwrap()
                .size[0] += 0.001;
            studio.revision = studio.revision.wrapping_add(1);

            studio.selected = None;
            studio.selection.clear();
            studio.load_variable_template(&first_record.id);
            let editor = studio.variable_text_editor.as_mut().unwrap();
            editor.job = None;
            assert_eq!(editor.saved_output, SavedOutput::Tracked);
            assert_eq!(editor.publication_mode, PublicationMode::ReviewReplace);
            let dataset = editor.effective_dataset().unwrap();
            editor.result = Some(
                (prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout)
                    .unwrap())
                .into(),
            );
            let before_review = studio.doc.clone();
            studio.apply_variable_text_editor();
            assert_eq!(studio.doc, before_review);
            assert!(studio
                .variable_text_editor
                .as_ref()
                .unwrap()
                .series_review
                .is_some());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !studio
                .variable_text_editor
                .as_ref()
                .unwrap()
                .series_review
                .as_ref()
                .unwrap()
                .ready()
            {
                let _ = context.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::Vec2::new(1710., 1017.),
                        )),
                        ..Default::default()
                    },
                    |ctx| studio.variable_text_editor_modal(ctx),
                );
                assert!(
                    std::time::Instant::now() < deadline,
                    "review worker did not settle"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            studio
                .variable_text_editor
                .as_mut()
                .unwrap()
                .series_review
                .as_mut()
                .unwrap()
                .confirm_conflicts(decision);
            while studio.variable_text_editor.is_some() {
                let _ = context.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::Vec2::new(1710., 1017.),
                        )),
                        ..Default::default()
                    },
                    |ctx| studio.variable_text_editor_modal(ctx),
                );
                assert!(
                    std::time::Instant::now() < deadline,
                    "proposal worker did not settle"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(studio
                .doc
                .objects
                .iter()
                .any(|object| object.id == unchanged_id));
            assert_eq!(studio.doc.variable_templates.len(), 1);
            let detached = decision == crate::variable_text::update_plan::Decision::Detach;
            assert_eq!(
                studio.doc.variable_templates[0].detached_item_keys.len(),
                usize::from(detached)
            );
            assert_eq!(
                studio.doc.variable_templates[0].generated.len(),
                if detached { 1 } else { 2 }
            );
            let edited_before = before_review
                .objects
                .iter()
                .find(|object| object.id == edited_id)
                .unwrap();
            if detached {
                assert_eq!(
                    studio
                        .doc
                        .objects
                        .iter()
                        .find(|object| object.id == edited_id)
                        .unwrap(),
                    edited_before
                );
            } else {
                assert!(!studio.doc.variable_templates[0]
                    .generated
                    .iter()
                    .any(|part| part.object_id == edited_id));
            }
            assert_eq!(
                studio
                    .doc
                    .objects
                    .iter()
                    .find(|object| object.id == source.id)
                    .unwrap(),
                &source
            );
            assert_eq!(studio.doc.layers, before_review.layers);
            let published = studio.doc.clone();
            studio.undo_action();
            assert_eq!(studio.doc, before_review);
            studio.redo_action();
            assert_eq!(studio.doc, published);
            studio.undo_action();
            assert_eq!(studio.doc, before_review);
        }
    }

    #[test]
    fn detaching_saved_template_keeps_all_artwork_and_is_undoable() {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        let source = text_template();
        studio.doc.objects = vec![source.clone()];
        studio.doc.next_id = source.id + 1;
        studio.selected = Some(source.id);
        studio.open_variable_text_editor();
        let editor = studio.variable_text_editor.as_mut().unwrap();
        editor.job = None;
        editor.raw_data = "Name\nAnna\n".into();
        editor.parse();
        let dataset = editor.effective_dataset().unwrap();
        editor.result = Some(
            (prepare_batch(&editor.sources, &dataset, &editor.bindings, editor.layout).unwrap())
                .into(),
        );
        studio.apply_variable_text_editor();
        let id = studio.doc.variable_templates[0].id.clone();
        let artwork = studio.doc.objects.clone();

        studio.detach_variable_template(&id);
        assert!(studio.doc.variable_templates.is_empty());
        assert_eq!(studio.doc.objects, artwork);
        studio.undo_action();
        assert_eq!(studio.doc.variable_templates.len(), 1);
        assert_eq!(studio.doc.objects, artwork);
    }

    #[test]
    fn several_optional_blank_bindings_remove_their_own_sources_by_identity() {
        let mut sources = vec![text_template(), text_template(), text_template()];
        for (index, source) in sources.iter_mut().enumerate() {
            source.id = (index + 1) as u64;
            source.name = format!("Field {}", index + 1);
        }
        let dataset = parse_delimited("A,B,C\n,,visible\n", ',').unwrap();
        let bindings = sources
            .iter()
            .zip(&dataset.fields)
            .map(|(source, field)| VariableBinding {
                source_object_id: source.id,
                field_id: field.id.clone(),
                required: false,
                prefix: String::new(),
                suffix: String::new(),
                policy: FitPolicy::KeepSize,
                width_mm: 0.0,
                height_mm: 0.0,
                minimum_height_mm: 1.0,
                maximum_lines: 1,
                kind: VariableKind::Text,
            })
            .collect::<Vec<_>>();
        let batch = prepare_batch(&sources, &dataset, &bindings, page_layout()).unwrap();
        assert_eq!(batch.items[0].objects().len(), 1);
        assert_eq!(batch.items[0].objects()[0].id, 3);
        let ContentSource::Text(text) =
            batch.items[0].objects()[0].content_source.as_ref().unwrap()
        else {
            panic!("expected text")
        };
        assert_eq!(text.content, "visible");
    }

    #[test]
    fn encoded_saved_data_preserves_quoted_literal_cells() {
        let dataset = parse_delimited("Name,Note\nAnna,\"a,b\"\n", ',').unwrap();
        let encoded = encode_dataset(&dataset, '\t');
        let reopened = parse_delimited(&encoded, '\t').unwrap();
        assert_eq!(reopened.fields, dataset.fields);
        assert_eq!(reopened.rows, dataset.rows);
    }
    #[test]
    fn impossible_visible_item_count_is_rejected_before_shaping_and_never_truncated() {
        let source = text_template();
        let original = source.clone();
        let data = parse_delimited(
            &(String::from("Name\n") + &"A\n".repeat(crate::document::MAX_DOCUMENT_OBJECTS + 1)),
            '\t',
        )
        .unwrap();
        let binding = default_binding(&source, data.fields[0].id.clone());
        let layout = SeriesLayout {
            mode: DestinationMode::Page,
            page_size_mm: [400., 400.],
            columns: 1,
            rows: 1,
            gap_mm: [2., 2.],
            margin_mm: 2.,
            order: FillOrder::Rows,
        };
        assert!(
            prepare_batch(std::slice::from_ref(&source), &data, &[binding], layout)
                .err()
                .unwrap()
                .contains("object budget")
        );
        assert_eq!(source, original);
    }
    #[test]
    fn update_cancel_preserves_prepared_allocation_and_document_revision_change_rejects_review() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let source = text_template();
        studio.doc.objects = vec![source.clone()];
        studio.doc.next_id = source.id + 1;
        studio.selected = Some(source.id);
        studio.open_variable_text_editor();
        let editor = studio.variable_text_editor.as_mut().unwrap();
        editor.job = None;
        editor.raw_data = "Name\nA\nB\n".into();
        editor.parse();
        editor.result = Some(
            prepare_batch(
                &editor.sources,
                &editor.effective_dataset().unwrap(),
                &editor.bindings,
                editor.layout,
            )
            .unwrap()
            .into(),
        );
        studio.apply_variable_text_editor();
        let id = studio.doc.variable_templates[0].id.clone();
        studio.selected = None;
        studio.selection.clear();
        studio.load_variable_template(&id);
        let editor = studio.variable_text_editor.as_mut().unwrap();
        editor.job = None;
        editor.result = Some(
            prepare_batch(
                &editor.sources,
                &editor.effective_dataset().unwrap(),
                &editor.bindings,
                editor.layout,
            )
            .unwrap()
            .into(),
        );
        let prepared = editor.result.as_ref().unwrap().clone();
        let before = studio.doc.clone();
        studio.apply_variable_text_editor();
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: Some(Key::Escape),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| studio.variable_text_editor_modal(ctx),
        );
        let editor = studio.variable_text_editor.as_ref().unwrap();
        assert!(editor.series_review.is_none());
        assert!(std::sync::Arc::ptr_eq(
            editor.result.as_ref().unwrap(),
            &prepared
        ));
        assert_eq!(studio.doc, before);
        studio.apply_variable_text_editor();
        studio.revision += 1;
        let _ = ctx.run(Default::default(), |ctx| {
            studio.variable_text_editor_modal(ctx)
        });
        assert!(studio
            .variable_text_editor
            .as_ref()
            .unwrap()
            .series_review
            .is_none());
        assert_eq!(studio.doc, before);
        assert!(studio
            .variable_text_editor
            .as_ref()
            .unwrap()
            .error
            .is_some());
    }
    #[test]
    fn guided_external_document_change_disables_a_previously_complete_review() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let mut editor = mixed_editor(&mut studio);
        editor.settings_page = 3;
        editor.result = Some(
            prepare_batch(
                &editor.sources,
                &editor.effective_dataset().unwrap(),
                &editor.effective_bindings(),
                editor.layout,
            )
            .unwrap()
            .into(),
        );
        editor.start_review();
        assert!(editor.result.is_some());
        assert!(editor.can_publish_guided());
        studio.variable_text_editor = Some(editor);
        studio.revision += 1;
        let before = studio.doc.clone();
        let _ = ctx.run(Default::default(), |ctx| {
            studio.variable_text_editor_modal(ctx)
        });
        let editor = studio.variable_text_editor.as_ref().unwrap();
        assert!(editor.expired);
        assert!(editor.result.is_none());
        assert!(!editor.can_publish_guided());
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn guided_two_placeholders_make_editable_content_headers_with_stable_bindings() {
        let mut name = text_template();
        name.content_source = Some(ContentSource::Text(text_source("Nome")));
        let mut role = text_template();
        role.id = 2;
        role.content_source = Some(ContentSource::Text(text_source("Ruolo")));
        role.origin[1] = 30.;
        let mut editor = VariableTextEditor::new(1, 1, vec![name, role], [300., 220.]).unwrap();
        let data = editor.dataset.as_mut().unwrap();
        assert_eq!(
            data.fields
                .iter()
                .map(|f| f.label.as_str())
                .collect::<Vec<_>>(),
            ["Nome", "Ruolo"]
        );
        assert_eq!(data.rows[0].values, ["Nome", "Ruolo"]);
        let id = data.fields[0].id.clone();
        let rename = data_fields::edit(data, Some(&id), "Persona")
            .unwrap()
            .unwrap();
        assert_eq!(editor.bindings[0].field_id, id);
        data.rows[0].values = vec!["Anna".into(), "Direzione".into()];
        let batch = prepare_batch(
            &editor.sources,
            &editor.effective_dataset().unwrap(),
            &editor.bindings,
            editor.layout,
        )
        .unwrap();
        let contents = batch.items[0]
            .objects()
            .iter()
            .map(|o| match &o.content_source {
                Some(ContentSource::Text(text)) => text.content.clone(),
                _ => String::new(),
            })
            .collect::<Vec<_>>();
        assert_eq!(contents, ["Anna", "Direzione"]);
        rename.reverse(editor.dataset.as_mut().unwrap());
        assert_eq!(editor.dataset.as_ref().unwrap().fields[0].label, "Nome");
        assert_eq!(editor.bindings[0].field_id, id);
    }

    #[test]
    fn guided_sample_never_authorizes_publication_and_review_edits_invalidate_it() {
        let ctx = egui::Context::default();
        let mut editor =
            VariableTextEditor::new(1, 1, vec![text_template()], [300., 220.]).unwrap();
        editor.raw_data = "Name\nAnna\nLuca\n".into();
        editor.parse();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !editor.sample.fresh && std::time::Instant::now() < until {
            editor.poll_sample(&ctx, 1);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(editor.sample.fresh);
        assert!(editor.result.is_none());
        assert!(!editor.can_publish_guided());
        editor.settings_page = 3;
        editor.start_review();
        while editor.job.is_some() && std::time::Instant::now() < until {
            editor.poll(&ctx, 1);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(editor.can_publish_guided());
        assert_eq!(editor.result.as_ref().unwrap().items.len(), 2);
        editor.dataset.as_mut().unwrap().rows[0].values[0] = "Changed".into();
        editor.mark_changed();
        assert!(!editor.can_publish_guided());
        assert!(editor.result.is_none());
        assert!(!editor.sample.fresh);
    }

    #[test]
    fn guided_input_rejects_a_late_candidate_after_another_edit() {
        let ctx = egui::Context::default();
        let mut editor =
            VariableTextEditor::new(1, 1, vec![text_template()], [300., 220.]).unwrap();
        editor.raw_data = "Name\nBefore\n".into();
        editor.parse();
        let expected = editor.dataset.clone();
        editor.start_input(input::Values::List("Late\nReply\n".into()));
        editor.input.list = "Keep newer edit".into();
        editor.mark_changed();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while editor.input.job.is_some() && std::time::Instant::now() < until {
            editor.poll_input(&ctx, 1);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(editor.input.job.is_none());
        assert_eq!(editor.dataset, expected);
        assert!(editor.result.is_none());
    }

    #[test]
    fn guided_terminal_save_closes_with_only_a_definition_and_exact_undo() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let source = text_template();
        studio.doc.objects = vec![source.clone()];
        studio.doc.next_id = source.id + 1;
        studio.selected = Some(source.id);
        let before = studio.doc.clone();
        studio.open_variable_text_editor();
        let editor = studio.variable_text_editor.as_mut().unwrap();
        editor.raw_data = "Name\n0007 Caffè\n".into();
        editor.parse();
        editor.close_after_save = true;
        studio.start_variable_save();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while studio.variable_text_editor.is_some() && std::time::Instant::now() < until {
            studio.poll_variable_save(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(studio.variable_text_editor.is_none());
        assert_eq!(studio.doc.objects, before.objects);
        assert_eq!(studio.doc.pages, before.pages);
        assert_eq!(studio.doc.variable_templates.len(), 1);
        assert!(studio.doc.variable_templates[0].generated.is_empty());
        assert_eq!(
            studio.doc.variable_templates[0].dataset.rows[0].values[0],
            "0007 Caffè"
        );
        studio.undo_action();
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn guided_generation_attributes_fit_failure_to_exact_record_and_target() {
        let mut editor =
            VariableTextEditor::new(1, 1, vec![text_template()], [300., 220.]).unwrap();
        editor.raw_data = format!("Name\nA\n{}\n", "W".repeat(80));
        editor.parse();
        editor.bindings[0].width_mm = 70.;
        let failure = prepare_batch_cancel(
            &editor.sources,
            &editor.effective_dataset().unwrap(),
            &editor.bindings,
            editor.layout,
            &AtomicBool::new(false),
            None,
        )
        .err()
        .unwrap();
        assert_eq!(failure.target, Some((1, editor.sources[0].id)));
    }

    #[test]
    fn guided_selected_output_reopens_its_own_snapshot_not_a_new_model() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let source = text_template();
        studio.doc.objects = vec![source.clone()];
        studio.doc.next_id = source.id + 1;
        studio.selected = Some(source.id);
        studio.open_variable_text_editor();
        let editor = studio.variable_text_editor.as_mut().unwrap();
        editor.raw_data = "Name\nAnna\n".into();
        editor.parse();
        editor.result = Some(
            prepare_batch(
                &editor.sources,
                &editor.effective_dataset().unwrap(),
                &editor.bindings,
                editor.layout,
            )
            .unwrap()
            .into(),
        );
        studio.apply_variable_text_editor();
        let saved = studio.doc.variable_templates[0].clone();
        let before = studio.doc.clone();
        studio.open_variable_text_editor();
        let editor = studio.variable_text_editor.as_ref().unwrap();
        assert_eq!(editor.persisted_id.as_deref(), Some(saved.id.as_str()));
        assert!(Arc::ptr_eq(&editor.sources, &saved.source_snapshots));
        assert_eq!(studio.doc, before);
    }

    #[test]
    #[ignore = "Explicit synthetic saved-series opening measurement"]
    fn profile_opening_a_generated_variable_model() {
        use std::fmt::Write as _;

        let path = std::path::PathBuf::from(
            std::env::var_os("SPARKLINE_SERIES_OPEN_FIXTURE").expect("explicit fixture path"),
        );
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        if path.exists() {
            studio.doc = crate::project_storage::load(&path, &AtomicBool::new(false))
                .unwrap()
                .document;
        } else {
            let mut editor = mixed_editor(&mut studio);
            editor.raw_data = "Name\tCode\n".into();
            for row in 1..=128 {
                writeln!(editor.raw_data, "Item {row:03}\t{row:04}").unwrap();
            }
            editor.parse();
            editor.result = Some(
                prepare_batch(
                    &editor.sources,
                    &editor.effective_dataset().unwrap(),
                    &editor.effective_bindings(),
                    editor.layout,
                )
                .unwrap()
                .into(),
            );
            studio.variable_text_editor = Some(editor);
            studio.apply_variable_text_editor();
            crate::project_storage::save(&studio.doc, &path, None, &AtomicBool::new(false))
                .unwrap();
        }
        let saved = &studio.doc.variable_templates[0];
        assert_eq!(saved.generated.len(), 384);
        let id = saved.id.clone();
        let before = studio.doc.clone();
        for run in 0..4 {
            studio.variable_text_editor = None;
            let started = Instant::now();
            studio.load_variable_template(&id);
            let submission = started.elapsed();
            let editor = studio.variable_text_editor.as_ref().unwrap();
            assert_eq!(editor.saved_output, SavedOutput::Tracked);
            assert_eq!(editor.publication_mode, PublicationMode::ReviewReplace);
            assert!(studio.doc == before);
            println!(
                "series_open copies=128 outputs=384 run={run} submission_us={} total_us={}",
                submission.as_micros(),
                started.elapsed().as_micros()
            );
        }
    }

    #[test]
    #[ignore = "Explicit synthetic native walkthrough fixture"]
    fn guided_write_native_fixture() {
        let destination =
            std::env::var("SPARKLINE_SERIES_FIXTURE_DIR").expect("explicit fixture destination");
        let directory = std::path::Path::new(&destination);
        std::fs::create_dir_all(directory).unwrap();
        let mut doc = Document::default();
        let mut source = text_template();
        // The normal text source is preserved; use a real shaped local path for the fixture.
        let source_text = text_source("Nome");
        let fitted = fit_text_cancel(
            &source_text,
            "Nome",
            &default_binding(&source, String::from("Name"))
                .text_fit(0)
                .unwrap(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let mut path = fitted.layout.path;
        path.apply_affine(Affine::translate((
            10. - fitted.layout.bounds_mm.x0,
            10. - fitted.layout.bounds_mm.y0,
        )));
        replace_local_path(&mut source, path).unwrap();
        source.content_source = Some(ContentSource::Text(source_text));
        source.name = "Nameplate text".into();
        doc.objects = vec![source];
        doc.next_id = 2;
        let frame = doc.add("Fixed frame", Geometry::Rectangle, [6., 6.], [85., 24.]);
        assert_eq!(frame, 2);
        let mut role = doc.objects[0].clone();
        role.id = 3;
        role.name = "Role placeholder".into();
        let text = text_source("Ruolo");
        let fitted = fit_text_cancel(
            &text,
            "Ruolo",
            &default_binding(&role, "Role".into()).text_fit(0).unwrap(),
            &AtomicBool::new(false),
        )
        .unwrap();
        let mut path = fitted.layout.path;
        path.apply_affine(Affine::translate((
            10. - fitted.layout.bounds_mm.x0,
            24. - fitted.layout.bounds_mm.y0,
        )));
        replace_local_path(&mut role, path).unwrap();
        role.content_source = Some(ContentSource::Text(text));
        doc.objects.push(role);
        doc.next_id = 4;
        doc.objects.iter_mut().find(|o| o.id == frame).unwrap().size = [85., 36.];
        crate::project_storage::save(
            &doc,
            &directory.join("Series model.spark"),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
    }
}
