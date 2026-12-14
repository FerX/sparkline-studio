//! Shared-sidebar editor for rigid text on an immutable path snapshot.

use super::font_browser::{FontBrowser, FontBrowserEvent, SelectedFont};
use super::text_editor::{font_session::FontSession, TextKind};
use super::*;
use crate::commands::text_path::snapshot_path;
#[cfg(test)]
use crate::text::BundledSingleLineFont;
use crate::{
    document::{ContentSource, Geometry, Op, TextOnPathSource, TextSource},
    placement::AffinePlacement,
    text,
    text_on_path::{self, PathAlignment, PathTextFont, TextPathLayout, TextPathOptions},
};
use kurbo::BezPath;
#[cfg(test)]
use kurbo::Shape;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(100);

struct TextPathJob {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<TextPathLayout, String>>,
    revision: u64,
    generation: u64,
}

struct DetachTextJob {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Result<BezPath, String>>,
    revision: u64,
}

impl Drop for TextPathJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl Drop for DetachTextJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

pub(super) struct TextPathEditor {
    object_id: u64,
    source_revision: u64,
    object_placement: AffinePlacement,
    text: TextSource,
    guide: BezPath,
    guide_ops: Vec<Op>,
    guide_origin: [f64; 2],
    guide_size: [f64; 2],
    source_text_id: Option<u64>,
    source_path_id: Option<u64>,
    text_anchor: [f64; 2],
    anchor_is_fallback: bool,
    alignment: PathAlignment,
    start_offset_mm: f64,
    baseline_offset_mm: f64,
    extra_spacing_mm: f64,
    reverse_path: bool,
    use_kerning: bool,
    tolerance_mm: f64,
    generation: u64,
    dirty_since: Option<Instant>,
    job: Option<TextPathJob>,
    preview_local_path: Option<BezPath>,
    preview_path: Option<BezPath>,
    error: Option<String>,
    detach_source: Option<TextSource>,
    detach_job: Option<DetachTextJob>,
    detach_local_path: Option<BezPath>,
    detach_error: Option<String>,
    detach_intent: bool,
    font_browser: Option<FontBrowser>,
    font_session: FontSession,
}

impl TextPathEditor {
    pub(super) fn is_detach_intent(&self) -> bool {
        self.detach_intent
    }

    fn from_sources(
        object_id: u64,
        revision: u64,
        object_placement: AffinePlacement,
        text: TextSource,
        guide: BezPath,
        source_text_id: Option<u64>,
        source_path_id: Option<u64>,
    ) -> Result<Self, String> {
        let snapshot = snapshot_path(&guide)?;
        Ok(Self {
            object_id,
            source_revision: revision,
            object_placement,
            text,
            guide,
            guide_ops: snapshot.ops,
            guide_origin: snapshot.origin,
            guide_size: snapshot.size,
            source_text_id,
            source_path_id,
            text_anchor: [0.0, 0.0],
            anchor_is_fallback: false,
            alignment: PathAlignment::Start,
            start_offset_mm: 0.0,
            baseline_offset_mm: 0.0,
            extra_spacing_mm: 0.0,
            reverse_path: false,
            use_kerning: true,
            tolerance_mm: 0.001,
            generation: 0,
            dirty_since: Some(Instant::now()),
            job: None,
            preview_local_path: None,
            preview_path: None,
            error: None,
            detach_source: None,
            detach_job: None,
            detach_local_path: None,
            detach_error: None,
            detach_intent: false,
            font_browser: None,
            font_session: FontSession::default(),
        })
    }

    fn from_stored(
        object_id: u64,
        revision: u64,
        object_placement: AffinePlacement,
        object_origin: [f64; 2],
        source: &TextOnPathSource,
    ) -> Self {
        let guide = Geometry::Path {
            ops: source.path_ops.clone(),
        }
        .path(source.path_origin, source.path_size);
        let mut detach_source = source.text.clone();
        detach_source.bend_angle_degrees = 0.0;
        let text_anchor = source.text_anchor.unwrap_or(object_origin);
        Self {
            object_id,
            source_revision: revision,
            object_placement,
            text: source.text.clone(),
            guide,
            guide_ops: source.path_ops.clone(),
            guide_origin: source.path_origin,
            guide_size: source.path_size,
            source_text_id: source.source_text_id,
            source_path_id: source.source_path_id,
            text_anchor,
            anchor_is_fallback: source.text_anchor.is_none(),
            alignment: alignment(source.alignment),
            start_offset_mm: source.start_offset_mm,
            baseline_offset_mm: source.baseline_offset_mm,
            extra_spacing_mm: source.extra_spacing_mm,
            reverse_path: source.reverse_path,
            use_kerning: source.use_kerning,
            tolerance_mm: source.tolerance_mm,
            generation: 0,
            dirty_since: Some(Instant::now()),
            job: None,
            preview_local_path: None,
            preview_path: None,
            error: None,
            detach_source: Some(detach_source),
            detach_job: None,
            detach_local_path: None,
            detach_error: None,
            detach_intent: false,
            font_browser: None,
            font_session: FontSession::default(),
        }
    }

    fn from_refreshed_guide(
        object_id: u64,
        revision: u64,
        object_placement: AffinePlacement,
        source: &TextOnPathSource,
        guide: BezPath,
        source_path_id: u64,
        object_origin: [f64; 2],
    ) -> Result<Self, String> {
        let mut editor = Self::from_sources(
            object_id,
            revision,
            object_placement,
            source.text.clone(),
            guide,
            source.source_text_id,
            Some(source_path_id),
        )?;
        editor.alignment = alignment(source.alignment);
        editor.start_offset_mm = source.start_offset_mm;
        editor.baseline_offset_mm = source.baseline_offset_mm;
        editor.extra_spacing_mm = source.extra_spacing_mm;
        editor.reverse_path = source.reverse_path;
        editor.use_kerning = source.use_kerning;
        editor.tolerance_mm = source.tolerance_mm;
        editor.text_anchor = source.text_anchor.unwrap_or(object_origin);
        editor.anchor_is_fallback = source.text_anchor.is_none();
        let mut detach_source = source.text.clone();
        detach_source.bend_angle_degrees = 0.0;
        editor.detach_source = Some(detach_source);
        Ok(editor)
    }

    pub(super) fn has_modal(&self) -> bool {
        self.font_browser.as_ref().is_some_and(FontBrowser::is_open)
    }

    fn current_font(&self) -> SelectedFont {
        if self.text.monoline {
            SelectedFont::SingleLine {
                family: self.text.font_family.clone(),
                bytes: Arc::clone(&self.text.font_data),
            }
        } else {
            SelectedFont::Outline {
                family: self.text.font_family.clone(),
                style_name: self.text.font_style.clone(),
                weight: self.text.font_weight,
                italic: self.text.italic,
                bytes: Arc::clone(&self.text.font_data),
                face_index: self.text.face_index,
            }
        }
    }

    fn open_font_browser(&mut self) {
        match FontBrowser::new(self.text.content.clone()) {
            Ok(browser) => {
                self.font_browser = Some(
                    browser
                        .for_attached_text()
                        .with_library(
                            Arc::clone(&self.font_session.catalog),
                            self.font_session.strokes.clone(),
                        )
                        .with_preview_options(text::TextOptions {
                            height_mm: self.text.height_mm,
                            letter_spacing_mm: self.text.letter_spacing_mm + self.extra_spacing_mm,
                            uppercase: self.text.uppercase,
                            ..Default::default()
                        })
                        .with_current_font(self.current_font())
                        .with_scan_warning(self.font_session.skipped_warning(self.text.monoline)),
                );
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    fn apply_font_selection(&mut self, selected: SelectedFont) {
        match selected {
            SelectedFont::Outline {
                family,
                style_name,
                weight,
                italic,
                bytes,
                face_index,
            } => {
                self.text.font_family = family;
                self.text.font_style = style_name;
                self.text.font_weight = weight;
                self.text.italic = italic;
                self.text.font_data = bytes;
                self.text.face_index = face_index;
                self.text.monoline = false;
            }
            SelectedFont::SingleLine { family, bytes } => {
                self.text.font_family = family;
                self.text.font_style = "Regular".into();
                self.text.font_weight = 400;
                self.text.italic = false;
                self.text.font_data = bytes;
                self.text.face_index = 0;
                self.text.monoline = true;
                self.text.welded = false;
            }
        }
        self.font_session.admit(self.current_font());
        self.mark_changed();
    }

    fn handle_font_browser_event(&mut self, event: FontBrowserEvent) {
        self.font_browser = None;
        if let FontBrowserEvent::Selected(font) = event {
            self.apply_font_selection(font);
        }
    }

    fn options(&self) -> TextPathOptions {
        TextPathOptions {
            height_mm: self.text.height_mm,
            letter_spacing_mm: self.text.letter_spacing_mm + self.extra_spacing_mm,
            alignment: self.alignment,
            start_offset_mm: self.start_offset_mm,
            baseline_offset_mm: self.baseline_offset_mm,
            reverse_path: self.reverse_path,
            use_kerning: self.use_kerning,
            tolerance_mm: self.tolerance_mm,
            uppercase: self.text.uppercase,
        }
    }

    fn mark_changed(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
        self.generation = self.generation.wrapping_add(1);
        self.dirty_since = Some(Instant::now());
        self.preview_local_path = None;
        self.preview_path = None;
        self.error = None;
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(job) = self.detach_job.take() {
            match job.receiver.try_recv() {
                Ok(result) => {
                    if job.revision == self.source_revision {
                        match result {
                            Ok(path) => self.detach_local_path = Some(path),
                            Err(error) => self.detach_error = Some(error),
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => self.detach_job = Some(job),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.detach_error =
                        Some("Straight-text preparation stopped unexpectedly".into());
                }
            }
        }
        if self.detach_source.is_some()
            && self.detach_job.is_none()
            && self.detach_local_path.is_none()
            && self.detach_error.is_none()
        {
            let source = self.detach_source.clone().unwrap();
            let anchor = self.text_anchor;
            let revision = self.source_revision;
            let (sender, receiver) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            self.detach_job = Some(DetachTextJob {
                receiver,
                revision,
                cancel: Arc::clone(&cancel),
            });
            std::thread::spawn(move || {
                let _ = sender.send(ordinary_text_path_cancellable(&source, anchor, &cancel));
            });
        }
        if let Some(job) = self.job.take() {
            match job.receiver.try_recv() {
                Ok(result) => {
                    if job.revision == self.source_revision && job.generation == self.generation {
                        match result {
                            Ok(layout) => {
                                self.preview_path =
                                    Some(self.object_placement.map_path(layout.path.clone()));
                                self.preview_local_path = Some(layout.path);
                                self.error = None;
                            }
                            Err(error) => {
                                self.preview_local_path = None;
                                self.preview_path = None;
                                self.error = Some(error);
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => self.job = Some(job),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("Text-on-path preview worker stopped unexpectedly".into());
                }
            }
        }
        if self.job.is_none()
            && self
                .dirty_since
                .is_some_and(|changed| changed.elapsed() >= PREVIEW_DEBOUNCE)
        {
            self.dirty_since = None;
            let revision = self.source_revision;
            let generation = self.generation;
            let text = self.text.clone();
            let guide = self.guide.clone();
            let options = self.options();
            let (sender, receiver) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            self.job = Some(TextPathJob {
                cancel: Arc::clone(&cancel),
                receiver,
                revision,
                generation,
            });
            std::thread::spawn(move || {
                let result = if text.monoline {
                    text::parse_single_line_font(&text.font_data)
                        .map_err(|error| error.to_string())
                        .and_then(|font| {
                            text_on_path::layout_text_on_path_cancellable(
                                PathTextFont::SingleLine(&font),
                                &text.content,
                                &guide,
                                options,
                                &cancel,
                            )
                            .map_err(|error| error.to_string())
                        })
                } else {
                    text_on_path::layout_text_on_path_cancellable(
                        PathTextFont::Outline {
                            bytes: &text.font_data,
                            face_index: text.face_index,
                        },
                        &text.content,
                        &guide,
                        options,
                        &cancel,
                    )
                    .map_err(|error| error.to_string())
                };
                let _ = sender.send(result);
            });
        }
        if self.job.is_some() || self.detach_job.is_some() || self.dirty_since.is_some() {
            ctx.request_repaint_after(Duration::from_millis(20));
        }
    }
}

impl Studio {
    pub(super) fn text_guide_eligible(&self, object: &crate::document::Object) -> bool {
        object.location == self.editing_location()
            && crate::commands::text_path::guide_candidate(&self.doc, object)
    }

    pub(super) fn open_text_path_editor(&mut self) {
        self.open_text_path_editor_with_intent(false);
    }

    pub(super) fn open_text_path_detach_editor(&mut self) {
        self.open_text_path_editor_with_intent(true);
    }

    pub(super) fn attached_text_selection_available(&self) -> bool {
        let ids = self.selected_ids();
        ids.len() == 1
            && self.doc.objects_at(self.editing_location()).any(|object| {
                object.id == ids[0]
                    && object.visible
                    && matches!(object.content_source, Some(ContentSource::TextOnPath(_)))
            })
    }

    fn open_text_path_editor_with_intent(&mut self, detach_intent: bool) {
        if !self.require_editable_selection() {
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        let selected: Vec<_> = self.selection.iter().copied().collect();
        if selected.iter().any(|id| {
            !self.doc.objects.iter().any(|object| {
                object.id == *id
                    && object.location == self.editing_location()
                    && self.doc.artwork_visible(object)
            })
        }) {
            self.notice =
                text_path_notice(self.preferences.display.language, "text_path.select_pair");
            return;
        }

        if selected.len() == 1 {
            let Some(object) = self
                .doc
                .objects
                .iter()
                .find(|object| object.id == selected[0])
            else {
                return;
            };
            let Some(ContentSource::TextOnPath(source)) = object.content_source.as_ref() else {
                self.notice = text_path_notice(
                    self.preferences.display.language,
                    if detach_intent {
                        "text_path.select_attached"
                    } else {
                        "text_path.select_pair"
                    },
                );
                return;
            };
            let object_id = object.id;
            let object_placement = object.placement;
            let object_origin = object.origin;
            let source = source.clone();
            self.begin_editor(EditorKind::TextPath);
            let mut editor = TextPathEditor::from_stored(
                object_id,
                self.revision,
                object_placement,
                object_origin,
                &source,
            );
            editor.detach_intent = detach_intent;
            if detach_intent {
                editor.dirty_since = None;
            }
            self.text_path_editor = Some(editor);
            self.set_tool(Tool::Select);
            return;
        }
        if selected.len() != 2 {
            self.notice = text_path_notice(
                self.preferences.display.language,
                if detach_intent {
                    "text_path.select_attached"
                } else {
                    "text_path.select_exactly"
                },
            );
            return;
        }
        if detach_intent {
            self.notice = text_path_notice(
                self.preferences.display.language,
                "text_path.select_attached",
            );
            return;
        }
        let objects: Vec<_> = selected
            .iter()
            .filter_map(|id| self.doc.objects.iter().find(|object| object.id == *id))
            .collect();
        let Some(text_object) = objects.iter().copied().find(|object| {
            matches!(
                object.content_source.as_ref(),
                Some(ContentSource::Text(_) | ContentSource::TextOnPath(_))
            )
        }) else {
            self.notice =
                text_path_notice(self.preferences.display.language, "text_path.select_text");
            return;
        };
        let Some(path_object) = objects
            .iter()
            .copied()
            .find(|object| object.id != text_object.id && self.text_guide_eligible(object))
        else {
            self.notice =
                text_path_notice(self.preferences.display.language, "text_path.select_guide");
            return;
        };
        let inverse = match text_object.placement.inverse() {
            Ok(inverse) => inverse,
            Err(error) => {
                self.fail_notice("text_path.notice.prepare_failed", error);
                return;
            }
        };
        let guide = inverse.map_path(path_object.path());
        let result = match text_object.content_source.as_ref().unwrap() {
            ContentSource::Text(text_source) => TextPathEditor::from_sources(
                text_object.id,
                self.revision,
                text_object.placement,
                text_source.clone(),
                guide,
                Some(text_object.id),
                Some(path_object.id),
            )
            .map(|mut editor| {
                editor.text_anchor = text_object.origin;
                editor
            }),
            ContentSource::TextOnPath(source) => TextPathEditor::from_refreshed_guide(
                text_object.id,
                self.revision,
                text_object.placement,
                source,
                guide,
                path_object.id,
                text_object.origin,
            ),
            _ => unreachable!(),
        };
        let editor = match result {
            Ok(editor) => editor,
            Err(error) => {
                if let Some(key) = text_path_error_key(&error) {
                    self.notice = text_path_notice(self.preferences.display.language, key);
                } else {
                    self.fail_notice("text_path.notice.prepare_failed", error);
                }
                return;
            }
        };
        self.begin_editor(EditorKind::TextPath);
        self.text_path_editor = Some(editor);
        self.set_tool(Tool::Select);
    }

    pub(super) fn text_path_preview_path(&self) -> Option<&BezPath> {
        self.text_path_editor
            .as_ref()
            .and_then(|editor| editor.preview_path.as_ref())
    }

    pub(super) fn text_path_editor_sidebar(&mut self, ctx: &egui::Context) {
        let Some(editor) = &mut self.text_path_editor else {
            return;
        };
        editor.font_session.initialize(
            self.preferences_path.with_file_name("stroke-fonts"),
            editor.current_font(),
        );
        let kind = if editor.text.monoline {
            TextKind::SingleLine
        } else {
            TextKind::Normal
        };
        if let Some(font) = editor.font_session.poll(kind) {
            editor.apply_font_selection(font);
        }
        if editor.font_session.working() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        editor.poll(ctx);
        let mut apply = false;
        let mut detach = false;
        let mut cancel = !editor.has_modal() && ctx.input(|input| input.key_pressed(Key::Escape));
        let tr = |key: &str| super::localization::text(ctx, key);
        let can_detach = self.doc.objects.iter().any(|object| {
            object.id == editor.object_id
                && matches!(object.content_source, Some(ContentSource::TextOnPath(_)))
        });
        super::ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            super::ui::header(ui, &tr("text_path.title"));
            let footer = super::editor_footer::EditorFooter::reserve(ui);
            let mut body = footer.body(ui);
            let ui = &mut body;
            let body_height = ui.available_height().max(0.);
            egui::ScrollArea::vertical()
                .max_height(body_height)
                .show(ui, |ui| {
                    ui.add_space(6.0);
                    if editor.is_detach_intent() {
                        ui.label(tr("text_path.detach_intent_help"));
                        detach |= detach_controls(ui, ctx, editor);
                        ui.separator();
                    }
                    if !editor.is_detach_intent() {
                        ui.label(tr("text_editor.content"));
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut editor.text.content)
                                    .desired_width(f32::INFINITY),
                            )
                            .changed()
                        {
                            editor.mark_changed();
                        }
                        ui.horizontal_wrapped(|ui| {
                            ui.label(tr("text_editor.font"));
                            ui.strong(&editor.text.font_family);
                            if !editor.text.monoline {
                                ui.label(&editor.text.font_style);
                            }
                            if ui
                                .add_enabled(
                                    !editor.font_session.working(),
                                    egui::Button::new(tr("text_editor.browse")),
                                )
                                .clicked()
                            {
                                editor.open_font_browser();
                            }
                        });
                        if let Some(error) = &editor.font_session.error {
                            show_text_path_error(ui, "font_browser.scan_failed", error);
                        }
                        let mut changed = false;
                        egui::Grid::new("text-path-metrics")
                            .num_columns(2)
                            .spacing([8.0, 6.0])
                            .show(ui, |ui| {
                                ui.label(tr("text_editor.height"));
                                changed |= metric(ui, &mut editor.text.height_mm, 0.1..=10_000.0);
                                ui.end_row();
                                ui.label(tr("text_path.extra_spacing"));
                                changed |=
                                    metric(ui, &mut editor.extra_spacing_mm, -10_000.0..=10_000.0);
                                ui.end_row();
                                ui.label(tr("text_path.start_offset"));
                                changed |=
                                    metric(ui, &mut editor.start_offset_mm, -100_000.0..=100_000.0);
                                ui.end_row();
                                ui.label(tr("text_path.baseline_offset"));
                                changed |= metric(
                                    ui,
                                    &mut editor.baseline_offset_mm,
                                    -10_000.0..=10_000.0,
                                );
                                ui.end_row();
                            });
                        ui.label(tr("text_path.alignment"));
                        ui.horizontal_wrapped(|ui| {
                            changed |= ui
                                .radio_value(
                                    &mut editor.alignment,
                                    PathAlignment::Start,
                                    tr("text_path.start"),
                                )
                                .changed();
                            changed |= ui
                                .radio_value(
                                    &mut editor.alignment,
                                    PathAlignment::Center,
                                    tr("text_path.center"),
                                )
                                .changed();
                            changed |= ui
                                .radio_value(
                                    &mut editor.alignment,
                                    PathAlignment::End,
                                    tr("text_path.end"),
                                )
                                .changed();
                        });
                        changed |= ui
                            .checkbox(&mut editor.reverse_path, tr("text_path.reverse"))
                            .changed();
                        changed |= ui
                            .add_enabled(
                                !editor.text.monoline,
                                egui::Checkbox::new(
                                    &mut editor.use_kerning,
                                    super::localization::text(ui.ctx(), "text_path.kerning"),
                                ),
                            )
                            .on_disabled_hover_text(super::localization::text(
                                ui.ctx(),
                                "text_path.no_stroke_kerning",
                            ))
                            .changed();
                        changed |= ui
                            .checkbox(&mut editor.text.uppercase, tr("text_editor.uppercase"))
                            .changed();
                        if changed {
                            editor.mark_changed();
                        }
                        if editor.job.is_some() || editor.dirty_since.is_some() {
                            ui.horizontal_wrapped(|ui| {
                                ui.spinner();
                                ui.label(tr("text_editor.updating"));
                            });
                        }
                        if let Some(error) = &editor.error {
                            show_text_path_error(ui, "text_path.notice.prepare_failed", error);
                        }
                        ui.small(tr("text_path.snapshot_help"));
                        if can_detach {
                            ui.separator();
                            detach |= detach_controls(ui, ctx, editor);
                        }
                    }
                });
            let buttons = footer.actions(
                ui,
                !editor.is_detach_intent()
                    && editor.preview_local_path.is_some()
                    && editor.job.is_none()
                    && editor.dirty_since.is_none()
                    && !editor.font_session.busy()
                    && !editor.has_modal(),
            );
            cancel |= buttons.cancel;
            apply = buttons.apply;
        });
        let event = if let Some(browser) = editor.font_browser.as_mut() {
            browser.set_text(editor.text.content.clone());
            browser.show(ctx)
        } else {
            None
        };
        if let Some(event) = event {
            editor.handle_font_browser_event(event);
        }
        if cancel {
            self.text_path_editor = None;
            self.notice =
                text_path_notice(self.preferences.display.language, "text_path.cancelled");
        } else if detach {
            self.detach_text_from_path();
        } else if apply {
            self.apply_text_path_editor();
        }
    }

    fn apply_text_path_editor(&mut self) {
        let Some(editor) = self.text_path_editor.take() else {
            return;
        };
        if editor.source_revision != self.revision {
            self.notice = text_path_notice(self.preferences.display.language, "text_path.stale");
            return;
        }
        let Some(path) = editor.preview_local_path else {
            if let Some(error) = editor.error.as_deref() {
                if let Some(key) = text_path_error_key(error) {
                    self.notice = text_path_notice(self.preferences.display.language, key);
                } else {
                    self.fail_notice("text_path.notice.prepare_failed", error.to_owned());
                }
            } else {
                self.notice =
                    text_path_notice(self.preferences.display.language, "text_path.wait_preview");
            }
            self.text_path_editor = Some(editor);
            return;
        };
        let before = self.doc.clone();
        let source = ContentSource::TextOnPath(Box::new(TextOnPathSource {
            text: editor.text,
            path_ops: editor.guide_ops,
            path_origin: editor.guide_origin,
            path_size: editor.guide_size,
            source_text_id: editor.source_text_id,
            source_path_id: editor.source_path_id,
            text_anchor: Some(editor.text_anchor),
            alignment: alignment_value(editor.alignment),
            start_offset_mm: editor.start_offset_mm,
            baseline_offset_mm: editor.baseline_offset_mm,
            extra_spacing_mm: editor.extra_spacing_mm,
            reverse_path: editor.reverse_path,
            use_kerning: editor.use_kerning,
            tolerance_mm: editor.tolerance_mm,
        }));
        match crate::commands::text_path::propose_generated(
            &self.doc,
            editor.object_id,
            source,
            path,
            &AtomicBool::new(false),
        ) {
            Ok(document) => self.doc = document,
            Err(error) => {
                self.fail_notice("text_path.notice.apply_failed", error);
                return;
            }
        }
        if self.commit_change(before) {
            self.selection.clear();
            self.selection.insert(editor.object_id);
            self.selected = Some(editor.object_id);
            self.notice = text_path_notice(self.preferences.display.language, "text_path.updated");
        }
    }

    fn detach_text_from_path(&mut self) {
        let Some(mut editor) = self.text_path_editor.take() else {
            return;
        };
        if editor.source_revision != self.revision {
            self.notice = text_path_notice(self.preferences.display.language, "text_path.stale");
            self.text_path_editor = Some(editor);
            return;
        }
        let Some(path) = editor.detach_local_path.take() else {
            if let Some(error) = editor.detach_error.as_deref() {
                if let Some(key) = text_path_error_key(error) {
                    self.notice = text_path_notice(self.preferences.display.language, key);
                } else {
                    self.fail_notice("text_path.notice.detach_failed", error.to_owned());
                }
            } else {
                self.notice =
                    text_path_notice(self.preferences.display.language, "text_path.wait_detach");
            }
            self.text_path_editor = Some(editor);
            return;
        };
        let Some(source) = editor.detach_source.clone() else {
            self.notice = text_path_notice(
                self.preferences.display.language,
                "text_path.detach_unavailable",
            );
            self.text_path_editor = Some(editor);
            return;
        };
        let before = self.doc.clone();
        match crate::commands::text_path::propose_generated(
            &self.doc,
            editor.object_id,
            ContentSource::Text(source),
            path,
            &AtomicBool::new(false),
        ) {
            Ok(document) => self.doc = document,
            Err(error) => {
                self.fail_notice("text_path.notice.detach_failed", error);
                self.text_path_editor = Some(editor);
                return;
            }
        }
        if self.commit_change(before) {
            self.selection.clear();
            self.selection.insert(editor.object_id);
            self.selected = Some(editor.object_id);
            self.notice = text_path_notice(self.preferences.display.language, "text_path.detached");
        }
    }
}

fn detach_controls(ui: &mut egui::Ui, ctx: &egui::Context, editor: &mut TextPathEditor) -> bool {
    let tr = |key: &str| super::localization::text(ctx, key);
    if editor.anchor_is_fallback {
        ui.colored_label(ui.visuals().warn_fg_color, tr("text_path.anchor_fallback"));
    }
    if editor.detach_job.is_some() {
        ui.horizontal_wrapped(|ui| {
            ui.spinner();
            ui.small(tr("text_path.preparing_straight"));
        });
    } else if let Some(error) = &editor.detach_error {
        show_text_path_error(ui, "text_path.notice.detach_failed", error);
        if ui.button(tr("text_path.retry_detach")).clicked() {
            editor.detach_error = None;
        }
    } else {
        ui.small(tr("text_path.detach_help"));
    }
    ui.add_enabled(
        editor.detach_local_path.is_some()
            && editor.detach_job.is_none()
            && editor.detach_error.is_none(),
        egui::Button::new(tr("text_path.detach")),
    )
    .clicked()
}

#[cfg(test)]
fn ordinary_text_path(source: &TextSource, anchor: [f64; 2]) -> Result<BezPath, String> {
    ordinary_text_path_cancellable(source, anchor, &AtomicBool::new(false))
}
fn ordinary_text_path_cancellable(
    source: &TextSource,
    anchor: [f64; 2],
    cancel: &AtomicBool,
) -> Result<BezPath, String> {
    let mut source = source.clone();
    source.bend_angle_degrees = 0.;
    let layout = crate::commands::text::layout(&source, cancel)?;
    Ok(crate::commands::text::place_layout(&layout, anchor))
}

fn text_path_notice(preference: crate::preferences::LanguagePreference, key: &str) -> String {
    super::localization::text_for(super::localization::locale_for_preference(preference), key)
}

fn show_text_path_error(ui: &mut egui::Ui, summary_key: &str, error: &str) {
    if let Some(key) = text_path_error_key(error) {
        ui.colored_label(
            ui.visuals().error_fg_color,
            super::localization::text(ui.ctx(), key),
        );
    } else {
        super::form_controls::error_details(ui, summary_key, error);
    }
}

fn text_path_error_key(error: &str) -> Option<&'static str> {
    match error {
        "Straight-text preparation stopped unexpectedly" => Some("text_path.detach_worker_error"),
        "Text-on-path preview worker stopped unexpectedly" => {
            Some("text_path.preview_worker_error")
        }
        "Text on path requires one nondegenerate guide" => Some("text_path.invalid_guide"),
        _ => None,
    }
}

fn metric(ui: &mut egui::Ui, value: &mut f64, range: std::ops::RangeInclusive<f64>) -> bool {
    ui.add(
        crate::app::numeric_stepper::DragValue::new(value)
            .range(range)
            .clamp_existing_to_range(false)
            .fixed_decimals(super::ui::decimal_places(ui.ctx()))
            .suffix(" mm"),
    )
    .changed()
}

fn alignment(value: u8) -> PathAlignment {
    match value {
        1 => PathAlignment::Center,
        2 => PathAlignment::End,
        _ => PathAlignment::Start,
    }
}

fn alignment_value(value: PathAlignment) -> u8 {
    match value {
        PathAlignment::Start => 0,
        PathAlignment::Center => 1,
        PathAlignment::End => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROBOTO: &[u8] = include_bytes!("../../assets/fonts/text/Roboto-Regular.ttf");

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

    #[test]
    fn attached_custom_stroke_font_survives_idle_sidebar_render() {
        let (mut studio, _, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        let editor = studio.text_path_editor.as_mut().unwrap();
        let font = BundledSingleLineFont::Sans;
        let bytes = String::from_utf8(font.bytes().to_vec())
            .unwrap()
            .replace(font.family(), "Custom retained stroke")
            .into_bytes();
        editor.text.monoline = true;
        editor.text.font_family = "Custom retained stroke".into();
        editor.text.font_data = Arc::new(bytes);
        let before_text = editor.text.clone();
        let before_document = studio.doc.clone();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            studio.text_path_editor_sidebar(ctx)
        });
        assert_eq!(studio.text_path_editor.as_ref().unwrap().text, before_text);
        assert_eq!(studio.doc, before_document);
        assert!(studio.history.undo.is_empty());
    }

    #[test]
    fn attached_browser_selection_changes_only_font_draft_and_invalidates_preview() {
        let (mut studio, _, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        let before_document = studio.doc.clone();
        let editor = studio.text_path_editor.as_mut().unwrap();
        set_ready_preview(editor);
        let guide = editor.guide.clone();
        let placement = editor.object_placement;
        let anchor = editor.text_anchor;
        let generation = editor.generation;
        let bold = Arc::new(include_bytes!("../../assets/fonts/text/Roboto-Bold.ttf").to_vec());
        editor.handle_font_browser_event(FontBrowserEvent::Selected(SelectedFont::Outline {
            family: "Roboto".into(),
            style_name: "Bold".into(),
            weight: 700,
            italic: false,
            bytes: Arc::clone(&bold),
            face_index: 0,
        }));
        assert!(Arc::ptr_eq(&editor.text.font_data, &bold));
        assert_eq!(editor.text.font_weight, 700);
        assert_eq!(editor.guide, guide);
        assert_eq!(editor.object_placement, placement);
        assert_eq!(editor.text_anchor, anchor);
        assert_eq!(editor.generation, generation + 1);
        assert!(editor.preview_local_path.is_none());
        let selected = editor.text.clone();
        editor.handle_font_browser_event(FontBrowserEvent::Cancelled);
        assert_eq!(editor.text, selected);
        assert_eq!(editor.generation, generation + 1);
        assert_eq!(studio.doc, before_document);
        assert!(studio.history.undo.is_empty());
    }

    #[test]
    fn attached_font_browser_escape_preserves_editor_until_second_escape() {
        let (mut studio, _, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        let before_document = studio.doc.clone();
        let editor = studio.text_path_editor.as_mut().unwrap();
        let before_text = editor.text.clone();
        editor.open_font_browser();
        let ctx = egui::Context::default();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            studio.text_path_editor_sidebar(ctx)
        });
        assert!(studio.text_path_editor.as_ref().unwrap().has_modal());
        for first in [true, false] {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let _ = ctx.run(input, |ctx| {
                studio.shortcuts(ctx);
                studio.text_path_editor_sidebar(ctx);
            });
            assert_eq!(studio.text_path_editor.is_some(), first);
            if let Some(editor) = &studio.text_path_editor {
                assert!(!editor.has_modal());
                assert_eq!(editor.text, before_text);
            }
        }
        assert_eq!(studio.doc, before_document);
        assert!(studio.history.undo.is_empty());
    }

    #[test]
    #[ignore = "Explicit synthetic attached-font native fixture"]
    fn write_attached_font_native_fixture() {
        let destination = std::env::var("SPARKLINE_ATTACHED_FONT_FIXTURE")
            .expect("explicit synthetic fixture path");
        let path = std::path::Path::new(&destination);
        assert!(!path.exists(), "do not overwrite an existing fixture");
        let (mut studio, _, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        set_ready_preview(studio.text_path_editor.as_mut().unwrap());
        studio.apply_text_path_editor();
        assert!(studio
            .doc
            .objects
            .iter()
            .any(|object| matches!(object.content_source, Some(ContentSource::TextOnPath(_)))));
        crate::project_storage::save(
            &studio.doc,
            path,
            None,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
    }

    fn studio_with_text_and_guide() -> (Studio, u64, u64) {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        let text_id = studio
            .doc
            .add("Text", Geometry::Rectangle, [10.0, 10.0], [20.0, 10.0]);
        let text = studio
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == text_id)
            .unwrap();
        text.content_source = Some(ContentSource::Text(text_source("Caffè")));
        text.placement = AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 180.0, 25.0]).unwrap();
        let guide_id = studio.doc.add(
            "Guide",
            Geometry::Path {
                ops: vec![
                    Op::M([0.0, 0.0]),
                    Op::C([0.3, -0.4], [0.7, 0.4], [1.0, 0.0]),
                ],
            },
            [10.0, 40.0],
            [180.0, 80.0],
        );
        studio.selection = [text_id, guide_id].into_iter().collect();
        studio.selected = Some(text_id);
        (studio, text_id, guide_id)
    }

    fn set_ready_preview(editor: &mut TextPathEditor) {
        let layout = text_on_path::layout_text_on_path(
            PathTextFont::Outline {
                bytes: &editor.text.font_data,
                face_index: editor.text.face_index,
            },
            &editor.text.content,
            &editor.guide,
            editor.options(),
        )
        .unwrap();
        editor.preview_path = Some(editor.object_placement.map_path(layout.path.clone()));
        editor.preview_local_path = Some(layout.path);
        editor.dirty_since = None;
        editor.job = None;
        editor.error = None;
    }

    fn set_ready_detach(editor: &mut TextPathEditor) {
        let source = editor.detach_source.as_ref().unwrap();
        editor.detach_local_path = Some(ordinary_text_path(source, editor.text_anchor).unwrap());
        editor.detach_job = None;
        editor.detach_error = None;
    }

    #[test]
    fn text_guide_rejects_text_images_references_and_foreign_context() {
        for invalid in 0..4 {
            let (mut studio, text_id, guide_id) = studio_with_text_and_guide();
            let text_source = studio
                .doc
                .objects
                .iter()
                .find(|o| o.id == text_id)
                .unwrap()
                .content_source
                .clone();
            let guide = studio
                .doc
                .objects
                .iter_mut()
                .find(|o| o.id == guide_id)
                .unwrap();
            match invalid {
                0 => guide.content_source = text_source,
                1 => {
                    guide.geometry = Geometry::Image {
                        width: 1,
                        height: 1,
                        rgba: Arc::new(vec![0, 0, 0, 255]),
                    }
                }
                2 => guide.visible = false,
                _ => {
                    guide.processing_policy =
                        crate::document::ArtworkProcessingPolicy::ReferenceOnly;
                    guide.processing_assigned = false;
                }
            }
            let guide = studio
                .doc
                .objects
                .iter()
                .find(|o| o.id == guide_id)
                .unwrap();
            // ReferenceOnly only represents a point when its geometry is a move.
            if invalid == 3 {
                studio
                    .doc
                    .objects
                    .iter_mut()
                    .find(|o| o.id == guide_id)
                    .unwrap()
                    .geometry = Geometry::Path {
                    ops: vec![Op::M([0., 0.])],
                };
            } else {
                assert!(!studio.text_guide_eligible(guide));
            }
            studio.selection = [text_id, guide_id].into_iter().collect();
            studio.selected = Some(text_id);
            let before = studio.doc.clone();
            studio.open_text_path_editor();
            assert!(studio.text_path_editor.is_none());
            assert_eq!(studio.doc, before);
            assert!(studio.history.undo.is_empty());
        }
    }

    #[test]
    fn snapshot_roundtrip_preserves_cubic_guide() {
        let mut path = BezPath::new();
        path.move_to((10.0, 20.0));
        path.curve_to((30.0, -5.0), (60.0, 80.0), (90.0, 20.0));
        let snapshot = snapshot_path(&path).unwrap();
        let restored = Geometry::Path { ops: snapshot.ops }.path(snapshot.origin, snapshot.size);
        assert_eq!(restored.elements(), path.elements());
    }

    #[test]
    fn generic_edit_text_reopens_attached_editor_without_mutating_document() {
        let (mut studio, text_id, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        set_ready_preview(studio.text_path_editor.as_mut().unwrap());
        studio.apply_text_path_editor();
        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        let before = serde_json::to_value(&studio.doc).unwrap();
        let undo = studio.history.undo.len();
        studio.open_text_editor(true);
        assert!(studio.text_path_editor.is_some());
        assert!(studio.text_editor.is_none());
        assert_eq!(serde_json::to_value(&studio.doc).unwrap(), before);
        assert_eq!(studio.history.undo.len(), undo);
    }

    #[test]
    fn alignment_storage_is_stable() {
        for value in [
            PathAlignment::Start,
            PathAlignment::Center,
            PathAlignment::End,
        ] {
            assert_eq!(alignment(alignment_value(value)), value);
        }
    }

    #[test]
    fn apply_reopen_and_undo_preserve_pose_text_bytes_and_guide() {
        let (mut studio, text_id, guide_id) = studio_with_text_and_guide();
        let before = studio.doc.clone();
        let pose = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == text_id)
            .unwrap()
            .placement;
        let guide_before = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == guide_id)
            .unwrap()
            .clone();

        studio.open_text_path_editor();
        let editor = studio.text_path_editor.as_mut().unwrap();
        set_ready_preview(editor);
        studio.apply_text_path_editor();

        let result = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == text_id)
            .unwrap();
        assert_eq!(result.placement, pose);
        let ContentSource::TextOnPath(source) = result.content_source.as_ref().unwrap() else {
            panic!("expected text-on-path metadata")
        };
        assert_eq!(source.text.content, "Caffè");
        assert_eq!(source.text.font_data.as_slice(), ROBOTO);
        assert_eq!(source.source_path_id, Some(guide_id));
        assert_eq!(
            studio
                .doc
                .objects
                .iter()
                .find(|object| object.id == guide_id)
                .unwrap(),
            &guide_before
        );

        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        studio.open_text_path_editor();
        let reopened = studio.text_path_editor.as_ref().unwrap();
        assert_eq!(reopened.text.content, "Caffè");
        assert_eq!(reopened.object_placement, pose);

        studio.undo_action();
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn cancel_and_stale_apply_leave_document_unchanged() {
        let (mut studio, _, _) = studio_with_text_and_guide();
        let before = studio.doc.clone();
        studio.open_text_path_editor();
        studio.text_path_editor = None;
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());

        studio.open_text_path_editor();
        set_ready_preview(studio.text_path_editor.as_mut().unwrap());
        studio.revision += 1;
        studio.apply_text_path_editor();
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
    }

    #[test]
    fn unexpected_preview_failure_has_bilingual_recovery_without_publication() {
        for (language, expected) in [
            (
                crate::preferences::LanguagePreference::English,
                "Text on path could not be prepared",
            ),
            (
                crate::preferences::LanguagePreference::Italian,
                "Impossibile preparare il testo su tracciato",
            ),
        ] {
            let (mut studio, _, _) = studio_with_text_and_guide();
            studio.preferences.display.language = language;
            studio.open_text_path_editor();
            let editor = studio.text_path_editor.as_mut().unwrap();
            editor.job = None;
            editor.preview_local_path = None;
            editor.error = Some("font /tmp/Caffè.otf: invalid contour 42".into());
            let before = studio.doc.clone();

            studio.apply_text_path_editor();

            assert_eq!(studio.notice, expected);
            assert!(studio.has_notice_details());
            assert_eq!(studio.doc, before);
            assert!(studio.history.undo.is_empty());
            assert!(studio.text_path_editor.is_some());
        }
    }

    #[test]
    fn detach_entry_requires_one_attached_text_and_opening_is_non_mutating() {
        let (mut studio, text_id, guide_id) = studio_with_text_and_guide();
        let ordinary = studio.doc.clone();
        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        assert!(!studio.attached_text_selection_available());
        studio.open_text_path_detach_editor();
        assert!(studio.text_path_editor.is_none());
        assert_eq!(studio.doc, ordinary);
        assert!(studio.history.undo.is_empty());

        studio.selection = [text_id, guide_id].into_iter().collect();
        studio.open_text_path_editor();
        set_ready_preview(studio.text_path_editor.as_mut().unwrap());
        studio.apply_text_path_editor();
        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        let attached = studio.doc.clone();
        let undo_count = studio.history.undo.len();
        assert!(studio.attached_text_selection_available());
        studio.open_text_path_detach_editor();
        let editor = studio.text_path_editor.as_ref().unwrap();
        assert!(editor.detach_intent);
        assert!(editor.dirty_since.is_none());
        assert!(editor.job.is_none());
        assert_eq!(studio.doc, attached);
        assert_eq!(studio.history.undo.len(), undo_count);
    }

    #[test]
    fn detach_entry_ready_result_waits_for_explicit_adoption_and_uses_one_undo() {
        let (mut studio, text_id, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        set_ready_preview(studio.text_path_editor.as_mut().unwrap());
        studio.apply_text_path_editor();
        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        studio.open_text_path_detach_editor();
        let attached = studio.doc.clone();
        let undo_count = studio.history.undo.len();

        set_ready_detach(studio.text_path_editor.as_mut().unwrap());
        assert_eq!(studio.doc, attached);
        assert_eq!(studio.history.undo.len(), undo_count);
        studio.detach_text_from_path();
        assert!(matches!(
            studio
                .doc
                .objects
                .iter()
                .find(|object| object.id == text_id)
                .and_then(|object| object.content_source.as_ref()),
            Some(ContentSource::Text(_))
        ));
        assert_eq!(studio.history.undo.len(), undo_count + 1);
        studio.undo_action();
        assert_eq!(studio.doc, attached);
    }

    #[test]
    fn cancelling_detach_entry_discards_ready_result_without_history() {
        let (mut studio, text_id, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        set_ready_preview(studio.text_path_editor.as_mut().unwrap());
        studio.apply_text_path_editor();
        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        studio.open_text_path_detach_editor();
        set_ready_detach(studio.text_path_editor.as_mut().unwrap());
        let before = studio.doc.clone();
        let undo_count = studio.history.undo.len();
        studio.text_path_editor = None;
        assert_eq!(studio.doc, before);
        assert_eq!(studio.history.undo.len(), undo_count);
    }

    #[test]
    fn attached_text_and_guide_refresh_recaptures_guide_and_preserves_options() {
        let (mut studio, text_id, guide_id) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        {
            let editor = studio.text_path_editor.as_mut().unwrap();
            editor.alignment = PathAlignment::End;
            editor.start_offset_mm = 2.5;
            editor.baseline_offset_mm = -1.25;
            editor.extra_spacing_mm = 0.4;
            editor.reverse_path = true;
            editor.use_kerning = false;
            set_ready_preview(editor);
        }
        studio.apply_text_path_editor();
        let original_snapshot = match studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == text_id)
            .unwrap()
            .content_source
            .as_ref()
            .unwrap()
        {
            ContentSource::TextOnPath(source) => (
                source.path_ops.clone(),
                source.path_origin,
                source.path_size,
                source.text_anchor,
            ),
            _ => panic!("expected text-on-path metadata"),
        };

        let guide = studio
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == guide_id)
            .unwrap();
        guide.origin = [35.0, 55.0];
        guide.size = [210.0, 95.0];
        studio.revision += 1;
        studio.selection = [text_id, guide_id].into_iter().collect();
        studio.selected = Some(text_id);
        studio.open_text_path_editor();

        let editor = studio.text_path_editor.as_mut().unwrap();
        assert_eq!(editor.alignment, PathAlignment::End);
        assert_eq!(editor.start_offset_mm, 2.5);
        assert_eq!(editor.baseline_offset_mm, -1.25);
        assert_eq!(editor.extra_spacing_mm, 0.4);
        assert!(editor.reverse_path);
        assert!(!editor.use_kerning);
        assert_ne!(
            (&editor.guide_ops, editor.guide_origin, editor.guide_size),
            (
                &original_snapshot.0,
                original_snapshot.1,
                original_snapshot.2
            )
        );
        assert_eq!(editor.text_anchor, [10.0, 10.0]);
        assert!(!editor.anchor_is_fallback);
        set_ready_preview(editor);
        studio.apply_text_path_editor();

        let object = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == text_id)
            .unwrap();
        let ContentSource::TextOnPath(source) = object.content_source.as_ref().unwrap() else {
            panic!("expected refreshed text-on-path metadata")
        };
        assert_eq!(source.source_path_id, Some(guide_id));
        assert_eq!(source.text_anchor, Some([10.0, 10.0]));
        assert_eq!(original_snapshot.3, Some([10.0, 10.0]));
        assert_ne!(
            (&source.path_ops, source.path_origin, source.path_size),
            (
                &original_snapshot.0,
                original_snapshot.1,
                original_snapshot.2
            )
        );
        assert_eq!(source.alignment, 2);
        assert_eq!(source.start_offset_mm, 2.5);
        assert_eq!(source.baseline_offset_mm, -1.25);
        assert_eq!(source.extra_spacing_mm, 0.4);
        assert!(source.reverse_path);
        assert!(!source.use_kerning);
    }

    #[test]
    fn attached_text_options_storage_roundtrip_retains_font_anchor_and_snapshot() {
        let (mut studio, _, _) = studio_with_text_and_guide();
        studio.doc.pages[0].size = [260., 170.];
        studio.open_text_path_editor();
        let editor = studio.text_path_editor.as_mut().unwrap();
        editor.alignment = PathAlignment::Center;
        editor.start_offset_mm = -10.;
        editor.use_kerning = false;
        set_ready_preview(editor);
        studio.apply_text_path_editor();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("attached.spark");
        let cancel = std::sync::atomic::AtomicBool::new(false);
        crate::project_storage::save(&studio.doc, &path, None, &cancel).unwrap();
        let loaded = crate::project_storage::load(&path, &cancel).unwrap();
        assert_eq!(loaded.document.objects, studio.doc.objects);
        assert_eq!(loaded.document.version, crate::document::CURRENT_VERSION);
        if let Ok(target) = std::env::var("SPARKLINE_TEXT_PATH_FIXTURE") {
            std::fs::copy(path, target).unwrap();
        }
    }

    #[test]
    fn detach_rebuilds_straight_semantic_text_and_one_undo_restores_attachment() {
        let (mut studio, text_id, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        {
            let editor = studio.text_path_editor.as_mut().unwrap();
            editor.text.bend_angle_degrees = 45.0;
            set_ready_preview(editor);
        }
        studio.apply_text_path_editor();
        let attached = studio.doc.clone();
        let attached_object = attached
            .objects
            .iter()
            .find(|object| object.id == text_id)
            .unwrap();
        let pose = attached_object.placement;
        let original_local_anchor = [10.0, 10.0];
        let original_world_anchor = pose.map_point(kurbo::Point::new(
            original_local_anchor[0],
            original_local_anchor[1],
        ));
        let layer_id = attached_object.layer_id;
        let curved_path = attached_object.local_path();
        let undo_count = studio.history.undo.len();

        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        studio.open_text_path_editor();
        set_ready_detach(studio.text_path_editor.as_mut().unwrap());
        studio.detach_text_from_path();

        let detached = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == text_id)
            .unwrap();
        assert_eq!(detached.placement, pose);
        assert_eq!(detached.layer_id, layer_id);
        let detached_bounds = detached.local_bounds();
        assert!((detached_bounds.x0 - original_local_anchor[0]).abs() < 1e-8);
        assert!((detached_bounds.y0 - original_local_anchor[1]).abs() < 1e-8);
        let detached_world_anchor = detached
            .placement
            .map_point(kurbo::Point::new(detached_bounds.x0, detached_bounds.y0));
        assert!((detached_world_anchor.x - original_world_anchor.x).abs() < 1e-8);
        assert!((detached_world_anchor.y - original_world_anchor.y).abs() < 1e-8);
        assert_ne!(detached.local_path().elements(), curved_path.elements());
        let ContentSource::Text(source) = detached.content_source.as_ref().unwrap() else {
            panic!("expected ordinary semantic text")
        };
        assert_eq!(source.content, "Caffè");
        assert_eq!(source.font_data.as_slice(), ROBOTO);
        assert_eq!(source.bend_angle_degrees, 0.0);
        assert_eq!(studio.history.undo.len(), undo_count + 1);

        studio.undo_action();
        assert_eq!(studio.doc, attached);
    }

    #[test]
    fn stale_detach_leaves_document_unchanged() {
        let (mut studio, text_id, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        set_ready_preview(studio.text_path_editor.as_mut().unwrap());
        studio.apply_text_path_editor();
        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        studio.open_text_path_editor();
        set_ready_detach(studio.text_path_editor.as_mut().unwrap());
        let before = studio.doc.clone();
        let undo_count = studio.history.undo.len();
        studio.revision += 1;
        studio.detach_text_from_path();
        assert_eq!(studio.doc, before);
        assert_eq!(studio.history.undo.len(), undo_count);
    }

    #[test]
    fn detach_uses_saved_source_not_unconfirmed_editor_changes() {
        let (mut studio, text_id, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        set_ready_preview(studio.text_path_editor.as_mut().unwrap());
        studio.apply_text_path_editor();
        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        studio.open_text_path_editor();
        let editor = studio.text_path_editor.as_mut().unwrap();
        editor.text.content = "Unconfirmed".into();
        set_ready_detach(editor);
        studio.detach_text_from_path();

        let object = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == text_id)
            .unwrap();
        let ContentSource::Text(source) = object.content_source.as_ref().unwrap() else {
            panic!("expected ordinary semantic text")
        };
        assert_eq!(source.content, "Caffè");
    }

    #[test]
    fn detach_without_ready_background_proposal_is_non_mutating_and_recoverable() {
        let (mut studio, text_id, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        set_ready_preview(studio.text_path_editor.as_mut().unwrap());
        studio.apply_text_path_editor();
        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        studio.open_text_path_editor();
        let before = studio.doc.clone();
        let undo_count = studio.history.undo.len();
        studio.detach_text_from_path();
        assert_eq!(studio.doc, before);
        assert_eq!(studio.history.undo.len(), undo_count);
        assert!(studio.text_path_editor.is_some());
    }

    #[test]
    fn cancelling_attached_editor_discards_ready_detach_proposal() {
        let (mut studio, text_id, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        set_ready_preview(studio.text_path_editor.as_mut().unwrap());
        studio.apply_text_path_editor();
        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        studio.open_text_path_editor();
        set_ready_detach(studio.text_path_editor.as_mut().unwrap());
        let before = studio.doc.clone();
        let undo_count = studio.history.undo.len();

        studio.text_path_editor = None;

        assert_eq!(studio.doc, before);
        assert_eq!(studio.history.undo.len(), undo_count);
    }

    #[test]
    fn ordinary_monoline_detach_proposal_uses_stored_font() {
        let font = BundledSingleLineFont::Sans;
        let mut source = text_source("ABC");
        source.font_family = font.family().into();
        source.font_data = std::sync::Arc::new(font.bytes().to_vec());
        source.face_index = 0;
        source.monoline = true;
        let path = ordinary_text_path(&source, [23.0, 41.0]).unwrap();
        assert!(!path.elements().is_empty());
        let bounds = path.bounding_box();
        assert!((bounds.x0 - 23.0).abs() < 1e-8);
        assert!((bounds.y0 - 41.0).abs() < 1e-8);
    }

    #[test]
    fn missing_legacy_anchor_falls_back_to_current_attached_origin() {
        let (mut studio, text_id, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        set_ready_preview(studio.text_path_editor.as_mut().unwrap());
        studio.apply_text_path_editor();
        let object = studio
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == text_id)
            .unwrap();
        let fallback_anchor = object.origin;
        let Some(ContentSource::TextOnPath(source)) = object.content_source.as_mut() else {
            panic!("expected attached text")
        };
        source.text_anchor = None;
        studio.revision += 1;
        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        studio.open_text_path_editor();
        let editor = studio.text_path_editor.as_mut().unwrap();
        assert_eq!(editor.text_anchor, fallback_anchor);
        assert!(editor.anchor_is_fallback);
        set_ready_detach(editor);
        studio.detach_text_from_path();
        let detached = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == text_id)
            .unwrap();
        let bounds = detached.local_bounds();
        assert!((bounds.x0 - fallback_anchor[0]).abs() < 1e-8);
        assert!((bounds.y0 - fallback_anchor[1]).abs() < 1e-8);
    }

    #[test]
    fn completed_detach_worker_only_prepares_draft() {
        let (mut studio, text_id, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        set_ready_preview(studio.text_path_editor.as_mut().unwrap());
        studio.apply_text_path_editor();
        studio.selection = [text_id].into_iter().collect();
        studio.selected = Some(text_id);
        studio.open_text_path_editor();
        let before = studio.doc.clone();
        let editor = studio.text_path_editor.as_mut().unwrap();
        let source = editor.detach_source.clone().unwrap();
        let proposal = ordinary_text_path(&source, editor.text_anchor).unwrap();
        let (sender, receiver) = mpsc::channel();
        sender.send(Ok(proposal)).unwrap();
        editor.detach_job = Some(DetachTextJob {
            cancel: Arc::new(AtomicBool::new(false)),
            receiver,
            revision: editor.source_revision,
        });
        editor.poll(&egui::Context::default());
        assert!(editor.detach_local_path.is_some());
        assert_eq!(studio.doc, before);
    }

    #[test]
    fn text_path_presentation_keys_resolve_in_italian() {
        use crate::preferences::LanguagePreference;

        assert_eq!(
            text_path_notice(LanguagePreference::Italian, "text_path.title"),
            "Testo su percorso"
        );
        assert_eq!(
            text_path_notice(
                LanguagePreference::Italian,
                text_path_error_key("Text-on-path preview worker stopped unexpectedly").unwrap(),
            ),
            "La preparazione dell'anteprima del testo su percorso si è interrotta in modo imprevisto"
        );
    }
    #[test]
    fn superseded_and_closed_text_path_workers_receive_cancellation() {
        let (mut studio, _, _) = studio_with_text_and_guide();
        studio.open_text_path_editor();
        let editor = studio.text_path_editor.as_mut().unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let (_sender, receiver) = mpsc::channel();
        editor.job = Some(TextPathJob {
            cancel: Arc::clone(&cancel),
            receiver,
            revision: editor.source_revision,
            generation: editor.generation,
        });
        editor.mark_changed();
        assert!(cancel.load(Ordering::Acquire));
        assert!(
            editor.job.is_some(),
            "Retain the running slot until its cancelled result is drained"
        );
        let detach_cancel = Arc::new(AtomicBool::new(false));
        let (_sender, receiver) = mpsc::channel();
        editor.detach_job = Some(DetachTextJob {
            cancel: Arc::clone(&detach_cancel),
            receiver,
            revision: editor.source_revision,
        });
        studio.text_path_editor = None;
        assert!(detach_cancel.load(Ordering::Acquire));
    }
}
