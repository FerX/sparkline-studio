mod samples;
mod stroke_samples;

use super::localization::{text as tr, text_with};
use crate::{
    font_catalog::{CatalogError, FontCatalog, FontId, ScanReport},
    text::{
        layout_outline, layout_single_line, parse_single_line_font, BundledSingleLineFont,
        SingleLineOptions, TextOptions,
    },
};
use eframe::egui::{self, Color32, Id, Pos2, Rect, Sense, Stroke, Vec2};
use kurbo::{BezPath, PathEl, Shape};
use std::{
    ops::Range,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

const FILTER_DEBOUNCE: Duration = Duration::from_millis(180);
const MAX_SINGLE_LINE_BYTES: u64 = crate::font_catalog::stroke_library::MAX_BYTES as u64;
use crate::font_catalog::stroke_library::StrokeEntry as SingleLineEntry;
#[cfg(test)]
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BrowserTab {
    Normal,
    SingleLine,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BrowserSelection {
    Outline(FontId),
    SingleLine(usize),
}

#[derive(Clone, Debug)]
pub(super) enum SelectedFont {
    Outline {
        family: String,
        style_name: String,
        weight: u16,
        italic: bool,
        bytes: Arc<Vec<u8>>,
        face_index: u32,
    },
    SingleLine {
        family: String,
        bytes: Arc<Vec<u8>>,
    },
}

#[derive(Clone, Debug)]
pub(super) enum FontBrowserEvent {
    Selected(SelectedFont),
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OutlineRow {
    entry_index: usize,
    id: FontId,
    missing_characters: Vec<char>,
    error: Option<String>,
}

impl OutlineRow {
    fn compatible(&self) -> bool {
        self.error.is_none() && self.missing_characters.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SingleLineRow {
    entry_index: usize,
    missing_characters: Vec<char>,
}

impl SingleLineRow {
    fn compatible(&self) -> bool {
        self.missing_characters.is_empty()
    }
}

struct FilterOutput {
    generation: u64,
    rows: Vec<OutlineRow>,
    skipped_count: usize,
    skipped_detail: Option<String>,
}

struct PreviewOutput {
    generation: u64,
    selection: BrowserSelection,
    result: Result<PreviewResult, String>,
}

struct PreviewResult {
    path: BezPath,
    loaded_outline: Option<(FontId, Arc<Vec<u8>>, u32)>,
}

enum ImportResult {
    CurrentOutline(FontCatalog, FontId),
    CurrentSingleLine(SingleLineEntry),
}

struct ImportOutput {
    generation: u64,
    result: Result<ImportResult, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum BrowserDiagnostic {
    Warning {
        summary_key: &'static str,
        detail: String,
    },
    Error {
        summary_key: &'static str,
        detail: String,
    },
}

#[derive(Default)]
struct WorkerCancel(Arc<AtomicBool>);

impl WorkerCancel {
    fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    fn cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

pub(super) struct FontBrowser {
    open: bool,
    current_text: String,
    preview_options: TextOptions,
    attached_comparison: bool,
    search: String,
    compatible_only: bool,
    tab: BrowserTab,
    catalog: Arc<FontCatalog>,
    single_line: Vec<SingleLineEntry>,
    selected: Option<BrowserSelection>,
    reveal_current: bool,
    preview: Option<BezPath>,
    preview_error: Option<String>,
    preview_face: Option<(FontId, Arc<Vec<u8>>, u32)>,
    diagnostic: Option<BrowserDiagnostic>,
    scan_warning: Option<BrowserDiagnostic>,
    scan_rx: Option<mpsc::Receiver<Result<ScanReport, CatalogError>>>,
    scan_cancel: WorkerCancel,
    filter_rx: Option<mpsc::Receiver<FilterOutput>>,
    filter_cancel: WorkerCancel,
    filter_generation: u64,
    accepted_filter_generation: u64,
    current_preview_generation: Option<u64>,
    filter_dirty_since: Option<Instant>,
    outline_rows: Vec<OutlineRow>,
    outline_families: Vec<Vec<usize>>,
    family_choices: std::collections::HashMap<String, FontId>,
    samples: samples::Samples,
    stroke_samples: stroke_samples::Samples,
    single_line_rows: Vec<SingleLineRow>,
    preview_rx: Option<mpsc::Receiver<PreviewOutput>>,
    preview_cancel: WorkerCancel,
    preview_generation: u64,
    import_rx: Option<mpsc::Receiver<ImportOutput>>,
    import_cancel: WorkerCancel,
    import_generation: u64,
}

impl FontBrowser {
    pub(super) fn new(current_text: impl Into<String>) -> Result<Self, CatalogError> {
        let catalog = Arc::new(FontCatalog::bundled()?);
        let current_text = current_text.into();
        let single_line = bundled_single_line_entries();
        let scan_cancel = WorkerCancel::default();
        let scan_worker_cancel = Arc::clone(&scan_cancel.0);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = FontCatalog::installed_report(&scan_worker_cancel);
            if !scan_worker_cancel.load(Ordering::Acquire) {
                let _ = sender.send(result);
            }
        });
        let outline_rows: Vec<_> = catalog
            .filter(&current_text, true)?
            .into_iter()
            .enumerate()
            .map(|(entry_index, compatibility)| OutlineRow {
                entry_index,
                id: compatibility.id,
                missing_characters: compatibility.missing_characters,
                error: None,
            })
            .collect();
        let selected = outline_rows
            .first()
            .map(|row| BrowserSelection::Outline(row.id));
        let single_line_rows = build_single_line_rows(&single_line, &current_text, "", true);
        let mut browser = Self {
            open: true,
            current_text,
            preview_options: TextOptions::default(),
            attached_comparison: false,
            search: String::new(),
            compatible_only: true,
            tab: BrowserTab::Normal,
            catalog: Arc::clone(&catalog),
            single_line,
            selected,
            reveal_current: false,
            preview: None,
            preview_error: None,
            preview_face: None,
            diagnostic: None,
            scan_warning: None,
            scan_rx: Some(receiver),
            scan_cancel,
            filter_rx: None,
            filter_cancel: WorkerCancel::default(),
            filter_generation: 0,
            accepted_filter_generation: 0,
            current_preview_generation: None,
            filter_dirty_since: None,
            outline_families: group_families(&catalog, &outline_rows),
            family_choices: Default::default(),
            samples: Default::default(),
            stroke_samples: Default::default(),
            outline_rows,
            single_line_rows,
            preview_rx: None,
            preview_cancel: WorkerCancel::default(),
            preview_generation: 0,
            import_rx: None,
            import_cancel: WorkerCancel::default(),
            import_generation: 0,
        };
        browser.start_preview();
        Ok(browser)
    }

    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    pub(super) fn for_attached_text(mut self) -> Self {
        self.attached_comparison = true;
        self
    }

    pub(super) fn with_library(
        mut self,
        catalog: Arc<FontCatalog>,
        strokes: Vec<SingleLineEntry>,
    ) -> Self {
        self.scan_cancel.cancel();
        self.scan_rx = None;
        self.catalog = catalog;
        self.single_line = strokes;
        self.mark_filter_dirty();
        self.rebuild_single_line_rows();
        self
    }

    /// Files the caller's library left out, shown under the font list.
    pub(super) fn with_scan_warning(mut self, warning: Option<(&'static str, String)>) -> Self {
        if let Some((summary_key, detail)) = warning {
            self.scan_warning = Some(BrowserDiagnostic::Warning {
                summary_key,
                detail,
            });
        }
        self
    }

    pub(super) fn with_preview_options(mut self, options: TextOptions) -> Self {
        self.preview_options = options;
        self.start_preview();
        self
    }

    pub(super) fn with_current_font(mut self, font: SelectedFont) -> Self {
        self.cancel_preview();
        self.selected = None;
        self.configure_category(match &font {
            SelectedFont::Outline { .. } => BrowserTab::Normal,
            SelectedFont::SingleLine { .. } => BrowserTab::SingleLine,
        });
        self.reveal_current = true;
        self.cancel_import();
        self.import_generation = self.import_generation.wrapping_add(1);
        let generation = self.import_generation;
        self.import_cancel = WorkerCancel::default();
        let cancel = Arc::clone(&self.import_cancel.0);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let result = match font {
                SelectedFont::Outline {
                    bytes, face_index, ..
                } => FontCatalog::from_embedded(bytes, face_index, &cancel)
                    .map(|catalog| {
                        let id = catalog.entries()[0].id;
                        ImportResult::CurrentOutline(catalog, id)
                    })
                    .map_err(|error| error.to_string()),
                SelectedFont::SingleLine { family, bytes } => {
                    if bytes.len() as u64 > MAX_SINGLE_LINE_BYTES {
                        Err("Current single-line font exceeds the import limit".to_owned())
                    } else {
                        parse_single_line_font(&bytes)
                            .map(|parsed| {
                                ImportResult::CurrentSingleLine(SingleLineEntry {
                                    family,
                                    bytes,
                                    parsed: Arc::new(parsed),
                                })
                            })
                            .map_err(|error| error.to_string())
                    }
                }
            };
            if !cancel.load(Ordering::Acquire) {
                let _ = sender.send(ImportOutput { generation, result });
            }
        });
        self.import_rx = Some(receiver);
        self
    }

    pub(super) fn set_text(&mut self, text: impl Into<String>) {
        let text = text.into();
        if self.current_text != text {
            self.current_text = text;
            self.mark_filter_dirty();
            self.rebuild_single_line_rows();
        }
    }

    pub(super) fn show(&mut self, ctx: &egui::Context) -> Option<FontBrowserEvent> {
        self.poll_workers(ctx);
        self.start_filter_if_ready(ctx);
        let mut event = None;
        let response = egui::Modal::new(Id::new("sparkline-font-browser"))
            .frame(crate::app::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                let size = dialog_size(ctx.screen_rect().size());
                ui.set_min_size(size);
                ui.set_max_size(size);
                ui.heading(tr(ui.ctx(), "font_browser.title"));
                ui.add_space(4.);
                let footer = super::editor_footer::EditorFooter::reserve(ui);
                let mut body = footer.body(ui);
                let main_height = (body.available_height() - 92.0).max(210.0);
                let available_width = body.available_width();
                let list_width = (available_width - body.spacing().item_spacing.x) * 390.0 / 900.0;
                body.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(list_width, main_height),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_max_width(list_width);
                            self.list_column(ui);
                        },
                    );
                    ui.vertical(|ui| {
                        self.family_style_selector(ui);
                        let preview_height = (main_height - 90.0).max(170.0);
                        let (rect, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), preview_height),
                            Sense::hover(),
                        );
                        ui.painter().rect_stroke(
                            rect,
                            4.0,
                            Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color),
                            egui::StrokeKind::Inside,
                        );
                        if let Some(path) = &self.preview {
                            paint_preview(
                                ui.painter(),
                                rect.shrink(12.0),
                                path,
                                preview_ink(ui.visuals()),
                            );
                        } else if self.visible_preview_error().is_some() {
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                tr(ui.ctx(), "font_browser.preview_failed"),
                                egui::FontId::proportional(13.0),
                                ui.visuals().error_fg_color,
                            );
                        } else if self.preview_rx.is_some() {
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                tr(ui.ctx(), "font_browser.previewing"),
                                egui::FontId::proportional(13.0),
                                ui.visuals().weak_text_color(),
                            );
                        } else {
                            ui.painter().text(
                                rect.center(),
                                egui::Align2::CENTER_CENTER,
                                tr(ui.ctx(), "font_browser.select_preview"),
                                egui::FontId::proportional(13.0),
                                ui.visuals().weak_text_color(),
                            );
                        }
                        if let Some(path) = &self.preview {
                            let bounds = path.bounding_box();
                            ui.small(text_with(
                                ui.ctx(),
                                "font_browser.dimensions",
                                &[
                                    ("width", format!("{:.2}", bounds.width())),
                                    ("height", format!("{:.2}", bounds.height())),
                                ],
                            ));
                        }
                        ui.small(tr(
                            ui.ctx(),
                            if self.attached_comparison {
                                "font_browser.attached_help"
                            } else {
                                "font_browser.draft_help"
                            },
                        ));
                    });
                });
                self.show_feedback(&mut body);

                let can_use = self.can_use_selected();
                let actions = footer.actions_with_label(ui, can_use, "font_browser.use");
                if actions.apply {
                    match self.selected_font() {
                        Ok(selected) => event = Some(FontBrowserEvent::Selected(selected)),
                        Err(error) => self.preview_error = Some(error),
                    }
                }
                if actions.cancel {
                    event = Some(FontBrowserEvent::Cancelled);
                }
            });
        if response.should_close() && event.is_none() {
            event = Some(FontBrowserEvent::Cancelled);
        }
        if event.is_some() {
            self.open = false;
            self.cancel_workers();
        }
        event
    }

    /// Search and filter above the list; what the library left out below it.
    fn list_column(&mut self, ui: &mut egui::Ui) {
        if ui
            .add(
                egui::TextEdit::singleline(&mut self.search)
                    .hint_text(tr(ui.ctx(), "font_browser.search"))
                    .desired_width(f32::INFINITY),
            )
            .changed()
        {
            self.mark_filter_dirty();
            self.rebuild_single_line_rows();
        }
        if ui
            .checkbox(
                &mut self.compatible_only,
                tr(ui.ctx(), "font_browser.compatible"),
            )
            .changed()
        {
            self.mark_filter_dirty();
            self.rebuild_single_line_rows();
        }
        let id = ui.make_persistent_id("font-browser-scan-warning");
        let state =
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, false);
        let reserved = match &self.scan_warning {
            None => 0.,
            Some(_) if state.is_open() => 130.,
            Some(_) => 28.,
        };
        let height = (ui.available_height() - reserved).max(88.);
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), height),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_min_height(height);
                match self.tab {
                    BrowserTab::Normal => self.normal_rows(ui, height),
                    BrowserTab::SingleLine => self.single_line_rows(ui, height),
                }
            },
        );
        if let Some(diagnostic) = &self.scan_warning {
            state
                .show_header(ui, |ui| show_diagnostic_summary(ui, diagnostic))
                .body(|ui| {
                    let (_, detail, _) = diagnostic_parts(diagnostic);
                    egui::ScrollArea::vertical()
                        .id_salt("font-browser-scan-detail")
                        .max_height(90.)
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(detail).selectable(true).wrap());
                        });
                });
        }
    }

    fn normal_rows(&mut self, ui: &mut egui::Ui, height: f32) {
        if self.filter_rx.is_some() && self.outline_rows.is_empty() {
            ui.spinner();
            ui.label(tr(ui.ctx(), "font_browser.checking"));
        }
        let total = self.outline_families.len();
        let mut clicked = None;
        let mut visible_ids = Vec::new();
        let mut scroll = egui::ScrollArea::vertical();
        if let Some(offset) = self.current_row_offset(ui.spacing().item_spacing.y) {
            scroll = scroll.vertical_scroll_offset(offset);
        }
        scroll.id_salt("font-browser-outline-list")
            .auto_shrink([false, false])
            .max_height(height)
            .show_rows(ui, 88.0, total, |ui, visible| {
                for family_index in bounded_visible_range(total, visible) {
                    let Some(row_index) = self.family_row(family_index) else { continue; };
                    let row = &self.outline_rows[row_index];
                    let Some(entry) = self.catalog.entry(row.entry_index) else { continue; };
                    let selected = matches!(self.selected, Some(BrowserSelection::Outline(id))
                        if self.catalog.entries().iter().any(|face| face.id == id && face.family == entry.family));
                    let label = format!("{} · {}", entry.family, entry.style_name);
                    let (rect, response) = font_row(ui, &label, selected, row.compatible());
                    let visuals = ui.style().interact_selectable(&response, selected);
                    ui.painter().rect_filled(rect, 0.0, visuals.bg_fill);
                    let ink = visuals.text_color();
                    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                    painter.text(rect.left_top() + Vec2::new(10.0, 8.0),
                        egui::Align2::LEFT_TOP, label, egui::FontId::proportional(13.0), ink);
                    if row.compatible() {
                        visible_ids.push(row.id);
                        if let Some(texture) = self.samples.texture(row.id) {
                            let sample_rect = Rect::from_min_size(rect.left_top() + Vec2::new(8.0, 32.0),
                                Vec2::new(384.0, 30.0));
                            painter.image(texture.id(), sample_rect,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), ink);
                        }
                    } else {
                        let message = if row.error.is_some() {
                            tr(ui.ctx(), "font_browser.unavailable")
                        } else { missing_characters_label(ui.ctx(), &row.missing_characters) };
                        painter.text(rect.left_top() + Vec2::new(10.0, 38.0),
                            egui::Align2::LEFT_TOP, message, egui::FontId::proportional(12.0),
                            ui.visuals().weak_text_color());
                    }
                    if response.clicked() && row.compatible() { clicked = Some(row.id); }
                }
            });
        self.samples
            .request(ui.ctx(), &self.catalog, &self.current_text, visible_ids);
        if let Some(id) = clicked {
            self.select_family(BrowserSelection::Outline(id));
        }
        if self.filter_rx.is_none() && total == 0 {
            ui.label(tr(ui.ctx(), "font_browser.empty"));
        }
    }

    fn current_row_offset(&mut self, spacing: f32) -> Option<f32> {
        if !self.reveal_current || self.accepted_filter_generation != self.filter_generation {
            return None;
        }
        let Some(BrowserSelection::Outline(id)) = self.selected else {
            return None;
        };
        let family = self
            .outline_families
            .iter()
            .position(|rows| rows.iter().any(|index| self.outline_rows[*index].id == id))?;
        self.reveal_current = false;
        Some(family as f32 * (88.0 + spacing))
    }

    fn family_row(&self, family_index: usize) -> Option<usize> {
        let rows = self.outline_families.get(family_index)?;
        let first = *rows.first()?;
        let family = &self
            .catalog
            .entry(self.outline_rows[first].entry_index)?
            .family;
        let choice = self.family_choices.get(family).copied();
        let selected = match self.selected {
            Some(BrowserSelection::Outline(id)) => Some(id),
            _ => None,
        };
        rows.iter()
            .copied()
            .find(|index| Some(self.outline_rows[*index].id) == selected)
            .or_else(|| {
                rows.iter()
                    .copied()
                    .find(|index| Some(self.outline_rows[*index].id) == choice)
            })
            .or_else(|| {
                rows.iter().copied().find(|index| {
                    let row = &self.outline_rows[*index];
                    row.compatible()
                        && self.catalog.entry(row.entry_index).is_some_and(|face| {
                            face.weight == 400
                                && face.style == crate::font_catalog::FontStyle::Normal
                        })
                })
            })
            .or_else(|| {
                rows.iter()
                    .copied()
                    .find(|index| self.outline_rows[*index].compatible())
            })
            .or(Some(first))
    }

    fn family_style_selector(&mut self, ui: &mut egui::Ui) {
        let Some(BrowserSelection::Outline(id)) = self.selected else {
            ui.strong(tr(ui.ctx(), "font_browser.preview"));
            return;
        };
        let Some(entry) = self.catalog.entries().iter().find(|entry| entry.id == id) else {
            return;
        };
        let family = entry.family.clone();
        let style = entry.style_name.clone();
        ui.strong(&family);
        let mut next = id;
        let selector = egui::ComboBox::from_id_salt("font-browser-family-style")
            .selected_text(&style)
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                let mut chosen = false;
                for row in &self.outline_rows {
                    if let Some(face) = self.catalog.entry(row.entry_index) {
                        if face.family == family {
                            chosen |= ui
                                .add_enabled_ui(row.compatible(), |ui| {
                                    ui.selectable_value(&mut next, face.id, &face.style_name)
                                })
                                .inner
                                .clicked();
                        }
                    }
                }
                chosen
            });
        super::form_controls::finish_named_combo_choice(
            selector,
            &tr(ui.ctx(), "text_editor.style"),
            &style,
        );
        if next != id {
            self.select_family(BrowserSelection::Outline(next));
        }
    }

    fn single_line_rows(&mut self, ui: &mut egui::Ui, height: f32) {
        let total = self.single_line_rows.len();
        let mut clicked = None;
        let mut visible_ids = Vec::new();
        let mut scroll = egui::ScrollArea::vertical();
        if self.reveal_current {
            if let Some(BrowserSelection::SingleLine(index)) = self.selected {
                if let Some(row) = self
                    .single_line_rows
                    .iter()
                    .position(|row| row.entry_index == index)
                {
                    scroll = scroll
                        .vertical_scroll_offset(row as f32 * (88.0 + ui.spacing().item_spacing.y));
                    self.reveal_current = false;
                }
            }
        }
        scroll
            .id_salt("font-browser-single-line-list")
            .auto_shrink([false, false])
            .max_height(height)
            .show_rows(ui, 88.0, total, |ui, visible| {
                for row_index in bounded_visible_range(total, visible) {
                    let row = &self.single_line_rows[row_index];
                    let Some(entry) = self.single_line.get(row.entry_index) else {
                        continue;
                    };
                    let selected = matches!(self.selected,
                        Some(BrowserSelection::SingleLine(value)) if value == row.entry_index);
                    let (rect, response) = font_row(ui, &entry.family, selected, row.compatible());
                    let visuals = ui.style().interact_selectable(&response, selected);
                    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
                    painter.rect_filled(rect, 0.0, visuals.bg_fill);
                    painter.text(
                        rect.left_top() + Vec2::new(10.0, 8.0),
                        egui::Align2::LEFT_TOP,
                        &entry.family,
                        egui::FontId::proportional(13.0),
                        visuals.text_color(),
                    );
                    if row.compatible() {
                        visible_ids.push(row.entry_index);
                        if let Some(texture) = self.stroke_samples.texture(row.entry_index) {
                            let sample_rect = Rect::from_min_size(
                                rect.left_top() + Vec2::new(8.0, 32.0),
                                Vec2::new(384.0, 30.0),
                            );
                            painter.image(
                                texture.id(),
                                sample_rect,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                visuals.text_color(),
                            );
                        }
                    } else {
                        painter.text(
                            rect.left_top() + Vec2::new(10.0, 38.0),
                            egui::Align2::LEFT_TOP,
                            missing_characters_label(ui.ctx(), &row.missing_characters),
                            egui::FontId::proportional(12.0),
                            ui.visuals().weak_text_color(),
                        );
                    }
                    if response.clicked() && row.compatible() {
                        clicked = Some(row.entry_index);
                    }
                }
            });
        self.stroke_samples
            .request(ui.ctx(), &self.single_line, &self.current_text, visible_ids);
        if let Some(index) = clicked {
            self.select_family(BrowserSelection::SingleLine(index));
        }
        if self.single_line_rows.is_empty() {
            ui.label(tr(ui.ctx(), "font_browser.empty"));
        }
    }

    fn poll_workers(&mut self, ctx: &egui::Context) {
        if let Some(receiver) = self.scan_rx.as_ref() {
            match receiver.try_recv() {
                Ok(Ok(report)) => {
                    let warning = scan_warning(&report);
                    self.replace_catalog(self.catalog.merged(report.catalog));
                    self.scan_rx = None;
                    self.scan_warning = warning;
                    self.mark_filter_dirty_preserving_import_error();
                }
                Ok(Err(error)) => {
                    self.scan_rx = None;
                    self.scan_warning = Some(BrowserDiagnostic::Error {
                        summary_key: "font_browser.scan_failed",
                        detail: error.to_string(),
                    });
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(50));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.scan_rx = None;
                    if !self.scan_cancel.cancelled() {
                        self.scan_warning = Some(BrowserDiagnostic::Error {
                            summary_key: "font_browser.scan_failed",
                            detail: "System font scan stopped unexpectedly".into(),
                        });
                    }
                }
            }
        }
        if let Some(receiver) = self.filter_rx.as_ref() {
            match receiver.try_recv() {
                Ok(output) => {
                    self.filter_rx = None;
                    if output.generation == self.filter_generation {
                        self.outline_rows = output.rows;
                        self.outline_families = group_families(&self.catalog, &self.outline_rows);
                        self.accepted_filter_generation = output.generation;
                        let compatibility_diagnostic =
                            (output.skipped_count > 0).then(|| BrowserDiagnostic::Warning {
                                summary_key: "font_browser.compatibility_skipped",
                                detail: output.skipped_detail.unwrap_or_else(|| {
                                    format!(
                                        "{} font faces could not be checked",
                                        output.skipped_count
                                    )
                                }),
                            });
                        if !self.has_import_error() {
                            self.diagnostic = compatibility_diagnostic;
                        }
                        self.reconcile_selection_after_filter();
                    }
                    if self.filter_dirty_since.is_some() {
                        ctx.request_repaint();
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(30));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.filter_rx = None;
                    if !self.filter_cancel.cancelled() && !self.has_import_error() {
                        self.diagnostic = Some(BrowserDiagnostic::Error {
                            summary_key: "font_browser.filter_failed",
                            detail: "Font compatibility check stopped unexpectedly".into(),
                        });
                    }
                }
            }
        }
        if let Some(receiver) = self.preview_rx.as_ref() {
            match receiver.try_recv() {
                Ok(output) => {
                    self.preview_rx = None;
                    self.accept_preview_output(output);
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(30));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.preview_rx = None;
                    if !self.preview_cancel.cancelled() {
                        self.preview_error =
                            Some("Font preview worker stopped unexpectedly".into());
                    }
                }
            }
        }
        if let Some(receiver) = self.import_rx.as_ref() {
            match receiver.try_recv() {
                Ok(output) => {
                    self.import_rx = None;
                    if output.generation == self.import_generation {
                        match output.result {
                            Ok(ImportResult::CurrentOutline(catalog, id)) => {
                                // Current bytes take precedence over a same-ID disk source.
                                self.replace_catalog(self.catalog.merged(catalog));
                                self.selected = Some(BrowserSelection::Outline(id));
                                self.reveal_current = true;
                                self.mark_filter_dirty();
                                self.current_preview_generation = Some(self.filter_generation);
                                self.start_preview();
                            }
                            Ok(ImportResult::CurrentSingleLine(entry)) => {
                                let bytes = Arc::clone(&entry.bytes);
                                self.insert_single_line_entry(entry);
                                self.selected = self
                                    .single_line
                                    .iter()
                                    .position(|entry| entry.bytes.as_slice() == bytes.as_slice())
                                    .map(BrowserSelection::SingleLine);
                                self.rebuild_single_line_rows();
                            }
                            Err(error) => {
                                self.set_import_error(error);
                            }
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(30));
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.import_rx = None;
                    if !self.import_cancel.cancelled() {
                        self.set_import_error("Font import worker stopped unexpectedly");
                    }
                }
            }
        }
    }

    fn replace_catalog(&mut self, catalog: FontCatalog) {
        self.reveal_current = self.selected.is_some();
        self.catalog = Arc::new(catalog);
        let indices: std::collections::HashMap<_, _> = self
            .catalog
            .entries()
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.id, index))
            .collect();
        self.outline_rows.retain_mut(|row| {
            if let Some(index) = indices.get(&row.id) {
                row.entry_index = *index;
                true
            } else {
                false
            }
        });
        self.outline_families = group_families(&self.catalog, &self.outline_rows);
    }

    fn start_filter_if_ready(&mut self, ctx: &egui::Context) {
        if self.tab == BrowserTab::SingleLine {
            self.filter_dirty_since = None;
            return;
        }
        let Some(since) = self.filter_dirty_since else {
            return;
        };
        let elapsed = since.elapsed();
        if elapsed < FILTER_DEBOUNCE {
            ctx.request_repaint_after(FILTER_DEBOUNCE - elapsed);
            return;
        }
        self.filter_dirty_since = None;
        let generation = self.filter_generation;
        let catalog = Arc::clone(&self.catalog);
        let text = self.current_text.clone();
        let query = self.search.trim().to_lowercase();
        let compatible_only = self.compatible_only;
        self.filter_cancel = WorkerCancel::default();
        let cancel = Arc::clone(&self.filter_cancel.0);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut rows = Vec::new();
            let mut skipped_count = 0_usize;
            let mut skipped_detail = None;
            let candidates: Vec<_> = catalog
                .entries()
                .iter()
                .enumerate()
                .filter(|(_, entry)| {
                    query.is_empty()
                        || entry.family.to_lowercase().contains(&query)
                        || entry.style_name.to_lowercase().contains(&query)
                })
                .collect();
            let ids: Vec<_> = candidates.iter().map(|(_, entry)| entry.id).collect();
            let Ok(results) = catalog.compatibility_batch(&ids, &text, &cancel) else {
                return;
            };
            let mut results: std::collections::HashMap<_, _> = results.into_iter().collect();
            for (entry_index, entry) in candidates {
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let Some(result) = results.remove(&entry.id) else {
                    continue;
                };
                match result {
                    Ok(result) if !compatible_only || result.compatible() => {
                        rows.push(OutlineRow {
                            entry_index,
                            id: entry.id,
                            missing_characters: result.missing_characters,
                            error: None,
                        });
                    }
                    Ok(_) => {}
                    Err(reason) => {
                        skipped_count = skipped_count.saturating_add(1);
                        if skipped_detail.is_none() {
                            skipped_detail = Some(reason.to_string());
                        }
                        if !compatible_only {
                            rows.push(OutlineRow {
                                entry_index,
                                id: entry.id,
                                missing_characters: Vec::new(),
                                error: Some(reason.to_string()),
                            });
                        }
                    }
                }
            }
            if !cancel.load(Ordering::Acquire) {
                let _ = sender.send(FilterOutput {
                    generation,
                    rows,
                    skipped_count,
                    skipped_detail,
                });
            }
        });
        self.filter_rx = Some(receiver);
    }

    fn mark_filter_dirty(&mut self) {
        self.current_preview_generation = None;
        self.samples.clear();
        self.stroke_samples.clear();
        self.filter_cancel.cancel();
        self.filter_rx = None;
        self.filter_dirty_since = Some(Instant::now());
        self.filter_generation = self.filter_generation.wrapping_add(1);
        self.diagnostic = None;
    }

    fn mark_filter_dirty_preserving_import_error(&mut self) {
        let import_error = if self.has_import_error() {
            self.diagnostic.take()
        } else {
            None
        };
        self.mark_filter_dirty();
        if import_error.is_some() {
            self.diagnostic = import_error;
        }
    }

    fn start_preview(&mut self) {
        self.cancel_preview();
        let Some(selection) = self.selected.clone() else {
            return;
        };
        self.preview_generation = self.preview_generation.wrapping_add(1);
        let generation = self.preview_generation;
        let text = preview_text(&self.current_text).to_owned();
        let options = self.preview_options;
        let catalog = Arc::clone(&self.catalog);
        let single_line = match selection {
            BrowserSelection::SingleLine(index) => self
                .single_line
                .get(index)
                .map(|entry| Arc::clone(&entry.parsed)),
            BrowserSelection::Outline(_) => None,
        };
        self.preview_cancel = WorkerCancel::default();
        let cancel = Arc::clone(&self.preview_cancel.0);
        let worker_selection = selection.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let result = match worker_selection.clone() {
                BrowserSelection::Outline(id) => catalog
                    .load_cancellable(id, &cancel)
                    .map_err(|error| error.to_string())
                    .and_then(|font| {
                        let loaded = (id, Arc::clone(&font.bytes), font.face_index);
                        layout_outline(&font.bytes, font.face_index, &text, options)
                            .map(|layout| PreviewResult {
                                path: layout.path,
                                loaded_outline: Some(loaded),
                            })
                            .map_err(|error| error.to_string())
                    }),
                BrowserSelection::SingleLine(_) => single_line
                    .ok_or_else(|| "The selected single-line font is unavailable".to_owned())
                    .and_then(|font| {
                        layout_single_line(
                            &font,
                            &text,
                            SingleLineOptions {
                                text: options,
                                ..SingleLineOptions::default()
                            },
                        )
                        .map(|layout| PreviewResult {
                            path: layout.path,
                            loaded_outline: None,
                        })
                        .map_err(|error| error.to_string())
                    }),
            };
            if !cancel.load(Ordering::Acquire) {
                let _ = sender.send(PreviewOutput {
                    generation,
                    selection: worker_selection,
                    result,
                });
            }
        });
        self.preview_rx = Some(receiver);
    }

    fn select_family(&mut self, selection: BrowserSelection) {
        if let BrowserSelection::Outline(id) = selection {
            if let Some(entry) = self.catalog.entries().iter().find(|entry| entry.id == id) {
                self.family_choices.insert(entry.family.clone(), id);
            }
        }
        if self.selected.as_ref() != Some(&selection)
            && matches!(
                self.diagnostic.as_ref(),
                Some(BrowserDiagnostic::Error { .. })
            )
        {
            self.diagnostic = None;
        }
        self.selected = Some(selection);
        self.start_preview();
    }

    fn configure_category(&mut self, tab: BrowserTab) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        if tab == BrowserTab::SingleLine {
            self.scan_cancel.cancel();
            self.scan_rx = None;
            self.scan_warning = None;
            self.filter_cancel.cancel();
            self.filter_rx = None;
            self.filter_dirty_since = None;
        }
        self.cancel_import();
        self.selected = None;
        self.cancel_preview();
        self.diagnostic = None;
    }

    fn set_import_error(&mut self, detail: impl Into<String>) {
        // An import failure is the most recent operation. Do not keep presenting
        // an older preview failure beside it as if both described that import.
        self.preview_error = None;
        self.diagnostic = Some(BrowserDiagnostic::Error {
            summary_key: "font_browser.import_failed",
            detail: detail.into(),
        });
    }

    fn visible_preview_error(&self) -> Option<&str> {
        if self.has_import_error() {
            None
        } else {
            self.preview_error.as_deref()
        }
    }

    fn has_import_error(&self) -> bool {
        matches!(
            self.diagnostic.as_ref(),
            Some(BrowserDiagnostic::Error {
                summary_key: "font_browser.import_failed",
                ..
            })
        )
    }

    fn cancel_preview(&mut self) {
        self.preview_cancel.cancel();
        self.preview_rx = None;
        self.preview = None;
        self.preview_error = None;
        self.preview_face = None;
    }

    fn accept_preview_output(&mut self, output: PreviewOutput) {
        if output.generation != self.preview_generation
            || self.selected.as_ref() != Some(&output.selection)
        {
            return;
        }
        match output.result {
            Ok(result) => {
                self.preview = Some(result.path);
                self.preview_face = result.loaded_outline;
                self.preview_error = None;
            }
            Err(error) => {
                self.preview = None;
                self.preview_face = None;
                self.preview_error = Some(error);
            }
        }
    }

    fn selected_font(&self) -> Result<SelectedFont, String> {
        if !self.can_use_selected() {
            return Err("The selected font does not match the current filter".into());
        }
        match self.selected.clone() {
            Some(BrowserSelection::Outline(id)) => {
                let entry = self
                    .catalog
                    .entries()
                    .iter()
                    .find(|entry| entry.id == id)
                    .ok_or_else(|| "The selected font is unavailable".to_owned())?;
                let (bytes, face_index) = self
                    .preview_face
                    .as_ref()
                    .filter(|(loaded_id, _, _)| *loaded_id == id)
                    .map(|(_, bytes, face_index)| (Arc::clone(bytes), *face_index))
                    .ok_or_else(|| "The selected font preview is not ready".to_owned())?;
                Ok(SelectedFont::Outline {
                    family: entry.family.clone(),
                    style_name: entry.style_name.clone(),
                    weight: entry.weight,
                    italic: matches!(
                        entry.style,
                        crate::font_catalog::FontStyle::Italic
                            | crate::font_catalog::FontStyle::Oblique
                    ),
                    bytes,
                    face_index,
                })
            }
            Some(BrowserSelection::SingleLine(index)) => {
                let entry = self
                    .single_line
                    .get(index)
                    .ok_or_else(|| "The selected single-line font is unavailable".to_owned())?;
                Ok(SelectedFont::SingleLine {
                    family: entry.family.clone(),
                    bytes: Arc::clone(&entry.bytes),
                })
            }
            None => Err("Select a font first".into()),
        }
    }

    fn can_use_selected(&self) -> bool {
        match self.selected {
            Some(BrowserSelection::Outline(id)) => {
                (self.current_preview_generation == Some(self.filter_generation)
                    || (self.accepted_filter_generation == self.filter_generation
                        && self
                            .outline_rows
                            .iter()
                            .any(|row| row.id == id && row.compatible())))
                    && self.preview_rx.is_none()
                    && self.preview_error.is_none()
                    && self.preview.is_some()
                    && self
                        .preview_face
                        .as_ref()
                        .is_some_and(|(preview_id, _, _)| *preview_id == id)
            }
            Some(BrowserSelection::SingleLine(index)) => {
                self.preview_rx.is_none()
                    && self.preview_error.is_none()
                    && self.preview.is_some()
                    && self
                        .single_line_rows
                        .iter()
                        .any(|row| row.entry_index == index && row.compatible())
            }
            None => false,
        }
    }

    fn cancel_import(&mut self) {
        self.import_cancel.cancel();
        self.import_rx = None;
    }

    fn rebuild_single_line_rows(&mut self) {
        self.single_line_rows = build_single_line_rows(
            &self.single_line,
            &self.current_text,
            &self.search,
            self.compatible_only,
        );
        if let Some(BrowserSelection::SingleLine(index)) = self.selected {
            if !self
                .single_line_rows
                .iter()
                .any(|row| row.entry_index == index && row.compatible())
            {
                self.selected = None;
                self.cancel_preview();
            } else {
                self.start_preview();
            }
        }
    }

    fn insert_single_line_entry(&mut self, entry: SingleLineEntry) {
        if self
            .single_line
            .iter()
            .any(|existing| existing.bytes.as_slice() == entry.bytes.as_slice())
        {
            return;
        }
        let selected_bytes = match self.selected {
            Some(BrowserSelection::SingleLine(index)) => self
                .single_line
                .get(index)
                .map(|selected| Arc::clone(&selected.bytes)),
            _ => None,
        };
        // Row indices change after sorting; cached samples belong to the old order.
        self.stroke_samples.clear();
        self.single_line.push(entry);
        self.single_line
            .sort_by(|first, second| first.family.cmp(&second.family));
        if let Some(bytes) = selected_bytes {
            self.selected = self
                .single_line
                .iter()
                .position(|entry| entry.bytes.as_slice() == bytes.as_slice())
                .map(BrowserSelection::SingleLine);
        }
    }

    fn reconcile_selection_after_filter(&mut self) {
        if let Some(BrowserSelection::Outline(id)) = self.selected {
            if self
                .outline_rows
                .iter()
                .any(|row| row.id == id && row.compatible())
            {
                self.start_preview();
            } else {
                self.selected = None;
                self.cancel_preview();
            }
        }
    }

    fn show_feedback(&self, ui: &mut egui::Ui) {
        let active = if self.import_rx.is_some() {
            Some("font_browser.importing")
        } else if self.scan_rx.is_some() {
            Some("font_browser.scanning")
        } else if self.filter_rx.is_some() || self.filter_dirty_since.is_some() {
            Some("font_browser.checking")
        } else {
            None
        };
        if let Some(key) = active {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr(ui.ctx(), key));
            });
        }
        egui::ScrollArea::vertical()
            .id_salt("font-browser-feedback")
            .max_height(76.0)
            .show(ui, |ui| {
                if let Some(diagnostic) = &self.diagnostic {
                    show_diagnostic_summary(ui, diagnostic);
                }
                if let Some(diagnostic) = &self.diagnostic {
                    show_diagnostic_details(ui, diagnostic);
                }
                if let Some(detail) = self.visible_preview_error() {
                    exact_details(ui, "font-browser-preview-details", detail);
                }
            });
    }

    fn cancel_workers(&mut self) {
        self.samples.clear();
        self.stroke_samples.clear();
        self.scan_cancel.cancel();
        self.filter_cancel.cancel();
        self.preview_cancel.cancel();
        self.import_cancel.cancel();
        self.scan_rx = None;
        self.filter_rx = None;
        self.preview_rx = None;
        self.import_rx = None;
    }
}

impl Drop for FontBrowser {
    fn drop(&mut self) {
        self.cancel_workers();
    }
}

fn group_families(catalog: &FontCatalog, rows: &[OutlineRow]) -> Vec<Vec<usize>> {
    let mut families = std::collections::BTreeMap::<String, Vec<usize>>::new();
    for (index, row) in rows.iter().enumerate() {
        if let Some(entry) = catalog.entry(row.entry_index) {
            families
                .entry(entry.family.clone())
                .or_default()
                .push(index);
        }
    }
    families.into_values().collect()
}

fn dialog_size(screen: Vec2) -> Vec2 {
    Vec2::new(
        (screen.x - 64.0).clamp(320.0, 940.0),
        (screen.y - 64.0).clamp(320.0, 620.0),
    )
}

fn bounded_visible_range(total: usize, requested: Range<usize>) -> Range<usize> {
    requested.start.min(total)..requested.end.min(total)
}

fn preview_text(text: &str) -> &str {
    if text.trim().is_empty() {
        "SparkLine"
    } else {
        text
    }
}

fn missing_characters(text: &str, contains: impl Fn(char) -> bool) -> Vec<char> {
    text.chars()
        .filter(|character| !character.is_control())
        .filter(|character| !contains(*character))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn build_single_line_rows(
    entries: &[SingleLineEntry],
    text: &str,
    search: &str,
    compatible_only: bool,
) -> Vec<SingleLineRow> {
    let query = search.trim().to_lowercase();
    entries
        .iter()
        .enumerate()
        .filter_map(|(entry_index, entry)| {
            if !query.is_empty() && !entry.family.to_lowercase().contains(&query) {
                return None;
            }
            let missing_characters =
                missing_characters(text, |character| entry.parsed.contains(character));
            if compatible_only && !missing_characters.is_empty() {
                return None;
            }
            Some(SingleLineRow {
                entry_index,
                missing_characters,
            })
        })
        .collect()
}

fn missing_characters_label(ctx: &egui::Context, characters: &[char]) -> String {
    let mut display: String = characters.iter().take(12).collect();
    if characters.len() > 12 {
        display.push('…');
    }
    text_with(
        ctx,
        "font_browser.missing_characters",
        &[("characters", display)],
    )
}

fn scan_warning(report: &ScanReport) -> Option<BrowserDiagnostic> {
    if report.skipped_count == 0 {
        return None;
    }
    let mut lines: Vec<String> = report
        .skipped
        .iter()
        .map(|skip| format!("{}: {}", skip.path.display(), skip.reason))
        .collect();
    if report.skipped_count > report.skipped.len() {
        lines.push(format!(
            "{} additional local font files were skipped",
            report.skipped_count - report.skipped.len()
        ));
    }
    Some(BrowserDiagnostic::Warning {
        summary_key: "font_browser.scan_skipped",
        detail: lines.join("\n"),
    })
}

fn diagnostic_parts(diagnostic: &BrowserDiagnostic) -> (&'static str, &str, bool) {
    match diagnostic {
        BrowserDiagnostic::Warning {
            summary_key,
            detail,
        } => (*summary_key, detail, false),
        BrowserDiagnostic::Error {
            summary_key,
            detail,
        } => (*summary_key, detail, true),
    }
}

fn show_diagnostic_summary(ui: &mut egui::Ui, diagnostic: &BrowserDiagnostic) {
    let (summary_key, _, error) = diagnostic_parts(diagnostic);
    let color = if error {
        ui.visuals().error_fg_color
    } else {
        ui.visuals().warn_fg_color
    };
    ui.colored_label(color, tr(ui.ctx(), summary_key));
}

fn show_diagnostic_details(ui: &mut egui::Ui, diagnostic: &BrowserDiagnostic) {
    let (summary_key, detail, _) = diagnostic_parts(diagnostic);
    exact_details(ui, ("font-browser-diagnostic", summary_key), detail);
}

fn exact_details(ui: &mut egui::Ui, id: impl std::hash::Hash, detail: &str) {
    egui::CollapsingHeader::new(tr(ui.ctx(), "generator.details"))
        .id_salt(id)
        .show(ui, |ui| {
            ui.add(egui::Label::new(detail).selectable(true).wrap());
        });
}

#[cfg(test)]
fn load_single_line_entry(path: &Path) -> Result<SingleLineEntry, String> {
    crate::font_catalog::stroke_library::read(path, &AtomicBool::new(false))
}

fn bundled_single_line_entries() -> Vec<SingleLineEntry> {
    BundledSingleLineFont::ALL
        .into_iter()
        .filter_map(|font| {
            font.parse().ok().map(|parsed| SingleLineEntry {
                family: font.family().into(),
                bytes: Arc::new(font.bytes().to_vec()),
                parsed: Arc::new(parsed),
            })
        })
        .collect()
}

fn preview_ink(visuals: &egui::Visuals) -> Color32 {
    visuals.text_color()
}

fn font_row(
    ui: &mut egui::Ui,
    label: &str,
    selected: bool,
    compatible: bool,
) -> (Rect, egui::Response) {
    ui.add_enabled_ui(compatible, |ui| {
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 88.0), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                ui.is_enabled(),
                selected,
                label,
            )
        });
        (rect, response)
    })
    .inner
}

fn paint_preview(painter: &egui::Painter, rect: Rect, path: &BezPath, ink: Color32) {
    let bounds = path.bounding_box();
    if bounds.width() <= 0.0 || bounds.height() <= 0.0 {
        return;
    }
    let scale = (rect.width() as f64 / bounds.width())
        .min(rect.height() as f64 / bounds.height())
        .min(10.0);
    let to_screen = |point: kurbo::Point| {
        Pos2::new(
            rect.center().x + ((point.x - bounds.center().x) * scale) as f32,
            rect.center().y + ((point.y - bounds.center().y) * scale) as f32,
        )
    };
    let mut points = Vec::new();
    kurbo::flatten(
        path.elements().iter().copied(),
        0.05,
        |element| match element {
            PathEl::MoveTo(point) => {
                if points.len() > 1 {
                    painter.add(egui::Shape::line(
                        std::mem::take(&mut points),
                        Stroke::new(1.2, ink),
                    ));
                }
                points.push(to_screen(point));
            }
            PathEl::LineTo(point) => points.push(to_screen(point)),
            PathEl::ClosePath => {
                if let Some(first) = points.first().copied() {
                    points.push(first);
                }
            }
            PathEl::QuadTo(..) | PathEl::CurveTo(..) => unreachable!(),
        },
    );
    if points.len() > 1 {
        painter.add(egui::Shape::line(points, Stroke::new(1.2, ink)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stroke_reordering_invalidates_decorations_but_preserves_selected_bytes() {
        let mut browser = FontBrowser::new("Text").unwrap();
        browser.cancel_workers();
        browser.selected = Some(BrowserSelection::SingleLine(0));
        let before = Arc::clone(&browser.single_line[0].bytes);
        let ctx = egui::Context::default();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            browser
                .stroke_samples
                .request(&ctx, &browser.single_line, "Text", vec![0]);
            if browser.stroke_samples.texture(0).is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "stroke sample did not finish");
            std::thread::sleep(Duration::from_millis(5));
        }
        let bytes = Arc::new(
            String::from_utf8(BundledSingleLineFont::Sans.bytes().to_vec())
                .unwrap()
                .replace(
                    "font-family=\"SparkLine Sans\"",
                    "font-family=\"AAA Imported Stroke\"",
                )
                .into_bytes(),
        );
        let parsed = Arc::new(parse_single_line_font(&bytes).unwrap());
        browser.insert_single_line_entry(SingleLineEntry {
            family: parsed.family.clone(),
            bytes,
            parsed,
        });
        assert!(browser.stroke_samples.texture(0).is_none());
        let Some(BrowserSelection::SingleLine(index)) = browser.selected else {
            panic!("selection lost");
        };
        assert_ne!(index, 0);
        assert_eq!(browser.single_line[index].bytes, before);
    }

    #[test]
    fn current_row_reveal_waits_for_filter_and_does_not_override_user_scroll() {
        let mut browser = FontBrowser::new("Text").unwrap();
        browser.cancel_workers();
        browser.reveal_current = true;
        browser.filter_generation = 7;
        browser.accepted_filter_generation = 6;
        assert_eq!(browser.current_row_offset(8.), None);
        assert!(browser.reveal_current);
        browser.accepted_filter_generation = 7;
        assert_eq!(browser.current_row_offset(8.), Some(0.));
        assert_eq!(browser.current_row_offset(8.), None);
    }

    #[test]
    fn catalog_reordering_does_not_relabel_a_previous_physical_face() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        browser.cancel_workers();
        // Start with one face so adding Bold still exercises a real index shift.
        browser.catalog = Arc::new(
            FontCatalog::from_files(&[PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("assets/fonts/text/Roboto-Regular.ttf")])
            .unwrap(),
        );
        let old_id = browser.catalog.entries()[0].id;
        browser.outline_rows = vec![OutlineRow {
            entry_index: 0,
            id: old_id,
            missing_characters: Vec::new(),
            error: None,
        }];
        browser.selected = Some(BrowserSelection::Outline(old_id));
        let imported = FontCatalog::from_files(&[
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts/text/Roboto-Bold.ttf")
        ])
        .unwrap();
        let merged = browser.catalog.merged(imported);
        assert_ne!(
            merged
                .entry(browser.outline_rows[0].entry_index)
                .unwrap()
                .id,
            old_id,
            "fixture must expose the stale-index label mismatch"
        );
        browser.replace_catalog(merged);
        let row = &browser.outline_rows[0];
        let entry = browser.catalog.entry(row.entry_index).unwrap();
        assert_eq!(row.id, old_id);
        assert_eq!(entry.id, old_id);
        assert_eq!(entry.style_name, "Regular");
        assert_eq!(browser.selected, Some(BrowserSelection::Outline(old_id)));
    }

    #[test]
    fn family_group_keeps_bold_physical_identity_and_remembers_choice() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        browser.scan_cancel.cancel();
        browser.scan_rx = None;
        browser.catalog = Arc::new(
            FontCatalog::from_files(&[
                PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                    .join("assets/fonts/text/Roboto-Regular.ttf"),
                PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets/fonts/text/Roboto-Bold.ttf"),
            ])
            .unwrap(),
        );
        browser.outline_rows = browser
            .catalog
            .entries()
            .iter()
            .enumerate()
            .map(|(entry_index, entry)| OutlineRow {
                entry_index,
                id: entry.id,
                missing_characters: Vec::new(),
                error: None,
            })
            .collect();
        browser.outline_families = group_families(&browser.catalog, &browser.outline_rows);
        assert_eq!(browser.outline_families.len(), 1);
        assert_eq!(browser.outline_families[0].len(), 2);
        let bold = browser
            .catalog
            .entries()
            .iter()
            .find(|face| face.weight == 700)
            .unwrap()
            .id;
        browser.select_family(BrowserSelection::Outline(bold));
        settle_preview(&mut browser);
        let SelectedFont::Outline { weight, bytes, .. } = browser.selected_font().unwrap() else {
            panic!("outline expected")
        };
        assert_eq!(weight, 700);
        assert_eq!(
            bytes.as_slice(),
            include_bytes!("../../assets/fonts/text/Roboto-Bold.ttf")
        );
        browser.selected = None;
        assert_eq!(
            browser.outline_rows[browser.family_row(0).unwrap()].id,
            bold
        );
    }

    fn collect_painted_geometry(
        shape: &egui::Shape,
        clip: Rect,
        texts: &mut Vec<(String, Rect, Rect)>,
        rects: &mut Vec<Rect>,
    ) {
        match shape {
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect_painted_geometry(shape, clip, texts, rects);
                }
            }
            egui::Shape::Text(text) => texts.push((
                text.galley.text().to_owned(),
                Rect::from_min_size(text.pos, text.galley.size()),
                clip,
            )),
            egui::Shape::Rect(rect) => rects.push(rect.rect),
            _ => {}
        }
    }

    fn smallest_container(target: Rect, rects: &[Rect]) -> Option<Rect> {
        rects
            .iter()
            .copied()
            .filter(|rect| {
                rect.contains_rect(target)
                    && rect.width() >= target.width() + 8.0
                    && rect.height() >= target.height() + 4.0
                    && rect.height() <= 48.0
            })
            .min_by(|left, right| {
                (left.width() * left.height()).total_cmp(&(right.width() * right.height()))
            })
    }

    fn settle_preview(browser: &mut FontBrowser) {
        let receiver = browser.preview_rx.take().expect("preview worker");
        let output = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("bounded preview completion");
        browser.accept_preview_output(output);
    }

    #[test]
    fn compatible_filter_is_enabled_by_default() {
        let browser = FontBrowser::new("Caffè").unwrap();
        assert!(browser.compatible_only);
        assert_eq!(browser.tab, BrowserTab::Normal);
        assert!(browser.scan_rx.is_some());
        assert!(browser.scan_warning.is_none());
        assert!(browser.diagnostic.is_none());
    }

    #[test]
    fn incompatible_default_face_cannot_be_confirmed_while_filtered() {
        let browser = FontBrowser::new("🦀").unwrap();
        assert!(browser.outline_rows.is_empty());
        assert!(browser.selected.is_none());
        assert!(!browser.can_use_selected());
    }

    #[test]
    fn selected_outline_returns_physical_bytes_and_face_index() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        assert!(!browser.can_use_selected());
        settle_preview(&mut browser);
        assert!(browser.can_use_selected());
        let selected = browser.selected_font().unwrap();
        let SelectedFont::Outline {
            family,
            bytes,
            face_index,
            ..
        } = selected
        else {
            panic!("expected outline font")
        };
        assert_eq!(family, "Roboto");
        assert_eq!(face_index, 0);
        assert!(!bytes.is_empty());
    }

    #[test]
    fn bundled_single_line_result_keeps_exact_svg_bytes() {
        let mut browser = FontBrowser::new("ABC").unwrap();
        browser.tab = BrowserTab::SingleLine;
        browser.selected = Some(BrowserSelection::SingleLine(0));
        browser.start_preview();
        settle_preview(&mut browser);
        let selected = browser.selected_font().unwrap();
        let SelectedFont::SingleLine { family, bytes } = selected else {
            panic!("expected single-line font")
        };
        assert!(family.starts_with("SparkLine "));
        assert!(bytes.starts_with(b"<"));
    }

    #[test]
    fn corrupt_single_line_import_is_rejected_without_changing_catalog() {
        let browser = FontBrowser::new("ABC").unwrap();
        let before = browser.single_line.len();
        let path = std::env::temp_dir().join(format!(
            "sparkline-bad-single-line-{}.svg",
            std::process::id()
        ));
        std::fs::write(&path, b"not svg").unwrap();
        assert!(load_single_line_entry(&path).is_err());
        assert_eq!(browser.single_line.len(), before);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn stale_filter_result_cannot_replace_current_rows() {
        let mut browser = FontBrowser::new("Caffè").unwrap();
        browser.scan_rx = None;
        let expected = browser.catalog.entries()[0].id;
        browser.outline_rows = vec![OutlineRow {
            entry_index: 0,
            id: expected,
            missing_characters: Vec::new(),
            error: None,
        }];
        browser.filter_generation = 9;
        let (sender, receiver) = mpsc::channel();
        sender
            .send(FilterOutput {
                generation: 8,
                rows: Vec::new(),
                skipped_count: 1,
                skipped_detail: Some("stale diagnostic".into()),
            })
            .unwrap();
        browser.filter_rx = Some(receiver);

        browser.poll_workers(&egui::Context::default());

        assert_eq!(browser.outline_rows[0].id, expected);
        assert!(browser.diagnostic.is_none());
    }

    #[test]
    fn changing_filter_preserves_selection_but_blocks_confirmation_until_accepted() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        settle_preview(&mut browser);
        let selected = browser.selected.clone();
        assert!(browser.selected.is_some());
        assert!(browser.can_use_selected());

        browser.search = "Roboto".into();
        browser.mark_filter_dirty();

        assert_eq!(browser.selected, selected);
        assert!(!browser.can_use_selected());
    }

    #[test]
    fn accepted_filter_clears_selection_only_when_the_face_is_excluded() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        assert!(browser.selected.is_some());
        browser.outline_rows.clear();
        browser.filter_generation = 4;
        browser.accepted_filter_generation = 4;

        browser.reconcile_selection_after_filter();

        assert!(browser.selected.is_none());
        assert!(!browser.can_use_selected());
    }

    #[test]
    fn virtual_rows_visit_only_the_visible_bounded_range() {
        let visible: Vec<_> = bounded_visible_range(20_000, 412..426).collect();
        assert_eq!(visible.len(), 14);
        assert_eq!(visible.first(), Some(&412));
        assert_eq!(visible.last(), Some(&425));
        assert_eq!(bounded_visible_range(10, 8..40), 8..10);
    }

    #[test]
    fn current_face_preview_is_usable_before_unrelated_catalog_filter_finishes() {
        let mut browser = FontBrowser::new("SparkLine café")
            .unwrap()
            .with_current_font(SelectedFont::Outline {
                family: "Roboto".into(),
                style_name: "Bold".into(),
                weight: 700,
                italic: false,
                bytes: Arc::new(include_bytes!("../../assets/fonts/text/Roboto-Bold.ttf").to_vec()),
                face_index: 0,
            });
        browser.scan_cancel.cancel();
        browser.scan_rx = None;
        let ctx = egui::Context::default();
        for _ in 0..400 {
            browser.poll_workers(&ctx);
            // Intentionally do not start the complete catalog filter.
            if browser.can_use_selected() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(browser.can_use_selected());
        assert_ne!(
            browser.accepted_filter_generation,
            browser.filter_generation
        );
        browser.search = "different family".into();
        browser.mark_filter_dirty();
        assert!(!browser.can_use_selected());
    }

    #[test]
    fn current_embedded_bold_is_selected_without_substituting_regular() {
        let bytes = Arc::new(include_bytes!("../../assets/fonts/text/Roboto-Bold.ttf").to_vec());
        let mut browser =
            FontBrowser::new("SparkLine")
                .unwrap()
                .with_current_font(SelectedFont::Outline {
                    family: "Roboto".into(),
                    style_name: "Bold".into(),
                    weight: 700,
                    italic: false,
                    bytes: bytes.clone(),
                    face_index: 0,
                });
        browser.scan_cancel.cancel();
        browser.scan_rx = None;
        assert!(!browser.can_use_selected());
        let ctx = egui::Context::default();
        for _ in 0..400 {
            browser.poll_workers(&ctx);
            if browser.filter_dirty_since.is_some() {
                browser.filter_dirty_since = Some(Instant::now() - FILTER_DEBOUNCE);
            }
            browser.start_filter_if_ready(&ctx);
            if browser.can_use_selected() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let SelectedFont::Outline {
            bytes: chosen,
            weight,
            face_index,
            ..
        } = browser.selected_font().unwrap()
        else {
            panic!("outline font");
        };
        assert_eq!(weight, 700);
        assert_eq!(face_index, 0);
        assert!(Arc::ptr_eq(&bytes, &chosen));
        browser.replace_catalog(browser.catalog.merged(FontCatalog::bundled().unwrap()));
        assert!(matches!(
            browser.selected_font().unwrap(),
            SelectedFont::Outline { weight: 700, .. }
        ));
    }

    #[test]
    fn preview_uses_draft_metrics_for_complete_multiline_geometry() {
        let options = TextOptions {
            height_mm: 17.0,
            line_height_mm: 25.0,
            letter_spacing_mm: 1.5,
            ..TextOptions::default()
        };
        let mut browser = FontBrowser::new("SparkLine\ncafé 0123")
            .unwrap()
            .with_preview_options(options);
        browser.scan_cancel.cancel();
        browser.scan_rx = None;
        settle_preview(&mut browser);
        let Some(BrowserSelection::Outline(id)) = browser.selected else {
            panic!("outline selection");
        };
        let face = browser.catalog.load(id).unwrap();
        let expected =
            layout_outline(&face.bytes, face.face_index, &browser.current_text, options).unwrap();
        assert_eq!(browser.preview.as_ref(), Some(&expected.path));
        assert!(expected.path.bounding_box().height() > options.line_height_mm);
        let default = layout_outline(
            &face.bytes,
            face.face_index,
            &browser.current_text,
            TextOptions::default(),
        )
        .unwrap();
        assert_ne!(expected.path, default.path);
    }

    #[test]
    fn dialog_size_clamps_to_supported_and_normal_desktop_viewports() {
        assert_eq!(
            dialog_size(Vec2::new(1000.0, 700.0)),
            Vec2::new(936.0, 620.0)
        );
        assert_eq!(
            dialog_size(Vec2::new(3420.0, 2034.0)),
            Vec2::new(940.0, 620.0)
        );
    }

    #[test]
    fn single_line_rows_report_exact_unique_missing_characters() {
        let entries = bundled_single_line_entries();
        let absent = '\u{10ffff}';
        let rows = build_single_line_rows(&entries, &format!("{absent}{absent}"), "", false);
        assert!(!rows.is_empty());
        assert!(rows
            .iter()
            .all(|row| row.missing_characters == vec![absent]));
        assert!(build_single_line_rows(&entries, &absent.to_string(), "", true).is_empty());
    }

    #[test]
    fn cancelling_workers_prevents_late_results_from_being_observed() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        browser.cancel_workers();
        assert!(browser.scan_cancel.cancelled());
        assert!(browser.filter_cancel.cancelled());
        assert!(browser.preview_cancel.cancelled());
        assert!(browser.import_cancel.cancelled());
        assert!(browser.scan_rx.is_none());
        assert!(browser.filter_rx.is_none());
        assert!(browser.preview_rx.is_none());
        assert!(browser.import_rx.is_none());
    }

    #[test]
    fn stale_preview_cannot_replace_current_selection() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        browser.scan_rx = None;
        browser.cancel_preview();
        let selected = browser.selected.clone().unwrap();
        browser.preview_generation = 7;
        let (sender, receiver) = mpsc::channel();
        sender
            .send(PreviewOutput {
                generation: 6,
                selection: selected,
                result: Ok(PreviewResult {
                    path: BezPath::from_vec(vec![PathEl::MoveTo(kurbo::Point::ZERO)]),
                    loaded_outline: None,
                }),
            })
            .unwrap();
        browser.preview_rx = Some(receiver);

        browser.poll_workers(&egui::Context::default());

        assert!(browser.preview.is_none());
        assert!(browser.preview_face.is_none());
    }

    #[test]
    fn pending_or_failed_preview_cannot_be_confirmed() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        assert!(browser.preview_rx.is_some());
        assert!(!browser.can_use_selected());
        assert!(browser.selected_font().is_err());

        let selection = browser.selected.clone().unwrap();
        browser.cancel_preview();
        browser.preview_generation = browser.preview_generation.wrapping_add(1);
        browser.accept_preview_output(PreviewOutput {
            generation: browser.preview_generation,
            selection,
            result: Err("preview failed".into()),
        });

        assert!(browser.preview_error.is_some());
        assert!(!browser.can_use_selected());
        assert!(browser.selected_font().is_err());
    }

    #[test]
    fn recent_import_error_replaces_older_preview_error() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        browser.cancel_workers();
        browser.preview_error = Some("older preview failure".into());

        browser.set_import_error("recent import failure");

        assert!(browser.preview_error.is_none());
        assert!(matches!(
            browser.diagnostic.as_ref(),
            Some(BrowserDiagnostic::Error {
                summary_key: "font_browser.import_failed",
                detail,
            }) if detail == "recent import failure"
        ));
        browser.preview_error = Some("late stale preview failure".into());
        assert!(browser.visible_preview_error().is_none());
    }

    #[test]
    fn changing_family_clears_stale_operation_error() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        browser.cancel_workers();
        browser.diagnostic = Some(BrowserDiagnostic::Error {
            summary_key: "font_browser.import_failed",
            detail: "failure for the previous family".into(),
        });
        let next = BrowserSelection::SingleLine(0);
        assert_ne!(browser.selected.as_ref(), Some(&next));

        browser.select_family(next.clone());

        assert_eq!(browser.selected, Some(next));
        assert!(browser.diagnostic.is_none());
        assert!(browser.preview_rx.is_some());
    }

    #[test]
    fn changing_category_cancels_preview_and_clears_only_operation_feedback() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        browser.cancel_workers();
        browser.preview_cancel = WorkerCancel::default();
        let (_sender, receiver) = mpsc::channel();
        browser.preview_rx = Some(receiver);
        browser.preview_error = Some("old face".into());
        browser.diagnostic = Some(BrowserDiagnostic::Error {
            summary_key: "font_browser.import_failed",
            detail: "old operation".into(),
        });
        browser.scan_warning = Some(BrowserDiagnostic::Warning {
            summary_key: "font_browser.scan_skipped",
            detail: "independent scan warning".into(),
        });

        browser.configure_category(BrowserTab::SingleLine);

        assert_eq!(browser.tab, BrowserTab::SingleLine);
        assert!(browser.selected.is_none());
        assert!(browser.preview_rx.is_none());
        assert!(browser.preview_cancel.cancelled());
        assert!(browser.preview_error.is_none());
        assert!(browser.diagnostic.is_none());
        assert!(browser.scan_warning.is_none());
        assert!(browser.scan_rx.is_none());
        assert!(browser.scan_cancel.cancelled());
        browser.mark_filter_dirty();
        browser.filter_dirty_since = Some(Instant::now() - FILTER_DEBOUNCE);
        browser.start_filter_if_ready(&egui::Context::default());
        assert!(browser.filter_rx.is_none());
        assert!(browser.filter_dirty_since.is_none());
    }

    #[test]
    fn compatibility_completion_does_not_replace_recent_import_error() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        browser.cancel_workers();
        browser.set_import_error("actionable import failure");
        browser.filter_generation = 8;
        let (sender, receiver) = mpsc::channel();
        sender
            .send(FilterOutput {
                generation: 8,
                rows: browser.outline_rows.clone(),
                skipped_count: 1,
                skipped_detail: Some("older compatibility warning".into()),
            })
            .unwrap();
        browser.filter_rx = Some(receiver);

        browser.poll_workers(&egui::Context::default());

        assert!(matches!(
            browser.diagnostic.as_ref(),
            Some(BrowserDiagnostic::Error {
                summary_key: "font_browser.import_failed",
                detail,
            }) if detail == "actionable import failure"
        ));
    }

    #[test]
    fn comparison_browser_keeps_editor_category_without_duplicate_tabs() {
        for category in [BrowserTab::Normal, BrowserTab::SingleLine] {
            let ctx = egui::Context::default();
            let mut browser = FontBrowser::new("SparkLine").unwrap();
            browser.configure_category(category);
            browser.cancel_workers();
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 700.));
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| {
                        assert!(browser.show(ctx).is_none());
                    },
                );
                assert_eq!(browser.tab, category);
            }
            let duplicate_tabs: Option<Vec<(Id, Rect)>> = ctx.data_mut(|data| {
                data.get_temp(Id::new(("tab-strip-test", "font-browser-category-tabs")))
            });
            assert!(duplicate_tabs.is_none());
        }
    }

    #[test]
    fn preview_ink_follows_semantic_text_color_in_both_themes() {
        let light = egui::Visuals::light();
        let dark = egui::Visuals::dark();

        assert_eq!(preview_ink(&light), light.text_color());
        assert_eq!(preview_ink(&dark), dark.text_color());
        assert_ne!(preview_ink(&light), preview_ink(&dark));
    }

    #[test]
    fn stale_import_cannot_mutate_the_browser_catalog() {
        let mut browser = FontBrowser::new("SparkLine").unwrap();
        browser.scan_rx = None;
        browser.cancel_import();
        let before = browser.single_line.len();
        browser.import_generation = 12;
        let parsed = Arc::clone(&browser.single_line[0].parsed);
        let (sender, receiver) = mpsc::channel();
        sender
            .send(ImportOutput {
                generation: 11,
                result: Ok(ImportResult::CurrentSingleLine(SingleLineEntry {
                    family: "Late result".into(),
                    bytes: Arc::new(b"late-result".to_vec()),
                    parsed,
                })),
            })
            .unwrap();
        browser.import_rx = Some(receiver);

        browser.poll_workers(&egui::Context::default());

        assert_eq!(browser.single_line.len(), before);
        assert!(browser
            .single_line
            .iter()
            .all(|entry| entry.family != "Late result"));
    }

    #[test]
    fn expanded_long_details_are_clipped_above_real_footer_actions() {
        let marker = "NATIVE146_LONG_FONT_DETAIL";
        for size in [Vec2::new(1710.0, 1017.0), Vec2::new(1000.0, 700.0)] {
            for dark in [false, true] {
                for locale in [
                    super::super::localization::UiLocale::English,
                    super::super::localization::UiLocale::Italian,
                ] {
                    let ctx = egui::Context::default();
                    ctx.set_visuals(if dark {
                        egui::Visuals::dark()
                    } else {
                        egui::Visuals::light()
                    });
                    super::super::localization::set_locale(&ctx, locale);
                    ctx.memory_mut(|memory| memory.set_everything_is_visible(true));
                    let mut browser = FontBrowser::new("SparkLine").unwrap();
                    browser.cancel_workers();
                    browser.scan_warning = Some(BrowserDiagnostic::Warning {
                        summary_key: "font_browser.scan_skipped",
                        detail: "older scan warning".into(),
                    });
                    browser.diagnostic = Some(BrowserDiagnostic::Error {
                        summary_key: "font_browser.import_failed",
                        detail: format!("{marker} {}", "exact diagnostic ".repeat(120)),
                    });
                    // Modal sizing and the reserved footer are resolved across egui's
                    // ordinary layout passes. Inspect the settled frame rather than the
                    // first sizing frame, which is not presented to the user.
                    let mut output = None;
                    for _ in 0..3 {
                        output = Some(ctx.run(
                            egui::RawInput {
                                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                                ..Default::default()
                            },
                            |ctx| {
                                assert!(browser.show(ctx).is_none());
                            },
                        ));
                    }
                    let output = output.expect("settled modal frame");
                    let mut texts = Vec::new();
                    let mut rects = Vec::new();
                    for clipped in output.shapes {
                        collect_painted_geometry(
                            &clipped.shape,
                            clipped.clip_rect,
                            &mut texts,
                            &mut rects,
                        );
                    }
                    let cancel_label = super::super::localization::text(&ctx, "settings_cancel");
                    let use_label = super::super::localization::text(&ctx, "font_browser.use");
                    let import_label =
                        super::super::localization::text(&ctx, "font_browser.import_failed");
                    let scan_label =
                        super::super::localization::text(&ctx, "font_browser.scan_skipped");
                    let cancel_text = texts
                        .iter()
                        .find(|(text, _, _)| text == &cancel_label)
                        .expect("cancel label must render");
                    let use_text = texts
                        .iter()
                        .find(|(text, _, _)| text == &use_label)
                        .expect("use label must render");
                    let import_text = texts
                        .iter()
                        .find(|(text, _, _)| text == &import_label)
                        .expect("actionable import summary must render");
                    let scan_text = texts
                        .iter()
                        .find(|(text, _, _)| text == &scan_label)
                        .expect("scan warning must remain visible");
                    assert!(
                        scan_text.1.bottom() <= import_text.1.top() + 0.5,
                        "the library warning stays under the list, clear of the actionable error, at {size:?} {locale:?} dark={dark}"
                    );
                    let cancel_rect =
                        smallest_container(cancel_text.1, &rects).expect("cancel button surface");
                    let use_rect =
                        smallest_container(use_text.1, &rects).expect("use button surface");
                    let footer_top = cancel_rect.top().min(use_rect.top());
                    let detail = texts
                        .iter()
                        .find(|(text, _, _)| text.contains(marker))
                        .expect("expanded exact detail must render");
                    assert!(
                        detail.2.bottom() <= footer_top + 0.5,
                        "detail clip {:?} overlaps footer {:?} / {:?} at {size:?} {locale:?} dark={dark}",
                        detail.2,
                        cancel_rect,
                        use_rect
                    );
                    assert!(!cancel_rect.intersects(use_rect));
                }
            }
        }
    }
}
