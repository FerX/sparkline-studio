//! The effect sequence as collapsible cards, reordered by dragging, and the
//! drawn chooser that adds one.

use super::{effect_family, reset_effect, stage_ui, EffectEditor, EffectFailure, EffectFamily};
use crate::app::choice_tiles::{self, ChoiceDrawing};
use crate::app::localization::{text as tr, text_with};
use crate::app::{form_controls, icons};
use crate::effect_stack;
use crate::effects;
use eframe::egui::{
    self, Align2, CornerRadius, Id, Key, Modifiers, Rect, Sense, Stroke, StrokeKind, Ui, Vec2,
};

const HEADER_HEIGHT: f32 = 32.;
const GRIP_WIDTH: f32 = 20.;
/// Distance from the visible edge at which a drag scrolls the panel.
/// The scroll lands one frame late, so the list end can pass this margin by one
/// step. Both together stay within a header: a release on the edge counts.
const SCROLL_MARGIN: f32 = HEADER_HEIGHT - SCROLL_STEP;
const SCROLL_STEP: f32 = 8.;
const GALLERY_WIDTH: f32 = 700.;

#[derive(Clone, Debug, PartialEq, Eq)]
struct CardDrag {
    session_id: u64,
    stage_id: String,
}

#[derive(Default)]
struct HeaderIntent {
    toggle: Option<usize>,
    remove: Option<usize>,
    /// Source index and insertion index.
    reorder: Option<(usize, usize)>,
}

fn title_id(session_id: u64, stage_id: &str) -> Id {
    Id::new(("effect-card-title", session_id, stage_id))
}

/// Draw the cards and apply what their headers ask. Returns true when the
/// effects changed.
pub(super) fn sequence(ui: &mut Ui, editor: &mut EffectEditor) -> bool {
    let ctx = ui.ctx().clone();
    if editor.stages.is_empty() {
        ui.label(tr(&ctx, "effect_editor.empty"));
        return false;
    }
    // Escape is handled by egui. A passing "pointer gone" is not an
    // interruption: macOS reports it during a drag that stays on the panel.
    if ui.input(|input| {
        input
            .raw
            .events
            .contains(&egui::Event::WindowFocused(false))
    }) {
        egui::DragAndDrop::clear_payload(&ctx);
    }
    let mut changed = false;
    let mut intent = HeaderIntent::default();
    let mut cards = Vec::with_capacity(editor.stages.len());
    for index in 0..editor.stages.len() {
        let open = editor.selected_stage == Some(index);
        let visuals = ui.visuals();
        let border = if open {
            Stroke::new(
                1.,
                icons::semantic_color(visuals.dark_mode, crate::app::ui::TOOL_BLUE),
            )
        } else {
            visuals.widgets.noninteractive.bg_stroke
        };
        let card = egui::Frame::new()
            .stroke(border)
            .corner_radius(CornerRadius::same(4))
            .inner_margin(egui::Margin::same(4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let id = editor.stages[index].id.clone();
                ui.push_id(("effect-card", id), |ui| {
                    changed |= header(ui, editor, index, open, &mut intent);
                    if open {
                        ui.separator();
                        changed |= body(ui, editor, index);
                    }
                });
            });
        cards.push(card.response.rect);
    }
    drop_target(ui, editor, &cards, &mut intent);
    if let Some((from, insertion)) = intent.reorder {
        changed |= editor.move_stage(from, insertion);
    } else if let Some(index) = intent.remove {
        changed |= editor.remove_stage(index);
    } else if let Some(index) = intent.toggle {
        editor.selected_stage = (editor.selected_stage != Some(index)).then_some(index);
        ctx.request_repaint();
    }
    changed
}

fn header(
    ui: &mut Ui,
    editor: &mut EffectEditor,
    index: usize,
    open: bool,
    intent: &mut HeaderIntent,
) -> bool {
    let ctx = ui.ctx().clone();
    let count = editor.stages.len();
    let session_id = editor.session_id;
    let stage_id = editor.stages[index].id.clone();
    let number = [("stage", (index + 1).to_string())];
    let reorder_hint = tr(&ctx, "effect_editor.reorder_hint");
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.;
        let sense = if count > 1 {
            Sense::drag()
        } else {
            Sense::hover()
        };
        let (grip_rect, mut grip) =
            ui.allocate_exact_size(Vec2::new(GRIP_WIDTH, HEADER_HEIGHT), sense);
        let grip_color = if count > 1 {
            ui.visuals().text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        icons::paint(
            ui,
            "grip",
            Rect::from_center_size(grip_rect.center(), Vec2::splat(16.)),
            grip_color,
        );
        if count > 1 {
            grip = grip
                .on_hover_cursor(egui::CursorIcon::Grab)
                .on_hover_text(reorder_hint.as_str());
        }
        #[cfg(test)]
        ui.ctx()
            .data_mut(|data| data.insert_temp(Id::new(("effect-card-grip", index)), grip_rect));

        let enabled = editor.stages[index].enabled;
        let enabled_label = text_with(&ctx, "effect_editor.stage_enabled", &number);
        let eye = icons::compact_button(
            ui,
            if enabled {
                "layer-show"
            } else {
                "effect-hidden"
            },
            &enabled_label,
            true,
        );
        if eye.clicked() {
            editor.stages[index].enabled = !enabled;
            changed = true;
        }
        eye.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::Checkbox,
                ui.is_enabled(),
                editor.stages[index].enabled,
                &enabled_label,
            )
        });
        #[cfg(test)]
        ui.ctx()
            .data_mut(|data| data.insert_temp(Id::new(("effect-card-eye", index)), eye.rect));

        let width = (ui.available_width() - HEADER_HEIGHT - ui.spacing().item_spacing.x).max(1.);
        let (rect, _) = ui.allocate_exact_size(Vec2::new(width, HEADER_HEIGHT), Sense::hover());
        let mut title = ui.interact(
            rect,
            title_id(session_id, &stage_id),
            Sense::click_and_drag(),
        );
        let label = format!(
            "{} · {}",
            index + 1,
            effect_family(&editor.stages[index].effect).title(&ctx)
        );
        paint_title(ui, &title, &label, open, editor.stages[index].enabled);
        title.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Button, ui.is_enabled(), open, &label)
        });
        #[cfg(test)]
        ui.ctx()
            .data_mut(|data| data.insert_temp(Id::new(("effect-card-title", index)), rect));
        if title.clicked() {
            title.request_focus();
            intent.toggle = Some(index);
        }
        if title.has_focus() {
            // The arrows reorder this card instead of moving the focus away.
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    title.id,
                    egui::EventFilter {
                        vertical_arrows: true,
                        ..Default::default()
                    },
                )
            });
            let (up, down) = ui.input_mut(|input| {
                (
                    input.consume_key(Modifiers::ALT, Key::ArrowUp),
                    input.consume_key(Modifiers::ALT, Key::ArrowDown),
                )
            });
            if up && index > 0 {
                intent.reorder = Some((index, index - 1));
            } else if down && index + 1 < count {
                intent.reorder = Some((index, index + 2));
            }
        }
        if count > 1 {
            title = title.on_hover_text(reorder_hint.as_str());
            if title.drag_started() || grip.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    CardDrag {
                        session_id,
                        stage_id: stage_id.clone(),
                    },
                );
            }
        }

        let remove = icons::compact_button(
            ui,
            "delete",
            &text_with(&ctx, "effect_editor.remove_stage", &number),
            true,
        );
        if remove.clicked() {
            intent.remove = Some(index);
        }
        #[cfg(test)]
        ui.ctx()
            .data_mut(|data| data.insert_temp(Id::new(("effect-card-remove", index)), remove.rect));
    });
    changed
}

fn paint_title(ui: &Ui, response: &egui::Response, label: &str, open: bool, enabled: bool) {
    let rect = response.rect;
    let visuals = ui.visuals();
    if open || response.hovered() {
        let fill = if open {
            icons::semantic_color(visuals.dark_mode, crate::app::ui::TOOL_BLUE).gamma_multiply(0.16)
        } else {
            visuals.widgets.hovered.weak_bg_fill
        };
        ui.painter().rect_filled(rect, 4., fill);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            4.,
            form_controls::focus_stroke(ui),
            StrokeKind::Inside,
        );
    }
    let color = if enabled {
        visuals.text_color()
    } else {
        visuals.weak_text_color()
    };
    icons::paint(
        ui,
        if open { "chevron-down" } else { "stage-right" },
        Rect::from_center_size(
            egui::pos2(rect.left() + 10., rect.center().y),
            Vec2::splat(10.),
        ),
        color,
    );
    let font = egui::TextStyle::Button.resolve(ui.style());
    let mut job = egui::text::LayoutJob::simple_singleline(label.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 24.).max(1.));
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let at = Align2::LEFT_CENTER
        .align_size_within_rect(
            galley.size(),
            Rect::from_min_max(egui::pos2(rect.left() + 20., rect.top()), rect.max),
        )
        .min;
    ui.painter().galley(at, galley, color);
}

fn body(ui: &mut Ui, editor: &mut EffectEditor, index: usize) -> bool {
    let ctx = ui.ctx().clone();
    let mut changed = stage_ui(ui, &mut editor.stages[index], &mut editor.preset_strength);
    if ui
        .button(tr(&ctx, "effect_editor.reset"))
        .on_hover_text(tr(&ctx, "effect_editor.reset_help"))
        .clicked()
    {
        if let Ok(effect) = reset_effect(&editor.stages[index]) {
            editor.stages[index].effect = effect;
            changed = true;
        }
    }
    if matches!(editor.error, Some(EffectFailure::Calculation(effects::EffectError::OutsideFrame { stage })) if stage == index)
        && !editor.stages[index].fit_input
        && ui.button(tr(&ctx, "effect_editor.fit_complete")).clicked()
    {
        editor.stages[index].fit_input = true;
        changed = true;
    }
    changed
}

/// Show where a dragged card would land and read its release.
fn drop_target(ui: &mut Ui, editor: &EffectEditor, cards: &[Rect], intent: &mut HeaderIntent) {
    let ctx = ui.ctx().clone();
    let Some(drag) = egui::DragAndDrop::payload::<CardDrag>(&ctx) else {
        return;
    };
    let source = editor
        .stages
        .iter()
        .position(|stage| stage.id == drag.stage_id);
    let (Some(source), true) = (source, drag.session_id == editor.session_id) else {
        egui::DragAndDrop::clear_payload(&ctx);
        return;
    };
    let Some(pointer) = ctx.pointer_interact_pos() else {
        return;
    };
    let clip = ui.clip_rect();
    #[cfg(test)]
    if let Some(list) = cards.iter().copied().reduce(Rect::union) {
        ctx.data_mut(|data| {
            data.insert_temp(Id::new("effect-card-clip"), clip);
            data.insert_temp(Id::new("effect-card-list"), list);
        });
    }
    let Some(list) = cards.iter().copied().reduce(Rect::union) else {
        return;
    };
    // Near an edge, bring hidden cards into view and stop at the list end.
    let above = clip.top() + SCROLL_MARGIN - list.top();
    let below = list.bottom() - (clip.bottom() - SCROLL_MARGIN);
    let scroll = if pointer.y < clip.top() + SCROLL_MARGIN && above > 0. {
        above.min(SCROLL_STEP)
    } else if pointer.y > clip.bottom() - SCROLL_MARGIN && below > 0. {
        -below.min(SCROLL_STEP)
    } else {
        0.
    };
    if scroll != 0. {
        ui.scroll_with_delta_animation(Vec2::new(0., scroll), egui::style::ScrollAnimation::none());
        ctx.request_repaint();
    }
    // A release away from the list leaves the order alone.
    if !list.expand(HEADER_HEIGHT).contains(pointer) || !clip.contains(pointer) {
        return;
    }
    let insertion = cards
        .iter()
        .filter(|card| card.center().y < pointer.y)
        .count();
    if insertion != source && insertion != source + 1 {
        let gap = ui.spacing().item_spacing.y / 2.;
        let y = cards
            .get(insertion)
            .map_or(list.bottom() + gap, |card| card.top() - gap);
        ui.painter().hline(
            list.x_range(),
            y,
            Stroke::new(
                3.,
                icons::semantic_color(ui.visuals().dark_mode, crate::app::ui::TOOL_BLUE),
            ),
        );
    }
    if ui.input(|input| input.pointer.primary_released()) {
        intent.reorder = Some((source, insertion));
        egui::DragAndDrop::clear_payload(&ctx);
    }
}

/// The button after the list; it opens the drawn chooser.
pub(super) fn add_button(ui: &mut Ui, editor: &mut EffectEditor) {
    let ctx = ui.ctx().clone();
    let room = editor.stages.len() < effect_stack::MAX_EFFECT_STAGES;
    let response = ui
        .add_enabled_ui(room, |ui| {
            ui.add_sized(
                [ui.available_width(), form_controls::FIELD_HEIGHT],
                egui::Button::new(format!("+  {}", tr(&ctx, "effect_editor.add"))),
            )
        })
        .inner
        .on_disabled_hover_text(text_with(
            &ctx,
            "effect_editor.limit",
            &[("max", effect_stack::MAX_EFFECT_STAGES.to_string())],
        ));
    #[cfg(test)]
    ui.ctx()
        .data_mut(|data| data.insert_temp(Id::new("effect-add-button"), response.rect));
    if response.clicked() {
        editor.gallery_open = true;
        ctx.request_repaint();
    }
}

fn gallery_entry(family: EffectFamily) -> (ChoiceDrawing, &'static str) {
    match family {
        EffectFamily::Affine => (ChoiceDrawing::EffectAffine, "effect_editor.affine_about"),
        EffectFamily::Perspective => (
            ChoiceDrawing::EffectPerspective,
            "effect_editor.perspective_about",
        ),
        EffectFamily::Envelope => (
            ChoiceDrawing::EffectEnvelope,
            "effect_editor.envelope_about",
        ),
        EffectFamily::Curved => (ChoiceDrawing::EffectCurved, "effect_editor.curved_about"),
        EffectFamily::Bend => (ChoiceDrawing::EffectBend, "effect_editor.bend_about"),
        EffectFamily::GuideBend => (
            ChoiceDrawing::EffectGuideBend,
            "effect_editor.guide_bend_about",
        ),
        EffectFamily::Simplify => (
            ChoiceDrawing::EffectSimplify,
            "effect_editor.simplify_about",
        ),
        EffectFamily::Lattice => (ChoiceDrawing::EffectLattice, "effect_editor.lattice_about"),
        EffectFamily::Roughen => (ChoiceDrawing::EffectRoughen, "effect_editor.roughen_about"),
        EffectFamily::Knot => (ChoiceDrawing::EffectKnot, "effect_editor.knot_about"),
        EffectFamily::Mirror => (ChoiceDrawing::EffectMirror, "effect_editor.mirror_about"),
        EffectFamily::Rotate => (ChoiceDrawing::EffectRotate, "effect_editor.rotate_about"),
        EffectFamily::Hinge => (ChoiceDrawing::EffectHinge, "effect_editor.hinge_about"),
    }
}

/// Choose the effect to add from one drawing per kind. Returns true after an
/// effect was added.
pub(super) fn gallery(ctx: &egui::Context, editor: &mut EffectEditor) -> bool {
    if !editor.gallery_open {
        return false;
    }
    let title = tr(ctx, "effect_editor.add");
    let cancel = tr(ctx, "cancel");
    let response = form_controls::named_dialog(ctx, Id::new("effect-gallery"), &title, |ui| {
        ui.set_width((ui.ctx().screen_rect().width() - 64.).clamp(300., GALLERY_WIDTH));
        ui.heading(&title);
        ui.add_space(4.);
        let choices = EffectFamily::ALL.map(|family| {
            let (drawing, about) = gallery_entry(family);
            (family, family.title(ui.ctx()), tr(ui.ctx(), about), drawing)
        });
        // Four columns keep every effect visible on the usual window height.
        let columns = if ui.available_width() >= 600. { 4 } else { 3 };
        let height = (ui.ctx().screen_rect().height() - 170.).max(200.);
        let picked = egui::ScrollArea::vertical()
            .id_salt("effect-gallery-choices")
            .max_height(height)
            .show(ui, |ui| choice_tiles::gallery(ui, &choices, columns))
            .inner;
        let dismissed = crate::app::editor_footer::EditorFooter::below(ui, |footer, ui| {
            footer.dismiss(ui, &cancel)
        });
        (picked, dismissed)
    });
    let close = response.should_close();
    let (picked, dismissed) = response.inner;
    let mut added = false;
    if let Some(family) = picked {
        match editor.add_stage(family) {
            Ok(()) => added = true,
            Err(error) => editor.error = Some(error.into()),
        }
    }
    if close || dismissed || picked.is_some() {
        editor.gallery_open = false;
        ctx.request_repaint();
    }
    added
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Studio;
    use crate::document::Geometry;
    use eframe::egui::{Event, Pos2};

    struct Panel {
        ctx: egui::Context,
        studio: Studio,
        height: f32,
    }

    impl Panel {
        /// One object with an envelope, an affine and a bend card, all closed.
        fn new() -> Self {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            let id = studio
                .doc
                .add("Source", Geometry::Rectangle, [10., 20.], [40., 25.]);
            studio.saved = studio.doc.clone();
            studio.select_single(Some(id));
            studio.open_effect_editor();
            let editor = studio.effect_editor.as_mut().unwrap();
            editor.add_stage(EffectFamily::Affine).unwrap();
            editor.add_stage(EffectFamily::Bend).unwrap();
            editor.selected_stage = None;
            let mut panel = Self {
                ctx,
                studio,
                height: 1600.,
            };
            panel.settle();
            panel
        }

        fn frame(&mut self, events: Vec<Event>) {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    Pos2::ZERO,
                    Vec2::new(1400., self.height),
                )),
                events,
                ..Default::default()
            };
            let studio = &mut self.studio;
            let _ = self.ctx.run(input, |ctx| studio.effect_editor_sidebar(ctx));
        }

        fn settle(&mut self) {
            for _ in 0..3 {
                self.frame(vec![]);
            }
        }

        fn rect(&self, id: Id) -> Rect {
            self.ctx.data(|data| data.get_temp::<Rect>(id)).unwrap()
        }

        fn card(&self, part: &'static str, index: usize) -> Pos2 {
            self.rect(Id::new((part, index))).center()
        }

        fn button(pos: Pos2, pressed: bool) -> Event {
            Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }
        }

        fn click(&mut self, pos: Pos2) {
            self.frame(vec![Event::PointerMoved(pos)]);
            self.frame(vec![Self::button(pos, true)]);
            self.frame(vec![Self::button(pos, false)]);
            self.settle();
        }

        fn key(&mut self, key: Key, modifiers: Modifiers) {
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }]);
            self.settle();
        }

        fn start_drag(&mut self, from: Pos2, to: Pos2) {
            self.frame(vec![Event::PointerMoved(from)]);
            self.frame(vec![Self::button(from, true)]);
            self.frame(vec![Event::PointerMoved(from + Vec2::new(0., 12.))]);
            assert!(egui::DragAndDrop::has_payload_of_type::<CardDrag>(
                &self.ctx
            ));
            self.frame(vec![Event::PointerMoved(to)]);
        }

        fn release(&mut self, pos: Pos2) {
            self.frame(vec![Self::button(pos, false)]);
            self.settle();
        }

        fn editor(&self) -> &EffectEditor {
            self.studio.effect_editor.as_ref().unwrap()
        }

        fn families(&self) -> Vec<EffectFamily> {
            self.editor()
                .stages
                .iter()
                .map(|stage| effect_family(&stage.effect))
                .collect()
        }
    }

    use EffectFamily::{Affine, Bend, Envelope, Perspective};

    #[test]
    fn card_headers_open_enable_and_remove_their_own_effect_707() {
        let mut panel = Panel::new();
        let document = panel.studio.doc.clone();
        let affine = panel.card("effect-card-title", 1);
        panel.click(affine);
        assert_eq!(panel.editor().selected_stage, Some(1));
        let affine = panel.card("effect-card-title", 1);
        panel.click(affine);
        assert_eq!(panel.editor().selected_stage, None);

        let eye = panel.card("effect-card-eye", 2);
        panel.click(eye);
        let enabled: Vec<_> = panel.editor().stages.iter().map(|s| s.enabled).collect();
        assert_eq!(enabled, [true, true, false]);
        assert_eq!(panel.editor().selected_stage, None);

        let remove = panel.card("effect-card-remove", 0);
        panel.click(remove);
        assert_eq!(panel.families(), [Affine, Bend]);
        assert!(!panel.editor().stages[1].enabled);
        assert_eq!(panel.studio.doc, document);
        assert!(panel.studio.history.undo.is_empty());
    }

    #[test]
    fn cards_reorder_by_dragging_the_title_or_the_grip_707() {
        for part in ["effect-card-title", "effect-card-grip"] {
            let mut panel = Panel::new();
            let open = panel.card("effect-card-title", 0);
            panel.click(open);
            let original = panel.editor().stages.clone();
            // Below the last card.
            let from = panel.card(part, 0);
            let to = panel.card(part, 2) + Vec2::new(0., 12.);
            panel.start_drag(from, to);
            assert_eq!(panel.editor().stages, original, "{part}");
            panel.release(to);
            assert_eq!(panel.families(), [Affine, Bend, Envelope], "{part}");
            assert_eq!(panel.editor().selected_stage, Some(2), "{part}");
            // Back above the first one.
            let from = panel.card(part, 2);
            let to = panel.card(part, 0) - Vec2::new(0., 12.);
            panel.start_drag(from, to);
            panel.release(to);
            assert_eq!(panel.editor().stages, original, "{part}");
            assert_eq!(panel.editor().selected_stage, Some(0), "{part}");
        }
    }

    #[test]
    fn an_interrupted_or_stray_drag_keeps_the_order_and_the_draft_707() {
        let escape = Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        };
        for cancel in [Some(escape), Some(Event::WindowFocused(false)), None] {
            let mut panel = Panel::new();
            let from = panel.card("effect-card-title", 0);
            let below = panel.card("effect-card-title", 2) + Vec2::new(0., 12.);
            // Without an interruption the release lands far from the list.
            let to = if cancel.is_some() {
                below
            } else {
                Pos2::new(40., 40.)
            };
            panel.start_drag(from, to);
            if let Some(cancel) = cancel.clone() {
                panel.frame(vec![cancel]);
                panel.frame(vec![]);
                panel.frame(vec![Event::PointerMoved(to)]);
            }
            panel.release(to);
            assert_eq!(panel.families(), [Envelope, Affine, Bend], "{cancel:?}");
            assert_eq!(panel.editor().selected_stage, None, "{cancel:?}");
        }
    }

    #[test]
    fn a_passing_pointer_gone_does_not_lose_the_drag_707() {
        // Recorded on macOS right after a drag started inside the panel.
        let mut panel = Panel::new();
        let from = panel.card("effect-card-title", 0);
        let to = panel.card("effect-card-title", 2) + Vec2::new(0., 12.);
        panel.start_drag(from, to);
        panel.frame(vec![Event::PointerGone]);
        panel.frame(vec![]);
        panel.frame(vec![Event::PointerMoved(to)]);
        panel.release(to);
        assert_eq!(panel.families(), [Affine, Bend, Envelope]);
    }

    #[test]
    fn dragging_to_an_edge_scrolls_only_until_the_list_end_shows_707() {
        let mut panel = Panel::new();
        panel.height = 520.;
        panel.settle();
        let bend = panel.card("effect-card-title", 2);
        panel.click(bend);
        let clip = || Id::new("effect-card-clip");
        let from = panel.card("effect-card-title", 0);
        panel.start_drag(from, from + Vec2::new(0., 40.));
        let view = panel.rect(clip());
        let end = panel.rect(Id::new("effect-card-list")).bottom();
        assert!(
            end > view.bottom(),
            "the list must overflow: {end} {view:?}"
        );

        // Holding the pointer on the lower edge scrolls to the list end.
        let edge = Pos2::new(from.x, view.bottom() - 1.);
        for _ in 0..240 {
            panel.frame(vec![Event::PointerMoved(edge)]);
        }
        let last = panel.rect(Id::new("effect-card-list"));
        assert!(
            last.bottom() <= view.bottom() && last.bottom() >= view.bottom() - HEADER_HEIGHT,
            "{last:?} {view:?}"
        );
        panel.frame(vec![Event::PointerMoved(edge)]);
        assert_eq!(panel.rect(Id::new("effect-card-list")), last);
        panel.release(edge);
        assert_eq!(panel.families(), [Affine, Bend, Envelope]);

        // The upper edge brings the start of the list back, and no further.
        let from = panel.card("effect-card-title", 2);
        panel.start_drag(from, from - Vec2::new(0., 40.));
        let edge = Pos2::new(from.x, view.top() + 1.);
        for _ in 0..240 {
            panel.frame(vec![Event::PointerMoved(edge)]);
        }
        let list = panel.rect(Id::new("effect-card-list"));
        assert!(
            list.top() >= view.top() && list.top() <= view.top() + HEADER_HEIGHT,
            "{list:?} {view:?}"
        );
        panel.release(edge);
        assert_eq!(panel.families(), [Envelope, Affine, Bend]);
    }

    #[test]
    fn alt_arrows_reorder_the_focused_card_707() {
        let mut panel = Panel::new();
        let first = panel.card("effect-card-title", 0);
        panel.click(first);
        panel.key(Key::ArrowDown, Modifiers::ALT);
        assert_eq!(panel.families(), [Affine, Envelope, Bend]);
        // The focus follows the moved card.
        panel.key(Key::ArrowDown, Modifiers::ALT);
        assert_eq!(panel.families(), [Affine, Bend, Envelope]);
        panel.key(Key::ArrowDown, Modifiers::ALT);
        assert_eq!(panel.families(), [Affine, Bend, Envelope]);
        panel.key(Key::ArrowUp, Modifiers::ALT);
        assert_eq!(panel.families(), [Affine, Envelope, Bend]);
        assert_eq!(panel.editor().selected_stage, Some(1));
    }

    #[test]
    fn the_drawn_chooser_adds_one_effect_and_escape_closes_only_it_707() {
        let mut panel = Panel::new();
        let add = panel.rect(Id::new("effect-add-button")).center();
        let last_card = panel.card("effect-card-title", 2);
        assert!(add.y > last_card.y, "the button follows the list");
        panel.click(add);
        assert!(panel.editor().gallery_open);
        for family in EffectFamily::ALL {
            let label = family.title(&panel.ctx);
            let tile = panel.rect(Id::new(("choice-tile", label.as_str())));
            assert!(tile.width() > 100. && tile.height() > 80., "{label}");
        }
        panel.key(Key::Escape, Modifiers::NONE);
        assert!(!panel.editor().gallery_open);
        assert_eq!(panel.families(), [Envelope, Affine, Bend]);

        panel.click(add);
        let label = Perspective.title(&panel.ctx);
        let tile = panel.rect(Id::new(("choice-tile", label.as_str())));
        panel.click(tile.center());
        assert!(!panel.editor().gallery_open);
        assert_eq!(panel.families(), [Envelope, Affine, Bend, Perspective]);
        assert_eq!(panel.editor().selected_stage, Some(3));
    }
}
