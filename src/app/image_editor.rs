//! Nondestructive image adjustments and explicit vectorization in the shared sidebar.

use super::image_tone_controls::tone_ui;
use super::localization::text;
use super::*;
use crate::commands::image_trace::{
    adoption::{self, centerline_path, trace_layer_eligible, Names, Outputs, TraceMode},
    normalized_geometry,
};
#[cfg(test)]
use crate::document::ArtworkProcessingPolicy;
#[cfg(test)]
use crate::document::ContentSource;
use crate::document::LayerMode;
#[cfg(test)]
use crate::image_tools::CenterlinePath;
use crate::image_tools::{
    self, CancellationToken, CenterlineResult, CenterlineSettings, ColorOutput, ColorRegionLimits,
    ColorRegionResult, ColorRegionSettings, CropRect, ImageSource, ProcessedImage, QuarterTurn,
    ReviewedPalette, SmoothTraceFit, SmoothTracePreset, SmoothTraceSettings, StoredImageEdits,
    VectorizeResult,
};
use crate::placement::AffinePlacement;
use kurbo::{Affine, PathEl, Point};
use serde::{Deserialize, Serialize};

const IMAGE_PRESET_NAMESPACE: &str = "image-processing";
const IMAGE_PRESET_VERSION: u32 = 2;

fn image_text(language: crate::preferences::LanguagePreference, key: &str) -> String {
    super::localization::text_for(super::localization::locale_for_preference(language), key)
}

fn image_error(
    language: crate::preferences::LanguagePreference,
    key: &str,
    error: impl std::fmt::Debug,
) -> String {
    image_text(language, key).replace("{error}", &format!("{error:?}"))
}

pub(super) fn load_image_preset(
    preferences: &crate::preferences::Preferences,
    namespace: &str,
    name: &str,
) -> Result<ImageProcessingPreset, crate::preferences::PreferenceError> {
    let value = preferences.load_preset::<ImageProcessingPreset>(namespace, name)?;
    value.validate()?;
    Ok(value)
}

/// Portable image-processing choices. Source pixels, crop, placement and
/// editor/runtime state intentionally remain outside this DTO.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ImageProcessingPreset {
    version: u32,
    flip_horizontal: bool,
    flip_vertical: bool,
    quarter_turn: QuarterTurn,
    tone: image_tools::ToneSettings,
    trace: SmoothTraceSettings,
    #[serde(default)]
    trace_mode: TraceMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    colors: Option<ColorPresetSettings>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
struct ColorPresetSettings {
    suggestion_count: usize,
    alpha_cutoff: u8,
    output: ColorOutput,
}

impl Default for ColorPresetSettings {
    fn default() -> Self {
        Self {
            suggestion_count: crate::commands::image_trace::DEFAULT_PALETTE_COUNT,
            alpha_cutoff: crate::commands::image_trace::DEFAULT_ALPHA_CUTOFF,
            output: ColorOutput::FillRegions,
        }
    }
}

impl ImageProcessingPreset {
    fn capture(editor: &ImageEditor) -> Self {
        Self {
            version: IMAGE_PRESET_VERSION,
            flip_horizontal: editor.draft.flip_horizontal,
            flip_vertical: editor.draft.flip_vertical,
            quarter_turn: editor.draft.quarter_turn,
            tone: editor.draft.tone,
            trace: editor.trace,
            trace_mode: editor.trace_mode,
            colors: (editor.trace_mode == TraceMode::Colors).then_some(editor.colors.portable()),
        }
    }

    fn validate(&self) -> Result<(), crate::preferences::PreferenceError> {
        if !matches!(self.version, 1 | IMAGE_PRESET_VERSION)
            || (self.version == 1 && self.colors.is_some())
        {
            return Err(crate::preferences::PreferenceError::Invalid(format!(
                "unsupported image-processing preset version {} (expected 1 or {})",
                self.version, IMAGE_PRESET_VERSION,
            )));
        }
        image_tools::validate_tone(self.tone).map_err(|error| {
            crate::preferences::PreferenceError::Invalid(format!(
                "invalid image-processing tone settings: {error:?}"
            ))
        })?;
        image_tools::validate_smooth_trace_settings(&self.trace).map_err(|error| {
            crate::preferences::PreferenceError::Invalid(format!(
                "invalid image-processing vectorizer settings: {error:?}"
            ))
        })?;
        if let Some(colors) = self.colors {
            if colors.suggestion_count == 0
                || colors.suggestion_count > ColorRegionLimits::default().max_colors
            {
                return Err(crate::preferences::PreferenceError::Invalid(
                    "invalid image-processing color palette count".into(),
                ));
            }
        }
        if self.trace_mode == TraceMode::Colors
            && (self.version != IMAGE_PRESET_VERSION || self.colors.is_none())
        {
            return Err(crate::preferences::PreferenceError::Invalid(
                "missing image-processing color settings".into(),
            ));
        }
        if self.trace_mode != TraceMode::Colors && self.colors.is_some() {
            return Err(crate::preferences::PreferenceError::Invalid(
                "unexpected image-processing color settings".into(),
            ));
        }
        Ok(())
    }

    fn merge_into(
        &self,
        draft: &mut StoredImageEdits,
        trace: &mut SmoothTraceSettings,
        trace_mode: &mut TraceMode,
        colors: &mut ColorEditorDraft,
    ) {
        draft.flip_horizontal = self.flip_horizontal;
        draft.flip_vertical = self.flip_vertical;
        draft.quarter_turn = self.quarter_turn;
        draft.tone = self.tone;
        *trace = self.trace;
        *trace_mode = self.trace_mode;
        if let Some(settings) = self.colors {
            colors.adopt_portable(settings);
        }
    }
}

#[derive(Clone, Debug)]
struct ColorEditorDraft {
    suggestion_count: usize,
    alpha_cutoff: u8,
    output: ColorOutput,
    palette: Option<ReviewedPalette>,
    layer_mappings: Vec<Option<crate::document::LayerId>>,
    palette_reviewed: bool,
    request_palette: bool,
}

impl Default for ColorEditorDraft {
    fn default() -> Self {
        let portable = ColorPresetSettings::default();
        Self {
            suggestion_count: portable.suggestion_count,
            alpha_cutoff: portable.alpha_cutoff,
            output: portable.output,
            palette: None,
            layer_mappings: Vec::new(),
            palette_reviewed: false,
            request_palette: false,
        }
    }
}

impl ColorEditorDraft {
    fn portable(&self) -> ColorPresetSettings {
        ColorPresetSettings {
            suggestion_count: self.suggestion_count,
            alpha_cutoff: self.alpha_cutoff,
            output: self.output,
        }
    }

    fn adopt_portable(&mut self, settings: ColorPresetSettings) {
        self.suggestion_count = settings.suggestion_count;
        self.alpha_cutoff = settings.alpha_cutoff;
        self.output = settings.output;
        self.palette = None;
        self.layer_mappings.clear();
        self.palette_reviewed = false;
        self.request_palette = false;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ImageTab {
    Adjust,
    Vectorize,
}

pub(super) struct ImageEditor {
    object_id: u64,
    origin: [f64; 2],
    placement: AffinePlacement,
    source_axis_scale: [f64; 2],
    draft: StoredImageEdits,
    tab: ImageTab,
    trace: SmoothTraceSettings,
    trace_mode: TraceMode,
    colors: ColorEditorDraft,
    output_layer: Option<crate::document::LayerId>,
    keep_isolated_marks: bool,
    show_processed: bool,
    session_id: u64,
    revision: u64,
    generation: u64,
    needs_update: bool,
    result: Option<ImageJobResult>,
    texture: Option<egui::TextureHandle>,
    error: Option<String>,
    preset_state: super::preset_controls::PresetControlsState,
}

pub(super) struct ImageJob {
    rx: mpsc::Receiver<Result<ImageJobResult, String>>,
    cancel: CancellationToken,
    session_id: u64,
    revision: u64,
    generation: u64,
}

struct ImageJobResult {
    raw: ImageSource,
    processed: ProcessedImage,
    vectors: Option<VectorizeResult>,
    centerline: Option<CenterlineResult>,
    color_source: Option<ImageSource>,
    colors: Option<ColorRegionResult>,
    suggested_palette: Option<Vec<[u8; 3]>>,
}

impl ImageEditor {
    fn changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.needs_update = true;
        self.result = None;
        self.texture = None;
        self.error = None;
    }

    fn preview_physical_mm(&self) -> [f64; 2] {
        self.result
            .as_ref()
            .map_or(self.draft.original.physical_mm, |result| {
                result.raw.physical_mm
            })
    }

    fn preview_page_quad(&self) -> [Point; 4] {
        let size = self.preview_physical_mm();
        [
            Point::new(self.origin[0], self.origin[1]),
            Point::new(self.origin[0] + size[0], self.origin[1]),
            Point::new(self.origin[0] + size[0], self.origin[1] + size[1]),
            Point::new(self.origin[0], self.origin[1] + size[1]),
        ]
        .map(|point| self.placement.map_point(point))
    }

    fn vector_page_path(&self, path: &kurbo::BezPath) -> kurbo::BezPath {
        let local = Affine::translate((self.origin[0], self.origin[1])) * path.clone();
        self.placement.map_path(local)
    }
}

fn image_preview_rgba(editor: &ImageEditor, result: &ImageJobResult) -> Vec<u8> {
    if !editor.show_processed {
        return result.raw.rgba.as_ref().clone();
    }
    if editor.trace_mode == TraceMode::Colors {
        if let Some(source) = &result.color_source {
            let mut rgba = source.rgba.as_ref().clone();
            for pixel in rgba.chunks_exact_mut(4) {
                pixel[3] = 255;
            }
            return rgba;
        }
    }
    result.processed.rgba.as_ref().clone()
}

impl Studio {
    fn mark_image_editor_changed(&mut self) {
        if let Some(job) = self.image_job.take() {
            job.cancel.cancel();
        }
        if let Some(editor) = &mut self.image_editor {
            editor.changed();
        }
    }

    pub(super) fn open_image_editor(&mut self, vectorize: bool) {
        if self.selected_ids().len() != 1 {
            self.notice = image_text(self.preferences.display.language, "image.error.select_one");
            return;
        }
        if !self.require_editable_selection() {
            return;
        }
        let Some(object) = self
            .selected
            .and_then(|id| self.doc.objects.iter().find(|object| object.id == id))
        else {
            self.notice = image_text(self.preferences.display.language, "image.error.select_one");
            return;
        };
        let Geometry::Image { .. } = &object.geometry else {
            self.notice = image_text(
                self.preferences.display.language,
                "image.error.requires_image",
            );
            return;
        };
        let draft = match crate::commands::image::capture_source(object) {
            Ok(source) => source,
            Err(error) => {
                self.notice = image_error(
                    self.preferences.display.language,
                    "image.error.cannot_edit",
                    error,
                );
                return;
            }
        };
        let source_axis_scale = match draft.source_axis_scale_for_placement(object.size) {
            Ok(scale) => scale,
            Err(error) => {
                self.notice = image_error(
                    self.preferences.display.language,
                    "image.error.cannot_calibrate",
                    error,
                );
                return;
            }
        };
        let object_id = object.id;
        let origin = object.origin;
        let placement = object.placement;
        self.begin_editor(EditorKind::Image);
        let session_id = self.new_editor_epoch();
        self.image_editor = Some(ImageEditor {
            object_id,
            origin,
            placement,
            source_axis_scale,
            draft,
            tab: if vectorize {
                ImageTab::Vectorize
            } else {
                ImageTab::Adjust
            },
            trace: SmoothTraceSettings::default(),
            trace_mode: TraceMode::Outline,
            colors: ColorEditorDraft::default(),
            output_layer: None,
            keep_isolated_marks: false,
            show_processed: true,
            session_id,
            revision: self.revision,
            generation: 0,
            needs_update: true,
            result: None,
            texture: None,
            error: None,
            preset_state: super::preset_controls::PresetControlsState::menu(),
        });
    }

    pub(super) fn reveal_image_presets(&mut self) -> bool {
        let Some(editor) = self.image_editor.as_mut() else {
            return false;
        };
        editor.preset_state.reveal();
        true
    }

    pub(super) fn poll_image_editor(&mut self, ctx: &egui::Context) {
        let language = self.preferences.display.language;
        if self
            .image_editor
            .as_ref()
            .is_some_and(|editor| editor.revision != self.revision)
        {
            if let Some(job) = self.image_job.take() {
                job.cancel.cancel();
            }
            if let Some(editor) = &mut self.image_editor {
                editor.needs_update = false;
                editor.result = None;
                editor.texture = None;
                editor.error = Some(image_text(language, "image.error.source_changed"));
            }
            return;
        }
        let completion = self
            .image_job
            .as_ref()
            .and_then(|job| match job.rx.try_recv() {
                Ok(result) => Some(Some(result)),
                Err(mpsc::TryRecvError::Empty) => None,
                Err(mpsc::TryRecvError::Disconnected) => Some(None),
            });
        if let Some(result) = completion {
            let job = self.image_job.take().expect("completed image job exists");
            if let Some(editor) = &mut self.image_editor {
                let current = (job.session_id, job.revision, job.generation)
                    == (editor.session_id, editor.revision, editor.generation)
                    && editor.revision == self.revision
                    && !job.cancel.is_cancelled();
                if current {
                    match result {
                        Some(Ok(result)) => {
                            if let Some(palette) = &result.suggested_palette {
                                editor.colors.palette = Some(ReviewedPalette {
                                    colors: palette.clone(),
                                    included: vec![true; palette.len()],
                                    alpha_cutoff: editor.colors.alpha_cutoff,
                                });
                                editor.colors.layer_mappings = vec![None; palette.len()];
                                editor.colors.palette_reviewed = false;
                                editor.colors.request_palette = false;
                            }
                            let shown = image_preview_rgba(editor, &result);
                            let size = [result.raw.width as usize, result.raw.height as usize];
                            editor.texture = Some(ctx.load_texture(
                                format!("image-editor-{}-{}", editor.session_id, editor.generation),
                                egui::ColorImage::from_rgba_unmultiplied(size, &shown),
                                egui::TextureOptions::LINEAR,
                            ));
                            editor.result = Some(result);
                            editor.error = None;
                        }
                        Some(Err(error)) => editor.error = Some(error),
                        None => {
                            editor.error = Some(image_text(language, "image.error.worker_stopped"))
                        }
                    }
                }
            }
        }
        if self.image_job.is_none() {
            if let Some(editor) = self
                .image_editor
                .as_mut()
                .filter(|editor| editor.needs_update && editor.revision == self.revision)
            {
                // One user-authored generation is one request. Success, failure,
                // cancellation and disconnect are all terminal until `changed()`
                // advances the generation and explicitly requests fresh work.
                editor.needs_update = false;
                let draft = editor.draft.clone();
                let scale = editor.source_axis_scale;
                let trace = editor.trace;
                let trace_mode = editor.trace_mode;
                let colors = editor.colors.clone();
                let vectorize = editor.tab == ImageTab::Vectorize;
                let cancel = CancellationToken::default();
                let worker_cancel = cancel.clone();
                let (tx, rx) = mpsc::channel();
                self.image_job = Some(ImageJob {
                    rx,
                    cancel,
                    session_id: editor.session_id,
                    revision: editor.revision,
                    generation: editor.generation,
                });
                std::thread::spawn(move || {
                    let result = (|| {
                        let raw =
                            draft
                                .transformed_source(scale, &worker_cancel)
                                .map_err(|error| {
                                    image_error(language, "image.error.transform", error)
                                })?;
                        let processed = image_tools::process(&raw, &draft.tone, &worker_cancel)
                            .map_err(|error| image_error(language, "image.error.adjust", error))?;
                        let vectors = if vectorize && trace_mode == TraceMode::Outline {
                            let input = if trace.preset == SmoothTracePreset::Binary {
                                processed.as_source()
                            } else {
                                raw.clone()
                            };
                            Some(
                                image_tools::smooth_vectorize(&input, &trace, &worker_cancel)
                                    .map_err(|error| {
                                        image_error(language, "image.error.vectorize", error)
                                    })?,
                            )
                        } else {
                            None
                        };
                        let centerline = if vectorize && trace_mode == TraceMode::Centerline {
                            let settings = CenterlineSettings {
                                threshold: trace.threshold,
                                ..CenterlineSettings::default()
                            };
                            Some(
                                image_tools::trace_centerline(
                                    &processed.as_source(),
                                    &settings,
                                    &worker_cancel,
                                )
                                .map_err(|error| {
                                    image_error(language, "image.error.centerline", error)
                                })?,
                            )
                        } else {
                            None
                        };
                        let color_source = if vectorize && trace_mode == TraceMode::Colors {
                            Some(
                                image_tools::process_color(&raw, &draft.tone, &worker_cancel)
                                    .map_err(|error| {
                                        image_error(language, "image.error.color_adjust", error)
                                    })?,
                            )
                        } else {
                            None
                        };
                        let suggested_palette = if vectorize
                            && trace_mode == TraceMode::Colors
                            && colors.request_palette
                        {
                            Some(
                                image_tools::suggest_color_palette(
                                    color_source.as_ref().ok_or_else(|| {
                                        image_text(language, "image.error.color_source")
                                    })?,
                                    colors.suggestion_count,
                                    colors.alpha_cutoff,
                                    &ColorRegionLimits::default(),
                                    &worker_cancel,
                                )
                                .map_err(|error| {
                                    image_error(language, "image.error.color_palette", error)
                                })?,
                            )
                        } else {
                            None
                        };
                        let color_regions = if vectorize
                            && trace_mode == TraceMode::Colors
                            && colors.palette_reviewed
                            && !colors.request_palette
                        {
                            let palette = colors.palette.clone().ok_or_else(|| {
                                image_text(language, "image.error.color_palette_missing")
                            })?;
                            Some(
                                image_tools::trace_color_regions(
                                    color_source.as_ref().ok_or_else(|| {
                                        image_text(language, "image.error.color_source")
                                    })?,
                                    &ColorRegionSettings {
                                        palette,
                                        output: colors.output,
                                    },
                                    &ColorRegionLimits::default(),
                                    &worker_cancel,
                                )
                                .map_err(|error| {
                                    image_error(language, "image.error.color_trace", error)
                                })?,
                            )
                        } else {
                            None
                        };
                        Ok(ImageJobResult {
                            raw,
                            processed,
                            vectors,
                            centerline,
                            color_source,
                            colors: color_regions,
                            suggested_palette,
                        })
                    })();
                    let _ = tx.send(result);
                });
            }
        }
        if self.image_job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        }
    }

    pub(super) fn image_editor_sidebar(&mut self, ctx: &egui::Context) {
        self.poll_image_editor(ctx);
        let owner_job = self
            .image_editor
            .as_ref()
            .and_then(|editor| self.doc.objects.iter().find(|o| o.id == editor.object_id))
            .and_then(|object| self.doc.location_job(object.location));
        let compatible_layers = |mode| {
            self.doc
                .layers
                .iter()
                .filter(|layer| trace_layer_eligible(layer, owner_job, mode))
                .map(|layer| (layer.id, layer.name.clone(), layer.color))
                .collect::<Vec<_>>()
        };
        let compatible_fill_layers = compatible_layers(TraceMode::Colors);
        let compatible_outline_layers = compatible_layers(TraceMode::Outline);
        let compatible_line_layers = compatible_layers(TraceMode::Centerline);
        let layer_overrides_tone = self
            .image_editor
            .as_ref()
            .and_then(|editor| {
                self.doc
                    .objects
                    .iter()
                    .find(|o| o.id == editor.object_id && o.processing_assigned)
            })
            .and_then(|object| self.doc.layer(object.layer_id))
            .is_some_and(|layer| {
                layer.enabled
                    && layer.program.stages().iter().any(|s| {
                        s.enabled
                            && s.recipe.mode == LayerMode::Image
                            && s.recipe.image_tone.is_some()
                    })
            });
        let Some(editor) = &mut self.image_editor else {
            return;
        };
        let mut changed = false;
        let mut apply = false;
        let mut cancel = !ctx.memory(|memory| memory.any_popup_open())
            && ctx.input(|input| input.key_pressed(Key::Escape));
        let mut preset_event = super::preset_controls::PresetEvent::None;
        let preferences_before = self.preferences.clone();
        let language = self.preferences.display.language;
        let panel_preferences = self.preferences.panels.clone();
        super::ui::side_panel(ctx, &panel_preferences, "preparation").show(ctx, |ui| {
            super::ui::header(ui, &text(ui.ctx(), "image.editor.title"));
            let footer = super::editor_footer::EditorFooter::reserve(ui);
            let mut body = footer.body(ui);
            let ui = &mut body;
            let body_height = ui.available_height().max(0.);
            // The single preset control leads the panel: it holds both tabs' settings.
            {
                ui.add_space(6.);
                let mut preset = ImageProcessingPreset::capture(editor);
                editor
                    .preset_state
                    .set_selector_width(Some(ui.available_width()));
                preset_event = super::preset_controls::show_preset_controls_with_loader(
                    ui,
                    language,
                    &mut self.preferences,
                    IMAGE_PRESET_NAMESPACE,
                    &mut preset,
                    &mut editor.preset_state,
                    load_image_preset,
                );
                if preset_event == super::preset_controls::PresetEvent::Loaded {
                    preset.merge_into(
                        &mut editor.draft,
                        &mut editor.trace,
                        &mut editor.trace_mode,
                        &mut editor.colors,
                    );
                    changed = true;
                }
                ui.add_space(8.);
            }
            let body_height = (ui.available_height()).min(body_height).max(0.);
            ui.spacing_mut().item_spacing.y = 0.;
            changed |= super::panel_tabs::strip(
                ui,
                "image-modes",
                &mut editor.tab,
                &[
                    (ImageTab::Adjust, text(ui.ctx(), "image.editor.adjust")),
                    (
                        ImageTab::Vectorize,
                        text(ui.ctx(), "image.editor.vectorize"),
                    ),
                ],
            );
            super::panel_tabs::attached_content(ui, super::panel_tabs::Placement::Top, 8, |ui| {
                ui.spacing_mut().item_spacing.y = 8.;
                egui::ScrollArea::vertical()
                    .max_height((body_height - super::panel_tabs::HEIGHT - 16.).max(80.))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if layer_overrides_tone {
                            super::form_controls::feedback(
                                ui,
                                Some("image.editor.layer_override"),
                                super::form_controls::FeedbackTone::Information,
                            );
                        }
                        if editor.tab == ImageTab::Vectorize {
                            changed |= trace_ui(ui, &mut editor.trace_mode, &mut editor.trace);
                            if editor.trace_mode != TraceMode::Colors {
                                let layers = if editor.trace_mode == TraceMode::Centerline {
                                    &compatible_line_layers
                                } else {
                                    &compatible_outline_layers
                                };
                                ui.label(text(ui.ctx(), "image.trace.output_layer"));
                                let label = editor.output_layer.map_or_else(
                                    || text(ui.ctx(), "image.trace.colors.unassigned"),
                                    |id| {
                                        layers
                                            .iter()
                                            .find(|entry| entry.0 == id)
                                            .map(|entry| entry.1.clone())
                                            .unwrap_or_else(|| {
                                                text(ui.ctx(), "image.trace.invalid_layer")
                                            })
                                    },
                                );
                                egui::ComboBox::from_id_salt("image-trace-output-layer")
                                    .selected_text(label)
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut editor.output_layer,
                                            None,
                                            text(ui.ctx(), "image.trace.colors.unassigned"),
                                        );
                                        for (id, name, _) in layers {
                                            ui.selectable_value(
                                                &mut editor.output_layer,
                                                Some(*id),
                                                name,
                                            );
                                        }
                                    });
                                if editor.output_layer.is_none() {
                                    ui.label(text(ui.ctx(), "image.trace.assign_later"));
                                }
                            }

                            if editor.trace_mode == TraceMode::Colors {
                                let color_change = color_trace_ui(
                                    ui,
                                    &mut editor.colors,
                                    editor
                                        .result
                                        .as_ref()
                                        .and_then(|result| result.colors.as_ref()),
                                    &compatible_fill_layers,
                                );
                                changed |= color_change.trace;
                            }
                            if let Some(centerline) = editor
                                .result
                                .as_ref()
                                .and_then(|result| result.centerline.as_ref())
                            {
                                ui.label(
                                    text(ui.ctx(), "image.trace.centerline.summary")
                                        .replace("{paths}", &centerline.paths.len().to_string())
                                        .replace(
                                            "{endpoints}",
                                            &centerline.metrics.endpoints.to_string(),
                                        )
                                        .replace(
                                            "{junctions}",
                                            &centerline.metrics.junctions.to_string(),
                                        ),
                                );
                                if !centerline.isolated_mm.is_empty() {
                                    let message_key = if editor.keep_isolated_marks {
                                        "image.trace.centerline.isolated_kept"
                                    } else {
                                        "image.trace.centerline.isolated_review"
                                    };
                                    ui.colored_label(
                                        if editor.keep_isolated_marks {
                                            Color32::from_rgb(70, 145, 95)
                                        } else {
                                            ui.visuals().error_fg_color
                                        },
                                        text(ui.ctx(), message_key).replace(
                                            "{count}",
                                            &centerline.isolated_mm.len().to_string(),
                                        ),
                                    );
                                    ui.checkbox(
                                        &mut editor.keep_isolated_marks,
                                        text(ui.ctx(), "image.trace.centerline.keep_isolated"),
                                    );
                                }
                            }
                            ui.separator();
                        }
                        let comparison_changed =
                            super::form_controls::toolbar_row(ui, |ui| {
                                ui.label(text(ui.ctx(), "image.editor.comparison"));
                                let original = ui
                                    .selectable_value(
                                        &mut editor.show_processed,
                                        false,
                                        text(ui.ctx(), "image.editor.original"),
                                    )
                                    .changed();
                                let result = ui
                                    .selectable_value(
                                        &mut editor.show_processed,
                                        true,
                                        text(ui.ctx(), "image.editor.result"),
                                    )
                                    .changed();
                                original || result
                            });
                        if comparison_changed {
                            if let Some(result) = &editor.result {
                                let shown = image_preview_rgba(editor, result);
                                editor.texture = Some(ctx.load_texture(
                                    format!(
                                        "image-editor-{}-{}-display",
                                        editor.session_id, editor.generation
                                    ),
                                    egui::ColorImage::from_rgba_unmultiplied(
                                        [result.raw.width as usize, result.raw.height as usize],
                                        &shown,
                                    ),
                                    egui::TextureOptions::LINEAR,
                                ));
                            }
                        }
                        ui.separator();
                        if editor.tab == ImageTab::Adjust {
                            ui.horizontal_wrapped(|ui| {
                                if super::icons::button(
                                    ui,
                                    "mirror-horizontal",
                                    &text(ui.ctx(), "image.editor.flip_horizontal"),
                                    true,
                                    editor.draft.flip_horizontal,
                                    BLUE,
                                    Vec2::splat(30.),
                                )
                                .clicked()
                                {
                                    editor.draft.flip_horizontal = !editor.draft.flip_horizontal;
                                    changed = true;
                                }
                                if super::icons::button(
                                    ui,
                                    "mirror-vertical",
                                    &text(ui.ctx(), "image.editor.flip_vertical"),
                                    true,
                                    editor.draft.flip_vertical,
                                    BLUE,
                                    Vec2::splat(30.),
                                )
                                .clicked()
                                {
                                    editor.draft.flip_vertical = !editor.draft.flip_vertical;
                                    changed = true;
                                }
                                ui.label(text(ui.ctx(), "image.editor.rotation"));
                                egui::ComboBox::from_id_salt("image-quarter-turn")
                                    .width(90.)
                                    .selected_text(match editor.draft.quarter_turn {
                                        QuarterTurn::None => text(ui.ctx(), "common.none"),
                                        QuarterTurn::Clockwise90 => "90°".into(),
                                        QuarterTurn::Clockwise180 => "180°".into(),
                                        QuarterTurn::Clockwise270 => "270°".into(),
                                    })
                                    .show_ui(ui, |ui| {
                                        for (turn, label) in [
                                            (QuarterTurn::None, text(ui.ctx(), "common.none")),
                                            (QuarterTurn::Clockwise90, "90°".into()),
                                            (QuarterTurn::Clockwise180, "180°".into()),
                                            (QuarterTurn::Clockwise270, "270°".into()),
                                        ] {
                                            changed |= ui
                                                .selectable_value(
                                                    &mut editor.draft.quarter_turn,
                                                    turn,
                                                    label,
                                                )
                                                .changed();
                                        }
                                    });
                            });
                            changed |= tone_ui(ui, &mut editor.draft.tone);
                            ui.collapsing(text(ui.ctx(), "image.editor.crop_pixels"), |ui| {
                                let mut enabled = editor.draft.crop.is_some();
                                if ui
                                    .checkbox(
                                        &mut enabled,
                                        text(ui.ctx(), "image.editor.crop_enable"),
                                    )
                                    .changed()
                                {
                                    editor.draft.crop = enabled.then_some(CropRect {
                                        x: 0,
                                        y: 0,
                                        width: editor.draft.original.width,
                                        height: editor.draft.original.height,
                                    });
                                    changed = true;
                                }
                                if let Some(crop) = &mut editor.draft.crop {
                                    let columns = if ui.available_width() >= 260. { 4 } else { 2 };
                                    egui::Grid::new("image-crop")
                                        .num_columns(columns)
                                        .spacing([6., 5.])
                                        .show(ui, |ui| {
                                            for (index, (key, value, max)) in [
                                                (
                                                    "common.x",
                                                    &mut crop.x,
                                                    editor.draft.original.width,
                                                ),
                                                (
                                                    "common.y",
                                                    &mut crop.y,
                                                    editor.draft.original.height,
                                                ),
                                                (
                                                    "common.width",
                                                    &mut crop.width,
                                                    editor.draft.original.width,
                                                ),
                                                (
                                                    "common.height",
                                                    &mut crop.height,
                                                    editor.draft.original.height,
                                                ),
                                            ]
                                            .into_iter()
                                            .enumerate()
                                            {
                                                ui.label(text(ui.ctx(), key));
                                                changed |= ui
                                                    .add_sized(
                                                        [52., 24.],
                                                        crate::app::numeric_stepper::DragValue::new(value).range(0..=max),
                                                    )
                                                    .changed();
                                                if (index + 1) % (columns / 2) == 0 {
                                                    ui.end_row();
                                                }
                                            }
                                        });
                                }
                            });
                        }
                        if self.image_job.is_some() {
                            ui.horizontal_wrapped(|ui| {
                                ui.spinner();
                                ui.label(text(ui.ctx(), "image.editor.updating_preview"));
                            });
                        }
                        if let Some(error) = &editor.error {
                            let empty_crop = editor
                                .draft
                                .crop
                                .is_some_and(|crop| crop.width == 0 || crop.height == 0);
                            ui.colored_label(
                                ui.visuals().error_fg_color,
                                text(
                                    ui.ctx(),
                                    if empty_crop {
                                        "image.editor.crop_empty"
                                    } else {
                                        "image.editor.error_help"
                                    },
                                ),
                            );
                            ui.collapsing(text(ui.ctx(), "modifier.details"), |ui| {
                                super::form_controls::exact_detail_body(
                                    ui,
                                    "image-editor-error-detail-body",
                                    error,
                                );
                            });
                        }
                    });
            });
            let result_ready = editor.result.as_ref().is_some_and(|result| {
                if editor.tab != ImageTab::Vectorize {
                    return true;
                }
                match editor.trace_mode {
                    TraceMode::Outline => result.vectors.is_some(),
                    TraceMode::Centerline => result.centerline.as_ref().is_some_and(|centerline| {
                        centerline.isolated_mm.is_empty() || editor.keep_isolated_marks
                    }),
                    TraceMode::Colors => {
                        editor.colors.palette_reviewed
                            && !editor.colors.request_palette
                            && result.colors.is_some()
                    }
                }
            });
            let buttons = footer.actions(
                ui,
                result_ready && self.image_job.is_none() && !editor.needs_update,
            );
            cancel |= buttons.cancel;
            apply = buttons.apply;
        });
        if let Some(editor) = &mut self.image_editor {
            super::preset_controls::persist_preset_controls(
                &self.preferences_path,
                preferences_before,
                &mut self.preferences,
                preset_event,
                &mut editor.preset_state,
            );
        }
        if changed {
            self.mark_image_editor_changed();
        }
        if cancel {
            if let Some(job) = self.image_job.take() {
                job.cancel.cancel();
            }
            self.image_editor = None;
            self.notice = text(ctx, "image.editor.cancelled");
        } else if apply {
            self.apply_image_editor();
        }
    }

    pub(super) fn paint_image_preview(&self, painter: &egui::Painter, rect: Rect) {
        let Some(editor) = &self.image_editor else {
            return;
        };
        if let Some(texture) = &editor.texture {
            let screen = editor
                .preview_page_quad()
                .map(|point| self.screen([point.x, point.y], rect));
            let mut mesh = egui::Mesh::with_texture(texture.id());
            for (pos, uv) in screen.into_iter().zip([
                Pos2::new(0.0, 0.0),
                Pos2::new(1.0, 0.0),
                Pos2::new(1.0, 1.0),
                Pos2::new(0.0, 1.0),
            ]) {
                mesh.vertices.push(egui::epaint::Vertex {
                    pos,
                    uv,
                    color: Color32::WHITE,
                });
            }
            mesh.indices.extend_from_slice(&[0, 1, 2, 0, 2, 3]);
            painter.add(egui::Shape::mesh(mesh));
        }
        if editor.tab == ImageTab::Vectorize {
            if let Some(vectors) = editor
                .result
                .as_ref()
                .and_then(|result| result.vectors.as_ref())
            {
                for shape in &vectors.shapes {
                    for path in &shape.paths {
                        let mut points = Vec::new();
                        let page_path = editor.vector_page_path(path);
                        kurbo::flatten(page_path.elements().iter().copied(), 0.2, |el| match el {
                            PathEl::MoveTo(p) | PathEl::LineTo(p) => {
                                points.push(self.screen([p.x, p.y], rect))
                            }
                            PathEl::ClosePath => {}
                            _ => {}
                        });
                        if points.len() > 1 {
                            painter.add(egui::Shape::line(points, Stroke::new(1.2, ORANGE)));
                        }
                    }
                }
            }
            if let Some(centerline) = editor
                .result
                .as_ref()
                .and_then(|result| result.centerline.as_ref())
            {
                for path in &centerline.paths {
                    let page_path = editor.vector_page_path(&centerline_path(path));
                    let points = page_path
                        .elements()
                        .iter()
                        .filter_map(|element| match *element {
                            PathEl::MoveTo(point) | PathEl::LineTo(point) => {
                                Some(self.screen([point.x, point.y], rect))
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>();
                    if points.len() > 1 {
                        painter.add(egui::Shape::line(points, Stroke::new(1.2, ORANGE)));
                    }
                }
                for &point in &centerline.isolated_mm {
                    let point = editor.placement.map_point(Point::new(
                        editor.origin[0] + point[0],
                        editor.origin[1] + point[1],
                    ));
                    let point = self.screen([point.x, point.y], rect);
                    painter.circle_stroke(point, 4.0, Stroke::new(1.2, ORANGE));
                    painter.line_segment(
                        [point - Vec2::splat(2.5), point + Vec2::splat(2.5)],
                        Stroke::new(1.0, ORANGE),
                    );
                }
            }
            if let Some(colors) = editor
                .result
                .as_ref()
                .and_then(|result| result.colors.as_ref())
            {
                for path in &colors.paths {
                    let mut points = path
                        .points_mm
                        .iter()
                        .map(|point| {
                            let point = editor.placement.map_point(Point::new(
                                editor.origin[0] + point[0],
                                editor.origin[1] + point[1],
                            ));
                            self.screen([point.x, point.y], rect)
                        })
                        .collect::<Vec<_>>();
                    if path.closed {
                        if let Some(first) = points.first().copied() {
                            points.push(first);
                        }
                    }
                    if points.len() > 1 {
                        let color = path
                            .palette_index
                            .and_then(|index| colors.palette.get(index))
                            .map_or(ORANGE, |rgb| {
                                Color32::from_rgba_unmultiplied(rgb[0], rgb[1], rgb[2], 190)
                            });
                        painter.add(egui::Shape::line(points, Stroke::new(1.2, color)));
                    }
                }
            }
        }
    }

    fn apply_image_editor(&mut self) {
        let language = self.preferences.display.language;
        let Some(mut editor) = self.image_editor.take() else {
            return;
        };
        if editor.revision != self.revision {
            self.notice = image_text(language, "image.error.source_changed");
            return;
        }
        if self.image_job.is_some() || editor.needs_update {
            editor.error = Some(image_text(language, "image.error.wait_current_preview"));
            self.image_editor = Some(editor);
            return;
        }
        let Some(result) = editor.result else {
            self.notice = image_text(language, "image.error.wait_valid_preview");
            self.image_editor = Some(editor);
            return;
        };
        let mode_result_is_current = match editor.tab {
            ImageTab::Adjust => {
                result.vectors.is_none() && result.centerline.is_none() && result.colors.is_none()
            }
            ImageTab::Vectorize => match editor.trace_mode {
                TraceMode::Outline => {
                    result.vectors.is_some()
                        && result.centerline.is_none()
                        && result.colors.is_none()
                }
                TraceMode::Centerline => {
                    result.vectors.is_none()
                        && result.centerline.is_some()
                        && result.colors.is_none()
                }
                TraceMode::Colors => {
                    result.vectors.is_none()
                        && result.centerline.is_none()
                        && result.colors.is_some()
                }
            },
        };
        if !mode_result_is_current {
            editor.error = Some(image_text(language, "image.error.wait_current_preview"));
            editor.result = Some(result);
            self.image_editor = Some(editor);
            return;
        }
        if result.centerline.as_ref().is_some_and(|centerline| {
            !centerline.isolated_mm.is_empty() && !editor.keep_isolated_marks
        }) {
            editor.error = Some(image_text(language, "image.error.review_isolated"));
            editor.result = Some(result);
            self.image_editor = Some(editor);
            return;
        }
        // Admit every output before changing either the image or the document.
        // A rejected path must not turn a complete trace into a partial result.
        let mut admitted_vectors = Vec::new();
        if let Some(vectors) = &result.vectors {
            for shape in &vectors.shapes {
                for path in &shape.paths {
                    let Some((geometry, origin, size)) = normalized_geometry(path, editor.origin)
                    else {
                        editor.error = Some(image_text(language, "image.error.invalid_vector"));
                        editor.result = Some(result);
                        self.image_editor = Some(editor);
                        return;
                    };
                    admitted_vectors.push((shape.color, geometry, origin, size));
                }
            }
        }
        let (admitted_centerlines, admitted_reference_points) = match &result.centerline {
            Some(centerline) => match adoption::admit_centerline(
                centerline,
                editor.origin,
                editor.keep_isolated_marks,
            ) {
                Ok(output) => output,
                Err(code) => {
                    editor.error = Some(image_text(language, &format!("image.error.{code}")));
                    editor.result = Some(result);
                    self.image_editor = Some(editor);
                    return;
                }
            },
            None => (Vec::new(), Vec::new()),
        };
        let owner = self
            .doc
            .objects
            .iter()
            .find(|object| object.id == editor.object_id)
            .map(|object| object.location);
        let owner_job = owner.and_then(|owner| self.doc.location_job(owner));
        let output_layer = if result.vectors.is_some() || result.centerline.is_some() {
            match editor.output_layer {
                Some(id) => match self.doc.layers.iter().find(|layer| {
                    layer.id == id && trace_layer_eligible(layer, owner_job, editor.trace_mode)
                }) {
                    Some(layer) => Some((layer.id, layer.color)),
                    None => {
                        editor.error = Some(image_text(language, "image.trace.invalid_layer"));
                        editor.result = Some(result);
                        self.image_editor = Some(editor);
                        return;
                    }
                },
                None => None,
            }
        } else {
            None
        };
        let mut admitted_colors = None;
        if let Some(colors) = &result.colors {
            let Some(color_source) = &result.color_source else {
                editor.error = Some(image_text(language, "image.error.color_source"));
                editor.result = Some(result);
                self.image_editor = Some(editor);
                return;
            };
            let Some(palette) = &editor.colors.palette else {
                editor.error = Some(image_text(language, "image.error.color_palette_missing"));
                editor.result = Some(result);
                self.image_editor = Some(editor);
                return;
            };
            let source_matches = std::sync::Arc::ptr_eq(&colors.source.rgba, &color_source.rgba)
                && colors.source.width == color_source.width
                && colors.source.height == color_source.height
                && colors.source.physical_mm == color_source.physical_mm;
            if !source_matches
                || &colors.reviewed_palette != palette
                || colors.output != editor.colors.output
                || colors.palette != palette.colors
                || palette.included.len() != palette.colors.len()
                || editor.colors.layer_mappings.len() != palette.colors.len()
                || !editor.colors.palette_reviewed
            {
                editor.error = Some(image_text(language, "image.error.color_stale"));
                editor.result = Some(result);
                self.image_editor = Some(editor);
                return;
            }
            let settings = ColorRegionSettings {
                palette: palette.clone(),
                output: editor.colors.output,
            };
            match adoption::admit_colors(
                &self.doc,
                owner_job,
                colors,
                color_source,
                &settings,
                &editor.colors.layer_mappings,
                editor.origin,
            ) {
                Ok(output) => admitted_colors = Some(output),
                Err(code) => {
                    editor.error = Some(image_text(language, &format!("image.error.{code}")));
                    editor.result = Some(result);
                    self.image_editor = Some(editor);
                    return;
                }
            }
        }
        let outputs = Outputs {
            vectors: admitted_vectors,
            centerlines: admitted_centerlines,
            references: admitted_reference_points,
            colors: admitted_colors,
        };
        let count = Some(outputs.count());
        let admitted = count.is_some_and(|count| {
            self.doc
                .objects
                .len()
                .checked_add(count)
                .is_some_and(|total| total <= crate::document::MAX_DOCUMENT_OBJECTS)
                && u64::try_from(count)
                    .ok()
                    .and_then(|count| self.doc.next_id.checked_add(count))
                    .is_some()
        });
        if !admitted {
            editor.error = Some(image_text(language, "image.error.output_capacity"));
            editor.result = Some(result);
            self.image_editor = Some(editor);
            return;
        }
        let before = self.doc.clone();
        let Some(object) = self
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == editor.object_id)
        else {
            self.notice = image_text(language, "image.error.source_missing");
            return;
        };
        if let Err(error) = crate::commands::image::adopt_generated(
            object,
            editor.draft.clone(),
            result.raw.clone(),
        ) {
            self.doc = before;
            self.notice = image_error(language, "image.error.cannot_edit", error);
            editor.result = Some(result);
            self.image_editor = Some(editor);
            return;
        }
        let vector_count = outputs.vector_count();
        let names = Names {
            outline: image_text(language, "image.trace.outline.name"),
            centerline: image_text(language, "image.trace.centerline.name"),
            reference: image_text(language, "image.trace.reference.name"),
            fill: image_text(language, "image.trace.colors.fill_name"),
            shared: image_text(language, "image.trace.colors.shared_name"),
        };
        // Move the prepared candidate into the publisher while the original remains
        // installed as rollback; no second full-document clone is required.
        let candidate = std::mem::replace(&mut self.doc, before);
        let proposal = match adoption::append(
            candidate,
            editor.object_id,
            outputs,
            output_layer,
            editor.placement,
            &names,
            &std::sync::atomic::AtomicBool::new(false),
        ) {
            Ok(proposal) => proposal,
            Err(error) => {
                self.notice = image_error(language, "image.error.cannot_edit", error);
                editor.result = Some(result);
                self.image_editor = Some(editor);
                return;
            }
        };
        let created_ids = proposal.selection;
        let before = std::mem::replace(&mut self.doc, proposal.document);
        if self.commit_change(before) {
            if !created_ids.is_empty() {
                self.selection = created_ids.iter().copied().collect();
                self.selected = created_ids.first().copied();
            }
            self.notice = if vector_count > 0 {
                image_text(language, "image.notice.updated_vectors")
                    .replace("{count}", &vector_count.to_string())
            } else {
                image_text(language, "image.notice.updated")
            };
        }
    }
}

struct ColorUiChange {
    trace: bool,
}

fn color_trace_ui(
    ui: &mut egui::Ui,
    draft: &mut ColorEditorDraft,
    result: Option<&ColorRegionResult>,
    fill_layers: &[(crate::document::LayerId, String, [u8; 3])],
) -> ColorUiChange {
    let mut trace = false;
    ui.separator();
    ui.label(text(ui.ctx(), "image.trace.colors.palette"));
    ui.horizontal_wrapped(|ui| {
        ui.label(text(ui.ctx(), "image.trace.colors.count"));
        ui.add(
            crate::app::numeric_stepper::DragValue::new(&mut draft.suggestion_count)
                .range(1..=ColorRegionLimits::default().max_colors),
        );
        if ui
            .button(text(ui.ctx(), "image.trace.colors.build"))
            .clicked()
        {
            draft.request_palette = true;
            draft.palette_reviewed = false;
            trace = true;
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(text(ui.ctx(), "image.trace.colors.alpha_cutoff"));
        if ui
            .add(
                crate::app::numeric_stepper::DragValue::new(&mut draft.alpha_cutoff).range(0..=255),
            )
            .changed()
        {
            if let Some(palette) = &mut draft.palette {
                palette.alpha_cutoff = draft.alpha_cutoff;
            }
            draft.palette_reviewed = false;
            trace = true;
        }
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(text(ui.ctx(), "image.trace.colors.output"));
        let before = draft.output;
        egui::ComboBox::from_id_salt("color-region-output")
            .selected_text(text(
                ui.ctx(),
                match draft.output {
                    ColorOutput::FillRegions => "image.trace.colors.fill_regions",
                    ColorOutput::UniqueSharedOutlines => "image.trace.colors.shared_outlines",
                },
            ))
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut draft.output,
                    ColorOutput::FillRegions,
                    text(ui.ctx(), "image.trace.colors.fill_regions"),
                );
                ui.selectable_value(
                    &mut draft.output,
                    ColorOutput::UniqueSharedOutlines,
                    text(ui.ctx(), "image.trace.colors.shared_outlines"),
                );
            });
        if draft.output != before {
            if draft.output == ColorOutput::UniqueSharedOutlines {
                draft.layer_mappings.fill(None);
            }
            trace = true;
        }
    });

    if let Some(palette) = &mut draft.palette {
        if draft.layer_mappings.len() != palette.colors.len() {
            draft.layer_mappings.resize(palette.colors.len(), None);
        }
        egui::Grid::new("color-region-palette")
            .num_columns(3)
            .striped(true)
            .show(ui, |ui| {
                ui.label(text(ui.ctx(), "image.trace.colors.use"));
                ui.label(text(ui.ctx(), "image.trace.colors.rgb"));
                ui.label(text(ui.ctx(), "image.trace.colors.fill_layer"));
                ui.end_row();
                for index in 0..palette.colors.len() {
                    if ui.checkbox(&mut palette.included[index], "").changed() {
                        draft.palette_reviewed = false;
                        trace = true;
                    }
                    let mut color = palette.colors[index];
                    if ui.color_edit_button_srgb(&mut color).changed() {
                        palette.colors[index] = color;
                        draft.palette_reviewed = false;
                        trace = true;
                    }
                    if draft.output == ColorOutput::FillRegions {
                        let selected = draft.layer_mappings[index];
                        let selected_text = selected
                            .and_then(|id| {
                                fill_layers
                                    .iter()
                                    .find(|(layer_id, _, _)| *layer_id == id)
                                    .map(|(_, name, _)| name.clone())
                            })
                            .unwrap_or_else(|| text(ui.ctx(), "image.trace.colors.unassigned"));
                        egui::ComboBox::from_id_salt(("color-fill-layer", index))
                            .selected_text(selected_text)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut draft.layer_mappings[index],
                                    None,
                                    text(ui.ctx(), "image.trace.colors.unassigned"),
                                );
                                for (layer_id, name, _) in fill_layers {
                                    ui.selectable_value(
                                        &mut draft.layer_mappings[index],
                                        Some(*layer_id),
                                        name,
                                    );
                                }
                            });
                    } else {
                        ui.label(text(ui.ctx(), "image.trace.colors.line_unassigned"));
                    }
                    ui.end_row();
                }
            });
        if ui
            .checkbox(
                &mut draft.palette_reviewed,
                text(ui.ctx(), "image.trace.colors.reviewed"),
            )
            .changed()
        {
            trace = true;
        }
    } else {
        ui.label(text(ui.ctx(), "image.trace.colors.empty_palette"));
    }

    if let Some(result) = result {
        ui.label(
            text(ui.ctx(), "image.trace.colors.summary")
                .replace("{paths}", &result.paths.len().to_string())
                .replace("{excluded}", &result.excluded_pixels.to_string())
                .replace("{shared}", &format!("{:.2}", result.shared_boundary_mm)),
        );
    }
    ColorUiChange { trace }
}

fn trace_ui(ui: &mut egui::Ui, mode: &mut TraceMode, s: &mut SmoothTraceSettings) -> bool {
    let mut c = false;
    ui.label(text(ui.ctx(), "image.editor.vectorization"));
    egui::ComboBox::from_id_salt("trace-mode")
        .selected_text(match mode {
            TraceMode::Outline => text(ui.ctx(), "image.trace.outline"),
            TraceMode::Centerline => text(ui.ctx(), "image.trace.centerline"),
            TraceMode::Colors => text(ui.ctx(), "image.trace.colors"),
        })
        .show_ui(ui, |ui| {
            for (value, label) in [
                (TraceMode::Outline, text(ui.ctx(), "image.trace.outline")),
                (
                    TraceMode::Centerline,
                    text(ui.ctx(), "image.trace.centerline"),
                ),
                (TraceMode::Colors, text(ui.ctx(), "image.trace.colors")),
            ] {
                c |= ui.selectable_value(mode, value, label).changed();
            }
        });
    if *mode == TraceMode::Outline {
        egui::ComboBox::from_id_salt("trace-preset")
            .selected_text(text(
                ui.ctx(),
                match s.preset {
                    SmoothTracePreset::Binary => "image.trace.preset.binary",
                    SmoothTracePreset::Poster => "image.trace.preset.poster",
                    SmoothTracePreset::Photo => "image.trace.preset.photo",
                },
            ))
            .show_ui(ui, |ui| {
                for (p, l) in [
                    (
                        SmoothTracePreset::Binary,
                        text(ui.ctx(), "image.trace.preset.binary"),
                    ),
                    (
                        SmoothTracePreset::Poster,
                        text(ui.ctx(), "image.trace.preset.poster"),
                    ),
                    (
                        SmoothTracePreset::Photo,
                        text(ui.ctx(), "image.trace.preset.photo"),
                    ),
                ] {
                    c |= ui.selectable_value(&mut s.preset, p, l).changed();
                }
            });
        egui::ComboBox::from_id_salt("trace-fit")
            .selected_text(text(
                ui.ctx(),
                match s.fit {
                    SmoothTraceFit::Pixel => "image.trace.fit.pixel",
                    SmoothTraceFit::Spline => "image.trace.fit.spline",
                    SmoothTraceFit::Polygon => "image.trace.fit.polygon",
                },
            ))
            .show_ui(ui, |ui| {
                for (f, l) in [
                    (
                        SmoothTraceFit::Pixel,
                        text(ui.ctx(), "image.trace.fit.pixel"),
                    ),
                    (
                        SmoothTraceFit::Spline,
                        text(ui.ctx(), "image.trace.fit.spline"),
                    ),
                    (
                        SmoothTraceFit::Polygon,
                        text(ui.ctx(), "image.trace.fit.polygon"),
                    ),
                ] {
                    c |= ui.selectable_value(&mut s.fit, f, l).changed();
                }
            });
    } else if *mode == TraceMode::Centerline {
        ui.label(text(ui.ctx(), "image.trace.centerline.help"));
    }
    if *mode != TraceMode::Colors {
        c |= ui
            .add(
                egui::Slider::new(&mut s.threshold, 0..=255)
                    .text(text(ui.ctx(), "image.editor.threshold")),
            )
            .changed();
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::LayerMode;
    use crate::image_tools::CenterlineMetrics;
    use std::sync::Arc;

    #[test]
    fn image_editor_escape_closes_dither_popup_before_discarding_the_draft() {
        use egui::accesskit::{Action, ActionRequest, Role};

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        super::super::localization::set_locale(&ctx, super::super::localization::UiLocale::English);
        let (mut app, _) = studio_with_image();
        let before = app.doc.clone();
        app.open_image_editor(false);
        let frame = |app: &mut Studio, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000., 700.),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.shortcuts(ctx);
                    app.image_editor_sidebar(ctx);
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        frame(&mut app, vec![]);
        let tree = frame(&mut app, vec![]);
        let selector = tree
            .nodes
            .iter()
            .find(|(_, node)| {
                node.role() == Role::ComboBox
                    && node.labelled_by().iter().any(|caption| {
                        tree.nodes
                            .iter()
                            .any(|(id, node)| id == caption && node.value() == Some("Dithering"))
                    })
            })
            .unwrap()
            .0;
        frame(
            &mut app,
            vec![egui::Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target: selector,
                data: None,
            })],
        );
        assert!(ctx.memory(|memory| memory.any_popup_open()));
        let escape = || {
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        frame(&mut app, escape());
        assert!(!ctx.memory(|memory| memory.any_popup_open()));
        assert!(app.image_editor.is_some());
        assert_eq!(frame(&mut app, vec![]).focus, selector);
        frame(&mut app, escape());
        assert!(app.image_editor.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn image_comparison_defaults_to_result_and_never_mutates_source() {
        let (mut app, _) = studio_with_image();
        let before = app.doc.clone();
        app.open_image_editor(false);
        let editor = app.image_editor.as_mut().unwrap();
        assert!(editor.show_processed);
        let generation = editor.generation;
        let result = current_adjust_result(editor);
        assert_eq!(image_preview_rgba(editor, &result), *result.processed.rgba);
        editor.show_processed = false;
        assert_eq!(image_preview_rgba(editor, &result), *result.raw.rgba);
        assert_eq!(editor.generation, generation);
        assert_eq!(app.doc, before);
    }

    #[test]
    fn full_resolution_worker_preview_and_publication_share_exact_paths_240() {
        use kurbo::{ParamCurve, Shape};
        for mode in [TraceMode::Outline, TraceMode::Centerline] {
            let (mut app, image) = studio_with_image();
            let mut pixels = vec![255u8; 512 * 512 * 4];
            for y in 240..272 {
                for x in 32..480 {
                    let i = (y * 512 + x) * 4;
                    pixels[i..i + 3].fill(0);
                }
            }
            app.doc.objects[0].geometry = Geometry::Image {
                width: 512,
                height: 512,
                rgba: Arc::new(pixels),
            };
            let before = app.doc.clone();
            app.open_image_editor(true);
            let editor = app.image_editor.as_mut().unwrap();
            editor.trace_mode = mode;
            editor.changed();
            let ctx = egui::Context::default();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            loop {
                app.poll_image_editor(&ctx);
                let editor = app.image_editor.as_ref().unwrap();
                assert!(editor.error.is_none(), "{:?}", editor.error);
                if editor.result.is_some() {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "real worker did not terminate"
                );
                std::thread::yield_now();
            }
            let editor = app.image_editor.as_ref().unwrap();
            let result = editor.result.as_ref().unwrap();
            assert_eq!([result.raw.width, result.raw.height], [512, 512]);
            assert_eq!(
                [result.processed.width, result.processed.height],
                [512, 512]
            );
            let local: Vec<_> = match mode {
                TraceMode::Outline => {
                    let vectors = result.vectors.as_ref().unwrap();
                    assert_eq!([vectors.source.width, vectors.source.height], [512, 512]);
                    vectors
                        .shapes
                        .iter()
                        .flat_map(|s| s.paths.iter().cloned())
                        .collect()
                }
                TraceMode::Centerline => {
                    let center = result.centerline.as_ref().unwrap();
                    assert_eq!([center.source.width, center.source.height], [512, 512]);
                    assert!(center.isolated_mm.is_empty());
                    center.paths.iter().map(centerline_path).collect()
                }
                _ => unreachable!(),
            };
            let preview: Vec<_> = local.iter().map(|p| editor.vector_page_path(p)).collect();
            assert!(!preview.is_empty());
            assert_eq!(app.doc, before, "worker/preview must not mutate artwork");
            app.apply_image_editor();
            assert!(app.image_editor.is_none());
            let applied: Vec<_> = app.doc.objects.iter().filter(|o| o.id != image).collect();
            assert_eq!(applied.len(), preview.len());
            for (object, expected) in applied.iter().zip(&preview) {
                let actual = object.path();
                let a: Vec<_> = actual.segments().collect();
                let b: Vec<_> = expected.segments().collect();
                assert_eq!(a.len(), b.len());
                for (a, b) in a.iter().zip(&b) {
                    for t in [0., 0.25, 0.5, 0.75, 1.] {
                        assert!(a.eval(t).distance(b.eval(t)) < 1e-10);
                    }
                }
                let a = actual.bounding_box();
                let b = expected.bounding_box();
                for (a, b) in [a.x0, a.y0, a.x1, a.y1]
                    .into_iter()
                    .zip([b.x0, b.y0, b.x1, b.y1])
                {
                    assert!((a - b).abs() < 1e-10);
                }
            }
            assert_eq!(app.history.undo.len(), 1);
            app.undo_action();
            assert_eq!(app.doc, before);
        }
    }

    fn studio_with_image() -> (Studio, u64) {
        let mut app = Studio::initialize(&egui::Context::default(), false, None);
        let image = app.doc.add(
            "Image",
            Geometry::Image {
                width: 2,
                height: 2,
                rgba: Arc::new([20, 40, 60, 255].repeat(4)),
            },
            [10.0, 20.0],
            [100.0, 50.0],
        );
        let layer = app
            .doc
            .add_layer("Image", [120, 20, 30], LayerMode::Image, 1500.0, 20.0)
            .unwrap();
        app.doc.assign_layer(&[image], layer).unwrap();
        app.selected = Some(image);
        app.selection.insert(image);
        (app, image)
    }

    #[test]
    fn image_edit_rejects_mixed_selection_without_opening_or_mutation() {
        let (mut app, image) = studio_with_image();
        let other = app
            .doc
            .add("Other", Geometry::Rectangle, [0., 0.], [5., 5.]);
        app.selected = Some(image);
        app.selection = [image, other].into_iter().collect();
        let before = app.doc.clone();
        app.open_image_editor(false);
        assert!(app.image_editor.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        app.open_image_editor(true);
        assert!(app.image_editor.is_none());
        assert_eq!(app.doc, before);
    }

    fn install_single_trace(editor: &mut ImageEditor, mode: TraceMode) {
        editor.trace_mode = mode;
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        let vectors = (mode == TraceMode::Outline).then(|| {
            let mut path = kurbo::BezPath::new();
            path.move_to((1.0, 1.0));
            path.line_to((20.0, 1.0));
            path.line_to((20.0, 20.0));
            path.close_path();
            VectorizeResult {
                shapes: vec![image_tools::VectorShape {
                    color: [12, 34, 56, 255],
                    paths: vec![path],
                }],
                source: raw.clone(),
                command_count: 4,
            }
        });
        let centerline = (mode == TraceMode::Centerline).then(|| CenterlineResult {
            paths: vec![CenterlinePath {
                points_mm: vec![[1., 1.], [20., 1.]],
                closed: false,
            }],
            isolated_mm: Vec::new(),
            metrics: CenterlineMetrics::default(),
            source: raw.clone(),
        });
        editor.result = Some(ImageJobResult {
            raw,
            processed,
            vectors,
            centerline,
            color_source: None,
            colors: None,
            suggested_palette: None,
        });
        editor.needs_update = false;
    }

    #[test]
    fn trace_publication_uses_only_reviewed_layer_and_selects_new_artwork() {
        for mode in [TraceMode::Outline, TraceMode::Centerline] {
            for assigned in [false, true] {
                let (mut app, image) = studio_with_image();
                let destination = app
                    .doc
                    .add_layer("Reviewed", [12, 34, 200], LayerMode::Line, 800., 12.)
                    .unwrap();
                let before = app.doc.clone();
                app.open_image_editor(true);
                let editor = app.image_editor.as_mut().unwrap();
                assert!(editor.output_layer.is_none());
                editor.output_layer = assigned.then_some(destination);
                install_single_trace(editor, mode);
                app.apply_image_editor();
                assert!(app.image_editor.is_none());
                let output = app.doc.objects.iter().find(|o| o.id != image).unwrap();
                assert_eq!(output.processing_assigned, assigned);
                assert_eq!(app.selected_ids(), vec![output.id]);
                assert_eq!(output.location, before.objects[0].location);
                if assigned {
                    assert_eq!(output.layer_id, destination);
                    assert_eq!(output.color, [12, 34, 200]);
                }
                assert_eq!(app.history.undo.len(), 1);
                app.undo_action();
                assert_eq!(app.doc, before);
            }
        }
    }

    #[test]
    fn trace_destinations_require_enabled_owner_program_and_reject_atomically() {
        for invalid in 0..4 {
            let (mut app, _) = studio_with_image();
            let id = app
                .doc
                .add_layer("Destination", [1, 2, 3], LayerMode::Line, 800., 12.)
                .unwrap();
            let original_page = app.doc.active_page;
            let foreign_job = app.doc.add_job("Foreign").unwrap();
            app.doc.active_job = app.doc.layers[0].job_id;
            app.doc.active_page = original_page;
            app.open_image_editor(true);
            let editor = app.image_editor.as_mut().unwrap();
            editor.output_layer = Some(id);
            install_single_trace(editor, TraceMode::Centerline);
            let layer = app
                .doc
                .layers
                .iter_mut()
                .find(|layer| layer.id == id)
                .unwrap();
            match invalid {
                0 => layer.enabled = false,
                1 => layer.job_id = foreign_job,
                2 => layer.id += 1000,
                _ => {
                    let mut stage = layer.program.stages()[0].clone();
                    stage.recipe.set_mode(LayerMode::Image).unwrap();
                    layer.program = layer.program.replace_stage(stage.id, stage).unwrap();
                }
            }
            let before = app.doc.clone();
            app.apply_image_editor();
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert!(app.image_editor.as_ref().unwrap().error.is_some());
        }
    }

    #[test]
    fn trace_layer_eligibility_distinguishes_outline_fill_and_centerline() {
        let (mut app, _) = studio_with_image();
        let id = app
            .doc
            .add_layer("Fill", [1, 2, 3], LayerMode::Fill, 800., 12.)
            .unwrap();
        let layer = app.doc.layers.iter_mut().find(|l| l.id == id).unwrap();
        let owner = Some(layer.job_id);
        assert!(trace_layer_eligible(layer, owner, TraceMode::Outline));
        assert!(trace_layer_eligible(layer, owner, TraceMode::Colors));
        assert!(!trace_layer_eligible(layer, owner, TraceMode::Centerline));
        layer.enabled = false;
        assert!(!trace_layer_eligible(layer, owner, TraceMode::Colors));
    }

    fn color_path(
        palette_index: Option<usize>,
        depth: usize,
        points_mm: &[[f64; 2]],
    ) -> image_tools::ColorRegionPath {
        image_tools::ColorRegionPath {
            points_mm: points_mm.to_vec(),
            closed: true,
            palette_index,
            depth,
        }
    }

    fn install_color_result(
        editor: &mut ImageEditor,
        palette: ReviewedPalette,
        output: ColorOutput,
        paths: Vec<image_tools::ColorRegionPath>,
        adjacent_palette_pairs: Vec<[usize; 2]>,
    ) {
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        let color_source =
            image_tools::process_color(&raw, &editor.draft.tone, &CancellationToken::default())
                .unwrap();
        editor.trace_mode = TraceMode::Colors;
        editor.colors.output = output;
        editor.colors.alpha_cutoff = palette.alpha_cutoff;
        editor.colors.layer_mappings = vec![None; palette.colors.len()];
        editor.colors.palette = Some(palette.clone());
        editor.colors.palette_reviewed = true;
        editor.result = Some(ImageJobResult {
            raw,
            processed,
            vectors: None,
            centerline: None,
            color_source: Some(color_source.clone()),
            colors: Some(ColorRegionResult {
                source: color_source,
                reviewed_palette: palette.clone(),
                output,
                palette: palette.colors,
                paths,
                adjacent_palette_pairs,
                excluded_pixels: 0,
                shared_boundary_mm: 0.0,
            }),
            suggested_palette: None,
        });
        editor.needs_update = false;
    }

    fn current_adjust_result(editor: &ImageEditor) -> ImageJobResult {
        let cancel = CancellationToken::default();
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &cancel)
            .unwrap();
        let processed = image_tools::process(&raw, &editor.draft.tone, &cancel).unwrap();
        ImageJobResult {
            raw,
            processed,
            vectors: None,
            centerline: None,
            color_source: None,
            colors: None,
            suggested_palette: None,
        }
    }

    fn install_test_job(
        app: &mut Studio,
        rx: mpsc::Receiver<Result<ImageJobResult, String>>,
        cancel: CancellationToken,
    ) {
        let editor = app.image_editor.as_mut().unwrap();
        editor.needs_update = false;
        app.image_job = Some(ImageJob {
            rx,
            cancel,
            session_id: editor.session_id,
            revision: editor.revision,
            generation: editor.generation,
        });
    }

    #[test]
    fn matching_worker_error_is_terminal_until_a_real_edit() {
        let ctx = egui::Context::default();
        let (mut app, _) = studio_with_image();
        let before = app.doc.clone();
        app.open_image_editor(false);
        let generation = app.image_editor.as_ref().unwrap().generation;
        let (tx, rx) = mpsc::channel();
        tx.send(Err("injected image failure".into())).unwrap();
        install_test_job(&mut app, rx, CancellationToken::default());

        app.poll_image_editor(&ctx);
        let editor = app.image_editor.as_ref().unwrap();
        assert_eq!(editor.error.as_deref(), Some("injected image failure"));
        assert!(!editor.needs_update);
        assert!(editor.result.is_none());
        assert!(app.image_job.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        app.poll_image_editor(&ctx);
        assert!(app.image_job.is_none());
        assert_eq!(
            app.image_editor.as_ref().unwrap().error.as_deref(),
            Some("injected image failure")
        );

        app.mark_image_editor_changed();
        let editor = app.image_editor.as_ref().unwrap();
        assert_eq!(editor.generation, generation + 1);
        assert!(editor.needs_update);
        assert!(editor.error.is_none());
        app.poll_image_editor(&ctx);
        assert!(app.image_job.is_some());
        assert!(!app.image_editor.as_ref().unwrap().needs_update);
        app.image_job.take().unwrap().cancel.cancel();
    }

    #[test]
    fn disconnected_worker_is_terminal_and_reopen_starts_clean() {
        let ctx = egui::Context::default();
        let (mut app, image) = studio_with_image();
        app.open_image_editor(false);
        let (tx, rx) = mpsc::channel::<Result<ImageJobResult, String>>();
        drop(tx);
        install_test_job(&mut app, rx, CancellationToken::default());
        app.poll_image_editor(&ctx);
        let editor = app.image_editor.as_ref().unwrap();
        assert!(editor.error.is_some());
        assert!(!editor.needs_update);
        assert!(app.image_job.is_none());
        app.poll_image_editor(&ctx);
        assert!(app.image_job.is_none());

        app.image_editor = None;
        app.selected = Some(image);
        app.selection = [image].into_iter().collect();
        app.open_image_editor(false);
        let reopened = app.image_editor.as_ref().unwrap();
        assert!(reopened.needs_update);
        assert!(reopened.error.is_none());
        assert!(reopened.result.is_none());
    }

    #[test]
    fn cancelled_or_stale_completion_cannot_be_adopted_or_published() {
        let ctx = egui::Context::default();
        let (mut app, _) = studio_with_image();
        let before = app.doc.clone();
        app.open_image_editor(false);
        let result = current_adjust_result(app.image_editor.as_ref().unwrap());
        let cancel = CancellationToken::default();
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(result)).unwrap();
        install_test_job(&mut app, rx, cancel.clone());
        cancel.cancel();
        app.poll_image_editor(&ctx);
        assert!(app.image_job.is_none());
        assert!(app.image_editor.as_ref().unwrap().result.is_none());
        assert!(!app.image_editor.as_ref().unwrap().needs_update);
        app.apply_image_editor();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        app.open_image_editor(false);
        let result = current_adjust_result(app.image_editor.as_ref().unwrap());
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(result)).unwrap();
        install_test_job(&mut app, rx, CancellationToken::default());
        app.revision += 1;
        app.poll_image_editor(&ctx);
        let editor = app.image_editor.as_ref().unwrap();
        assert!(editor.result.is_none());
        assert!(editor.error.is_some());
        assert!(!editor.needs_update);
        assert!(app.image_job.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn vector_publication_preserves_axis_aligned_strokes_exactly() {
        for (a, b) in [([2., 3.], [20., 3.]), ([2., 3.], [2., 30.])] {
            let mut path = kurbo::BezPath::new();
            path.move_to((a[0], a[1]));
            path.line_to((b[0], b[1]));
            let (geometry, origin, size) = normalized_geometry(&path, [10., 20.]).unwrap();
            let reconstructed = geometry.path(origin, size);
            assert_eq!(reconstructed, Affine::translate((10., 20.)) * path);
            assert!(size.iter().all(|value| value.is_finite() && *value > 0.));
        }
        assert!(normalized_geometry(&kurbo::BezPath::new(), [0., 0.]).is_none());
    }

    #[test]
    fn invalid_trace_output_rejects_the_whole_image_transaction() {
        let (mut app, _) = studio_with_image();
        let before = app.doc.clone();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        editor.draft.flip_horizontal = true;
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        let mut valid = kurbo::BezPath::new();
        valid.move_to((1., 2.));
        valid.line_to((3., 2.));
        editor.result = Some(ImageJobResult {
            color_source: None,
            colors: None,
            suggested_palette: None,
            raw: raw.clone(),
            processed,
            vectors: Some(VectorizeResult {
                shapes: vec![image_tools::VectorShape {
                    color: [0, 0, 0, 255],
                    paths: vec![valid, kurbo::BezPath::new()],
                }],
                source: raw,
                command_count: 2,
            }),
            centerline: None,
        });
        editor.needs_update = false;
        app.apply_image_editor();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.image_editor.as_ref().unwrap().error.is_some());
    }

    #[test]
    fn applied_edits_reopen_and_undo_with_original_asset_intact() {
        let (mut app, image) = studio_with_image();
        let placement = AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 160.0, 5.0]).unwrap();
        app.doc.objects[0].placement = placement;
        let original_pixels = match &app.doc.objects[0].geometry {
            Geometry::Image { rgba, .. } => Arc::clone(rgba),
            _ => unreachable!(),
        };
        app.open_image_editor(false);
        let editor = app.image_editor.as_mut().unwrap();
        assert_eq!(editor.placement, placement);
        assert!(Arc::ptr_eq(&editor.draft.original.rgba, &original_pixels));
        editor.draft.flip_horizontal = true;
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        editor.result = Some(ImageJobResult {
            color_source: None,
            colors: None,
            suggested_palette: None,
            raw,
            processed,
            vectors: None,
            centerline: None,
        });
        editor.needs_update = false;
        app.apply_image_editor();
        let applied = app.doc.clone();
        assert_eq!(app.doc.objects[0].placement, placement);
        assert!(matches!(
            app.doc
                .objects
                .iter()
                .find(|o| o.id == image)
                .unwrap()
                .content_source,
            Some(ContentSource::Image(_))
        ));
        app.history.undo(&mut app.doc);
        assert!(app
            .doc
            .objects
            .iter()
            .find(|o| o.id == image)
            .unwrap()
            .content_source
            .is_none());
        app.history.redo(&mut app.doc);
        assert_eq!(app.doc, applied);
        app.open_image_editor(false);
        assert!(app.image_editor.as_ref().unwrap().draft.flip_horizontal);
        assert_eq!(app.image_editor.as_ref().unwrap().placement, placement);
    }

    #[test]
    fn vector_apply_is_one_transaction_and_keeps_image() {
        let (mut app, image) = studio_with_image();
        let placement = AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 160.0, 5.0]).unwrap();
        app.doc.objects[0].placement = placement;
        let before = app.doc.clone();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        let mut path = kurbo::BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((100.0, 0.0));
        path.line_to((100.0, 50.0));
        path.close_path();
        editor.result = Some(ImageJobResult {
            color_source: None,
            colors: None,
            suggested_palette: None,
            raw: raw.clone(),
            processed,
            vectors: Some(VectorizeResult {
                shapes: vec![image_tools::VectorShape {
                    color: [12, 34, 56, 255],
                    paths: vec![path],
                }],
                source: raw,
                command_count: 4,
            }),
            centerline: None,
        });
        editor.needs_update = false;
        app.apply_image_editor();
        assert!(app.doc.objects.iter().any(|o| o.id == image));
        assert_eq!(app.doc.objects.len(), before.objects.len() + 1);
        let vector = app
            .doc
            .objects
            .iter()
            .find(|object| object.id != image)
            .unwrap();
        assert_eq!(vector.placement, placement);
        assert_eq!(vector.path(), placement.map_path(vector.local_path()));
        assert_eq!(app.history.undo.len(), 1);
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc, before);
    }

    #[test]
    fn reviewed_color_regions_publish_compound_fill_with_hole_in_one_undo() {
        let (mut app, image) = studio_with_image();
        let placement = AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 160.0, 5.0]).unwrap();
        app.doc.objects[0].placement = placement;
        let before = app.doc.clone();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        let original = editor.draft.original.clone();
        install_color_result(
            editor,
            ReviewedPalette {
                colors: vec![[220, 30, 40]],
                included: vec![true],
                alpha_cutoff: 7,
            },
            ColorOutput::FillRegions,
            vec![
                color_path(
                    Some(0),
                    0,
                    &[[0.0, 0.0], [40.0, 0.0], [40.0, 30.0], [0.0, 30.0]],
                ),
                color_path(
                    Some(0),
                    1,
                    &[[10.0, 10.0], [10.0, 20.0], [20.0, 20.0], [20.0, 10.0]],
                ),
            ],
            vec![],
        );
        app.apply_image_editor();
        let produced = app
            .doc
            .objects
            .iter()
            .find(|object| object.id != image)
            .unwrap();
        assert_eq!(
            produced.processing_policy,
            ArtworkProcessingPolicy::FillOnly
        );
        assert!(!produced.processing_assigned);
        assert_eq!(produced.fill, Some([220, 30, 40]));
        assert_eq!(produced.placement, placement);
        assert_eq!(
            produced
                .local_path()
                .elements()
                .iter()
                .filter(|element| matches!(element, PathEl::ClosePath))
                .count(),
            2
        );
        let Some(ContentSource::Image(stored)) = &app.doc.objects[0].content_source else {
            panic!("image source missing")
        };
        assert!(Arc::ptr_eq(&stored.original.rgba, &original.rgba));
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn adjacent_color_groups_cannot_share_one_fill_layer() {
        let (mut app, _) = studio_with_image();
        let fill = app
            .doc
            .add_layer("Fill", [60, 70, 80], LayerMode::Fill, 900.0, 15.0)
            .unwrap();
        let before = app.doc.clone();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        install_color_result(
            editor,
            ReviewedPalette {
                colors: vec![[255, 0, 0], [0, 0, 255]],
                included: vec![true, true],
                alpha_cutoff: 1,
            },
            ColorOutput::FillRegions,
            vec![
                color_path(
                    Some(0),
                    0,
                    &[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
                ),
                color_path(
                    Some(1),
                    0,
                    &[[10.0, 0.0], [20.0, 0.0], [20.0, 10.0], [10.0, 10.0]],
                ),
            ],
            vec![[0, 1]],
        );
        editor.colors.layer_mappings = vec![Some(fill), Some(fill)];
        app.apply_image_editor();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(
            app.image_editor.as_ref().unwrap().error.as_deref(),
            Some(
                image_text(
                    app.preferences.display.language,
                    "image.error.color_adjacent_layer"
                )
                .as_str()
            )
        );
    }

    #[test]
    fn nonadjacent_color_groups_may_share_one_reviewed_fill_layer() {
        let (mut app, image) = studio_with_image();
        let fill = app
            .doc
            .add_layer("Fill", [60, 70, 80], LayerMode::Fill, 900.0, 15.0)
            .unwrap();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        install_color_result(
            editor,
            ReviewedPalette {
                colors: vec![[255, 0, 0], [0, 0, 255]],
                included: vec![true, true],
                alpha_cutoff: 1,
            },
            ColorOutput::FillRegions,
            vec![
                color_path(
                    Some(0),
                    0,
                    &[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
                ),
                color_path(
                    Some(1),
                    0,
                    &[[20.0, 0.0], [30.0, 0.0], [30.0, 10.0], [20.0, 10.0]],
                ),
            ],
            vec![],
        );
        editor.colors.layer_mappings = vec![Some(fill), Some(fill)];
        app.apply_image_editor();
        let outputs = app
            .doc
            .objects
            .iter()
            .filter(|object| object.id != image)
            .collect::<Vec<_>>();
        assert_eq!(outputs.len(), 2);
        assert!(outputs.iter().all(|object| {
            object.layer_id == fill
                && object.processing_assigned
                && object.processing_policy == ArtworkProcessingPolicy::FillOnly
        }));
    }

    #[test]
    fn shared_color_outlines_publish_one_unassigned_line_only_object() {
        let (mut app, image) = studio_with_image();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        install_color_result(
            editor,
            ReviewedPalette {
                colors: vec![[255, 0, 0], [0, 0, 255]],
                included: vec![true, true],
                alpha_cutoff: 1,
            },
            ColorOutput::UniqueSharedOutlines,
            vec![color_path(
                None,
                0,
                &[[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]],
            )],
            vec![[0, 1]],
        );
        app.apply_image_editor();
        let produced = app
            .doc
            .objects
            .iter()
            .find(|object| object.id != image)
            .unwrap();
        assert_eq!(
            produced.processing_policy,
            ArtworkProcessingPolicy::LineOnly
        );
        assert!(!produced.processing_assigned);
        assert!(produced.fill.is_none());
        assert_eq!(app.doc.objects.len(), 2);
        assert_eq!(app.history.undo.len(), 1);
    }

    #[test]
    fn stale_color_result_is_rejected_without_changing_the_document() {
        let (mut app, _) = studio_with_image();
        let before = app.doc.clone();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        install_color_result(
            editor,
            ReviewedPalette {
                colors: vec![[10, 20, 30]],
                included: vec![true],
                alpha_cutoff: 1,
            },
            ColorOutput::FillRegions,
            vec![color_path(
                Some(0),
                0,
                &[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]],
            )],
            vec![],
        );
        editor.colors.palette.as_mut().unwrap().colors[0] = [30, 20, 10];
        app.apply_image_editor();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.image_editor.as_ref().unwrap().error.is_some());
    }

    #[test]
    fn crop_rotation_changes_only_the_local_frame_and_preview_uses_the_pose_once() {
        let (mut app, _) = studio_with_image();
        let placement = AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 160.0, 5.0]).unwrap();
        app.doc.objects[0].placement = placement;
        app.open_image_editor(false);
        let editor = app.image_editor.as_mut().unwrap();
        editor.draft.crop = Some(CropRect {
            x: 0,
            y: 0,
            width: 1,
            height: 2,
        });
        editor.draft.quarter_turn = QuarterTurn::Clockwise90;
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        editor.result = Some(ImageJobResult {
            color_source: None,
            colors: None,
            suggested_palette: None,
            raw,
            processed,
            vectors: None,
            centerline: None,
        });
        let quad = editor.preview_page_quad();
        let local_size = editor.preview_physical_mm();
        assert_eq!(quad[0], placement.map_point(Point::new(10.0, 20.0)));
        assert_eq!(
            quad[2],
            placement.map_point(Point::new(10.0 + local_size[0], 20.0 + local_size[1]))
        );
        assert_eq!(editor.placement, placement);
    }
    #[test]
    fn pool_vectorization_keeps_owner_pixels_and_uses_only_owner_job_layers() {
        let (mut app, image) = studio_with_image();
        let job = app.doc.active_job;
        app.doc.pages[0].origin = [-37.25, 215.125];
        app.doc.objects[0].processing_assigned = false;
        app.doc.move_objects_to_unplaced(&[image]).unwrap();
        let other = app.doc.add_job("Other").unwrap();
        let foreign = app
            .doc
            .layers
            .iter()
            .position(|l| l.job_id == other)
            .unwrap();
        app.doc.layers.swap(0, foreign);
        app.activate_unplaced(job).unwrap();
        app.select_single(Some(image));
        let before = app.doc.clone();
        let source = before.objects[0].clone();
        let original_pixels = match &source.geometry {
            Geometry::Image { rgba, .. } => Arc::clone(rgba),
            _ => unreachable!(),
        };
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        let mut path = kurbo::BezPath::new();
        path.move_to((0., 0.));
        path.line_to((100., 0.));
        path.line_to((100., 50.));
        path.close_path();
        let expected = editor.vector_page_path(&path);
        editor.result = Some(ImageJobResult {
            color_source: None,
            colors: None,
            suggested_palette: None,
            raw: raw.clone(),
            processed,
            vectors: Some(VectorizeResult {
                shapes: vec![image_tools::VectorShape {
                    color: [12, 34, 56, 255],
                    paths: vec![path],
                }],
                source: raw,
                command_count: 4,
            }),
            centerline: None,
        });
        editor.needs_update = false;
        app.apply_image_editor();
        let produced = app.doc.objects.iter().find(|o| o.id != image).unwrap();
        assert_eq!(produced.location, source.location);
        assert_eq!(produced.placement, source.placement);
        assert!(!produced.processing_assigned);
        assert_eq!(
            app.doc
                .layers
                .iter()
                .find(|l| l.id == produced.layer_id)
                .unwrap()
                .job_id,
            job
        );
        assert_eq!(produced.path(), expected);
        let Some(ContentSource::Image(stored)) = &app.doc.objects[0].content_source else {
            panic!("image source missing")
        };
        assert!(Arc::ptr_eq(&stored.original.rgba, &original_pixels));
        assert_eq!(app.doc.active_objects().count(), 0);
        app.doc.validate().unwrap();
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn leading_preset_control_loads_saved_image_settings_without_publishing() {
        let ctx = egui::Context::default();
        let (mut app, image) = studio_with_image();
        app.select_single(Some(image));
        // Keep this test's preference writes out of the shared settings file.
        let directory = tempfile::tempdir().unwrap();
        app.preferences_path = directory.path().join("preferences.json");
        app.open_image_editor(false);
        let editor = app.image_editor.as_mut().unwrap();
        let before = editor.draft.clone();
        let mut saved = ImageProcessingPreset::capture(editor);
        saved.flip_horizontal = !saved.flip_horizontal;
        app.preferences
            .save_preset(IMAGE_PRESET_NAMESPACE, "Saved", &saved)
            .unwrap();
        crate::app::preset_controls::assert_file_round_trip(
            &app.preferences,
            IMAGE_PRESET_NAMESPACE,
            load_image_preset,
        );
        let document = app.doc.clone();
        let frame = |app: &mut Studio, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 900.),
                    )),
                    ..Default::default()
                },
                |ctx| app.image_editor_sidebar(ctx),
            )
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
            .data(|data| data.get_temp(egui::Id::new(("preset-menu-test", IMAGE_PRESET_NAMESPACE))))
            .expect("the panel shows the single preset control");
        assert!(opener.top() < 90. && opener.width() > 150., "{opener:?}");
        click(&mut app, opener.center());
        let mut output = frame(&mut app, vec![]);
        for _ in 0..3 {
            output = frame(&mut app, vec![]);
        }
        let name = output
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
        let editor = app.image_editor.as_ref().unwrap();
        assert_ne!(editor.draft, before);
        assert_eq!(app.doc, document);
    }

    #[test]
    fn image_processing_preset_roundtrips_strict_version_two() {
        let (mut app, _) = studio_with_image();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        editor.draft.flip_horizontal = true;
        editor.draft.quarter_turn = QuarterTurn::Clockwise270;
        editor.draft.tone.gamma = 1.8;
        editor.trace.fit = SmoothTraceFit::Polygon;
        editor.trace_mode = TraceMode::Centerline;
        let preset = ImageProcessingPreset::capture(editor);
        let encoded = serde_json::to_string(&preset).unwrap();
        let decoded: ImageProcessingPreset = serde_json::from_str(&encoded).unwrap();
        decoded.validate().unwrap();
        assert_eq!(decoded, preset);
    }

    #[test]
    fn color_preset_roundtrip_keeps_only_portable_choices() {
        let (mut app, _) = studio_with_image();
        let layer_id = app.doc.layers[0].id;
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        editor.trace_mode = TraceMode::Colors;
        editor.colors.suggestion_count = 6;
        editor.colors.alpha_cutoff = 17;
        editor.colors.output = ColorOutput::UniqueSharedOutlines;
        editor.colors.palette = Some(ReviewedPalette {
            colors: vec![[1, 2, 3]],
            included: vec![true],
            alpha_cutoff: 17,
        });
        editor.colors.layer_mappings = vec![Some(layer_id)];
        editor.colors.palette_reviewed = true;
        let value = serde_json::to_value(ImageProcessingPreset::capture(editor)).unwrap();
        let colors = value.get("colors").unwrap();
        assert_eq!(colors.get("suggestion_count"), Some(&serde_json::json!(6)));
        assert_eq!(colors.get("alpha_cutoff"), Some(&serde_json::json!(17)));
        assert!(colors.get("palette").is_none());
        assert!(colors.get("layer_mappings").is_none());
        assert!(colors.get("palette_reviewed").is_none());

        let preset: ImageProcessingPreset = serde_json::from_value(value).unwrap();
        preset.validate().unwrap();
        let mut restored = ColorEditorDraft::default();
        let mut draft = editor.draft.clone();
        let mut trace = editor.trace;
        let mut mode = TraceMode::Outline;
        preset.merge_into(&mut draft, &mut trace, &mut mode, &mut restored);
        assert_eq!(mode, TraceMode::Colors);
        assert_eq!(restored.suggestion_count, 6);
        assert_eq!(restored.alpha_cutoff, 17);
        assert_eq!(restored.output, ColorOutput::UniqueSharedOutlines);
        assert!(restored.palette.is_none());
        assert!(restored.layer_mappings.is_empty());
        assert!(!restored.palette_reviewed);
    }

    #[test]
    fn switching_image_tabs_preserves_the_shared_source_draft() {
        let (mut app, _) = studio_with_image();
        app.open_image_editor(false);
        let editor = app.image_editor.as_mut().unwrap();
        editor.draft.flip_horizontal = true;
        editor.draft.tone.gamma = 1.75;
        editor.draft.crop = Some(CropRect {
            x: 0,
            y: 0,
            width: 1,
            height: 2,
        });
        editor.trace.threshold = 93;
        let source = editor.draft.original.clone();
        let crop = editor.draft.crop;
        editor.tab = ImageTab::Vectorize;
        editor.tab = ImageTab::Adjust;
        assert!(Arc::ptr_eq(&editor.draft.original.rgba, &source.rgba));
        assert_eq!(editor.draft.crop, crop);
        assert_eq!(editor.draft.tone.gamma, 1.75);
        assert_eq!(editor.trace.threshold, 93);
    }

    #[test]
    fn image_editor_semantic_labels_exist_in_both_locales() {
        for key in [
            "image.editor.title",
            "image.editor.adjust",
            "image.editor.vectorize",
            "image.editor.crop_enable",
            "image.trace.centerline.isolated_review",
            "image.trace.centerline.isolated_kept",
            "image.error.review_isolated",
            "image.trace.colors.palette",
            "image.trace.colors.shared_outlines",
            "image.error.color_adjacent_layer",
            "image.error.color_stale",
        ] {
            for locale in [
                crate::app::localization::UiLocale::English,
                crate::app::localization::UiLocale::Italian,
            ] {
                let label = crate::app::localization::text_for(locale, key);
                assert!(
                    !label.starts_with("[missing:"),
                    "missing {key:?} for {locale:?}"
                );
            }
        }
    }

    #[test]
    fn exhausted_object_identity_rejects_complete_trace_before_mutation() {
        let (mut app, _) = studio_with_image();
        app.doc.next_id = u64::MAX;
        let before = app.doc.clone();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        editor.trace_mode = TraceMode::Centerline;
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        editor.result = Some(ImageJobResult {
            color_source: None,
            colors: None,
            suggested_palette: None,
            raw: raw.clone(),
            processed,
            vectors: None,
            centerline: Some(CenterlineResult {
                paths: vec![CenterlinePath {
                    points_mm: vec![[1., 2.], [3., 2.]],
                    closed: false,
                }],
                isolated_mm: vec![],
                metrics: CenterlineMetrics::default(),
                source: raw,
            }),
        });
        editor.needs_update = false;
        app.apply_image_editor();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.image_editor.as_ref().unwrap().error.is_some());
    }

    #[test]
    fn old_version_one_preset_without_trace_mode_defaults_to_outline() {
        let json = serde_json::json!({
            "version": 1,
            "flip_horizontal": false,
            "flip_vertical": false,
            "quarter_turn": "None",
            "tone": image_tools::ToneSettings::default(),
            "trace": SmoothTraceSettings::default()
        });
        let preset: ImageProcessingPreset = serde_json::from_value(json).unwrap();
        assert_eq!(preset.trace_mode, TraceMode::Outline);
        preset.validate().unwrap();
    }

    #[test]
    fn centerline_apply_is_atomic_line_only_and_preserves_source() {
        let (mut app, image) = studio_with_image();
        app.doc
            .add_layer("Line", [12, 34, 56], LayerMode::Line, 900.0, 15.0)
            .unwrap();
        let expected_line_layer = app
            .doc
            .layers
            .iter()
            .find(|layer| {
                layer.job_id == app.doc.active_job
                    && !layer.program.stages().is_empty()
                    && layer
                        .program
                        .stages()
                        .iter()
                        .all(|stage| stage.recipe.mode == LayerMode::Line)
            })
            .unwrap()
            .id;
        let before = app.doc.clone();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        editor.trace_mode = TraceMode::Centerline;
        editor.output_layer = Some(expected_line_layer);
        let original = editor.draft.original.clone();
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        editor.result = Some(ImageJobResult {
            color_source: None,
            colors: None,
            suggested_palette: None,
            raw: raw.clone(),
            processed,
            vectors: None,
            centerline: Some(CenterlineResult {
                paths: vec![CenterlinePath {
                    points_mm: vec![[1.0, 2.0], [20.0, 2.0], [20.0, 30.0]],
                    closed: false,
                }],
                isolated_mm: Vec::new(),
                metrics: CenterlineMetrics::default(),
                source: raw,
            }),
        });
        editor.needs_update = false;
        app.apply_image_editor();
        let produced = app
            .doc
            .objects
            .iter()
            .find(|object| object.id != image)
            .unwrap();
        assert_eq!(
            produced.processing_policy,
            ArtworkProcessingPolicy::LineOnly
        );
        assert_eq!(produced.layer_id, expected_line_layer);
        assert!(produced.processing_assigned);
        let Some(ContentSource::Image(stored)) = &app.doc.objects[0].content_source else {
            panic!("image source missing")
        };
        assert!(Arc::ptr_eq(&stored.original.rgba, &original.rgba));
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn isolated_centerline_blocks_apply_without_partial_document_change() {
        let (mut app, _) = studio_with_image();
        let before = app.doc.clone();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        editor.trace_mode = TraceMode::Centerline;
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        editor.result = Some(ImageJobResult {
            color_source: None,
            colors: None,
            suggested_palette: None,
            raw: raw.clone(),
            processed,
            vectors: None,
            centerline: Some(CenterlineResult {
                paths: vec![CenterlinePath {
                    points_mm: vec![[1.0, 1.0], [2.0, 1.0]],
                    closed: false,
                }],
                isolated_mm: vec![[3.0, 3.0]],
                metrics: CenterlineMetrics::default(),
                source: raw,
            }),
        });
        editor.needs_update = false;
        app.apply_image_editor();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(
            app.image_editor.as_ref().unwrap().error.as_deref(),
            Some(
                image_text(
                    app.preferences.display.language,
                    "image.error.review_isolated"
                )
                .as_str()
            )
        );
    }

    #[test]
    fn reviewed_isolated_marks_publish_as_unassigned_references_with_paths_in_one_undo() {
        let (mut app, image) = studio_with_image();
        let placement = AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 160.0, 5.0]).unwrap();
        app.doc.objects[0].placement = placement;
        let before = app.doc.clone();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        editor.trace_mode = TraceMode::Centerline;
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        editor.keep_isolated_marks = true;
        editor.result = Some(ImageJobResult {
            color_source: None,
            colors: None,
            suggested_palette: None,
            raw: raw.clone(),
            processed,
            vectors: None,
            centerline: Some(CenterlineResult {
                paths: vec![CenterlinePath {
                    points_mm: vec![[1.0, 2.0], [20.0, 2.0]],
                    closed: false,
                }],
                isolated_mm: vec![[3.0, 4.0], [7.0, 8.0]],
                metrics: CenterlineMetrics::default(),
                source: raw,
            }),
        });
        editor.needs_update = false;
        app.apply_image_editor();
        let references = app
            .doc
            .objects
            .iter()
            .filter(|object| object.processing_policy == ArtworkProcessingPolicy::ReferenceOnly)
            .collect::<Vec<_>>();
        assert_eq!(references.len(), 2);
        for reference in &references {
            assert!(!reference.processing_assigned);
            assert_eq!(reference.placement, placement);
            assert_eq!(reference.size, [1e-9, 1e-9]);
            assert!(matches!(
                &reference.geometry,
                Geometry::Path { ops }
                    if ops.as_slice() == [crate::document::Op::M([0.0, 0.0])]
            ));
        }
        assert_eq!(references[0].origin, [13.0, 24.0]);
        assert_eq!(references[1].origin, [17.0, 28.0]);
        assert!(app.doc.objects.iter().any(|object| {
            object.id != image && object.processing_policy == ArtworkProcessingPolicy::LineOnly
        }));
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn preset_capture_never_persists_isolated_mark_acceptance() {
        let (mut app, _) = studio_with_image();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        editor.keep_isolated_marks = true;
        let value = serde_json::to_value(ImageProcessingPreset::capture(editor)).unwrap();
        assert!(value.get("keep_isolated_marks").is_none());
        let decoded: ImageProcessingPreset = serde_json::from_value(value).unwrap();
        let mut draft = editor.draft.clone();
        let mut trace = editor.trace;
        let mut mode = TraceMode::Outline;
        let mut colors = editor.colors.clone();
        decoded.merge_into(&mut draft, &mut trace, &mut mode, &mut colors);
        assert!(editor.keep_isolated_marks);
    }

    #[test]
    fn reviewed_isolated_only_result_publishes_reference_without_laser_path() {
        let (mut app, image) = studio_with_image();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        editor.trace_mode = TraceMode::Centerline;
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        editor.keep_isolated_marks = true;
        editor.result = Some(ImageJobResult {
            color_source: None,
            colors: None,
            suggested_palette: None,
            raw: raw.clone(),
            processed,
            vectors: None,
            centerline: Some(CenterlineResult {
                paths: Vec::new(),
                isolated_mm: vec![[3.0, 4.0]],
                metrics: CenterlineMetrics::default(),
                source: raw,
            }),
        });
        editor.needs_update = false;
        app.apply_image_editor();
        let output = app
            .doc
            .objects
            .iter()
            .find(|object| object.id != image)
            .unwrap();
        assert_eq!(
            output.processing_policy,
            ArtworkProcessingPolicy::ReferenceOnly
        );
        assert!(!output.processing_assigned);
        assert_eq!(app.doc.objects.len(), 2);
    }

    #[test]
    fn invalid_centerline_path_rejects_all_paths_before_publication() {
        let (mut app, _) = studio_with_image();
        let before = app.doc.clone();
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        editor.trace_mode = TraceMode::Centerline;
        let raw = editor
            .draft
            .transformed_source(editor.source_axis_scale, &CancellationToken::default())
            .unwrap();
        let processed =
            image_tools::process(&raw, &editor.draft.tone, &CancellationToken::default()).unwrap();
        editor.result = Some(ImageJobResult {
            color_source: None,
            colors: None,
            suggested_palette: None,
            raw: raw.clone(),
            processed,
            vectors: None,
            centerline: Some(CenterlineResult {
                paths: vec![
                    CenterlinePath {
                        points_mm: vec![[1.0, 1.0], [2.0, 1.0]],
                        closed: false,
                    },
                    CenterlinePath {
                        points_mm: Vec::new(),
                        closed: false,
                    },
                ],
                isolated_mm: Vec::new(),
                metrics: CenterlineMetrics::default(),
                source: raw,
            }),
        });
        editor.needs_update = false;
        app.apply_image_editor();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.image_editor.as_ref().unwrap().error.is_some());
    }

    #[test]
    fn image_processing_preset_rejects_unknown_schema_and_invalid_values() {
        let valid = serde_json::to_value(ImageProcessingPreset {
            version: IMAGE_PRESET_VERSION,
            flip_horizontal: false,
            flip_vertical: false,
            quarter_turn: QuarterTurn::None,
            tone: image_tools::ToneSettings::default(),
            trace: SmoothTraceSettings::default(),
            trace_mode: TraceMode::Outline,
            colors: None,
        })
        .unwrap();
        let mut unknown = valid.clone();
        unknown
            .as_object_mut()
            .unwrap()
            .insert("source_width".into(), serde_json::json!(100));
        assert!(serde_json::from_value::<ImageProcessingPreset>(unknown).is_err());
        let mut wrong_version: ImageProcessingPreset =
            serde_json::from_value(valid.clone()).unwrap();
        wrong_version.version = 3;
        assert!(wrong_version.validate().is_err());
        let mut invalid_tone: ImageProcessingPreset =
            serde_json::from_value(valid.clone()).unwrap();
        invalid_tone.tone.gamma = 0.0;
        assert!(invalid_tone.validate().is_err());
        let mut invalid_trace: ImageProcessingPreset = serde_json::from_value(valid).unwrap();
        invalid_trace.trace.max_commands = 0;
        assert!(invalid_trace.validate().is_err());
    }

    #[test]
    fn applying_preset_preserves_source_crop_pose_and_object_identity() {
        let (mut app, _) = studio_with_image();
        let placement = AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 160.0, 5.0]).unwrap();
        app.doc.objects[0].placement = placement;
        app.open_image_editor(true);
        let editor = app.image_editor.as_mut().unwrap();
        editor.draft.crop = Some(CropRect {
            x: 0,
            y: 0,
            width: 1,
            height: 2,
        });
        let (object_id, origin, axis_scale) =
            (editor.object_id, editor.origin, editor.source_axis_scale);
        let source = editor.draft.original.clone();
        let crop = editor.draft.crop;
        let preset = ImageProcessingPreset {
            version: IMAGE_PRESET_VERSION,
            flip_horizontal: true,
            flip_vertical: true,
            quarter_turn: QuarterTurn::Clockwise90,
            tone: image_tools::ToneSettings {
                brightness: 0.2,
                ..Default::default()
            },
            trace: SmoothTraceSettings {
                threshold: 92,
                ..Default::default()
            },
            trace_mode: TraceMode::Centerline,
            colors: None,
        };
        preset.validate().unwrap();
        preset.merge_into(
            &mut editor.draft,
            &mut editor.trace,
            &mut editor.trace_mode,
            &mut editor.colors,
        );
        assert!(Arc::ptr_eq(&editor.draft.original.rgba, &source.rgba));
        assert_eq!(editor.draft.original, source);
        assert_eq!(editor.draft.crop, crop);
        assert_eq!((editor.object_id, editor.origin), (object_id, origin));
        assert_eq!(editor.placement, placement);
        assert_eq!(editor.source_axis_scale, axis_scale);
    }

    #[test]
    fn preset_adoption_cancels_old_worker_and_marks_changed_once() {
        let (mut app, _) = studio_with_image();
        app.open_image_editor(true);
        let generation = app.image_editor.as_ref().unwrap().generation;
        let cancel = CancellationToken::default();
        let observed_cancel = cancel.clone();
        let (_tx, rx) = mpsc::channel();
        app.image_job = Some(ImageJob {
            rx,
            cancel,
            session_id: app.image_editor.as_ref().unwrap().session_id,
            revision: app.revision,
            generation,
        });
        let preset = ImageProcessingPreset {
            version: IMAGE_PRESET_VERSION,
            flip_horizontal: true,
            flip_vertical: false,
            quarter_turn: QuarterTurn::Clockwise180,
            tone: image_tools::ToneSettings::default(),
            trace: SmoothTraceSettings::default(),
            trace_mode: TraceMode::Centerline,
            colors: None,
        };
        {
            let editor = app.image_editor.as_mut().unwrap();
            preset.merge_into(
                &mut editor.draft,
                &mut editor.trace,
                &mut editor.trace_mode,
                &mut editor.colors,
            );
        }
        app.mark_image_editor_changed();
        assert!(observed_cancel.is_cancelled());
        assert!(app.image_job.is_none());
        assert_eq!(
            app.image_editor.as_ref().unwrap().generation,
            generation + 1
        );
        assert!(app.image_editor.as_ref().unwrap().needs_update);
    }

    #[test]
    fn one_preset_applies_to_sources_with_different_dimensions() {
        let preset = ImageProcessingPreset {
            version: IMAGE_PRESET_VERSION,
            flip_horizontal: true,
            flip_vertical: false,
            quarter_turn: QuarterTurn::Clockwise90,
            tone: image_tools::ToneSettings::default(),
            trace: SmoothTraceSettings::default(),
            trace_mode: TraceMode::Centerline,
            colors: None,
        };
        let make = |width, height| {
            StoredImageEdits::new(
                ImageSource::new(
                    width,
                    height,
                    Arc::new(vec![255; width as usize * height as usize * 4]),
                    [width as f64, height as f64],
                )
                .unwrap(),
            )
        };
        let mut first = make(2, 3);
        let mut second = make(7, 5);
        let mut first_trace = SmoothTraceSettings::default();
        let mut second_trace = SmoothTraceSettings::default();
        let mut first_mode = TraceMode::Outline;
        let mut second_mode = TraceMode::Outline;
        let mut first_colors = ColorEditorDraft::default();
        let mut second_colors = ColorEditorDraft::default();
        preset.merge_into(
            &mut first,
            &mut first_trace,
            &mut first_mode,
            &mut first_colors,
        );
        preset.merge_into(
            &mut second,
            &mut second_trace,
            &mut second_mode,
            &mut second_colors,
        );
        assert_eq!((first.original.width, first.original.height), (2, 3));
        assert_eq!((second.original.width, second.original.height), (7, 5));
        assert_eq!(first.flip_horizontal, second.flip_horizontal);
        assert_eq!(first_trace, second_trace);
        assert_eq!(first_mode, TraceMode::Centerline);
        assert_eq!(second_mode, TraceMode::Centerline);
    }
}
