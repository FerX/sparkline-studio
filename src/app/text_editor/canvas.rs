//! Typing a text draft directly on the canvas.
//!
//! egui's own text field does the editing and stays invisible; the caret and
//! the selection are drawn on the real letters from the layout's caret
//! positions. Nothing here changes the document.

use super::super::*;
use super::{TextEditor, PREVIEW_DEBOUNCE};
use crate::text::{CaretMap, TextOptions, VerticalAlign};
use eframe::egui::text::{CCursor, CCursorRange, LayoutJob};
use kurbo::{Point, Vec2 as Offset};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// Seconds and screen points within which a second press selects a word.
const DOUBLE_PRESS: (f64, f32) = (0.4, 6.);

/// The view state of typing. Each draft has its own text field identity, so
/// undo history never crosses drafts.
#[derive(Default)]
pub(super) struct Typing {
    session: u64,
    initial_focus: bool,
    /// Character indices: the fixed end, then the end that moves.
    pub(super) selection: (usize, usize),
    pending: Option<(usize, usize)>,
    drag_from: Option<usize>,
    last_press: Option<(f64, Pos2)>,
    /// A document point whose nearest position takes the caret once known.
    pending_point: Option<Point>,
    /// The operator asked to confirm; honoured once the layout is current.
    pub(super) confirm: bool,
}

impl Typing {
    /// A new draft with the caret at the end of `characters`.
    pub(super) fn new(characters: usize) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            initial_focus: true,
            session: NEXT.fetch_add(1, Ordering::Relaxed),
            selection: (characters, characters),
            pending: Some((characters, characters)),
            ..Self::default()
        }
    }
}

/// Baseline of the first line that keeps `anchor_y` on the chosen point of the
/// block: top of the first capitals, its middle, or the last baseline.
fn first_baseline_for(anchor_y: f64, options: &TextOptions, lines: usize) -> f64 {
    let below = lines.saturating_sub(1) as f64 * options.line_height_mm;
    match options.vertical_align {
        VerticalAlign::Top => anchor_y + options.height_mm,
        VerticalAlign::Middle => anchor_y + (options.height_mm - below) * 0.5,
        VerticalAlign::Bottom => anchor_y - below,
    }
}

/// Translation of the layout that holds the anchor still while typing.
pub(super) fn anchored(
    anchor: [f64; 2],
    carets: &CaretMap,
    options: &TextOptions,
    lines: usize,
) -> [f64; 2] {
    [
        anchor[0],
        first_baseline_for(anchor[1], options, lines) - carets.first_baseline,
    ]
}

/// The anchor of a layout that is already placed.
pub(super) fn anchor_of(
    translation: [f64; 2],
    carets: &CaretMap,
    options: &TextOptions,
    lines: usize,
) -> [f64; 2] {
    let baseline = translation[1] + carets.first_baseline;
    [
        translation[0],
        baseline - first_baseline_for(0., options, lines),
    ]
}

/// Whether the content draws anything.
pub(super) fn has_letters(content: &str) -> bool {
    content
        .chars()
        .any(|c| !c.is_whitespace() && !c.is_control())
}

fn word_around(content: &str, at: usize) -> (usize, usize) {
    let characters: Vec<char> = content.chars().collect();
    let at = at.min(characters.len());
    let word = |index: usize| characters.get(index).is_some_and(|c| c.is_alphanumeric());
    let mut start = at;
    while start > 0 && word(start - 1) {
        start -= 1;
    }
    let mut end = at;
    while word(end) {
        end += 1;
    }
    (start, end)
}

fn distance_to_segment(point: Point, [a, b]: [Point; 2]) -> f64 {
    let along = b - a;
    let length = along.hypot2();
    let t = if length > 0. {
        ((point - a).dot(along) / length).clamp(0., 1.)
    } else {
        0.
    };
    point.distance(a + along * t)
}

impl TextEditor {
    pub(super) fn input_id(&self) -> egui::Id {
        egui::Id::new(("canvas-text-input", self.typing.session))
    }

    /// Typed text asks for its layout at once.
    pub(super) fn mark_typed(&mut self) {
        self.mark_changed();
        self.dirty_since = Instant::now().checked_sub(PREVIEW_DEBOUNCE);
    }

    /// The caret drawn before character `index`, in document millimetres.
    pub(super) fn caret_segment(&self, index: usize) -> Option<[Point; 2]> {
        let (carets, translation) = self.carets.as_ref()?;
        let caret = carets.carets.get(index).or_else(|| carets.carets.last())?;
        let (sin, cos) = caret.angle.sin_cos();
        // Perpendicular to the baseline, pointing down in document axes.
        let down = Offset::new(-sin, cos);
        let base = caret.baseline + Offset::new(translation[0], translation[1]);
        Some(
            [
                base - down * (self.height_mm * 1.2),
                base + down * (self.height_mm * 0.3),
            ]
            .map(|point| self.object_placement.map_point(point)),
        )
    }

    /// The caret position nearest a document point, and whether the point is
    /// on the text.
    pub(super) fn caret_near(&self, point: Point) -> Option<(usize, bool)> {
        let count = self.carets.as_ref()?.0.carets.len();
        (0..count)
            .filter_map(|index| {
                let segment = self.caret_segment(index)?;
                let reach = segment[0].distance(segment[1]) * 0.6;
                Some((index, distance_to_segment(point, segment), reach))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(index, distance, reach)| (index, distance <= reach))
    }

    pub(super) fn panel_input_id(&self) -> egui::Id {
        egui::Id::new(("panel-text-input", self.typing.session))
    }

    /// While the panel's field is in use, the caret on the page shows its place.
    pub(super) fn follow_panel_field(&mut self, ctx: &egui::Context, id: egui::Id) {
        if let Some(range) =
            egui::TextEdit::load_state(ctx, id).and_then(|state| state.cursor.char_range())
        {
            self.select(range.secondary.index, range.primary.index);
        }
    }

    fn select(&mut self, from: usize, to: usize) {
        self.typing.selection = (from, to);
        self.typing.pending = Some((from, to));
    }

    /// Put the caret where the draft was opened from, once positions exist.
    pub(in crate::app) fn point_caret_at(&mut self, point: [f64; 2]) {
        self.typing.pending_point = Some(Point::new(point[0], point[1]));
    }
}

impl Studio {
    /// Pointer input of an open text draft. Returns whether it was taken, so
    /// the canvas does nothing else with it.
    pub(in crate::app) fn text_pointer_event(
        &mut self,
        ctx: &egui::Context,
        event: &egui::Event,
        rect: Rect,
        admitted: bool,
    ) -> bool {
        let world = match event {
            egui::Event::PointerButton { pos, .. } | egui::Event::PointerMoved(pos) => {
                let [x, y] = self.world(*pos, rect);
                Point::new(x, y)
            }
            _ => return false,
        };
        let Some(editor) = self.text_editor.as_mut() else {
            return false;
        };
        if editor.has_modal() {
            return false;
        }
        match *event {
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            } if admitted => {
                match editor.caret_near(world) {
                    Some((index, true)) => {
                        let now = ctx.input(|input| input.time);
                        let again = editor.typing.last_press.is_some_and(|(time, at)| {
                            now - time <= DOUBLE_PRESS.0 && at.distance(pos) <= DOUBLE_PRESS.1
                        });
                        editor.typing.last_press = Some((now, pos));
                        if again {
                            let (from, to) = word_around(&editor.content, index);
                            editor.select(from, to);
                            editor.typing.drag_from = None;
                        } else {
                            let from = if modifiers.shift {
                                editor.typing.selection.0
                            } else {
                                index
                            };
                            editor.select(from, index);
                            editor.typing.drag_from = Some(from);
                        }
                        // The keyboard comes back to the page.
                        let id = editor.input_id();
                        ctx.memory_mut(|memory| memory.request_focus(id));
                    }
                    // A click on the drawing away from the text confirms.
                    _ => editor.typing.confirm = true,
                }
                ctx.request_repaint();
                true
            }
            egui::Event::PointerMoved(_) => {
                let Some(from) = editor.typing.drag_from else {
                    return false;
                };
                if let Some((index, _)) = editor.caret_near(world) {
                    editor.select(from, index);
                    ctx.request_repaint();
                }
                true
            }
            egui::Event::PointerButton {
                button: egui::PointerButton::Primary,
                pressed: false,
                ..
            } => editor.typing.drag_from.take().is_some() || admitted,
            _ => false,
        }
    }

    /// Run the invisible text field and draw selection and caret.
    pub(in crate::app) fn text_canvas(
        &mut self,
        ctx: &egui::Context,
        painter: &egui::Painter,
        rect: Rect,
    ) {
        let Some(mut editor) = self.text_editor.take() else {
            return;
        };
        if !editor.has_modal() {
            self.text_field(ctx, &mut editor, painter, rect);
        }
        self.text_editor = Some(editor);
    }

    fn text_field(
        &self,
        ctx: &egui::Context,
        editor: &mut TextEditor,
        painter: &egui::Painter,
        rect: Rect,
    ) {
        let screen = |point: Point| self.screen([point.x, point.y], rect);
        if let Some(point) = editor.typing.pending_point {
            if let Some((index, _)) = editor.caret_near(point) {
                editor.select(index, index);
                editor.typing.pending_point = None;
            }
        }
        let id = editor.input_id();
        // On entry the toolbar button can still own focus. Never steal
        // typing from another text field or an open popup.
        let initial = std::mem::take(&mut editor.typing.initial_focus);
        let (focused, popup) = ctx.memory(|m| (m.focused(), m.any_popup_open()));
        if !popup
            && focused
                .is_none_or(|other| initial && egui::TextEdit::load_state(ctx, other).is_none())
        {
            ctx.memory_mut(|memory| memory.request_focus(id));
        }
        if let Some((from, to)) = editor.typing.pending.take() {
            let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(from),
                CCursor::new(to),
            )));
            egui::TextEdit::store_state(ctx, id, state);
        }
        let caret = editor.caret_segment(editor.typing.selection.1);
        let at = caret.map_or_else(|| rect.center(), |segment| screen(segment[0]));
        let label = localization::text(ctx, "text_editor.content");
        let mut content = editor.content.clone();
        // A new Area disables its children during the first sizing pass.
        // This transparent keyboard target needs no measured layout.
        let output = {
            let layer = egui::LayerId::new(egui::Order::Background, id.with("area"));
            let mut field = egui::Ui::new(
                ctx.clone(),
                layer.id,
                egui::UiBuilder::new()
                    .layer_id(layer)
                    .max_rect(Rect::from_min_size(at, egui::vec2(1., 1.))),
            );
            let ui = &mut field;
            let visuals = ui.visuals_mut();
            visuals.selection.bg_fill = Color32::TRANSPARENT;
            visuals.selection.stroke = Stroke::NONE;
            visuals.text_cursor.stroke = Stroke::NONE;
            // Lines break only where the operator breaks them.
            let mut layouter = |ui: &egui::Ui, text: &str, _: f32| {
                let job = LayoutJob::simple(
                    text.to_owned(),
                    egui::FontId::proportional(1.),
                    Color32::TRANSPARENT,
                    f32::INFINITY,
                );
                ui.fonts(|fonts| fonts.layout_job(job))
            };
            egui::TextEdit::multiline(&mut content)
                .id(id)
                .frame(false)
                .margin(egui::Margin::ZERO)
                .desired_width(1.)
                .desired_rows(1)
                .char_limit(4096)
                .layouter(&mut layouter)
                .show(ui)
        };
        ctx.accesskit_node_builder(output.response.id, |node| node.set_label(label));
        // Input methods open their window beside the drawn caret.
        if let Some([top, bottom]) = caret {
            let area = Rect::from_two_pos(screen(top), screen(bottom)).expand(1.);
            ctx.output_mut(|output| {
                if let Some(ime) = &mut output.ime {
                    ime.rect = area;
                    ime.cursor_rect = area;
                }
            });
        }
        if output.response.changed() {
            editor.content = content;
            editor.mark_typed();
        }
        if let Some(range) = output.cursor_range {
            editor.typing.selection = (range.secondary.ccursor.index, range.primary.ccursor.index);
        }
        let (fixed, moving) = editor.typing.selection;
        let (start, end) = (fixed.min(moving), fixed.max(moving));
        if let Some((carets, _)) = &editor.carets {
            for index in start..end.min(carets.carets.len().saturating_sub(1)) {
                if carets.carets[index].line != carets.carets[index + 1].line {
                    continue;
                }
                if let (Some(left), Some(right)) =
                    (editor.caret_segment(index), editor.caret_segment(index + 1))
                {
                    painter.add(egui::Shape::convex_polygon(
                        [left[0], right[0], right[1], left[1]].map(screen).to_vec(),
                        BLUE.gamma_multiply(0.28),
                        Stroke::NONE,
                    ));
                }
            }
        }
        if let Some(anchor) = editor.anchor {
            let point = editor
                .object_placement
                .map_point(Point::new(anchor[0], anchor[1]));
            painter.circle_filled(screen(point), 3.5, BLUE);
        }
        let blink = ctx.input(|input| input.time) % 1.06 < 0.56;
        if let Some(segment) = editor.caret_segment(moving) {
            let points = segment.map(screen);
            if blink || start != end {
                painter.line_segment(points, Stroke::new(2., BLUE));
            }
            #[cfg(test)]
            ctx.data_mut(|data| data.insert_temp(egui::Id::new("canvas-text-caret"), points));
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::ContentSource;
    use kurbo::Shape;

    const ZOOM: f32 = 4.;

    /// The panel and the canvas together, driven by real input events.
    struct Bench {
        ctx: egui::Context,
        app: Studio,
        time: f64,
    }

    impl Bench {
        fn new() -> Self {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.fit = false;
            app.zoom = ZOOM;
            app.offset = eframe::egui::Vec2::new(40., 40.);
            Self { ctx, app, time: 1. }
        }

        fn frame(&mut self, events: Vec<egui::Event>, modifiers: egui::Modifiers) {
            self.time += 0.05;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1400., 900.))),
                time: Some(self.time),
                modifiers,
                events,
                ..Default::default()
            };
            let app = &mut self.app;
            let _ = self.ctx.run(input, |ctx| {
                app.text_editor_sidebar(ctx);
                app.canvas(ctx);
            });
        }

        fn idle(&mut self, events: Vec<egui::Event>) {
            self.frame(events, egui::Modifiers::NONE);
        }

        /// Run frames until the draft's layout is current.
        fn settle(&mut self) {
            for _ in 0..500 {
                self.idle(vec![]);
                let Some(editor) = &self.app.text_editor else {
                    return;
                };
                if editor.job.is_none() && editor.dirty_since.is_none() && editor.carets.is_some() {
                    self.idle(vec![]);
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(4));
            }
            panic!("the text layout never settled");
        }

        fn editor(&self) -> &TextEditor {
            self.app.text_editor.as_ref().expect("open text draft")
        }

        fn button(&mut self, at: Pos2, pressed: bool) {
            self.idle(vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }

        fn click(&mut self, at: Pos2) {
            self.button(at, true);
            self.button(at, false);
        }

        fn key(&mut self, key: Key, modifiers: egui::Modifiers) {
            self.frame(
                vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                modifiers,
            );
        }

        fn type_text(&mut self, text: &str) {
            self.idle(vec![egui::Event::Text(text.into())]);
            self.settle();
        }

        /// Screen point at the middle of the caret drawn before `index`,
        /// measured from the caret on screen.
        fn caret_on_screen(&self, index: usize) -> Pos2 {
            let drawn: [Pos2; 2] = self
                .ctx
                .data(|data| data.get_temp(egui::Id::new("canvas-text-caret")))
                .expect("a caret is drawn");
            let editor = self.editor();
            let shown = editor.caret_segment(editor.typing.selection.1).unwrap();
            let wanted = editor.caret_segment(index).unwrap();
            let middle = wanted[0].midpoint(wanted[1]);
            drawn[0]
                + egui::vec2(
                    (middle.x - shown[0].x) as f32,
                    (middle.y - shown[0].y) as f32,
                ) * ZOOM
        }

        /// Open an empty draft with the Text tool at a point of the page.
        fn start(&mut self, at: Pos2) {
            self.app.open_text_editor(false);
            self.idle(vec![]);
            self.idle(vec![egui::Event::PointerMoved(at)]);
            self.click(at);
            assert!(self.app.text_editor.is_some(), "the click opened no draft");
            self.settle();
        }
    }

    #[test]
    fn typing_selecting_and_confirming_on_the_canvas_is_one_undoable_change() {
        let mut bench = Bench::new();
        let before = bench.app.doc.clone();
        bench.start(Pos2::new(300., 300.));
        assert_eq!(bench.editor().content, "");
        let anchor = bench.editor().anchor.unwrap();
        bench.type_text("a");
        let first = bench.editor().caret_segment(0).unwrap();
        // Capitals and descenders change the ink, never the anchor.
        bench.type_text("gÀ");
        bench.key(Key::Enter, egui::Modifiers::NONE);
        bench.type_text("mondo");
        assert_eq!(bench.editor().content, "agÀ\nmondo");
        assert_eq!(bench.editor().anchor, Some(anchor));
        let still = bench.editor().caret_segment(0).unwrap();
        assert!(first[0].distance(still[0]) < 0.8, "{first:?} {still:?}");
        assert_eq!(bench.app.doc, before);

        // A press inside the text moves the caret there.
        let at = bench.caret_on_screen(1);
        bench.click(at);
        bench.type_text("X");
        assert_eq!(bench.editor().content, "aXgÀ\nmondo");
        // Dragging selects, and typing replaces the selection.
        let from = bench.caret_on_screen(0);
        let to = bench.caret_on_screen(2);
        bench.time += 1.;
        bench.button(from, true);
        bench.idle(vec![egui::Event::PointerMoved(to)]);
        bench.button(to, false);
        assert_eq!(bench.editor().typing.selection, (0, 2));
        bench.type_text("Y");
        assert_eq!(bench.editor().content, "YgÀ\nmondo");
        // Two quick presses select the word.
        let word = bench.caret_on_screen(6);
        bench.time += 1.;
        bench.click(word);
        bench.click(word);
        assert_eq!(bench.editor().typing.selection, (4, 9));
        bench.type_text("sole");
        assert_eq!(bench.editor().content, "YgÀ\nsole");

        bench.key(Key::Enter, egui::Modifiers::COMMAND);
        bench.idle(vec![]);
        assert!(bench.app.text_editor.is_none());
        assert_eq!(bench.app.history.undo.len(), 1);
        let object = bench.app.doc.objects.last().unwrap();
        let Some(ContentSource::Text(source)) = &object.content_source else {
            panic!("editable text expected")
        };
        assert_eq!(source.content, "YgÀ\nsole");
        bench.app.undo_action();
        assert_eq!(bench.app.doc, before);
    }

    #[test]
    fn the_panel_field_and_the_page_edit_the_same_draft() {
        let mut bench = Bench::new();
        bench.start(Pos2::new(300., 300.));
        bench.type_text("Ciao");
        let panel = bench.editor().panel_input_id();
        bench.ctx.memory_mut(|memory| memory.request_focus(panel));
        bench.idle(vec![]);
        bench.key(Key::End, egui::Modifiers::NONE);
        bench.type_text(" qui");
        assert_eq!(bench.editor().content, "Ciao qui");
        bench.idle(vec![]);
        assert_eq!(bench.editor().typing.selection, (8, 8));
        assert!(bench.ctx.memory(|memory| memory.has_focus(panel)));
        // A press on the drawn text takes the keyboard back to the page.
        let at = bench.caret_on_screen(0);
        bench.time += 1.;
        bench.click(at);
        bench.type_text("O: ");
        assert_eq!(bench.editor().content, "O: Ciao qui");
        assert!(!bench.ctx.memory(|memory| memory.has_focus(panel)));
        // Confirming works from the panel too, without adding a line.
        bench.ctx.memory_mut(|memory| memory.request_focus(panel));
        bench.idle(vec![]);
        bench.key(Key::Enter, egui::Modifiers::COMMAND);
        bench.idle(vec![]);
        assert!(bench.app.text_editor.is_none());
        let Some(ContentSource::Text(source)) = &bench.app.doc.objects[0].content_source else {
            panic!("editable text expected")
        };
        assert_eq!(source.content, "O: Ciao qui");
    }

    #[test]
    fn escape_discards_empty_text_creates_nothing_and_an_outside_press_confirms() {
        let mut bench = Bench::new();
        let before = bench.app.doc.clone();
        bench.start(Pos2::new(300., 300.));
        bench.type_text("Ciao");
        bench.key(Key::Escape, egui::Modifiers::NONE);
        bench.idle(vec![]);
        assert!(bench.app.text_editor.is_none());
        assert_eq!(bench.app.doc, before);

        bench.start(Pos2::new(300., 300.));
        bench.click(Pos2::new(700., 600.));
        bench.idle(vec![]);
        assert!(bench.app.text_editor.is_none(), "empty text stays open");
        assert_eq!(bench.app.doc, before);
        assert!(bench.app.history.undo.is_empty());

        bench.start(Pos2::new(300., 300.));
        bench.type_text("Ciao");
        let drawn = bench.app.text_preview_path().unwrap().bounding_box();
        bench.click(Pos2::new(700., 600.));
        bench.idle(vec![]);
        assert!(bench.app.text_editor.is_none());
        assert_eq!(bench.app.doc.objects.len(), 1);
        let placed = bench.app.doc.objects[0].path().bounding_box();
        assert!((placed.x0 - drawn.x0).abs() < 1e-6 && (placed.y0 - drawn.y0).abs() < 1e-6);

        // Retyping it keeps it where it is, and centering moves nothing.
        let id = bench.app.doc.objects[0].id;
        bench.app.select_single(Some(id));
        bench.app.open_text_editor(true);
        bench.settle();
        let reopened = bench.app.text_preview_path().unwrap().bounding_box();
        assert!(
            (reopened.x0 - placed.x0).abs() < 1e-6,
            "{reopened:?} {placed:?}"
        );
        assert!((reopened.y0 - placed.y0).abs() < 1e-6);
        assert!(bench.app.text_editor_hides(id));
        assert_eq!(bench.editor().typing.selection, (4, 4));
        bench.type_text("!");
        let longer = bench.app.text_preview_path().unwrap().bounding_box();
        assert!((longer.x0 - placed.x0).abs() < 1e-6 && longer.x1 > placed.x1);
    }

    #[test]
    fn words_are_selected_around_the_pressed_position() {
        assert_eq!(word_around("Ciao mondo", 2), (0, 4));
        assert_eq!(word_around("Ciao mondo", 4), (0, 4));
        assert_eq!(word_around("Ciao mondo", 7), (5, 10));
        assert_eq!(word_around("a  b", 2), (2, 2));
        assert_eq!(word_around("", 5), (0, 0));
    }
}
