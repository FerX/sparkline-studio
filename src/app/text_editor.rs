//! Transient text editor hosted in the shared right sidebar.

mod canvas;
pub(super) mod font_session;

use super::localization::text as tr;

use super::font_browser::{FontBrowser, FontBrowserEvent, SelectedFont};
use super::*;
use crate::{
    document::{ContentSource, TextSource},
    placement::AffinePlacement,
    text::{
        self, BundledSingleLineFont, CaretFont, CaretMap, HorizontalAlign, SingleLineOptions,
        TextLayout, TextOptions, VerticalAlign,
    },
};
use kurbo::BezPath;
#[cfg(test)]
use kurbo::Shape;
use serde::{Deserialize, Serialize};
use std::{
    sync::{mpsc, Arc},
    time::{Duration, Instant},
};

const PREVIEW_DEBOUNCE: Duration = Duration::from_millis(120);
/// A layout slower than this shows that it is being prepared.
const SLOW_LAYOUT: Duration = Duration::from_millis(300);
/// Width of the panel's icon commands, as tall as the fields they sit beside.
const ICON_WIDTH: f32 = 28.;
const DEFAULT_NORMAL_FONT: &[u8] = include_bytes!("../../assets/fonts/text/Roboto-Regular.ttf");
const TEXT_PRESET_VERSION: u32 = 1;
const OUTLINE_PRESET_NAMESPACE: &str = "text-outline-layout";
const SINGLE_LINE_PRESET_NAMESPACE: &str = "text-single-line-layout";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TextKind {
    Normal,
    SingleLine,
}

#[derive(Clone)]
struct FontModeDraft {
    font: SelectedFont,
    welded: bool,
    bend_angle_degrees: f64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum TextPresetKind {
    Outline,
    SingleLine,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum HorizontalPresetAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum VerticalPresetAlign {
    Bottom,
    Middle,
    Top,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TextLayoutPreset {
    version: u32,
    kind: TextPresetKind,
    height_mm: f64,
    line_height_mm: f64,
    letter_spacing_mm: f64,
    horizontal_align: HorizontalPresetAlign,
    vertical_align: VerticalPresetAlign,
    uppercase: bool,
    welded: bool,
    bend_angle_degrees: f64,
}

impl TextLayoutPreset {
    fn capture(editor: &TextEditor) -> Self {
        Self {
            version: TEXT_PRESET_VERSION,
            kind: if editor.kind == TextKind::Normal {
                TextPresetKind::Outline
            } else {
                TextPresetKind::SingleLine
            },
            height_mm: editor.height_mm,
            line_height_mm: editor.line_height_mm,
            letter_spacing_mm: editor.letter_spacing_mm,
            horizontal_align: match editor.horizontal_align {
                HorizontalAlign::Left => HorizontalPresetAlign::Left,
                HorizontalAlign::Center => HorizontalPresetAlign::Center,
                HorizontalAlign::Right => HorizontalPresetAlign::Right,
            },
            vertical_align: match editor.vertical_align {
                VerticalAlign::Bottom => VerticalPresetAlign::Bottom,
                VerticalAlign::Middle => VerticalPresetAlign::Middle,
                VerticalAlign::Top => VerticalPresetAlign::Top,
            },
            uppercase: editor.uppercase,
            welded: editor.kind == TextKind::Normal && editor.welded,
            bend_angle_degrees: if editor.kind == TextKind::Normal {
                editor.bend_angle_degrees
            } else {
                0.0
            },
        }
    }

    fn validate(&self) -> Result<(), String> {
        if self.version != TEXT_PRESET_VERSION {
            return Err(format!("Unsupported text preset version {}", self.version));
        }
        if !finite_range(self.height_mm, 0.1, 10_000.0)
            || !finite_range(self.line_height_mm, 0.1, 10_000.0)
        {
            return Err(
                "Text height and line height must be finite and between 0.1 and 10,000 mm".into(),
            );
        }
        if !finite_range(self.letter_spacing_mm, -10_000.0, 10_000.0)
            || !finite_range(self.bend_angle_degrees, -300.0, 300.0)
        {
            return Err("Text spacing or bend angle is outside the supported range".into());
        }
        if self.kind == TextPresetKind::SingleLine
            && (self.welded || self.bend_angle_degrees != 0.0)
        {
            return Err("Single-line text presets cannot contain welding or bend settings".into());
        }
        Ok(())
    }
}

fn finite_range(value: f64, min: f64, max: f64) -> bool {
    value.is_finite() && (min..=max).contains(&value)
}

pub(super) fn load_text_preset(
    preferences: &crate::preferences::Preferences,
    namespace: &str,
    name: &str,
) -> Result<TextLayoutPreset, crate::preferences::PreferenceError> {
    let preset: TextLayoutPreset = preferences.load_preset(namespace, name)?;
    preset
        .validate()
        .map_err(crate::preferences::PreferenceError::Invalid)?;
    let expected = match namespace {
        OUTLINE_PRESET_NAMESPACE => TextPresetKind::Outline,
        SINGLE_LINE_PRESET_NAMESPACE => TextPresetKind::SingleLine,
        _ => {
            return Err(crate::preferences::PreferenceError::Invalid(
                "Unknown text preset namespace".into(),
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

struct TextJob {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<TextOutput>,
    revision: u64,
    generation: u64,
    started: Instant,
}

/// What a layout worker returns: the drawing or its refusal, and the caret
/// positions, which exist even when nothing can be drawn.
struct TextOutput {
    result: Result<(TextLayout, f64), String>,
    carets: Option<CaretMap>,
    /// The options the caret positions were measured with.
    options: TextOptions,
    lines: usize,
}

impl Drop for TextJob {
    fn drop(&mut self) {
        self.cancel
            .store(true, std::sync::atomic::Ordering::Release);
    }
}

fn text_artwork_name(content: &str) -> String {
    crate::commands::text::artwork_name(content)
}

fn text_metric(
    ui: &mut egui::Ui,
    key: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    suffix: &str,
    decimals: usize,
) -> egui::Response {
    super::form_controls::labelled_numeric_field(
        ui,
        key,
        crate::app::numeric_stepper::DragValue::new(value)
            .range(range)
            .clamp_existing_to_range(false)
            .fixed_decimals(decimals)
            .suffix(suffix),
    )
}

fn prepare_text_preview(
    kind: TextKind,
    font_data: &[u8],
    face_index: u32,
    content: &str,
    mut options: TextOptions,
    auto_line_height: bool,
    cancel: &AtomicBool,
) -> Result<(TextLayout, f64), String> {
    let stroke = if kind == TextKind::SingleLine {
        Some(text::parse_single_line_font(font_data).map_err(|error| error.to_string())?)
    } else {
        None
    };
    let layout = |content: &str, options: TextOptions| {
        match &stroke {
            Some(font) => text::layout_single_line_cancellable(
                font,
                content,
                SingleLineOptions {
                    text: options,
                    connect_touching_glyphs: true,
                },
                cancel,
            ),
            None => {
                text::layout_outline_cancellable(font_data, face_index, content, options, cancel)
            }
        }
        .map_err(|error| error.to_string())
    };
    if auto_line_height {
        let specimen = layout(
            &content.replace('\n', " "),
            TextOptions {
                bend_angle_degrees: 0.,
                welded: false,
                ..options
            },
        )?;
        let fitted = (options.height_mm * 1.2).max(specimen.height_mm + options.height_mm * 0.2);
        if !fitted.is_finite() || !(0.1..=10_000.).contains(&fitted) {
            return Err("Fitted line height exceeds the supported range".into());
        }
        options.line_height_mm = fitted;
    }
    layout(content, options).map(|layout| (layout, options.line_height_mm))
}

fn caret_positions(
    kind: TextKind,
    font_data: &[u8],
    face_index: u32,
    content: &str,
    options: TextOptions,
    cancel: &AtomicBool,
) -> Option<CaretMap> {
    match kind {
        TextKind::Normal => text::caret_map(
            CaretFont::Outline {
                bytes: font_data,
                face_index,
            },
            content,
            options,
            cancel,
        )
        .ok(),
        TextKind::SingleLine => {
            let font = text::parse_single_line_font(font_data).ok()?;
            text::caret_map(CaretFont::SingleLine(&font), content, options, cancel).ok()
        }
    }
}

pub(super) struct TextEditor {
    /// The point that stays still while typing, in the layout's frame. Absent
    /// until the first layout of existing text, or after realigning it.
    anchor: Option<[f64; 2]>,
    /// Latest caret positions and the translation that places them.
    carets: Option<(CaretMap, [f64; 2])>,
    /// Latest drawing, shown while the next one is prepared. Never applied.
    shown_path: Option<BezPath>,
    typing: canvas::Typing,
    object_id: Option<u64>,
    source_revision: u64,
    placement: [f64; 2],
    center_in_page: Option<([f64; 2], [f64; 2])>,
    object_placement: AffinePlacement,
    kind: TextKind,
    content: String,
    font_family: String,
    font_style: String,
    font_weight: u16,
    italic: bool,
    font_data: Arc<Vec<u8>>,
    face_index: u32,
    bundled_single_line: BundledSingleLineFont,
    mode_drafts: [Option<FontModeDraft>; 2],
    auto_line_height: bool,
    height_mm: f64,
    line_height_mm: f64,
    letter_spacing_mm: f64,
    horizontal_align: HorizontalAlign,
    vertical_align: VerticalAlign,
    uppercase: bool,
    welded: bool,
    bend_angle_degrees: f64,
    generation: u64,
    dirty_since: Option<Instant>,
    job: Option<TextJob>,
    preview: Option<TextLayout>,
    preview_local_path: Option<BezPath>,
    preview_path: Option<BezPath>,
    error: Option<String>,
    font_browser: Option<FontBrowser>,
    font_session: font_session::FontSession,
    font_family_query: String,
    preset_state: super::preset_controls::PresetControlsState,
}

impl TextEditor {
    pub(super) fn has_modal(&self) -> bool {
        self.font_browser.as_ref().is_some_and(FontBrowser::is_open)
    }

    fn new(revision: u64, page_origin: [f64; 2], page_size: [f64; 2]) -> Self {
        Self {
            anchor: None,
            carets: None,
            shown_path: None,
            typing: canvas::Typing::new("Text".len()),
            object_id: None,
            source_revision: revision,
            placement: page_origin,
            center_in_page: Some((page_origin, page_size)),
            object_placement: AffinePlacement::identity(),
            kind: TextKind::Normal,
            content: "Text".to_owned(),
            font_family: "Roboto".to_owned(),
            font_style: "Regular".to_owned(),
            font_weight: 400,
            italic: false,
            font_data: Arc::new(DEFAULT_NORMAL_FONT.to_vec()),
            face_index: 0,
            bundled_single_line: BundledSingleLineFont::Sans,
            mode_drafts: [None, None],
            auto_line_height: true,
            height_mm: 10.0,
            line_height_mm: 12.0,
            letter_spacing_mm: 0.0,
            horizontal_align: HorizontalAlign::Left,
            vertical_align: VerticalAlign::Top,
            uppercase: false,
            welded: false,
            bend_angle_degrees: 0.0,
            generation: 0,
            dirty_since: Some(Instant::now()),
            job: None,
            preview: None,
            preview_local_path: None,
            preview_path: None,
            error: None,
            font_browser: None,
            font_session: Default::default(),
            font_family_query: String::new(),
            preset_state: super::preset_controls::PresetControlsState::menu(),
        }
    }

    fn from_source(
        object_id: u64,
        placement: [f64; 2],
        object_placement: AffinePlacement,
        revision: u64,
        source: &TextSource,
    ) -> Self {
        let kind = if source.monoline {
            TextKind::SingleLine
        } else {
            TextKind::Normal
        };
        let bundled_single_line = BundledSingleLineFont::ALL
            .into_iter()
            .find(|entry| entry.family() == source.font_family)
            .unwrap_or(BundledSingleLineFont::Sans);
        Self {
            anchor: None,
            carets: None,
            shown_path: None,
            typing: canvas::Typing::new(source.content.chars().count()),
            object_id: Some(object_id),
            source_revision: revision,
            placement,
            center_in_page: None,
            object_placement,
            kind,
            content: source.content.clone(),
            font_family: source.font_family.clone(),
            font_style: source.font_style.clone(),
            font_weight: source.font_weight,
            italic: source.italic,
            font_data: source.font_data.clone(),
            face_index: source.face_index,
            bundled_single_line,
            mode_drafts: [None, None],
            auto_line_height: false,
            height_mm: source.height_mm,
            line_height_mm: source.line_height_mm,
            letter_spacing_mm: source.letter_spacing_mm,
            horizontal_align: horizontal_align(source.horizontal_align),
            vertical_align: vertical_align(source.vertical_align),
            uppercase: source.uppercase,
            welded: source.welded,
            bend_angle_degrees: source.bend_angle_degrees,
            generation: 0,
            dirty_since: Some(Instant::now()),
            job: None,
            preview: None,
            preview_local_path: None,
            preview_path: None,
            error: None,
            font_browser: None,
            font_session: Default::default(),
            font_family_query: String::new(),
            preset_state: super::preset_controls::PresetControlsState::menu(),
        }
    }

    fn options(&self) -> TextOptions {
        TextOptions {
            height_mm: self.height_mm,
            line_height_mm: self.line_height_mm,
            letter_spacing_mm: self.letter_spacing_mm,
            horizontal_align: self.horizontal_align,
            vertical_align: self.vertical_align,
            uppercase: self.uppercase,
            welded: self.welded,
            bend_angle_degrees: self.bend_angle_degrees,
        }
    }

    fn set_height(&mut self, height: f64) -> bool {
        let scale = height / self.height_mm;
        let spacing = self.letter_spacing_mm * scale;
        let line_height = self.line_height_mm * scale;
        if !height.is_finite()
            || !(0.1..=10_000.).contains(&height)
            || !spacing.is_finite()
            || !(-10_000.0..=10_000.0).contains(&spacing)
            || !line_height.is_finite()
            || !(0.1..=10_000.).contains(&line_height)
        {
            self.error = Some("Height change exceeds the supported spacing range".into());
            return false;
        }
        self.height_mm = height;
        self.letter_spacing_mm = spacing;
        self.line_height_mm = line_height;
        true
    }

    fn spacing_percent(&self) -> f64 {
        100. * self.letter_spacing_mm / self.height_mm
    }

    fn mark_changed(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.dirty_since = Some(Instant::now());
        self.preview = None;
        self.preview_local_path = None;
        self.preview_path = None;
        self.error = None;
    }

    fn apply_preset(&mut self, preset: TextLayoutPreset) -> Result<bool, String> {
        preset.validate()?;
        let expected = if self.kind == TextKind::Normal {
            TextPresetKind::Outline
        } else {
            TextPresetKind::SingleLine
        };
        if preset.kind != expected {
            return Err("The preset belongs to a different text type".into());
        }
        let horizontal_align = match preset.horizontal_align {
            HorizontalPresetAlign::Left => HorizontalAlign::Left,
            HorizontalPresetAlign::Center => HorizontalAlign::Center,
            HorizontalPresetAlign::Right => HorizontalAlign::Right,
        };
        let vertical_align = match preset.vertical_align {
            VerticalPresetAlign::Bottom => VerticalAlign::Bottom,
            VerticalPresetAlign::Middle => VerticalAlign::Middle,
            VerticalPresetAlign::Top => VerticalAlign::Top,
        };
        let changed = self.auto_line_height
            || self.height_mm != preset.height_mm
            || self.line_height_mm != preset.line_height_mm
            || self.letter_spacing_mm != preset.letter_spacing_mm
            || self.horizontal_align != horizontal_align
            || self.vertical_align != vertical_align
            || self.uppercase != preset.uppercase
            || self.welded != preset.welded
            || self.bend_angle_degrees != preset.bend_angle_degrees;
        let realigned =
            self.horizontal_align != horizontal_align || self.vertical_align != vertical_align;
        if realigned && self.object_id.is_some() {
            self.anchor = None;
        }
        if changed {
            self.auto_line_height = false;
            self.height_mm = preset.height_mm;
            self.line_height_mm = preset.line_height_mm;
            self.letter_spacing_mm = preset.letter_spacing_mm;
            self.horizontal_align = horizontal_align;
            self.vertical_align = vertical_align;
            self.uppercase = preset.uppercase;
            self.welded = preset.welded;
            self.bend_angle_degrees = preset.bend_angle_degrees;
        }
        Ok(changed)
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(job) = self.job.take() {
            match job.receiver.try_recv() {
                Ok(output) => {
                    if job.revision == self.source_revision {
                        self.adopt_output(output, job.generation == self.generation);
                    }
                }
                Err(mpsc::TryRecvError::Empty) => self.job = Some(job),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("Text layout worker stopped unexpectedly".to_owned());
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
            let kind = self.kind;
            let content = self.content.clone();
            let font_data = self.font_data.clone();
            let face_index = self.face_index;
            let options = self.options();
            let auto_line_height = self.auto_line_height;
            let (sender, receiver) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let worker_cancel = Arc::clone(&cancel);
            self.job = Some(TextJob {
                cancel,
                receiver,
                revision,
                generation,
                started: Instant::now(),
            });
            std::thread::spawn(move || {
                let result = prepare_text_preview(
                    kind,
                    &font_data,
                    face_index,
                    &content,
                    options,
                    auto_line_height,
                    &worker_cancel,
                );
                let line_height_mm = match &result {
                    Ok((_, fitted)) => *fitted,
                    Err(_) if auto_line_height => options.height_mm * 1.2,
                    Err(_) => options.line_height_mm,
                };
                let options = TextOptions {
                    line_height_mm,
                    ..options
                };
                let carets = caret_positions(
                    kind,
                    &font_data,
                    face_index,
                    &content,
                    options,
                    &worker_cancel,
                );
                let _ = sender.send(TextOutput {
                    result,
                    carets,
                    options,
                    lines: content.split('\n').count(),
                });
            });
        }
        if self.job.is_some() || self.dirty_since.is_some() {
            ctx.request_repaint_after(Duration::from_millis(20));
        }
    }

    /// Place a finished layout. A superseded one only refreshes what is shown.
    fn adopt_output(&mut self, output: TextOutput, current: bool) {
        let TextOutput {
            result,
            carets,
            options,
            lines,
        } = output;
        let translation = match (&result, self.center_in_page, self.anchor, &carets) {
            (Ok((layout, _)), Some((origin, size)), ..) => Some([
                origin[0] + (size[0] - layout.width_mm) * 0.5 - layout.bounds_mm.x0,
                origin[1] + (size[1] - layout.height_mm) * 0.5 - layout.bounds_mm.y0,
            ]),
            (_, None, Some(anchor), Some(carets)) => {
                Some(canvas::anchored(anchor, carets, &options, lines))
            }
            // Without an anchor the drawing stays where it was.
            (Ok((layout, _)), None, ..) => Some([
                self.placement[0] - layout.bounds_mm.x0,
                self.placement[1] - layout.bounds_mm.y0,
            ]),
            _ => self.carets.as_ref().map(|(_, translation)| *translation),
        };
        match (result, translation) {
            (Ok((layout, line_height_mm)), Some(translation)) => {
                let placement = [
                    translation[0] + layout.bounds_mm.x0,
                    translation[1] + layout.bounds_mm.y0,
                ];
                let local_path = place_layout(&layout, placement);
                let path = self.object_placement.map_path(local_path.clone());
                self.shown_path = Some(path.clone());
                if current {
                    self.line_height_mm = line_height_mm;
                    self.placement = placement;
                    if self.center_in_page.is_none() && self.anchor.is_none() {
                        self.anchor = carets
                            .as_ref()
                            .map(|c| canvas::anchor_of(translation, c, &options, lines));
                    }
                    self.preview_path = Some(path);
                    self.preview_local_path = Some(local_path);
                    self.preview = Some(layout);
                    self.error = None;
                }
            }
            (result, _) => {
                if current {
                    self.shown_path = None;
                    self.preview = None;
                    self.preview_local_path = None;
                    self.preview_path = None;
                    // Nothing typed yet is not a failure.
                    self.error = result.err().filter(|_| canvas::has_letters(&self.content));
                }
            }
        }
        if let (Some(carets), Some(translation)) = (carets, translation) {
            self.carets = Some((carets, translation));
        }
    }

    fn current_font(&self) -> SelectedFont {
        match self.kind {
            TextKind::Normal => SelectedFont::Outline {
                family: self.font_family.clone(),
                style_name: self.font_style.clone(),
                weight: self.font_weight,
                italic: self.italic,
                bytes: Arc::clone(&self.font_data),
                face_index: self.face_index,
            },
            TextKind::SingleLine => SelectedFont::SingleLine {
                family: self.font_family.clone(),
                bytes: Arc::clone(&self.font_data),
            },
        }
    }

    fn change_font_kind(&mut self, kind: TextKind) {
        if self.kind == kind {
            return;
        }
        self.font_session.cancel_selection();
        let index = usize::from(self.kind == TextKind::SingleLine);
        self.mode_drafts[index] = Some(FontModeDraft {
            font: self.current_font(),
            welded: self.welded,
            bend_angle_degrees: self.bend_angle_degrees,
        });
        let next = usize::from(kind == TextKind::SingleLine);
        let draft = self.mode_drafts[next]
            .clone()
            .unwrap_or_else(|| FontModeDraft {
                font: match kind {
                    TextKind::Normal => SelectedFont::Outline {
                        family: "Roboto".to_owned(),
                        style_name: "Regular".to_owned(),
                        weight: 400,
                        italic: false,
                        bytes: Arc::new(DEFAULT_NORMAL_FONT.to_vec()),
                        face_index: 0,
                    },
                    TextKind::SingleLine => SelectedFont::SingleLine {
                        family: self.bundled_single_line.family().to_owned(),
                        bytes: Arc::new(self.bundled_single_line.bytes().to_vec()),
                    },
                },
                welded: false,
                bend_angle_degrees: 0.0,
            });
        self.preset_state = super::preset_controls::PresetControlsState::menu();
        self.apply_font_selection(draft.font);
        if kind == TextKind::Normal {
            self.welded = draft.welded;
            self.bend_angle_degrees = draft.bend_angle_degrees;
        }
    }

    fn open_font_browser(&mut self) {
        match FontBrowser::new(self.content.clone()) {
            Ok(browser) => {
                self.font_browser = Some(
                    browser
                        .with_library(
                            Arc::clone(&self.font_session.catalog),
                            self.font_session.strokes.clone(),
                        )
                        .with_preview_options(self.options())
                        .with_current_font(self.current_font())
                        .with_scan_warning(
                            self.font_session
                                .skipped_warning(self.kind == TextKind::SingleLine),
                        ),
                );
            }
            Err(error) => self.error = Some(error.to_string()),
        }
    }

    /// Family and style rows with their icon commands. Returns whether a text
    /// option changed; font choices go through the font session.
    fn font_controls(&mut self, ui: &mut egui::Ui, caption: egui::Id) -> bool {
        let ctx = ui.ctx().clone();
        let mut chosen = None;
        let mut changed = false;
        let catalog = Arc::clone(&self.font_session.catalog);
        let icon = Vec2::new(ICON_WIDTH, super::form_controls::FIELD_HEIGHT);
        let gap = ui.spacing().item_spacing.x;
        let normal = self.kind == TextKind::Normal;
        let idle = !self.font_session.busy();
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 2. * (icon.x + gap)).max(40.);
            if normal {
                let families: Vec<_> = catalog
                    .entries()
                    .iter()
                    .map(|entry| entry.family.as_str())
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect();
                let mut family = None;
                ui.add_enabled_ui(idle, |ui| {
                    let family_selector = egui::ComboBox::from_id_salt("text-font-family")
                        .close_behavior(egui::popup::PopupCloseBehavior::CloseOnClickOutside)
                        .width(width)
                        .selected_text(&self.font_family)
                        .truncate()
                        .show_ui(ui, |ui| {
                            let search_name = tr(&ctx, "font_browser.search");
                            let search = ui.add(
                                egui::TextEdit::singleline(&mut self.font_family_query)
                                    .hint_text(&search_name),
                            );
                            ctx.accesskit_node_builder(search.id, |node| {
                                node.set_label(search_name.as_str())
                            });
                            let query = self.font_family_query.to_lowercase();
                            let visible: Vec<_> = families
                                .iter()
                                .filter(|name| name.to_lowercase().contains(&query))
                                .collect();
                            egui::ScrollArea::vertical().max_height(240.).show_rows(
                                ui,
                                22.,
                                visible.len(),
                                |ui, rows| {
                                    for row in rows {
                                        let name = *visible[row];
                                        if ui
                                            .selectable_label(name == self.font_family, name)
                                            .clicked()
                                        {
                                            family = Some(name.to_owned());
                                        }
                                    }
                                },
                            );
                            family.is_some()
                        });
                    super::form_controls::finish_combo_choice(
                        family_selector,
                        caption,
                        &self.font_family,
                    );
                });
                if let Some(family) = family {
                    chosen = catalog
                        .entries()
                        .iter()
                        .filter(|entry| entry.family == family)
                        .min_by_key(|entry| {
                            (
                                usize::from(
                                    matches!(
                                        entry.style,
                                        crate::font_catalog::FontStyle::Italic
                                            | crate::font_catalog::FontStyle::Oblique
                                    ) != self.italic,
                                ),
                                entry.weight.abs_diff(self.font_weight),
                                usize::from(entry.style_name != self.font_style),
                            )
                        })
                        .map(|entry| entry.id);
                }
            } else {
                let mut stroke = None;
                ui.add_enabled_ui(idle, |ui| {
                    let selector = egui::ComboBox::from_id_salt("single-line-font")
                        .width(width)
                        .selected_text(&self.font_family)
                        .truncate()
                        .show_ui(ui, |ui| {
                            for entry in &self.font_session.strokes {
                                if ui
                                    .selectable_label(entry.bytes == self.font_data, &entry.family)
                                    .clicked()
                                {
                                    stroke = Some(SelectedFont::SingleLine {
                                        family: entry.family.clone(),
                                        bytes: Arc::clone(&entry.bytes),
                                    });
                                }
                            }
                            stroke.is_some()
                        });
                    super::form_controls::finish_combo_choice(selector, caption, &self.font_family);
                });
                if let Some(font) = stroke {
                    self.apply_font_selection(font);
                }
            }
            if super::icons::toggle(
                ui,
                "font-browse",
                &tr(&ctx, "text_editor.browse"),
                idle && !self.font_session.working(),
                false,
                icon,
            )
            .clicked()
            {
                self.open_font_browser();
            }
            if super::icons::toggle(
                ui,
                "font-load",
                &tr(&ctx, "font_browser.load"),
                idle,
                false,
                icon,
            )
            .clicked()
            {
                let picker = rfd::FileDialog::new();
                let picker = match self.kind {
                    TextKind::Normal => picker.add_filter(
                        tr(&ctx, "file_filter.outline_fonts"),
                        &["ttf", "otf", "ttc", "otc"],
                    ),
                    TextKind::SingleLine => {
                        picker.add_filter(tr(&ctx, "file_filter.single_line_font"), &["svg"])
                    }
                };
                if let Some(path) = picker.pick_file() {
                    self.font_session.load(path, self.kind);
                }
            }
        });
        let styles: Vec<_> = catalog
            .entries()
            .iter()
            .filter(|entry| entry.family == self.font_family)
            .collect();
        let bold = self.font_weight >= 700;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 3. * (icon.x + gap)).max(40.);
            ui.add_enabled_ui(normal && idle, |ui| {
                let value = if normal {
                    self.font_style.clone()
                } else {
                    tr(&ctx, "text_editor.single_line")
                };
                let selector = egui::ComboBox::from_id_salt("text-font-style")
                    .width(width)
                    .selected_text(&value)
                    .truncate()
                    .show_ui(ui, |ui| {
                        let mut selected = false;
                        for entry in &styles {
                            if ui
                                .selectable_label(
                                    self.font_session.current_id == Some(entry.id),
                                    &entry.style_name,
                                )
                                .on_hover_text(format!("{} · {}", entry.style_name, entry.id))
                                .clicked()
                            {
                                chosen = Some(entry.id);
                                selected = true;
                            }
                        }
                        selected
                    });
                super::form_controls::finish_named_combo_choice(
                    selector,
                    &tr(&ctx, "text_editor.style"),
                    &value,
                );
            });
            for (key, label, desired_bold, desired_italic, active) in [
                ("text-bold", "text_editor.bold", !bold, self.italic, bold),
                (
                    "text-italic",
                    "text_editor.italic",
                    bold,
                    !self.italic,
                    self.italic,
                ),
            ] {
                let target = styles
                    .iter()
                    .filter(|entry| {
                        (entry.weight >= 700) == desired_bold
                            && matches!(
                                entry.style,
                                crate::font_catalog::FontStyle::Italic
                                    | crate::font_catalog::FontStyle::Oblique
                            ) == desired_italic
                    })
                    .min_by_key(|entry| {
                        entry.weight.abs_diff(if desired_bold { 700 } else { 400 })
                    });
                let enabled = normal && idle && target.is_some();
                let name = tr(&ctx, label);
                // A disabled style names what stops it.
                let tooltip = if enabled {
                    name
                } else {
                    format!(
                        "{name}: {}",
                        tr(
                            &ctx,
                            if normal {
                                "text_editor.no_style"
                            } else {
                                "text_editor.single_style"
                            },
                        )
                    )
                };
                if super::icons::toggle(ui, key, &tooltip, enabled, normal && active, icon)
                    .clicked()
                {
                    chosen = target.map(|entry| entry.id);
                }
            }
            if super::icons::toggle(
                ui,
                "text-uppercase",
                &tr(&ctx, "text_editor.uppercase"),
                true,
                self.uppercase,
                icon,
            )
            .clicked()
            {
                self.uppercase = !self.uppercase;
                changed = true;
            }
        });
        if let Some(id) = chosen {
            self.font_session.select_outline(id);
        }
        if self.font_session.working() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr(&ctx, "text_editor.loading_fonts"));
            });
        }
        if let Some(error) = &self.font_session.error {
            form_controls::error_details(ui, "text_editor.font_failed", error);
        }
        changed
    }

    /// Where the text sits on its anchor, as two groups of drawn choices.
    fn alignment_controls(&mut self, ui: &mut egui::Ui) -> bool {
        let ctx = ui.ctx().clone();
        let mut changed = false;
        ui.label(tr(&ctx, "text_editor.alignment"));
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.;
            let size = Vec2::splat(ICON_WIDTH);
            let free = ui.available_width() - 6. * size.x - 5. * 2.;
            let name =
                |group: &str, value: &str| format!("{}: {}", tr(&ctx, group), tr(&ctx, value));
            for (value, icon, key) in [
                (HorizontalAlign::Left, "text-align-left", "text_editor.left"),
                (
                    HorizontalAlign::Center,
                    "text-align-center",
                    "text_editor.center",
                ),
                (
                    HorizontalAlign::Right,
                    "text-align-right",
                    "text_editor.right",
                ),
            ] {
                let tooltip = name("text_editor.horizontal", key);
                let selected = self.horizontal_align == value;
                if super::icons::toggle(ui, icon, &tooltip, true, selected, size).clicked()
                    && !selected
                {
                    self.horizontal_align = value;
                    changed = true;
                }
            }
            ui.add_space(free.max(8.));
            for (value, icon, key) in [
                (VerticalAlign::Top, "text-align-top", "text_editor.top"),
                (
                    VerticalAlign::Middle,
                    "text-align-middle",
                    "text_editor.middle",
                ),
                (
                    VerticalAlign::Bottom,
                    "text-align-bottom",
                    "text_editor.bottom",
                ),
            ] {
                let tooltip = name("text_editor.vertical", key);
                let selected = self.vertical_align == value;
                if super::icons::toggle(ui, icon, &tooltip, true, selected, size).clicked()
                    && !selected
                {
                    self.vertical_align = value;
                    changed = true;
                }
            }
        });
        // Existing text stays put; a new one grows from the clicked point.
        if changed && self.object_id.is_some() {
            self.anchor = None;
        }
        changed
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
                self.kind = TextKind::Normal;
                self.font_family = family;
                self.font_style = style_name;
                self.font_weight = weight;
                self.italic = italic;
                self.font_data = bytes;
                self.face_index = face_index;
            }
            SelectedFont::SingleLine { family, bytes } => {
                self.kind = TextKind::SingleLine;
                self.font_family = family;
                self.font_style = "Regular".to_owned();
                self.font_weight = 400;
                self.italic = false;
                self.welded = false;
                self.bend_angle_degrees = 0.0;
                self.font_data = bytes;
                self.face_index = 0;
                if let Some(font) = BundledSingleLineFont::ALL
                    .into_iter()
                    .find(|font| font.family() == self.font_family)
                {
                    self.bundled_single_line = font;
                }
            }
        }
        self.font_session.admit(self.current_font());
        self.mark_changed();
    }

    fn handle_font_browser_event(&mut self, event: FontBrowserEvent) {
        self.font_browser = None;
        if let FontBrowserEvent::Selected(selected) = event {
            self.apply_font_selection(selected);
        }
    }
}

impl Studio {
    /// The Browse fonts button of an open text editor, for the diagnostic bridge.
    /// Open the preset list of an open text editor, for the diagnostic bridge.
    pub(super) fn reveal_text_presets(&mut self) -> bool {
        let Some(editor) = self.text_editor.as_mut() else {
            return false;
        };
        editor.preset_state.reveal();
        true
    }

    pub(super) fn show_text_font_browser(&mut self) -> bool {
        let Some(editor) = self.text_editor.as_mut() else {
            return false;
        };
        editor.open_font_browser();
        true
    }

    pub(super) fn open_text_editor(&mut self, edit_existing: bool) {
        if !edit_existing {
            self.begin_content_placement(super::content_placement::ContentPlacementKind::Text);
            return;
        }
        self.open_text_editor_at(true, [0.0, 0.0]);
    }

    pub(super) fn open_text_editor_at(&mut self, edit_existing: bool, anchor: [f64; 2]) {
        if edit_existing && self.attached_text_selection_available() {
            self.open_text_path_editor();
            return;
        }
        if !edit_existing {
            self.return_to_page_editing();
        }
        if edit_existing && !self.require_editable_selection() {
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        if edit_existing && self.selected_ids().len() != 1 {
            self.notice = self.notice_text("text.notice.select_to_edit");
            return;
        }
        let editor = if edit_existing {
            let Some(object_id) = self.selected else {
                self.notice = self.notice_text("text.notice.select_to_edit");
                return;
            };
            let Some(object) = self
                .doc
                .objects
                .iter()
                .find(|object| object.id == object_id)
            else {
                return;
            };
            let Some(ContentSource::Text(source)) = object.content_source.as_ref() else {
                self.notice = self.notice_text("text.notice.not_editable");
                return;
            };
            TextEditor::from_source(
                object_id,
                object.origin,
                object.placement,
                self.revision,
                source,
            )
        } else {
            let page_size = self.doc.page_size();
            let mut editor = TextEditor::new(self.revision, anchor, page_size);
            editor.center_in_page = None;
            editor.anchor = Some(anchor);
            editor
        };
        self.begin_editor(EditorKind::Text);
        self.text_editor = Some(editor);
        self.set_tool(Tool::Select);
    }

    pub(super) fn text_preview_path(&self) -> Option<&BezPath> {
        self.text_editor
            .as_ref()
            .and_then(|editor| editor.preview_path.as_ref().or(editor.shown_path.as_ref()))
    }

    /// The artwork being retyped is replaced on screen by its draft.
    pub(super) fn text_editor_hides(&self, id: u64) -> bool {
        self.text_editor.as_ref().is_some_and(|editor| {
            editor.object_id == Some(id)
                && (editor.preview_path.is_some()
                    || editor.shown_path.is_some()
                    || !canvas::has_letters(&editor.content))
        })
    }

    /// A press of the Text tool: retype the text under it, or start an empty one.
    pub(super) fn start_text_at(&mut self, anchor: [f64; 2]) {
        let existing = self.hit(anchor).filter(|id| {
            self.doc.objects.iter().any(|object| {
                object.id == *id && matches!(object.content_source, Some(ContentSource::Text(_)))
            })
        });
        if let Some(id) = existing {
            self.return_to_page_editing();
            self.select_single(Some(id));
            self.open_text_editor_at(true, anchor);
            if let Some(editor) = self.text_editor.as_mut() {
                editor.point_caret_at(anchor);
            }
            return;
        }
        self.open_text_editor_at(false, anchor);
        self.set_text_draft(String::new());
    }

    /// Replace the content of the open draft, with the caret at its end.
    pub(super) fn set_text_draft(&mut self, content: String) {
        if let Some(editor) = self.text_editor.as_mut() {
            editor.typing = canvas::Typing::new(content.chars().count());
            editor.content = content;
            editor.mark_typed();
        }
    }

    pub(super) fn text_editor_sidebar(&mut self, ctx: &egui::Context) {
        let Some(mut editor) = self.text_editor.take() else {
            return;
        };
        editor.font_session.initialize(
            self.preferences_path.with_file_name("stroke-fonts"),
            editor.current_font(),
        );
        if let Some(font) = editor.font_session.poll(editor.kind) {
            editor.apply_font_selection(font);
        }
        if editor.font_session.working() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        editor.poll(ctx);
        let mut apply = false;
        let mut preset_event = super::preset_controls::PresetEvent::None;
        let mut preset_changed = false;
        let preferences_before = self.preferences.clone();
        let panel_preferences = self.preferences.panels.clone();
        let language = self.preferences.display.language;
        let browser_was_open = editor
            .font_browser
            .as_ref()
            .is_some_and(FontBrowser::is_open);
        let mut cancel = !browser_was_open && ctx.input(|input| input.key_pressed(Key::Escape));
        // Taken before either text field, where Return would start a new line.
        if !browser_was_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::Enter))
        {
            editor.typing.confirm = true;
        }
        super::ui::side_panel(ctx, &panel_preferences, "preparation").show(ctx, |ui| {
            super::ui::header(
                ui,
                &if editor.object_id.is_some() {
                    tr(ctx, "text_editor.edit")
                } else {
                    tr(ctx, "text_editor.content")
                },
            );
            let footer = super::editor_footer::EditorFooter::reserve(ui);
            let mut body = footer.body(ui);
            let ui = &mut body;
            let body_height = ui.available_height().max(0.);
            egui::ScrollArea::vertical()
                .max_height(body_height)
                .show(ui, |ui| {
                    // The single preset control leads the panel, as in the other editors.
                    let namespace = if editor.kind == TextKind::Normal {
                        OUTLINE_PRESET_NAMESPACE
                    } else {
                        SINGLE_LINE_PRESET_NAMESPACE
                    };
                    let mut preset = TextLayoutPreset::capture(&editor);
                    editor
                        .preset_state
                        .set_selector_width(Some(ui.available_width()));
                    ui.add_space(6.);
                    preset_event = super::preset_controls::show_preset_controls_with_loader(
                        ui,
                        language,
                        &mut self.preferences,
                        namespace,
                        &mut preset,
                        &mut editor.preset_state,
                        load_text_preset,
                    );
                    if preset_event == super::preset_controls::PresetEvent::Loaded {
                        match editor.apply_preset(preset) {
                            Ok(changed) => preset_changed |= changed,
                            Err(error) => editor.error = Some(error),
                        }
                    }
                    ui.add_space(8.);
                    // The same draft as on the page, for fonts or settings that
                    // are hard to read there.
                    let caption = ui.label(tr(ctx, "text_editor.content"));
                    let id = editor.panel_input_id();
                    let field = super::form_controls::bounded_multiline(
                        ui,
                        "text-content-scroll",
                        90.,
                        egui::TextEdit::multiline(&mut editor.content)
                            .id(id)
                            .desired_rows(3)
                            .char_limit(4096)
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(caption.id);
                    if field.changed() {
                        editor.mark_typed();
                    }
                    if field.has_focus() {
                        editor.follow_panel_field(ctx, id);
                    }
                    let key = if cfg!(target_os = "macos") {
                        "Cmd"
                    } else {
                        "Ctrl"
                    };
                    super::form_controls::note(
                        ui,
                        super::localization::text_with(
                            ctx,
                            "text_editor.canvas_hint",
                            &[("key", key.to_owned())],
                        ),
                    );
                    ui.add_space(4.);
                    let mut changed = false;
                    ui.scope(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.;
                        let mut kind = editor.kind;
                        super::panel_tabs::strip(
                            ui,
                            "text-kinds",
                            &mut kind,
                            &[
                                (TextKind::Normal, tr(ctx, "text_editor.normal")),
                                (TextKind::SingleLine, tr(ctx, "text_editor.single_line")),
                            ],
                        );
                        editor.change_font_kind(kind);
                        super::panel_tabs::attached_content(
                            ui,
                            super::panel_tabs::Placement::Top,
                            8,
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 8.;
                                super::form_controls::compact_fields(ui);
                                let caption = ui.label(tr(ctx, "text_editor.font"));
                                changed |= editor.font_controls(ui, caption.id);
                            },
                        );
                    });
                    ui.add_space(4.);
                    let decimals = super::ui::decimal_places(ctx);
                    ui.columns(2, |columns| {
                        let mut height = editor.height_mm;
                        if text_metric(
                            &mut columns[0],
                            "text_editor.height",
                            &mut height,
                            0.1..=10_000.,
                            " mm",
                            decimals,
                        )
                        .changed()
                        {
                            changed |= editor.set_height(height);
                        }
                        let line = &mut columns[1];
                        line.label(tr(ctx, "text_editor.line_height"));
                        line.horizontal(|ui| {
                            let gap = ui.spacing().item_spacing.x;
                            let width = (ui.available_width() - ICON_WIDTH - gap).max(20.);
                            if super::form_controls::numeric_field(
                                ui,
                                crate::app::numeric_stepper::DragValue::new(
                                    &mut editor.line_height_mm,
                                )
                                .range(0.1..=10_000.)
                                .clamp_existing_to_range(false)
                                .fixed_decimals(decimals)
                                .suffix(" mm"),
                                width,
                            )
                            .changed()
                            {
                                editor.auto_line_height = false;
                                changed = true;
                            }
                            // Pressed while the line height follows the text.
                            if super::icons::toggle(
                                ui,
                                "line-fit",
                                &format!(
                                    "{}: {}",
                                    tr(ctx, "text_editor.fit"),
                                    tr(ctx, "text_editor.fit_help")
                                ),
                                true,
                                editor.auto_line_height,
                                Vec2::new(ICON_WIDTH, super::form_controls::FIELD_HEIGHT),
                            )
                            .clicked()
                            {
                                editor.auto_line_height = true;
                                changed = true;
                            }
                        });
                    });
                    ui.columns(2, |columns| {
                        let mut percent = editor.spacing_percent();
                        let bound = 100. * 10_000. / editor.height_mm;
                        if text_metric(
                            &mut columns[0],
                            "text_editor.horizontal_spacing",
                            &mut percent,
                            -bound..=bound,
                            " %",
                            decimals,
                        )
                        .changed()
                        {
                            editor.letter_spacing_mm = editor.height_mm * (percent / 100.);
                            changed = true;
                        }
                        if editor.kind == TextKind::Normal {
                            changed |= text_metric(
                                &mut columns[1],
                                "text_editor.bend",
                                &mut editor.bend_angle_degrees,
                                -300.0..=300.0,
                                "°",
                                1,
                            )
                            .on_hover_text(tr(ctx, "text_editor.bend_help"))
                            .changed();
                        }
                    });
                    if editor.kind == TextKind::Normal
                        && editor.content.contains('\n')
                        && editor.bend_angle_degrees != 0.
                    {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            tr(ctx, "text_editor.bend_single"),
                        );
                    }
                    ui.add_space(4.);
                    changed |= editor.alignment_controls(ui);
                    ui.add_space(4.);
                    changed |= ui
                        .add_enabled(
                            editor.kind == TextKind::Normal,
                            egui::Checkbox::new(&mut editor.welded, tr(ctx, "text_editor.weld")),
                        )
                        .on_hover_text(tr(ctx, "text_editor.weld_help"))
                        .on_disabled_hover_text(tr(ctx, "text_editor.single_no_weld"))
                        .changed();
                    if changed {
                        editor.mark_changed();
                    }
                    // Quick layouts finish between keystrokes: only a slow one shows.
                    if editor
                        .job
                        .as_ref()
                        .is_some_and(|job| job.started.elapsed() > SLOW_LAYOUT)
                    {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(tr(ctx, "text_editor.updating"));
                        });
                    }
                    if let Some(error) = &editor.error {
                        form_controls::error_details(ui, "text.notice.preview_failed", error);
                    }
                    if let (Some(layout), Some((_, page_size))) =
                        (&editor.preview, editor.center_in_page)
                    {
                        if layout.width_mm > page_size[0] || layout.height_mm > page_size[1] {
                            ui.colored_label(
                                ui.visuals().warn_fg_color,
                                tr(ctx, "text_editor.outside_page"),
                            );
                        }
                    }
                });
            let idle =
                editor.job.is_none() && editor.dirty_since.is_none() && !editor.font_session.busy();
            let ready = editor.preview_path.is_some() && idle;
            let reason = if canvas::has_letters(&editor.content) {
                String::new()
            } else {
                tr(ctx, "text_editor.write_first")
            };
            let buttons = footer.actions_with_reason(ui, ready, &reason);
            cancel |= buttons.cancel;
            apply = buttons.apply;
            // Confirmation asked from the canvas waits for the current layout.
            if editor.typing.confirm {
                if !canvas::has_letters(&editor.content) {
                    cancel = true;
                } else if ready {
                    apply = true;
                } else if idle {
                    editor.typing.confirm = false;
                }
                ctx.request_repaint();
            }
        });
        let browser_text = editor.content.clone();
        let browser_event = if let Some(browser) = editor.font_browser.as_mut() {
            browser.set_text(browser_text);
            browser.show(ctx)
        } else {
            None
        };
        if let Some(event) = browser_event {
            editor.handle_font_browser_event(event);
        }
        if preset_changed {
            editor.mark_changed();
        }
        super::preset_controls::persist_preset_controls(
            &self.preferences_path,
            preferences_before,
            &mut self.preferences,
            preset_event,
            &mut editor.preset_state,
        );
        if cancel {
            self.notice = self.notice_text("text.notice.cancelled");
        } else if apply {
            let field_id = editor.panel_input_id();
            self.text_editor = Some(editor);
            self.apply_text_editor();
            if self.text_editor.is_some() {
                ctx.memory_mut(|m| m.request_focus(field_id));
            }
        } else {
            self.text_editor = Some(editor);
        }
    }

    fn apply_text_editor(&mut self) {
        let Some(editor) = self.text_editor.as_mut() else {
            return;
        };
        editor.typing.confirm = false;
        if editor.source_revision != self.revision {
            self.text_editor = None;
            self.notice = self.notice_text("text.notice.document_changed");
            return;
        }
        if editor.object_id.is_none()
            && self.doc.objects.len() >= crate::document::MAX_DOCUMENT_OBJECTS
        {
            self.notice = self.notice_text("text.notice.object_limit");
            return;
        }
        let Some(path) = editor.preview_local_path.as_ref() else {
            if let Some(error) = editor.error.clone() {
                self.fail_notice("text.notice.preview_failed", error);
            } else {
                self.notice = self.notice_text("text.notice.wait_for_preview");
            }
            return;
        };
        let editing_existing = editor.object_id.is_some();
        let before = self.doc.clone();
        let target = match editor.object_id {
            Some(object_id) => crate::commands::text::TextTarget::Update { object_id },
            None => crate::commands::text::TextTarget::Create {
                name: text_artwork_name(&editor.content),
                location: self.doc.active_page.into(),
                layer_id: self.doc.active_layer_id(),
                origin_mm: editor.placement,
            },
        };
        let source = TextSource {
            content: editor.content.clone(),
            font_family: editor.font_family.clone(),
            font_style: editor.font_style.clone(),
            font_weight: editor.font_weight,
            italic: editor.italic,
            welded: editor.welded,
            bend_angle_degrees: editor.bend_angle_degrees,
            font_data: editor.font_data.clone(),
            face_index: editor.face_index,
            monoline: editor.kind == TextKind::SingleLine,
            height_mm: editor.height_mm,
            line_height_mm: editor.line_height_mm,
            letter_spacing_mm: editor.letter_spacing_mm,
            horizontal_align: horizontal_align_value(editor.horizontal_align),
            vertical_align: vertical_align_value(editor.vertical_align),
            uppercase: editor.uppercase,
        };
        let prepared = match crate::commands::text::propose_generated(
            &self.doc,
            source,
            path.clone(),
            &target,
            &AtomicBool::new(false),
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                self.fail_notice("text.notice.apply_failed", error);
                return;
            }
        };
        self.text_editor = None;
        let object_id = prepared.selection[0];
        self.doc = prepared.document;
        if self.commit_change(before) {
            self.selection.clear();
            self.selection.insert(object_id);
            self.selected = Some(object_id);
            self.notice = self.notice_text(if editing_existing {
                "text.notice.updated"
            } else {
                "text.notice.created"
            });
        }
    }
}

fn place_layout(layout: &TextLayout, placement: [f64; 2]) -> BezPath {
    crate::commands::text::place_layout(layout, placement)
}

fn horizontal_align(value: u8) -> HorizontalAlign {
    match value {
        1 => HorizontalAlign::Center,
        2 => HorizontalAlign::Right,
        _ => HorizontalAlign::Left,
    }
}

fn vertical_align(value: u8) -> VerticalAlign {
    match value {
        1 => VerticalAlign::Middle,
        2 => VerticalAlign::Top,
        _ => VerticalAlign::Bottom,
    }
}

fn horizontal_align_value(value: HorizontalAlign) -> u8 {
    match value {
        HorizontalAlign::Left => 0,
        HorizontalAlign::Center => 1,
        HorizontalAlign::Right => 2,
    }
}

fn vertical_align_value(value: VerticalAlign) -> u8 {
    match value {
        VerticalAlign::Bottom => 0,
        VerticalAlign::Middle => 1,
        VerticalAlign::Top => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn height_edit_scales_metrics_and_rejects_invalid_changes_atomically() {
        let mut editor = TextEditor::new(0, [0.; 2], [100.; 2]);
        editor.letter_spacing_mm = -0.3125;
        editor.line_height_mm = 13.75;
        assert!(editor.set_height(20.));
        assert_eq!(editor.letter_spacing_mm, -0.625);
        assert_eq!(editor.line_height_mm, 27.5);
        assert_eq!(editor.spacing_percent(), -3.125);
        let before = editor.options();
        assert!(!editor.set_height(10_000.));
        assert_eq!(editor.options(), before);
    }

    #[test]
    fn fit_uses_straight_specimen_ink_and_final_multiline_layout() {
        let cancel = AtomicBool::new(false);
        let options = TextOptions::default();
        let specimen = text::layout_outline(DEFAULT_NORMAL_FONT, 0, "Ág ç", options).unwrap();
        let expected_step = 12_f64.max(specimen.height_mm + 2.);
        let (actual, step) = prepare_text_preview(
            TextKind::Normal,
            DEFAULT_NORMAL_FONT,
            0,
            "Ág\nç",
            options,
            true,
            &cancel,
        )
        .unwrap();
        assert_eq!(step, expected_step);
        let expected = text::layout_outline(
            DEFAULT_NORMAL_FONT,
            0,
            "Ág\nç",
            TextOptions {
                line_height_mm: step,
                ..options
            },
        )
        .unwrap();
        assert_eq!(actual.width_mm, expected.width_mm);
        assert_eq!(actual.height_mm, expected.height_mm);
    }

    #[test]
    fn manual_spacing_is_exact_and_cancelled_fit_returns_no_result() {
        let options = TextOptions {
            line_height_mm: 0.123456789,
            letter_spacing_mm: -0.987654321,
            ..TextOptions::default()
        };
        let (_, step) = prepare_text_preview(
            TextKind::Normal,
            DEFAULT_NORMAL_FONT,
            0,
            "Ag\nç",
            options,
            false,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(step.to_bits(), options.line_height_mm.to_bits());
        assert!(prepare_text_preview(
            TextKind::Normal,
            DEFAULT_NORMAL_FONT,
            0,
            "Ag\nç",
            options,
            true,
            &AtomicBool::new(true)
        )
        .is_err());
    }

    #[test]
    fn preset_application_disables_automatic_spacing_even_with_same_values() {
        let mut editor = TextEditor::new(0, [0.; 2], [100.; 2]);
        let preset = TextLayoutPreset::capture(&editor);
        assert!(editor.apply_preset(preset).unwrap());
        assert!(!editor.auto_line_height);
    }

    #[test]
    fn stale_fit_cannot_replace_current_metrics_or_preview() {
        let mut editor = TextEditor::new(0, [0.; 2], [100.; 2]);
        editor.dirty_since = None;
        let (sender, receiver) = mpsc::channel();
        let layout = text::layout_outline(DEFAULT_NORMAL_FONT, 0, "M", editor.options()).unwrap();
        let options = editor.options();
        sender
            .send(TextOutput {
                result: Ok((layout, 99.)),
                carets: None,
                options,
                lines: 1,
            })
            .unwrap();
        editor.job = Some(TextJob {
            started: Instant::now(),
            cancel: Arc::new(AtomicBool::new(false)),
            receiver,
            revision: editor.source_revision,
            generation: editor.generation.wrapping_sub(1),
        });
        editor.poll(&egui::Context::default());
        assert_eq!(editor.line_height_mm, 12.);
        assert!(editor.preview.is_none());
    }

    #[test]
    fn popup_escape_preserves_text_draft_until_second_escape() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let before = studio.doc.clone();
        let mut editor = TextEditor::new(0, [0., 0.], [100., 100.]);
        editor.content = "Keep this draft".into();
        studio.text_editor = Some(editor);
        for popup in [true, false] {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let _ = ctx.run(input, |ctx| {
                if popup {
                    ctx.memory_mut(|memory| memory.open_popup(egui::Id::new("test-font-popup")));
                }
                studio.shortcuts(ctx);
                assert!(!ctx.memory(|memory| memory.any_popup_open()));
                assert_eq!(studio.text_editor.is_some(), popup);
                if let Some(editor) = &studio.text_editor {
                    assert_eq!(editor.content, "Keep this draft");
                }
            });
        }
        assert_eq!(studio.doc, before);
        assert!(studio.history.undo.is_empty());
    }

    #[test]
    fn category_roundtrip_retains_physical_fonts_and_outline_options() {
        let mut editor = TextEditor::new(1, [0., 0.], [100., 80.]);
        let bold = Arc::new(include_bytes!("../../assets/fonts/text/Roboto-Bold.ttf").to_vec());
        editor.apply_font_selection(SelectedFont::Outline {
            family: "Roboto".into(),
            style_name: "Bold".into(),
            weight: 700,
            italic: false,
            bytes: Arc::clone(&bold),
            face_index: 0,
        });
        editor.welded = true;
        editor.bend_angle_degrees = 35.;
        editor.height_mm = 17.;
        editor.content = "Keep this text".into();
        let placement = editor.placement;
        let generation = editor.generation;
        editor.change_font_kind(TextKind::SingleLine);
        assert_eq!(editor.generation, generation + 1);
        assert!(!editor.welded);
        assert_eq!(editor.bend_angle_degrees, 0.);
        let custom = Arc::new(BundledSingleLineFont::Sans.bytes().to_vec());
        editor.apply_font_selection(SelectedFont::SingleLine {
            family: "Imported sample".into(),
            bytes: Arc::clone(&custom),
        });
        editor.change_font_kind(TextKind::Normal);
        assert!(Arc::ptr_eq(&editor.font_data, &bold));
        assert_eq!(editor.font_style, "Bold");
        assert_eq!(editor.font_weight, 700);
        assert!(editor.welded);
        assert_eq!(editor.bend_angle_degrees, 35.);
        assert_eq!(editor.height_mm, 17.);
        assert_eq!(editor.content, "Keep this text");
        assert_eq!(editor.placement, placement);
        editor.change_font_kind(TextKind::SingleLine);
        assert!(Arc::ptr_eq(&editor.font_data, &custom));
        assert_eq!(editor.font_family, "Imported sample");
        assert!(!editor.welded);
        assert_eq!(editor.bend_angle_degrees, 0.);
        let generation = editor.generation;
        editor.change_font_kind(TextKind::SingleLine);
        assert_eq!(editor.generation, generation);
    }

    #[test]
    fn alignment_values_roundtrip_without_reinterpretation() {
        for value in [
            HorizontalAlign::Left,
            HorizontalAlign::Center,
            HorizontalAlign::Right,
        ] {
            assert_eq!(horizontal_align(horizontal_align_value(value)), value);
        }
        for value in [
            VerticalAlign::Bottom,
            VerticalAlign::Middle,
            VerticalAlign::Top,
        ] {
            assert_eq!(vertical_align(vertical_align_value(value)), value);
        }
    }

    #[test]
    fn placement_maps_ink_bounds_to_existing_object_origin() {
        let layout =
            text::layout_outline(DEFAULT_NORMAL_FONT, 0, "M", TextOptions::default()).unwrap();
        let path = place_layout(&layout, [37.25, 91.5]);
        let bounds = path.bounding_box();
        assert!((bounds.x0 - 37.25).abs() < 1e-8);
        assert!((bounds.y0 - 91.5).abs() < 1e-8);
    }

    fn set_ready_preview(editor: &mut TextEditor) {
        let layout = match editor.kind {
            TextKind::Normal => text::layout_outline(
                &editor.font_data,
                editor.face_index,
                &editor.content,
                editor.options(),
            ),
            TextKind::SingleLine => {
                text::parse_single_line_font(&editor.font_data).and_then(|font| {
                    text::layout_single_line(
                        &font,
                        &editor.content,
                        SingleLineOptions {
                            text: editor.options(),
                            connect_touching_glyphs: true,
                        },
                    )
                })
            }
        }
        .unwrap();
        if let Some((origin, size)) = editor.center_in_page {
            editor.placement = [
                origin[0] + (size[0] - layout.width_mm) * 0.5,
                origin[1] + (size[1] - layout.height_mm) * 0.5,
            ];
        }
        let local_path = place_layout(&layout, editor.placement);
        editor.preview_path = Some(editor.object_placement.map_path(local_path.clone()));
        editor.preview_local_path = Some(local_path);
        editor.preview = Some(layout);
        editor.dirty_since = None;
        editor.job = None;
        editor.error = None;
    }

    #[test]
    fn quality867_object_limit_preserves_draft_but_allows_edits() {
        use crate::document::MAX_DOCUMENT_OBJECTS;
        use crate::geometry::{Geometry, Op};
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        while studio.doc.objects.len() < MAX_DOCUMENT_OBJECTS - 1 {
            studio.doc.add(
                "line",
                Geometry::Path {
                    ops: vec![Op::M([0., 0.]), Op::L([1., 1.])],
                },
                [0., 0.],
                [1., 1.],
            );
        }
        for (edit, text) in [(false, "create"), (true, "edit")] {
            studio.open_text_editor_at(edit, [20., 20.]);
            let draft = studio.text_editor.as_mut().unwrap();
            draft.content = text.into();
            set_ready_preview(draft);
            studio.apply_text_editor();
            assert!(studio.text_editor.is_none());
            assert_eq!(studio.doc.objects.len(), MAX_DOCUMENT_OBJECTS);
            let Some(ContentSource::Text(source)) =
                &studio.doc.objects.last().unwrap().content_source
            else {
                panic!()
            };
            assert_eq!(source.content, text);
        }
        let selected = studio.selection.clone();
        let revision = studio.revision;
        studio.open_text_editor_at(false, [20., 20.]);
        let draft = studio.text_editor.as_mut().unwrap();
        draft.content = "keep me".into();
        set_ready_preview(draft);
        let placement = draft.placement;
        draft.typing.confirm = true;
        studio.apply_text_editor();
        let draft = studio.text_editor.as_ref().expect("rejected draft");
        assert_eq!(draft.content, "keep me");
        assert_eq!(draft.placement, placement);
        assert!(draft.preview_local_path.is_some() && !draft.typing.confirm);
        assert_eq!(studio.revision, revision);
        assert_eq!(studio.history.undo.len(), 2);
        assert_eq!(studio.selection, selected);
    }

    #[test]
    fn cancelling_text_in_the_first_frame_never_dispatches_draft_keys_to_the_document() {
        use egui::Key::{Backspace, Escape, R};
        for keys in [[Backspace, Escape], [Escape, Backspace], [R, Escape]] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.open_text_editor_at(false, [25., 25.]);
            let editor = app.text_editor.as_mut().unwrap();
            editor.content = "Name".into();
            set_ready_preview(editor);
            app.apply_text_editor();
            let before = app.doc.clone();
            let selected = app.selected.unwrap();
            app.open_text_editor(true);
            let input = egui::RawInput {
                events: keys
                    .into_iter()
                    .map(|key| egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    })
                    .collect(),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| app.shortcuts(ctx));
            assert!(app.text_editor.is_none());
            assert_eq!(app.doc.objects.len(), before.objects.len(), "{keys:?}");
            assert_eq!(app.doc, before);
            assert_eq!(app.selected, Some(selected));
            assert_eq!(app.history.undo.len(), 1);
            assert!(matches!(app.tool, super::super::Tool::Select));
        }
    }

    #[test]
    fn quality873_text_owns_first_key_and_backspace_before_focus() {
        for (key, letter) in [
            (egui::Key::R, "r"),
            (egui::Key::B, "b"),
            (egui::Key::X, "x"),
        ] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.open_text_editor_at(false, [25., 25.]);
            let editor = app.text_editor.as_mut().unwrap();
            editor.content = "Nome".into();
            set_ready_preview(editor);
            app.apply_text_editor();
            let selected = app.selected.unwrap();
            let before = app.doc.clone();
            app.open_text_editor(true);
            let editor = app.text_editor.as_mut().unwrap();
            editor.content = "Secondo".into();
            set_ready_preview(editor);
            app.apply_text_editor();
            let edited = app.doc.clone();
            assert_ne!(before, edited);
            app.undo_action();
            app.select_hit(Some(selected), false);
            assert_eq!(app.history.redo.len(), 1);
            let event = |key| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            let frame = |app: &mut Studio, events| {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1366., 768.),
                    )),
                    events,
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    app.shortcuts(ctx);
                    app.workspace(ctx);
                });
            };
            frame(&mut app, vec![]);
            app.open_text_editor(true);
            frame(&mut app, vec![event(key), egui::Event::Text(letter.into())]);
            assert_eq!(
                app.text_editor.as_ref().map(|e| e.content.clone()),
                Some(format!("Nome{letter}"))
            );
            frame(&mut app, vec![event(egui::Key::Backspace)]);
            assert_eq!(app.text_editor.as_ref().unwrap().content, "Nome");
            assert_eq!(app.doc, before);
            assert_eq!(app.selected, Some(selected));
            assert_eq!(app.history.undo.len(), 1);
            assert_eq!(app.history.redo.len(), 1);
            frame(&mut app, vec![event(egui::Key::Escape)]);
            assert!(app.text_editor.is_none());
            app.redo_action();
            assert_eq!(app.doc, edited);
        }
    }

    #[test]
    fn apply_reopen_edit_and_undo_preserve_embedded_source_in_one_transaction() {
        let context = egui::Context::default();
        let mut studio = Studio::initialize(&context, false, None);
        let initial = studio.doc.clone();

        studio.open_text_editor_at(false, [25.0, 25.0]);
        let editor = studio.text_editor.as_mut().unwrap();
        editor.content = "Caffè".to_owned();
        set_ready_preview(editor);
        studio.apply_text_editor();

        assert_eq!(studio.doc.objects.len(), initial.objects.len() + 1);
        assert_eq!(studio.history.undo.len(), 1);
        let object_id = studio.selected.unwrap();
        let object = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == object_id)
            .unwrap();
        let ContentSource::Text(source) = object.content_source.as_ref().unwrap() else {
            panic!("expected text source metadata")
        };
        assert_eq!(source.content, "Caffè");
        assert_eq!(source.font_family, "Roboto");
        assert_eq!(source.font_data.as_slice(), DEFAULT_NORMAL_FONT);
        let original_origin = object.origin;
        let transformed = AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 180.0, 25.0]).unwrap();
        studio
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == object_id)
            .unwrap()
            .placement = transformed;

        studio.open_text_editor(true);
        let editor = studio.text_editor.as_mut().unwrap();
        assert_eq!(editor.content, "Caffè");
        assert_eq!(editor.placement, original_origin);
        assert_eq!(editor.object_placement, transformed);
        editor.content = "Già".to_owned();
        set_ready_preview(editor);
        studio.apply_text_editor();
        assert_eq!(studio.history.undo.len(), 2);
        let ContentSource::Text(edited) = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == object_id)
            .unwrap()
            .content_source
            .as_ref()
            .unwrap()
        else {
            panic!("expected edited text source metadata")
        };
        assert_eq!(edited.content, "Già");
        assert_eq!(
            studio
                .doc
                .objects
                .iter()
                .find(|object| object.id == object_id)
                .unwrap()
                .placement,
            transformed
        );

        studio.undo_action();
        let ContentSource::Text(restored) = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == object_id)
            .unwrap()
            .content_source
            .as_ref()
            .unwrap()
        else {
            panic!("expected restored text source metadata")
        };
        assert_eq!(restored.content, "Caffè");
        assert_eq!(restored.font_data.as_slice(), DEFAULT_NORMAL_FONT);
    }

    #[test]
    fn browser_selection_keeps_physical_font_identity_and_invalidates_preview() {
        let mut editor = TextEditor::new(7, [0.0, 0.0], [400.0, 400.0]);
        set_ready_preview(&mut editor);
        let generation = editor.generation;
        let bytes = Arc::new(DEFAULT_NORMAL_FONT.to_vec());

        editor.handle_font_browser_event(FontBrowserEvent::Selected(SelectedFont::Outline {
            family: "Roboto".into(),
            style_name: "Regular".into(),
            weight: 400,
            italic: false,
            bytes: Arc::clone(&bytes),
            face_index: 0,
        }));

        assert_eq!(editor.kind, TextKind::Normal);
        assert_eq!(editor.font_family, "Roboto");
        assert!(Arc::ptr_eq(&editor.font_data, &bytes));
        assert_eq!(editor.face_index, 0);
        assert_eq!(editor.generation, generation + 1);
        assert!(editor.preview.is_none());
        assert!(editor.preview_path.is_none());
        assert!(editor.dirty_since.is_some());
    }

    #[test]
    fn cancelling_browser_does_not_mutate_text_draft() {
        let mut editor = TextEditor::new(7, [0.0, 0.0], [400.0, 400.0]);
        let generation = editor.generation;
        let family = editor.font_family.clone();
        let bytes = Arc::clone(&editor.font_data);
        editor.font_browser = Some(FontBrowser::new(editor.content.clone()).unwrap());

        editor.handle_font_browser_event(FontBrowserEvent::Cancelled);

        assert!(editor.font_browser.is_none());
        assert_eq!(editor.generation, generation);
        assert_eq!(editor.font_family, family);
        assert!(Arc::ptr_eq(&editor.font_data, &bytes));
    }

    #[test]
    fn browser_single_line_selection_preserves_svg_bytes() {
        let mut editor = TextEditor::new(7, [0.0, 0.0], [400.0, 400.0]);
        let font = BundledSingleLineFont::Brush;
        let bytes = Arc::new(font.bytes().to_vec());

        editor.handle_font_browser_event(FontBrowserEvent::Selected(SelectedFont::SingleLine {
            family: font.family().into(),
            bytes: Arc::clone(&bytes),
        }));

        assert_eq!(editor.kind, TextKind::SingleLine);
        assert_eq!(editor.bundled_single_line, font);
        assert_eq!(editor.font_family, font.family());
        assert!(Arc::ptr_eq(&editor.font_data, &bytes));
        assert_eq!(editor.face_index, 0);
    }
    #[test]
    fn pool_text_reopens_edits_and_undoes_without_rebasing_the_source() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        studio.doc.pages[0].origin = [-37.25, 215.125];
        studio.open_text_editor_at(false, [25.0, 25.0]);
        studio.text_editor.as_mut().unwrap().content = "Caffè".into();
        set_ready_preview(studio.text_editor.as_mut().unwrap());
        studio.apply_text_editor();
        let id = studio.selected.unwrap();
        studio.doc.move_objects_to_unplaced(&[id]).unwrap();
        studio.activate_unplaced(studio.doc.active_job).unwrap();
        studio.select_single(Some(id));
        let before = studio.doc.clone();
        let source = before.objects[0].clone();
        let undo_count = studio.history.undo.len();
        studio.open_text_editor(true);
        let editor = studio.text_editor.as_mut().unwrap();
        assert_eq!(editor.content, "Caffè");
        assert_eq!(editor.object_placement, source.placement);
        editor.content = "Già".into();
        set_ready_preview(editor);
        studio.apply_text_editor();
        let edited = &studio.doc.objects[0];
        assert_eq!(edited.location, source.location);
        assert_eq!(edited.placement, source.placement);
        assert_eq!(edited.layer_id, source.layer_id);
        assert_eq!(edited.processing_assigned, source.processing_assigned);
        assert_eq!(studio.doc.active_objects().count(), 0);
        assert_eq!(studio.history.undo.len(), undo_count + 1);
        studio.open_text_editor(true);
        assert_eq!(studio.text_editor.as_ref().unwrap().content, "Già");
        studio.undo_action();
        assert_eq!(studio.doc, before);
    }
    #[test]
    fn mixed_pool_editor_fixture_roundtrips_fonts_pixels_and_linked_groups() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        studio.doc.pages[0].origin = [-37.25, 215.125];
        studio.open_text_editor_at(false, [25.0, 25.0]);
        let editor = studio.text_editor.as_mut().unwrap();
        editor.content = "Pool Caffè".into();
        editor.center_in_page = None;
        editor.placement = [25., 25.];
        set_ready_preview(editor);
        studio.apply_text_editor();
        studio
            .doc
            .add("Offset source", Geometry::Rectangle, [35., 55.], [60., 30.]);
        studio.doc.add(
            "Color image",
            Geometry::Image {
                width: 2,
                height: 2,
                rgba: Arc::new(vec![
                    230, 40, 50, 255, 20, 180, 70, 255, 30, 80, 220, 255, 240, 200, 20, 255,
                ]),
            },
            [145., 105.],
            [40., 40.],
        );
        let source = studio
            .doc
            .add("Array source", Geometry::Rectangle, [125., 140.], [8., 4.]);
        let guide = studio
            .doc
            .add("Array guide", Geometry::Ellipse, [25., 140.], [60., 40.]);
        let all = studio.doc.objects.iter().map(|o| o.id).collect::<Vec<_>>();
        studio.doc.move_objects_to_unplaced(&all).unwrap();
        let creation_frame = studio
            .doc
            .objects
            .iter()
            .find(|o| o.id == source)
            .unwrap()
            .placement;
        let proposal = crate::linked_artwork::create_in_document(
            &studio.doc,
            source,
            crate::linked_artwork::LinkKind::PathArray(
                crate::linked_artwork::LinkedPathArraySpec {
                    guide_id: guide,
                    creation_frame,
                    layout: crate::path_array::PathArraySpec::default(),
                },
            ),
            [0., 0.],
            &AtomicBool::new(false),
        )
        .unwrap();
        studio.doc = proposal.document;
        let output = proposal.selection[0];
        let output_bounds = studio
            .doc
            .objects
            .iter()
            .find(|o| o.id == output)
            .unwrap()
            .bounds();
        let guide_bounds = studio
            .doc
            .objects
            .iter()
            .find(|o| o.id == guide)
            .unwrap()
            .bounds();
        assert!((output_bounds.x0 - guide_bounds.x0).abs() < 9.);
        assert!((output_bounds.y0 - guide_bounds.y0).abs() < 9.);

        studio
            .doc
            .create_group(
                crate::document::ArtworkLocation::Unplaced {
                    unplaced_job: studio.doc.active_job,
                },
                "Complete path array",
                &[source, guide, output],
            )
            .unwrap();
        studio
            .doc
            .add("Page reference", Geometry::Ellipse, [220., 30.], [40., 30.]);
        studio
            .doc
            .add_page(
                studio.doc.active_job,
                "Second Page",
                [300., 220.],
                [282.75, 215.125],
            )
            .unwrap();
        crate::linked_artwork::require_document_fresh(&studio.doc).unwrap();
        let temporary =
            std::env::temp_dir().join(format!("sparkline-mixed-pool-{}.spark", std::process::id()));
        let path = std::env::var_os("SPARKLINE_POOL_EDITOR_FIXTURE")
            .map(PathBuf::from)
            .unwrap_or(temporary.clone());
        crate::project_storage::save(&studio.doc, &path, None, &AtomicBool::new(false)).unwrap();
        let restored = crate::project_storage::load(&path, &AtomicBool::new(false))
            .unwrap()
            .document;
        assert_eq!(restored, studio.doc);
        assert_eq!(restored.unplaced_objects(restored.active_job).count(), 6);
        assert_eq!(restored.active_objects().count(), 1);
        assert_eq!(restored.groups.len(), 1);
        crate::linked_artwork::require_document_fresh(&restored).unwrap();
        if path == temporary {
            std::fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn text_author_labels_survive_content_and_layout_apply_291() {
        for monoline in [false, true] {
            for custom in [None, Some("My engraved label — àè"), Some("")] {
                for change_content in [false, true] {
                    let context = egui::Context::default();
                    let mut studio = Studio::initialize(&context, false, None);
                    studio.open_text_editor_at(false, [25.0, 25.0]);
                    let editor = studio.text_editor.as_mut().unwrap();
                    if monoline {
                        let font = BundledSingleLineFont::Brush;
                        editor.handle_font_browser_event(FontBrowserEvent::Selected(
                            SelectedFont::SingleLine {
                                family: font.family().into(),
                                bytes: Arc::new(font.bytes().to_vec()),
                            },
                        ));
                    }
                    editor.content = "Caffè 0042\nSecond line".into();
                    set_ready_preview(editor);
                    studio.apply_text_editor();
                    let id = studio.selected.unwrap();
                    let object = studio.doc.objects.iter_mut().find(|o| o.id == id).unwrap();
                    assert_eq!(object.name, "Caffè 0042");
                    if let Some(name) = custom {
                        object.name = name.into();
                    }
                    object.placement = AffinePlacement::new([0., 1., -1., 0., 180., 25.]).unwrap();
                    let before = studio.doc.clone();
                    let history = studio.history.undo.len();
                    studio.open_text_editor(true);
                    let editor = studio.text_editor.as_mut().unwrap();
                    if change_content {
                        editor.content = "Già 007\nEdited".into();
                        editor.mark_changed();
                    } else {
                        let mut preset = TextLayoutPreset::capture(editor);
                        preset.height_mm = 14.;
                        assert!(editor.apply_preset(preset).unwrap());
                        editor.mark_changed();
                    }
                    set_ready_preview(editor);
                    studio.apply_text_editor();
                    let object = studio.doc.objects.iter().find(|o| o.id == id).unwrap();
                    let expected = custom.unwrap_or(if change_content {
                        "Già 007"
                    } else {
                        "Caffè 0042"
                    });
                    assert_eq!(
                        object.name, expected,
                        "monoline={monoline}, content={change_content}"
                    );
                    let original = before.objects.iter().find(|o| o.id == id).unwrap();
                    assert_eq!(object.placement, original.placement);
                    assert_eq!(
                        (object.id, object.location, object.layer_id),
                        (original.id, original.location, original.layer_id)
                    );
                    let (Some(ContentSource::Text(source)), Some(ContentSource::Text(previous))) =
                        (&object.content_source, &original.content_source)
                    else {
                        panic!("text source missing")
                    };
                    assert_eq!(source.font_data, previous.font_data);
                    assert_eq!(source.face_index, previous.face_index);
                    assert_eq!(studio.history.undo.len(), history + 1);
                    studio.undo_action();
                    assert_eq!(studio.doc, before);
                }
            }
        }
    }

    #[test]
    fn layout_preset_preserves_text_font_and_placement_and_invalidates_once() {
        let mut editor = TextEditor::new(7, [13.0, 17.0], [300.0, 220.0]);
        editor.content = "Caffè 001".into();
        editor.center_in_page = None;
        editor.placement = [41.0, 59.0];
        let font = Arc::clone(&editor.font_data);
        let placement = editor.placement;
        let generation = editor.generation;
        let mut preset = TextLayoutPreset::capture(&editor);
        preset.height_mm = 24.0;
        preset.uppercase = true;

        assert!(editor.apply_preset(preset).unwrap());
        editor.mark_changed();

        assert_eq!(editor.content, "Caffè 001");
        assert!(Arc::ptr_eq(&editor.font_data, &font));
        assert_eq!(editor.placement, placement);
        assert_eq!(editor.generation, generation.wrapping_add(1));
        assert!(editor.preview.is_none() && editor.preview_path.is_none());
    }

    #[test]
    fn leading_preset_control_loads_a_saved_layout_into_the_panel_without_changing_it() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        // Keep this test's preference writes out of the shared settings file.
        studio.preferences_path = std::env::temp_dir().join(format!(
            "sparkline-text-preset-{}/preferences.json",
            std::process::id()
        ));
        studio.open_text_editor_at(false, [25.0, 25.0]);
        let mut saved = TextLayoutPreset::capture(studio.text_editor.as_ref().unwrap());
        saved.height_mm = 24.;
        saved.uppercase = true;
        studio
            .preferences
            .save_preset(OUTLINE_PRESET_NAMESPACE, "Saved", &saved)
            .unwrap();
        let frame = |studio: &mut Studio, events: Vec<egui::Event>| {
            ctx.run(
                egui::RawInput {
                    events,
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400., 900.),
                    )),
                    ..Default::default()
                },
                |ctx| studio.text_editor_sidebar(ctx),
            )
        };
        let click = |at: egui::Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            vec![egui::Event::PointerMoved(at), button(true), button(false)]
        };
        frame(&mut studio, vec![]);
        frame(&mut studio, vec![]);
        let (_, opener): (egui::Id, egui::Rect) = ctx
            .data(|data| {
                data.get_temp(egui::Id::new((
                    "preset-menu-test",
                    OUTLINE_PRESET_NAMESPACE,
                )))
            })
            .expect("the panel shows the single preset control");
        // The control leads the panel: above the text content, not in a closed section.
        assert!(opener.top() < 140., "{opener:?}");
        assert!(opener.width() > 150., "{opener:?}");
        studio.reveal_text_presets();
        for _ in 0..4 {
            frame(&mut studio, vec![]);
        }
        let list: egui::Rect = ctx
            .data(|data| {
                data.get_temp(egui::Id::new((
                    "preset-menu-list-test",
                    OUTLINE_PRESET_NAMESPACE,
                )))
            })
            .expect("the preset list opened");
        // The open list shares the selector's edges: nothing spills onto the canvas.
        assert!(list.left() >= opener.left() - 1., "{list:?} {opener:?}");
        assert!(list.right() <= opener.right() + 1., "{list:?} {opener:?}");
        ctx.memory_mut(|memory| memory.close_popup());
        frame(&mut studio, vec![]);
        let before = studio.text_editor.as_ref().unwrap().height_mm;
        assert_ne!(before, 24.);

        frame(&mut studio, click(opener.center()));
        frame(&mut studio, vec![]);
        let output = frame(&mut studio, vec![]);
        let item = output
            .shapes
            .iter()
            .filter_map(|entry| match &entry.shape {
                egui::Shape::Text(shape) if shape.galley.text() == "Saved" => {
                    Some(shape.visual_bounding_rect().center())
                }
                _ => None,
            })
            .next_back()
            .expect("the list names the saved layout");
        frame(&mut studio, click(item));
        frame(&mut studio, vec![]);

        let editor = studio.text_editor.as_ref().unwrap();
        assert_eq!(editor.height_mm, 24.);
        assert!(editor.uppercase);
        assert!(editor.error.is_none());
        assert!(editor.dirty_since.is_some() || editor.job.is_some());
        // Loading never rewrites what the archive holds.
        assert_eq!(
            studio
                .preferences
                .preset_names(OUTLINE_PRESET_NAMESPACE)
                .unwrap(),
            vec!["Saved"]
        );
        assert_eq!(
            load_text_preset(&studio.preferences, OUTLINE_PRESET_NAMESPACE, "Saved").unwrap(),
            saved
        );
    }

    #[test]
    fn icon_clicks_align_and_capitalize_the_draft_without_touching_the_document() {
        for locale in [
            super::super::localization::UiLocale::English,
            super::super::localization::UiLocale::Italian,
        ] {
            for width in [1400., 1000.] {
                let ctx = egui::Context::default();
                let mut studio = Studio::initialize(&ctx, false, None);
                super::super::localization::set_locale(&ctx, locale);
                studio.open_text_editor_at(false, [25.0, 25.0]);
                let before = studio.doc.clone();
                let frame = |studio: &mut Studio, events: Vec<egui::Event>| {
                    ctx.run(
                        egui::RawInput {
                            events,
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 900.),
                            )),
                            ..Default::default()
                        },
                        |ctx| studio.text_editor_sidebar(ctx),
                    )
                };
                for _ in 0..3 {
                    frame(&mut studio, vec![]);
                }
                let rect = |key: &str| -> egui::Rect {
                    ctx.data(|data| {
                        data.get_temp::<(egui::Rect, egui::Rect)>(egui::Id::new((
                            "toolbar-icon-rect",
                            key,
                        )))
                    })
                    .expect(key)
                    .0
                };
                let across = [
                    "text-align-left",
                    "text-align-center",
                    "text-align-right",
                    "text-align-top",
                    "text-align-middle",
                    "text-align-bottom",
                ]
                .map(rect);
                // One row, in reading order, inside the panel.
                for pair in across.windows(2) {
                    assert!(pair[0].right() <= pair[1].left() + 0.5, "{across:?}");
                    assert!((pair[0].center().y - pair[1].center().y).abs() < 0.5);
                }
                assert!(across[5].right() <= width, "{across:?}");
                for key in ["text-align-center", "text-align-bottom", "text-uppercase"] {
                    let at = rect(key).center();
                    for pressed in [true, false] {
                        frame(
                            &mut studio,
                            vec![
                                egui::Event::PointerMoved(at),
                                egui::Event::PointerButton {
                                    pos: at,
                                    button: egui::PointerButton::Primary,
                                    pressed,
                                    modifiers: egui::Modifiers::NONE,
                                },
                            ],
                        );
                    }
                }
                let editor = studio.text_editor.as_ref().unwrap();
                assert_eq!(editor.horizontal_align, HorizontalAlign::Center);
                assert_eq!(editor.vertical_align, VerticalAlign::Bottom);
                assert!(editor.uppercase);
                assert_eq!(studio.doc, before);
            }
        }
    }

    #[test]
    fn text_preset_roundtrip_is_strict_and_semantically_validated() {
        let editor = TextEditor::new(0, [0.0, 0.0], [300.0, 220.0]);
        let preset = TextLayoutPreset::capture(&editor);
        let mut preferences = crate::preferences::Preferences::default();
        preferences
            .save_preset(OUTLINE_PRESET_NAMESPACE, "Layout", &preset)
            .unwrap();
        assert_eq!(
            load_text_preset(&preferences, OUTLINE_PRESET_NAMESPACE, "Layout").unwrap(),
            preset
        );
        crate::app::preset_controls::assert_file_round_trip(
            &preferences,
            OUTLINE_PRESET_NAMESPACE,
            load_text_preset,
        );
        let mut single = preset.clone();
        single.kind = TextPresetKind::SingleLine;
        preferences
            .save_preset(SINGLE_LINE_PRESET_NAMESPACE, "Stroke", &single)
            .unwrap();
        crate::app::preset_controls::assert_file_round_trip(
            &preferences,
            SINGLE_LINE_PRESET_NAMESPACE,
            load_text_preset,
        );

        let mut invalid = preset;
        invalid.version += 1;
        preferences
            .save_preset(OUTLINE_PRESET_NAMESPACE, "Future", &invalid)
            .unwrap();
        assert!(load_text_preset(&preferences, OUTLINE_PRESET_NAMESPACE, "Future").is_err());
    }

    #[test]
    fn invalid_preview_has_localized_primary_and_preserves_exact_failure_details() {
        for (language, expected) in [
            (
                crate::preferences::LanguagePreference::English,
                "A valid text preview could not be prepared",
            ),
            (
                crate::preferences::LanguagePreference::Italian,
                "Impossibile preparare un’anteprima valida del testo",
            ),
        ] {
            let context = egui::Context::default();
            let mut studio = Studio::initialize(&context, false, None);
            studio.preferences.display.language = language;
            studio.open_text_editor_at(false, [25.0, 25.0]);
            studio.text_editor.as_mut().unwrap().error =
                Some("font /tmp/Caffè.otf: glyph 42 unavailable".into());
            let before = studio.doc.clone();

            studio.apply_text_editor();

            assert_eq!(studio.notice, expected);
            assert!(studio.has_notice_details());
            assert_eq!(studio.doc, before);
            assert!(studio.history.undo.is_empty());
        }
    }
    #[test]
    fn pointer_anchor_survives_text_relayout_apply_and_undo() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        studio.doc.pages[0].origin = [500., -300.];
        let before = studio.doc.clone();
        studio.open_text_editor(false);
        assert!(studio.text_editor.is_none());
        studio.confirm_content_placement([13.125, 27.75]);
        let editor = studio.text_editor.as_mut().unwrap();
        assert_eq!(editor.placement, [13.125, 27.75]);
        assert!(editor.center_in_page.is_none());
        editor.content = "A much longer text".into();
        editor.height_mm = 17.;
        set_ready_preview(editor);
        assert_eq!(editor.placement, [13.125, 27.75]);
        studio.apply_text_editor();
        assert_eq!(studio.doc.objects.last().unwrap().origin, [13.125, 27.75]);
        studio.undo_action();
        assert_eq!(studio.doc, before);
    }
}
