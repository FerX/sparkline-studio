//! Editable QR Code and Code 128 artwork in the shared right sidebar.

use super::localization::{text as tr, text_with};
use super::*;
#[cfg(test)]
use crate::commands::code::normalized_geometry;
use crate::document::{ContentSource, LayerId, LayerMode};
use crate::generators::{
    self, CodeKind, CodeSizing, GeneratedCode, LinearSettings, QrCorrection, QrSettings, StoredCode,
};
use kurbo::BezPath;
use serde::{Deserialize, Serialize};

const CODE_PRESET_VERSION: u32 = 1;
const QR_PRESET_NAMESPACE: &str = "code-qr";
const CODE128_PRESET_NAMESPACE: &str = "code-128";

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct CaptionPreset {
    enabled: bool,
    use_payload: bool,
    height_mm: f64,
    font_family: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CodePreset {
    version: u32,
    kind: CodeKind,
    sizing: CodeSizing,
    qr: Option<QrSettings>,
    linear: Option<LinearSettings>,
    caption: CaptionPreset,
}

impl CodePreset {
    fn capture(draft: &StoredCode) -> Self {
        Self {
            version: CODE_PRESET_VERSION,
            kind: draft.kind,
            sizing: draft.sizing,
            qr: (draft.kind == CodeKind::Qr).then(|| draft.qr.clone()),
            linear: (draft.kind == CodeKind::Code128).then(|| draft.linear.clone()),
            caption: CaptionPreset {
                enabled: draft.caption.enabled,
                use_payload: draft.caption.use_payload,
                height_mm: draft.caption.height_mm,
                font_family: draft.caption.font_family.clone(),
            },
        }
    }
    fn validate(&self) -> Result<(), String> {
        if self.version != CODE_PRESET_VERSION {
            return Err(format!("Unsupported code preset version {}", self.version));
        }
        if (self.kind == CodeKind::Qr) != self.qr.is_some()
            || (self.kind == CodeKind::Code128) != self.linear.is_some()
        {
            return Err("Code preset settings do not match its code type".into());
        }
        let mut candidate = if self.kind == CodeKind::Qr {
            StoredCode::qr("validation")
        } else {
            StoredCode::code128("1234")
        };
        self.merge_into(&mut candidate);
        if candidate.caption.enabled && !candidate.caption.use_payload {
            candidate.caption.text = "validation".into();
        }
        candidate.validate().map_err(|error| error.to_string())
    }
    fn merge_into(&self, draft: &mut StoredCode) {
        draft.sizing = self.sizing;
        if let Some(qr) = &self.qr {
            draft.qr = qr.clone();
        }
        if let Some(linear) = &self.linear {
            draft.linear = linear.clone();
        }
        draft.caption.enabled = self.caption.enabled;
        draft.caption.use_payload = self.caption.use_payload;
        draft.caption.height_mm = self.caption.height_mm;
        draft
            .caption
            .font_family
            .clone_from(&self.caption.font_family);
    }
    fn apply_to(&self, draft: &mut StoredCode) -> Result<bool, String> {
        self.validate()?;
        if self.kind != draft.kind {
            return Err("The preset belongs to a different code type".into());
        }
        let mut candidate = draft.clone();
        self.merge_into(&mut candidate);
        candidate.validate().map_err(|error| error.to_string())?;
        let changed = candidate != *draft;
        if changed {
            *draft = candidate;
        }
        Ok(changed)
    }
}

pub(super) fn load_code_preset(
    preferences: &crate::preferences::Preferences,
    namespace: &str,
    name: &str,
) -> Result<CodePreset, crate::preferences::PreferenceError> {
    let preset: CodePreset = preferences.load_preset(namespace, name)?;
    preset
        .validate()
        .map_err(crate::preferences::PreferenceError::Invalid)?;
    let expected = match namespace {
        QR_PRESET_NAMESPACE => CodeKind::Qr,
        CODE128_PRESET_NAMESPACE => CodeKind::Code128,
        _ => {
            return Err(crate::preferences::PreferenceError::Invalid(
                "Unknown code preset namespace".into(),
            ))
        }
    };
    if preset.kind != expected {
        return Err(crate::preferences::PreferenceError::Invalid(
            "Preset kind does not match its namespace".into(),
        ));
    }
    Ok(preset)
}

enum CodeEditorError {
    Generation(generators::CodeError),
    Other(String),
}
impl CodeEditorError {
    fn summary_key(&self) -> &'static str {
        use generators::CodeError::*;
        match self {
            Self::Generation(Cancelled) => "generator.error_cancelled",
            Self::Generation(InvalidContent(_)) => "generator.error_content",
            Self::Generation(InvalidSettings(_)) => "generator.error_settings",
            Self::Generation(Capacity(_)) => "generator.error_capacity",
            Self::Generation(Geometry(_)) => "generator.error_geometry",
            Self::Generation(WorkLimit(_)) => "generator.error_limit",
            Self::Other(_) => "generator.error_other",
        }
    }
    fn details(&self) -> String {
        match self {
            Self::Generation(error) => error.to_string(),
            Self::Other(error) => error.clone(),
        }
    }
}

pub(super) struct CodeEditor {
    object_id: Option<u64>,
    origin: [f64; 2],
    placement: crate::placement::AffinePlacement,
    preview_paths: Vec<BezPath>,
    draft: StoredCode,
    layer_id: Option<LayerId>,
    session_id: u64,
    revision: u64,
    generation: u64,
    needs_update: bool,
    result: Option<GeneratedCode>,
    error: Option<CodeEditorError>,
    preset_state: super::preset_controls::PresetControlsState,
}

pub(super) struct CodeJob {
    rx: mpsc::Receiver<Result<GeneratedCode, generators::CodeError>>,
    cancel: Arc<AtomicBool>,
    session_id: u64,
    revision: u64,
    generation: u64,
}

impl CodeEditor {
    fn changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.needs_update = true;
        self.result = None;
        self.error = None;
    }
}

impl Studio {
    fn code_notice(&self, key: &str) -> String {
        super::localization::text_for(
            super::localization::locale_for_preference(self.preferences.display.language),
            key,
        )
    }

    fn code_notice_with(&self, key: &str, values: &[(&str, String)]) -> String {
        super::localization::text_with_for(
            super::localization::locale_for_preference(self.preferences.display.language),
            key,
            values,
        )
    }

    pub(super) fn open_code_editor(&mut self, kind: CodeKind) {
        self.open_code_editor_at(kind, None);
    }

    pub(super) fn selected_code(
        &self,
        kind: CodeKind,
    ) -> Option<(&crate::document::Object, &StoredCode)> {
        let id = self.selected?;
        let object = self.editable_objects().find(|object| object.id == id)?;
        let Some(ContentSource::Code(source)) = &object.content_source else {
            return None;
        };
        if source.kind != kind
            || self
                .editable_objects()
                .any(|other| other.id != id && self.is_selected(other.id))
        {
            return None;
        }
        Some((object, source))
    }

    pub(super) fn open_code_editor_at(&mut self, kind: CodeKind, anchor: Option<[f64; 2]>) {
        if !self.require_editable_selection() {
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        if let Some(job) = &self.code_job {
            job.cancel.store(true, Ordering::Relaxed);
        }

        let existing = self.selected_code(kind).map(|(object, source)| {
            (
                object.id,
                object.origin,
                object.layer_id,
                object.placement,
                source.clone(),
            )
        });
        if existing.is_none() {
            if anchor.is_none() {
                self.begin_content_placement(super::content_placement::ContentPlacementKind::Code(
                    kind,
                ));
                return;
            }
            self.return_to_page_editing();
        }
        let (object_id, origin, existing_layer, placement, draft) = existing.unwrap_or_else(|| {
            (
                0,
                anchor.expect("new code requires a confirmed anchor"),
                self.doc.active_layer_id(),
                crate::placement::AffinePlacement::identity(),
                if kind == CodeKind::Qr {
                    StoredCode::qr("https://")
                } else {
                    StoredCode::code128("00001234")
                },
            )
        });
        let fill_layer = self
            .doc
            .layers
            .iter()
            .find(|layer| {
                layer.id == existing_layer
                    && layer
                        .program
                        .stages()
                        .iter()
                        .any(|stage| stage.enabled && stage.recipe.mode == LayerMode::Fill)
            })
            .or_else(|| {
                self.doc.layers.iter().find(|layer| {
                    layer.job_id == self.doc.active_job
                        && layer
                            .program
                            .stages()
                            .iter()
                            .any(|stage| stage.enabled && stage.recipe.mode == LayerMode::Fill)
                })
            })
            .map(|layer| layer.id);

        self.begin_editor(EditorKind::Code);
        let session_id = self.new_editor_epoch();
        self.code_editor = Some(CodeEditor {
            object_id: (object_id != 0).then_some(object_id),
            origin,
            placement,
            preview_paths: Vec::new(),
            draft,
            layer_id: fill_layer,
            session_id,
            revision: self.revision,
            generation: 0,
            needs_update: true,
            result: None,
            error: None,
            preset_state: super::preset_controls::PresetControlsState::menu(),
        });
    }

    pub(super) fn reveal_code_presets(&mut self) -> bool {
        let Some(editor) = self.code_editor.as_mut() else {
            return false;
        };
        editor.preset_state.reveal();
        true
    }

    pub(super) fn code_editor_open(&self) -> bool {
        self.code_editor.is_some()
    }

    pub(super) fn code_preview(&self) -> Option<([f64; 2], &[BezPath])> {
        self.code_editor.as_ref().and_then(|editor| {
            editor
                .result
                .as_ref()
                .map(|_| ([0., 0.], editor.preview_paths.as_slice()))
        })
    }

    pub(super) fn poll_code_editor(&mut self, ctx: &egui::Context) {
        if self
            .code_editor
            .as_ref()
            .is_some_and(|editor| editor.revision != self.revision)
        {
            if let Some(job) = &self.code_job {
                job.cancel.store(true, Ordering::Relaxed);
            }
            self.code_editor = None;
            return;
        }
        if let Some(job) = self.code_job.take() {
            match job.rx.try_recv() {
                Ok(result) => {
                    if let Some(editor) = &mut self.code_editor {
                        if (editor.session_id, editor.revision, editor.generation)
                            == (job.session_id, job.revision, job.generation)
                        {
                            match result {
                                Ok(result) => {
                                    editor.preview_paths = result
                                        .paths
                                        .iter()
                                        .map(|path| {
                                            editor.placement.map_path(
                                                kurbo::Affine::translate((
                                                    editor.origin[0],
                                                    editor.origin[1],
                                                )) * path.clone(),
                                            )
                                        })
                                        .collect();
                                    editor.result = Some(result);
                                    editor.error = None;
                                }
                                Err(error) => {
                                    editor.result = None;
                                    editor.error = Some(CodeEditorError::Generation(error));
                                }
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => self.code_job = Some(job),
                Err(mpsc::TryRecvError::Disconnected) => {
                    let message = self.code_notice("generator.worker_stopped");
                    if let Some(editor) = &mut self.code_editor {
                        editor.error = Some(CodeEditorError::Other(message));
                    }
                }
            }
        }
        if self.code_job.is_none() {
            if let Some(editor) = self
                .code_editor
                .as_mut()
                .filter(|editor| editor.needs_update)
            {
                editor.needs_update = false;
                let draft = editor.draft.clone();
                let cancel = Arc::new(AtomicBool::new(false));
                let worker_cancel = Arc::clone(&cancel);
                let (tx, rx) = mpsc::channel();
                self.code_job = Some(CodeJob {
                    rx,
                    cancel,
                    session_id: editor.session_id,
                    revision: editor.revision,
                    generation: editor.generation,
                });
                std::thread::spawn(move || {
                    let result = generators::generate(&draft, &worker_cancel);
                    let _ = tx.send(result);
                });
            }
        }
        if self.code_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        }
    }

    pub(super) fn code_editor_sidebar(&mut self, ctx: &egui::Context) {
        self.poll_code_editor(ctx);
        let Some(mut editor) = self.code_editor.take() else {
            return;
        };
        let mut kind = editor.draft.kind;
        let mut apply = false;
        let mut cancel = ctx.input(|input| input.key_pressed(Key::Escape));
        let mut changed = false;
        let mut preset_event = super::preset_controls::PresetEvent::None;
        let preferences_before = self.preferences.clone();
        let panel_preferences = self.preferences.panels.clone();
        let language = self.preferences.display.language;
        let mut sizing_mode = matches!(editor.draft.sizing, CodeSizing::OverallWidthMm(_));
        let mut sizing_value = match editor.draft.sizing {
            CodeSizing::OverallWidthMm(value) | CodeSizing::ModuleWidthMm(value) => value,
        };
        super::ui::side_panel(ctx, &panel_preferences, "preparation").show(ctx, |ui| {
            let title = tr(ctx, "codes");
            super::ui::header(ui, &title);
            let footer = super::editor_footer::EditorFooter::reserve(ui);
            let mut body = footer.body(ui);
            let ui = &mut body;
            let body_height = ui.available_height().max(0.);
            egui::ScrollArea::vertical()
                .max_height(body_height)
                .show(ui, |ui| {
                    ui.add_space(6.0);
                    // Menus and fields share one height.
                    super::form_controls::compact_fields(ui);
                    // The single preset control leads the panel, as in the other editors.
                    {
                        let namespace = if kind == CodeKind::Qr {
                            QR_PRESET_NAMESPACE
                        } else {
                            CODE128_PRESET_NAMESPACE
                        };
                        let mut preset = CodePreset::capture(&editor.draft);
                        editor
                            .preset_state
                            .set_selector_width(Some(ui.available_width()));
                        preset_event = super::preset_controls::show_preset_controls_with_loader(
                            ui,
                            language,
                            &mut self.preferences,
                            namespace,
                            &mut preset,
                            &mut editor.preset_state,
                            load_code_preset,
                        );
                        if preset_event == super::preset_controls::PresetEvent::Loaded {
                            match preset.apply_to(&mut editor.draft) {
                                Ok(preset_did_change) => {
                                    changed |= preset_did_change;
                                    sizing_mode = matches!(
                                        editor.draft.sizing,
                                        CodeSizing::OverallWidthMm(_)
                                    );
                                    sizing_value = match editor.draft.sizing {
                                        CodeSizing::OverallWidthMm(value)
                                        | CodeSizing::ModuleWidthMm(value) => value,
                                    };
                                }
                                Err(error) => editor.error = Some(CodeEditorError::Other(error)),
                            }
                        }
                        ui.add_space(8.);
                    }
                    // One caption column for every row of the panel.
                    let captions = [
                        "code.format",
                        "code.correction",
                        "code.version",
                        "code.quiet_zone",
                        "code.bar_height",
                    ]
                    .map(|key| tr(ui.ctx(), key));
                    let label_width = super::form_controls::label_column_width(
                        ui,
                        &captions.each_ref().map(String::as_str),
                    );
                    ui.horizontal(|ui| {
                        let caption = super::form_controls::label_cell(
                            ui,
                            tr(ui.ctx(), "code.format"),
                            label_width,
                        );
                        let format = tr(
                            ui.ctx(),
                            if kind == CodeKind::Qr {
                                "qr_code"
                            } else {
                                "barcode"
                            },
                        );
                        let selector = egui::ComboBox::from_id_salt("code-format")
                            .width(ui.available_width())
                            .selected_text(&format)
                            .show_ui(ui, |ui| {
                                let qr = ui
                                    .selectable_value(
                                        &mut kind,
                                        CodeKind::Qr,
                                        tr(ui.ctx(), "qr_code"),
                                    )
                                    .clicked();
                                let barcode = ui
                                    .selectable_value(
                                        &mut kind,
                                        CodeKind::Code128,
                                        tr(ui.ctx(), "barcode"),
                                    )
                                    .clicked();
                                qr || barcode
                            });
                        super::form_controls::finish_combo_choice(selector, caption.id, &format);
                    });
                    if editor.draft.kind != kind {
                        editor.draft.kind = kind;
                        // Each format keeps its own presets.
                        editor.preset_state = super::preset_controls::PresetControlsState::menu();
                        changed = true;
                    }
                    let content = ui.label(tr(ui.ctx(), "code.content"));
                    let payload = if kind == CodeKind::Qr {
                        super::form_controls::bounded_multiline(
                            ui,
                            "code-payload-scroll",
                            110.,
                            egui::TextEdit::multiline(&mut editor.draft.content)
                                .desired_rows(4)
                                .desired_width(f32::INFINITY),
                        )
                    } else {
                        super::form_controls::text_field(
                            ui,
                            egui::TextEdit::singleline(&mut editor.draft.content)
                                .desired_width(f32::INFINITY),
                        )
                    };
                    changed |= payload.labelled_by(content.id).changed();
                    ui.separator();
                    let sizing_caption = ui
                        .horizontal_wrapped(|ui| {
                            let overall = ui.radio_value(
                                &mut sizing_mode,
                                true,
                                tr(ui.ctx(), "code.overall_width"),
                            );
                            let module = ui.radio_value(
                                &mut sizing_mode,
                                false,
                                tr(ui.ctx(), "code.module_width"),
                            );
                            changed |= overall.changed() || module.changed();
                            if sizing_mode {
                                overall.id
                            } else {
                                module.id
                            }
                        })
                        .inner;
                    changed |= super::form_controls::numeric_field(
                        ui,
                        crate::app::numeric_stepper::DragValue::new(&mut sizing_value)
                            .range(0.001..=10_000.0)
                            .speed(0.1)
                            .suffix(" mm")
                            .max_decimals(3),
                        ui.available_width(),
                    )
                    .labelled_by(sizing_caption)
                    .changed();
                    if kind == CodeKind::Qr {
                        changed |= qr_controls(ui, &mut editor.draft, label_width);
                    } else {
                        changed |= barcode_controls(ui, &mut editor.draft, label_width);
                    }
                    ui.separator();
                    changed |= ui
                        .checkbox(
                            &mut editor.draft.caption.enabled,
                            tr(ui.ctx(), "code.caption"),
                        )
                        .changed();
                    if editor.draft.caption.enabled {
                        changed |= ui
                            .checkbox(
                                &mut editor.draft.caption.use_payload,
                                tr(ui.ctx(), "code.caption_payload"),
                            )
                            .changed();
                        if !editor.draft.caption.use_payload {
                            let label = ui.label(tr(ui.ctx(), "code.caption_text"));
                            changed |= super::form_controls::text_field(
                                ui,
                                egui::TextEdit::singleline(&mut editor.draft.caption.text),
                            )
                            .labelled_by(label.id)
                            .changed();
                        }
                        ui.horizontal(|ui| {
                            let label = ui.label(tr(ui.ctx(), "code.text_height"));
                            changed |= super::form_controls::numeric_field(
                                ui,
                                crate::app::numeric_stepper::DragValue::new(
                                    &mut editor.draft.caption.height_mm,
                                )
                                .range(0.001..=10_000.0)
                                .speed(0.1)
                                .suffix(" mm")
                                .max_decimals(3),
                                120.,
                            )
                            .labelled_by(label.id)
                            .changed();
                        });
                        ui.label(tr(ui.ctx(), "code.font"));
                    }
                    ui.separator();
                    let caption = ui.label(tr(ui.ctx(), "code.fill_layer"));
                    let layer_name = editor
                        .layer_id
                        .and_then(|id| self.doc.layers.iter().find(|layer| layer.id == id))
                        .map_or_else(
                            || tr(ui.ctx(), "code.new_layer"),
                            |layer| layer.name.clone(),
                        );
                    let selector = egui::ComboBox::from_id_salt("code-fill-layer")
                        .width(ui.available_width())
                        .truncate()
                        .selected_text(&layer_name)
                        .show_ui(ui, |ui| {
                            let mut chosen = ui
                                .selectable_value(
                                    &mut editor.layer_id,
                                    None,
                                    tr(ui.ctx(), "code.new_layer"),
                                )
                                .clicked();
                            for layer in self.doc.layers.iter().filter(|layer| {
                                layer.job_id == self.doc.active_job
                                    && layer.program.stages().iter().any(|stage| {
                                        stage.enabled && stage.recipe.mode == LayerMode::Fill
                                    })
                            }) {
                                chosen |= ui
                                    .selectable_value(
                                        &mut editor.layer_id,
                                        Some(layer.id),
                                        &layer.name,
                                    )
                                    .clicked();
                            }
                            chosen
                        });
                    super::form_controls::finish_combo_choice(selector, caption.id, &layer_name);
                    if self.code_job.is_some() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr(ui.ctx(), "generator.updating"));
                        });
                    }
                    if let Some(error) = &editor.error {
                        super::form_controls::error_details(
                            ui,
                            error.summary_key(),
                            &error.details(),
                        );
                    }
                    if let Some(result) = &editor.result {
                        ui.label(text_with(
                            ui.ctx(),
                            "code.summary",
                            &[
                                ("width", format!("{:.2}", result.footprint_mm[0])),
                                ("height", format!("{:.2}", result.footprint_mm[1])),
                                ("module", format!("{:.3}", result.module_mm)),
                            ],
                        ));
                        if let Some(version) = result.qr_version {
                            ui.label(text_with(
                                ui.ctx(),
                                "code.version_summary",
                                &[("version", version.to_string())],
                            ));
                        }
                    }
                });
            let buttons = footer.actions(
                ui,
                editor.result.is_some() && self.code_job.is_none() && !editor.needs_update,
            );
            cancel |= buttons.cancel;
            apply = buttons.apply;
        });
        let new_sizing = if sizing_mode {
            CodeSizing::OverallWidthMm(sizing_value)
        } else {
            CodeSizing::ModuleWidthMm(sizing_value)
        };
        if editor.draft.sizing != new_sizing {
            editor.draft.sizing = new_sizing;
            changed = true;
        }
        if changed {
            if let Some(job) = &self.code_job {
                job.cancel.store(true, Ordering::Relaxed);
            }
            editor.changed();
        }
        super::preset_controls::persist_preset_controls(
            &self.preferences_path,
            preferences_before,
            &mut self.preferences,
            preset_event,
            &mut editor.preset_state,
        );
        if cancel {
            if !changed {
                if let Some(job) = &self.code_job {
                    job.cancel.store(true, Ordering::Relaxed);
                }
            }
            self.notice = self.code_notice("code.notice.cancelled");
        } else if apply {
            self.code_editor = Some(editor);
            self.apply_code_editor();
        } else {
            self.code_editor = Some(editor);
        }
    }

    fn apply_code_editor(&mut self) {
        let Some(editor) = self.code_editor.take() else {
            return;
        };
        if editor.revision != self.revision {
            self.notice = self.code_notice("code.notice.stale");
            return;
        }
        let Some(result) = editor.result.as_ref() else {
            self.notice = self.code_notice("code.notice.wait_preview");
            self.code_editor = Some(editor);
            return;
        };
        if let Some(id) = editor.layer_id {
            if !self.doc.active_job_layers().any(|layer| {
                layer.id == id
                    && layer
                        .program
                        .stages()
                        .iter()
                        .any(|stage| stage.enabled && stage.recipe.mode == LayerMode::Fill)
            }) {
                self.notice = self.code_notice("code.notice.choose_fill_layer");
                self.code_editor = Some(editor);
                return;
            }
        }
        let mut layer_name = "Code engraving".to_string();
        let mut suffix = 2;
        while self
            .doc
            .active_job_layers()
            .any(|layer| layer.name == layer_name)
        {
            layer_name = format!("Code engraving {suffix}");
            suffix += 1;
        }
        let before = self.doc.clone();
        let mut candidate = before.clone();
        let layer_id = match editor.layer_id {
            Some(id) => id,
            None => {
                match candidate.add_layer(
                    &layer_name,
                    [22, 121, 160],
                    LayerMode::Fill,
                    1000.0,
                    20.0,
                ) {
                    Ok(id) => id,
                    Err(error) => {
                        self.fail_notice("code.notice.apply_failed", error);
                        self.code_editor = Some(editor);
                        return;
                    }
                }
            }
        };
        let name = if editor.draft.kind == CodeKind::Qr {
            "QR Code"
        } else {
            "Code 128"
        };
        let location = editor
            .object_id
            .and_then(|id| {
                candidate
                    .objects
                    .iter()
                    .find(|o| o.id == id)
                    .map(|o| o.location)
            })
            .unwrap_or_else(|| candidate.active_page.into());
        let target = crate::commands::code::CodeTarget {
            object_id: editor.object_id,
            name: name.into(),
            location,
            layer_id,
            origin_mm: editor.origin,
            placement: editor.placement,
        };
        let proposal = match crate::commands::code::propose_generated(
            &candidate,
            &editor.draft,
            result,
            &target,
            &std::sync::atomic::AtomicBool::new(false),
        ) {
            Ok(proposal) => proposal,
            Err(error) => {
                self.fail_notice("code.notice.apply_failed", error);
                self.code_editor = Some(editor);
                return;
            }
        };
        let object_id = proposal.selection[0];
        self.doc = proposal.document;
        if self.commit_change(before) {
            self.selected = Some(object_id);
            self.selection.clear();
            self.selection.insert(object_id);
            self.notice =
                self.code_notice_with("code.notice.applied", &[("name", name.to_string())]);
        }
    }
}

fn qr_controls(ui: &mut egui::Ui, draft: &mut StoredCode, label_width: f32) -> bool {
    use super::form_controls::{field_row, finish_combo_choice, numeric_field};
    let mut changed = false;
    let ctx = ui.ctx().clone();
    field_row(
        ui,
        label_width,
        &tr(&ctx, "code.correction"),
        |ui, caption| {
            let correction = tr(
                ui.ctx(),
                match draft.qr.correction {
                    QrCorrection::Low => "code.low",
                    QrCorrection::Medium => "code.medium",
                    QrCorrection::Quartile => "code.quartile",
                    QrCorrection::High => "code.high",
                },
            );
            let selector = egui::ComboBox::from_id_salt("qr-correction")
                .width(ui.available_width())
                .selected_text(&correction)
                .show_ui(ui, |ui| {
                    let mut chosen = false;
                    for (value, label) in [
                        (QrCorrection::Low, tr(ui.ctx(), "code.low")),
                        (QrCorrection::Medium, tr(ui.ctx(), "code.medium")),
                        (QrCorrection::Quartile, tr(ui.ctx(), "code.quartile")),
                        (QrCorrection::High, tr(ui.ctx(), "code.high")),
                    ] {
                        let option = ui.selectable_value(&mut draft.qr.correction, value, label);
                        changed |= option.changed();
                        chosen |= option.clicked();
                    }
                    chosen
                });
            finish_combo_choice(selector, caption, &correction);
        },
    );
    let mut automatic = draft.qr.version.is_none();
    field_row(ui, label_width, &tr(&ctx, "code.version"), |ui, caption| {
        ui.horizontal(|ui| {
            changed |= ui
                .checkbox(&mut automatic, tr(ui.ctx(), "generator.automatic"))
                .changed();
            if !automatic {
                let version = draft.qr.version.get_or_insert(1);
                changed |= numeric_field(
                    ui,
                    crate::app::numeric_stepper::DragValue::new(version).range(1..=40),
                    ui.available_width(),
                )
                .labelled_by(caption)
                .changed();
            }
        });
    });
    draft.qr.version = if automatic {
        None
    } else {
        Some(draft.qr.version.unwrap_or(1))
    };
    field_row(
        ui,
        label_width,
        &tr(&ctx, "code.quiet_zone"),
        |ui, caption| {
            changed |= numeric_field(
                ui,
                crate::app::numeric_stepper::DragValue::new(&mut draft.qr.quiet_modules)
                    .range(4..=32)
                    .suffix(tr(ui.ctx(), "code.modules")),
                ui.available_width(),
            )
            .labelled_by(caption)
            .changed();
        },
    );
    changed
}

fn barcode_controls(ui: &mut egui::Ui, draft: &mut StoredCode, label_width: f32) -> bool {
    use super::form_controls::{field_row, numeric_field};
    let mut changed = false;
    let ctx = ui.ctx().clone();
    field_row(
        ui,
        label_width,
        &tr(&ctx, "code.bar_height"),
        |ui, caption| {
            changed |= numeric_field(
                ui,
                crate::app::numeric_stepper::DragValue::new(&mut draft.linear.bar_height_mm)
                    .range(0.001..=10_000.0)
                    .speed(0.1)
                    .suffix(" mm")
                    .max_decimals(3),
                ui.available_width(),
            )
            .labelled_by(caption)
            .changed();
        },
    );
    field_row(
        ui,
        label_width,
        &tr(&ctx, "code.quiet_zone"),
        |ui, caption| {
            changed |= numeric_field(
                ui,
                crate::app::numeric_stepper::DragValue::new(&mut draft.linear.quiet_modules)
                    .range(1..=128)
                    .suffix(tr(ui.ctx(), "code.modules")),
                ui.available_width(),
            )
            .labelled_by(caption)
            .changed();
        },
    );
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Shape;

    fn studio_with_fill_layer() -> Studio {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        let layer = studio
            .doc
            .add_layer("Fill", [20, 80, 160], LayerMode::Fill, 1200.0, 20.0)
            .unwrap();
        studio.doc.set_active_layer(layer).unwrap();
        studio
    }

    #[test]
    fn leading_preset_control_loads_a_saved_code_and_keeps_its_payload() {
        let ctx = egui::Context::default();
        let mut app = studio_with_fill_layer();
        // Keep this test's preference writes out of the shared settings file.
        let directory = tempfile::tempdir().unwrap();
        app.preferences_path = directory.path().join("preferences.json");
        app.open_code_editor_at(CodeKind::Qr, Some([25., 25.]));
        let mut saved = CodePreset::capture(&app.code_editor.as_ref().unwrap().draft);
        saved.sizing = CodeSizing::OverallWidthMm(42.0);
        app.preferences
            .save_preset(QR_PRESET_NAMESPACE, "Saved", &saved)
            .unwrap();
        app.code_editor.as_mut().unwrap().draft.content = "keep me".into();
        let document = app.doc.clone();
        let frame = |app: &mut Studio, events: Vec<egui::Event>| {
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 900.),
                    )),
                    ..Default::default()
                },
                |ctx| app.code_editor_sidebar(ctx),
            );
        };
        let click = |app: &mut Studio, at: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(app, vec![egui::Event::PointerMoved(at), button(true)]);
            frame(app, vec![button(false)]);
        };
        frame(&mut app, vec![]);
        frame(&mut app, vec![]);
        let (_, opener): (egui::Id, egui::Rect) = ctx
            .data(|data| data.get_temp(egui::Id::new(("preset-menu-test", QR_PRESET_NAMESPACE))))
            .expect("the panel shows the single preset control");
        assert!(opener.top() < 140. && opener.width() > 150., "{opener:?}");
        click(&mut app, opener.center());
        let mut output = None;
        for _ in 0..4 {
            output = Some(ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 900.),
                    )),
                    ..Default::default()
                },
                |ctx| app.code_editor_sidebar(ctx),
            ));
        }
        let name = output
            .unwrap()
            .shapes
            .iter()
            .filter_map(|entry| match &entry.shape {
                egui::Shape::Text(text) if text.galley.text() == "Saved" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .next_back()
            .expect("the saved preset is listed");
        click(&mut app, name);
        frame(&mut app, vec![]);
        let editor = app.code_editor.as_ref().unwrap();
        assert_eq!(editor.draft.sizing, CodeSizing::OverallWidthMm(42.0));
        assert_eq!(editor.draft.content, "keep me");
        assert_eq!(app.doc, document);
    }

    #[test]
    fn format_menu_closes_on_accessible_choice_and_escape_keeps_draft() {
        use egui::accesskit::{Action, ActionRequest, Role, TreeUpdate};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        super::super::localization::set_locale(&ctx, super::super::localization::UiLocale::English);
        let mut app = studio_with_fill_layer();
        let before = app.doc.clone();
        app.open_code_editor_at(CodeKind::Qr, Some([25., 25.]));
        let frame = |app: &mut Studio, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280., 820.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.shortcuts(ctx);
                    app.code_editor_sidebar(ctx);
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let click = |target| {
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target,
                data: None,
            })]
        };
        let format_control = |tree: &TreeUpdate, expected| {
            tree.nodes
                .iter()
                .find(|(_, node)| {
                    node.role() == Role::ComboBox
                        && node.value() == Some(expected)
                        && node.labelled_by().iter().any(|label| {
                            tree.nodes
                                .iter()
                                .any(|(id, node)| id == label && node.value() == Some("Format"))
                        })
                })
                .map(|(id, _)| *id)
                .unwrap()
        };
        let id = format_control(&frame(&mut app, vec![]), "QR code");
        for reselect in [false, true] {
            let generation = app.code_editor.as_ref().unwrap().generation;
            let popup = frame(&mut app, click(id));
            assert!(ctx.memory(|memory| memory.any_popup_open()));
            let barcode = popup
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some("Barcode"))
                .map(|(id, _)| *id)
                .unwrap();
            let selected = frame(&mut app, click(barcode));
            assert!(!ctx.memory(|memory| memory.any_popup_open()));
            assert_eq!(selected.focus, id);
            let editor = app.code_editor.as_ref().unwrap();
            assert_eq!(editor.draft.kind, CodeKind::Code128);
            if reselect {
                assert_eq!(editor.generation, generation);
            }
            assert_eq!(format_control(&frame(&mut app, vec![]), "Barcode"), id);
        }
        frame(&mut app, click(id));
        assert!(ctx.memory(|memory| memory.any_popup_open()));
        frame(
            &mut app,
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!ctx.memory(|memory| memory.any_popup_open()));
        assert_eq!(
            app.code_editor.as_ref().unwrap().draft.kind,
            CodeKind::Code128
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    fn make_ready(editor: &mut CodeEditor) {
        editor.result = Some(generators::generate(&editor.draft, &AtomicBool::new(false)).unwrap());
        editor.needs_update = false;
        editor.error = None;
    }

    #[test]
    fn failed_code_reedit_cannot_leave_an_automatically_created_layer() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        studio.open_code_editor_at(CodeKind::Qr, Some([25., 25.]));
        let editor = studio.code_editor.as_mut().unwrap();
        editor.object_id = Some(u64::MAX);
        editor.layer_id = None;
        make_ready(editor);
        let before = studio.doc.clone();
        let revision = studio.revision;
        studio.apply_code_editor();
        assert_eq!(studio.doc, before);
        assert_eq!(studio.revision, revision);
        assert!(studio.history.undo.is_empty());
        assert!(studio.code_editor.is_some());
    }

    #[test]
    fn stale_apply_uses_the_selected_ui_language_without_publishing() {
        let mut studio = studio_with_fill_layer();
        studio.preferences.display.language = crate::preferences::LanguagePreference::Italian;
        studio.open_code_editor_at(CodeKind::Qr, Some([25.0, 25.0]));
        let before = studio.doc.clone();
        studio.revision = studio.revision.wrapping_add(1);

        studio.apply_code_editor();

        assert_eq!(studio.doc, before);
        assert_eq!(
            studio.notice,
            "Il documento è cambiato. Riapri l’editor del codice per verificare il disegno attuale."
        );
    }

    #[test]
    fn invalid_generated_geometry_has_bilingual_recovery_without_partial_artwork() {
        for (language, expected) in [
            (
                crate::preferences::LanguagePreference::English,
                "The code artwork could not be applied",
            ),
            (
                crate::preferences::LanguagePreference::Italian,
                "Impossibile applicare l’elemento codice",
            ),
        ] {
            let mut studio = studio_with_fill_layer();
            studio.preferences.display.language = language;
            studio.open_code_editor_at(CodeKind::Qr, Some([25.0, 25.0]));
            let editor = studio.code_editor.as_mut().unwrap();
            let mut generated =
                generators::generate(&editor.draft, &AtomicBool::new(false)).unwrap();
            generated.footprint_mm[0] = f64::NAN;
            editor.result = Some(generated);
            editor.needs_update = false;
            let before = studio.doc.clone();

            studio.apply_code_editor();

            assert_eq!(studio.notice, expected);
            assert!(studio.has_notice_details());
            assert_eq!(studio.doc, before);
            assert!(studio.code_editor.is_some());
            assert!(studio.history.undo.is_empty());
        }
    }

    #[test]
    fn format_change_preserves_draft_and_invalidates_previous_proposal() {
        let mut studio = studio_with_fill_layer();
        studio.open_code_editor_at(CodeKind::Qr, Some([25.0, 25.0]));
        let editor = studio.code_editor.as_mut().unwrap();
        editor.draft.content = "00001234".into();
        make_ready(editor);
        let before = editor.draft.clone();
        let document_before = studio.doc.clone();
        let generation = editor.generation;
        editor.draft.kind = CodeKind::Code128;
        editor.changed();
        assert!(editor.result.is_none());
        assert!(editor.needs_update);
        assert_eq!(editor.generation, generation + 1);
        let mut expected = before.clone();
        expected.kind = CodeKind::Code128;
        assert_eq!(editor.draft, expected);
        make_ready(editor);
        editor.draft.kind = CodeKind::Qr;
        editor.changed();
        assert_eq!(editor.draft, before);
        assert!(editor.result.is_none());
        assert_eq!(studio.doc, document_before);
    }

    #[test]
    fn default_qr_apply_then_complete_plan_and_rotated_reedit_are_valid() {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        let before = studio.doc.clone();
        studio.open_code_editor_at(CodeKind::Qr, Some([25.0, 25.0]));
        make_ready(studio.code_editor.as_mut().unwrap());
        studio.apply_code_editor();
        assert_eq!(studio.doc.objects.len(), 1);
        assert_eq!(studio.doc.layers.len(), 2);
        assert_eq!(studio.history.undo.len(), 1);
        let plan =
            crate::processing::prepare(&studio.doc, &AtomicBool::new(false), |_, _| {}).unwrap();
        assert!(plan.count > 0);
        assert!(plan
            .export(&AtomicBool::new(false))
            .unwrap()
            .ends_with(b"M5\nS0\n"));
        let id = studio.selected.unwrap();
        studio.apply_artwork(crate::commands::ArtworkCommand::Rotate { degrees: 90. });
        let pose = studio.doc.objects[0].placement;
        studio.open_code_editor_at(CodeKind::Qr, Some([25.0, 25.0]));
        let editor = studio.code_editor.as_mut().unwrap();
        editor.draft.content = "Updated 0007".into();
        make_ready(editor);
        studio.apply_code_editor();
        assert_eq!(studio.doc.objects[0].id, id);
        assert_eq!(studio.doc.objects[0].placement, pose);
        crate::processing::prepare(&studio.doc, &AtomicBool::new(false), |_, _| {}).unwrap();
        studio.history.undo(&mut studio.doc);
        studio.history.undo(&mut studio.doc);
        studio.history.undo(&mut studio.doc);
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn normalized_geometry_preserves_the_physical_quiet_zone_footprint() {
        let generated =
            generators::generate(&StoredCode::qr("quiet zone"), &AtomicBool::new(false)).unwrap();
        let occupied = generated.occupied_bounds_mm;
        let geometry = normalized_geometry(&generated).unwrap();
        let restored = geometry.path([0.0, 0.0], generated.footprint_mm);
        let bounds = restored.bounding_box();
        assert!((bounds.x0 - occupied[0]).abs() < 1e-9);
        assert!((bounds.y0 - occupied[1]).abs() < 1e-9);
        assert!((bounds.x1 - occupied[2]).abs() < 1e-9);
        assert!((bounds.y1 - occupied[3]).abs() < 1e-9);
        assert!(bounds.x0 > 0.0 && bounds.y0 > 0.0);
        assert!(bounds.x1 < generated.footprint_mm[0]);
        assert!(bounds.y1 < generated.footprint_mm[1]);
    }

    #[test]
    fn mixed_selection_starts_new_code_draft_instead_of_overwriting_one_code() {
        let mut studio = studio_with_fill_layer();
        studio.open_code_editor_at(CodeKind::Qr, Some([25.0, 25.0]));
        make_ready(studio.code_editor.as_mut().unwrap());
        studio.apply_code_editor();
        let code = studio.selected.unwrap();
        let other = studio
            .doc
            .add("Other", Geometry::Rectangle, [0., 0.], [5., 5.]);
        studio.selected = Some(code);
        studio.selection = [code, other].into_iter().collect();
        let before = studio.doc.clone();
        studio.open_code_editor_at(CodeKind::Qr, Some([25.0, 25.0]));
        assert!(studio.code_editor.as_ref().unwrap().object_id.is_none());
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn apply_reopen_edit_roundtrip_and_undo_keep_one_semantic_object() {
        let mut studio = studio_with_fill_layer();
        let before = studio.doc.clone();
        studio.open_code_editor_at(CodeKind::Qr, Some([25.0, 25.0]));
        let editor = studio.code_editor.as_mut().unwrap();
        editor.draft.content = "Caffè 00123".into();
        make_ready(editor);
        studio.apply_code_editor();

        assert_eq!(studio.history.undo.len(), 1);
        assert_eq!(studio.doc.objects.len(), 1);
        let object_id = studio.selected.unwrap();
        let object = &studio.doc.objects[0];
        assert_eq!(object.id, object_id);
        assert_eq!(object.stroke_width_mm, 0.0);
        assert!(object.fill.is_some());
        let ContentSource::Code(source) = object.content_source.as_ref().unwrap() else {
            panic!("expected semantic code source")
        };
        assert_eq!(source.content, "Caffè 00123");
        assert_eq!(object.bounds().x0, object.origin[0]);
        assert!(object.path().bounding_box().x0 > object.origin[0]);

        let serialized = serde_json::to_vec(&studio.doc).unwrap();
        let reopened: Document = serde_json::from_slice(&serialized).unwrap();
        assert_eq!(reopened, studio.doc);

        studio.open_code_editor_at(CodeKind::Qr, Some([25.0, 25.0]));
        let editor = studio.code_editor.as_mut().unwrap();
        assert_eq!(editor.object_id, Some(object_id));
        assert_eq!(editor.draft.content, "Caffè 00123");
        editor.draft.content = "Updated 0007".into();
        make_ready(editor);
        studio.apply_code_editor();
        assert_eq!(studio.doc.objects.len(), 1);
        assert_eq!(studio.history.undo.len(), 2);

        studio.history.undo(&mut studio.doc);
        let ContentSource::Code(source) = studio.doc.objects[0].content_source.as_ref().unwrap()
        else {
            panic!("expected restored semantic code source")
        };
        assert_eq!(source.content, "Caffè 00123");
        studio.history.undo(&mut studio.doc);
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn response_from_a_replaced_editor_session_is_ignored() {
        let mut studio = studio_with_fill_layer();
        studio.open_code_editor_at(CodeKind::Qr, Some([25.0, 25.0]));
        let old = studio.code_editor.as_ref().unwrap();
        let (old_session, old_revision, old_generation) =
            (old.session_id, old.revision, old.generation);
        let old_result = generators::generate(&old.draft, &AtomicBool::new(false)).unwrap();

        studio.open_code_editor_at(CodeKind::Code128, Some([25.0, 25.0]));
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(old_result)).unwrap();
        studio.code_job = Some(CodeJob {
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
            session_id: old_session,
            revision: old_revision,
            generation: old_generation,
        });
        studio.poll_code_editor(&egui::Context::default());

        let current = studio.code_editor.as_ref().unwrap();
        assert_eq!(current.draft.kind, CodeKind::Code128);
        assert!(current.result.is_none());
    }

    #[test]
    fn new_code_placement_is_page_local_not_workspace_offset() {
        let mut studio = studio_with_fill_layer();
        studio.doc.pages[0].origin = [500.0, 300.0];
        studio.open_code_editor_at(CodeKind::Qr, Some([25.0, 25.0]));
        assert_eq!(studio.code_editor.as_ref().unwrap().origin, [25.0, 25.0]);
    }

    #[test]
    fn code_preset_preserves_payload_caption_and_editor_identity() {
        let mut studio = studio_with_fill_layer();
        studio.open_code_editor_at(CodeKind::Qr, Some([25.0, 25.0]));
        let editor = studio.code_editor.as_mut().unwrap();
        editor.draft.content = "Caffè 0007".into();
        editor.draft.caption.enabled = true;
        editor.draft.caption.use_payload = false;
        editor.draft.caption.text = "Custom caption".into();
        let (origin, placement, layer_id, generation) = (
            editor.origin,
            editor.placement,
            editor.layer_id,
            editor.generation,
        );
        let mut preset = CodePreset::capture(&editor.draft);
        preset.sizing = CodeSizing::OverallWidthMm(42.0);

        assert!(preset.apply_to(&mut editor.draft).unwrap());
        editor.changed();

        assert_eq!(editor.draft.content, "Caffè 0007");
        assert_eq!(editor.draft.caption.text, "Custom caption");
        assert_eq!(
            (editor.origin, editor.placement, editor.layer_id),
            (origin, placement, layer_id)
        );
        assert_eq!(editor.generation, generation.wrapping_add(1));
        assert!(editor.result.is_none() && editor.needs_update);
    }

    #[test]
    fn code_preset_roundtrip_rejects_future_and_cross_kind_values() {
        let preset = CodePreset::capture(&StoredCode::qr("payload"));
        let mut preferences = crate::preferences::Preferences::default();
        preferences
            .save_preset(QR_PRESET_NAMESPACE, "QR", &preset)
            .unwrap();
        assert_eq!(
            load_code_preset(&preferences, QR_PRESET_NAMESPACE, "QR").unwrap(),
            preset
        );
        crate::app::preset_controls::assert_file_round_trip(
            &preferences,
            QR_PRESET_NAMESPACE,
            load_code_preset,
        );
        let bars = CodePreset::capture(&StoredCode::code128("00001234"));
        preferences
            .save_preset(CODE128_PRESET_NAMESPACE, "Bars", &bars)
            .unwrap();
        crate::app::preset_controls::assert_file_round_trip(
            &preferences,
            CODE128_PRESET_NAMESPACE,
            load_code_preset,
        );

        let mut future = preset.clone();
        future.version += 1;
        preferences
            .save_preset(QR_PRESET_NAMESPACE, "Future", &future)
            .unwrap();
        assert!(load_code_preset(&preferences, QR_PRESET_NAMESPACE, "Future").is_err());
        assert!(preset.apply_to(&mut StoredCode::code128("0001")).is_err());
    }
    #[test]
    fn pointer_anchor_survives_code_generation_apply_and_undo() {
        for kind in [CodeKind::Qr, CodeKind::Code128] {
            let mut studio = studio_with_fill_layer();
            let before = studio.doc.clone();
            studio.open_code_editor(kind);
            assert!(studio.code_editor.is_none());
            studio.confirm_content_placement([13.125, 27.75]);
            let editor = studio.code_editor.as_mut().unwrap();
            assert_eq!(editor.origin, [13.125, 27.75]);
            make_ready(editor);
            studio.apply_code_editor();
            assert_eq!(studio.doc.objects.last().unwrap().origin, [13.125, 27.75]);
            studio.undo_action();
            assert_eq!(studio.doc, before);
        }
    }
}
