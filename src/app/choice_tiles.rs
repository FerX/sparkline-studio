//! Illustrated controls: grey is the original, blue the result.
mod carton;
use eframe::egui::{
    self, Color32, CornerRadius, InnerResponse, Pos2, Rect, Response, Sense, Stroke, StrokeKind,
    Ui, Vec2,
};

/// Logical drawing area of one tile; every drawing is authored inside it.
const DRAWING: Vec2 = Vec2::new(64., 40.);
const PADDING: f32 = 5.;
const GAP: f32 = 6.;
/// Height of one entry in an open list: the drawing and its padding.
const LIST_ROW: f32 = DRAWING.y + 2. * PADDING;
const LIST_GAP: f32 = 4.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ChoiceDrawing {
    Circle,
    Ring,
    Sector,
    Spiral,
    Rosette,
    Gear,
    RoundedRect,
    RoundedPolygon,
    Capsule,
    StepStar,
    PatternFill,
    PatternKeep,
    PatternSingle,
    DeleteLayerObjects,
    MoveLayerObjects,
    DuplicateInPlace,
    DuplicateRelative,
    DuplicateAbsolute,
    Carton(sparkline_box_design::carton::CartonModel),
    JoinRound,
    JoinBevel,
    JoinMiter,
    Outward,
    Inward,
    BothSides,
    RightOfPath,
    LeftOfPath,
    BothOfPath,
    CapStraight,
    CapRound,
    Union,
    Difference,
    Intersection,
    Exclusion,
    LidNone,
    LidFlat,
    LidCap,
    LidRaised,
    LidBrim,
    LidTabs,
    LidInset,
    EffectAffine,
    EffectPerspective,
    EffectEnvelope,
    EffectCurved,
    EffectBend,
    EffectGuideBend,
    EffectSimplify,
    EffectLattice,
    EffectRoughen,
    EffectKnot,
    EffectMirror,
    EffectRotate,
    EffectHinge,
    CornerRound,
    CornerChamfer,
    CornerInverse,
    CornerDogbone,
}

/// A checkbox retains its own focus and accessible name. The small sketch
/// next to it shares the click target without adding another keyboard stop.
pub(super) fn illustrated_switch(
    ui: &mut Ui,
    checked: &mut bool,
    label: String,
    drawing: ChoiceDrawing,
) -> Response {
    ui.horizontal(|ui| {
        let size = DRAWING * 0.65;
        let (rect, hit) = ui.allocate_exact_size(
            size,
            Sense::click().difference(Sense::focusable_noninteractive()),
        );
        paint(ui, rect, drawing);
        let mut response = ui.checkbox(checked, label);
        if hit.clicked() {
            *checked = !*checked;
            response.mark_changed();
        }
        response
    })
    .inner
}

/// One row of equally wide tiles. Returns true when the choice changed.
pub(super) fn show<T: Copy + PartialEq>(
    ui: &mut Ui,
    selected: &mut T,
    choices: &[(T, String, ChoiceDrawing)],
) -> bool {
    show_explained(ui, selected, choices, "")
}

/// The same row, naming on hover why its tiles are unavailable.
pub(super) fn show_explained<T: Copy + PartialEq>(
    ui: &mut Ui,
    selected: &mut T,
    choices: &[(T, String, ChoiceDrawing)],
    disabled_reason: &str,
) -> bool {
    let width = tile_width(ui, choices.len());
    let choices: Vec<_> = choices
        .iter()
        .map(|(value, label, drawing)| (*value, label.clone(), *drawing, true))
        .collect();
    let caption_height = tallest_caption(ui, &choices, width);
    row(
        ui,
        selected,
        &choices,
        (width, caption_height),
        disabled_reason,
    )
}

/// A closed selector whose open list shows each choice as a drawing and a name.
/// Each choice says whether it is available; unavailable ones name the reason on
/// hover. The inner value reports a choice made in this frame, for
/// `finish_combo_choice`.
pub(super) fn dropdown<T: Copy + PartialEq>(
    ui: &mut Ui,
    id_salt: &str,
    width: f32,
    selected: &mut T,
    choices: &[(T, String, ChoiceDrawing, bool)],
    disabled_reason: &str,
) -> InnerResponse<Option<bool>> {
    let current = choices
        .iter()
        .find(|(value, ..)| value == selected)
        .map_or("", |(_, label, ..)| label.as_str());
    let combo = egui::ComboBox::from_id_salt(id_salt)
        .width(width)
        .truncate()
        // Every entry is visible at once while the screen has room.
        .height(choices.len() as f32 * (LIST_ROW + LIST_GAP))
        .selected_text(current)
        .show_ui(ui, |ui| {
            ui.spacing_mut().item_spacing.y = LIST_GAP;
            let width = ui.available_width();
            let mut chosen = false;
            for (value, label, drawing, available) in choices {
                ui.add_enabled_ui(*available, |ui| {
                    let active = *selected == *value;
                    let response = list_row(ui, width, label, *drawing, active);
                    let response = if disabled_reason.is_empty() {
                        response
                    } else {
                        response.on_disabled_hover_text(disabled_reason)
                    };
                    if response.clicked() {
                        chosen = true;
                        *selected = *value;
                    }
                });
            }
            chosen
        });
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::new(("choice-dropdown", id_salt)),
            combo.response.rect,
        )
    });
    combo
}

/// One entry of an open list: the drawing at the left, the name beside it.
fn list_row(
    ui: &mut Ui,
    width: f32,
    label: &str,
    drawing: ChoiceDrawing,
    active: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, LIST_ROW), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::RadioButton,
            ui.is_enabled(),
            active,
            label,
        )
    });
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
    if ui.is_rect_visible(rect) {
        frame(ui, rect, &response, active);
        let area = Rect::from_min_size(
            Pos2::new(rect.left() + PADDING, rect.center().y - DRAWING.y / 2.),
            DRAWING,
        );
        paint(ui, area, drawing);
        let left = area.right() + GAP;
        let name = ui.painter().layout(
            label.to_owned(),
            egui::TextStyle::Body.resolve(ui.style()),
            ui.visuals().text_color(),
            (rect.right() - PADDING - left).max(1.),
        );
        let at = Pos2::new(left, rect.center().y - name.size().y / 2.);
        ui.painter().galley(at, name, ui.visuals().text_color());
    }
    #[cfg(test)]
    ui.ctx()
        .data_mut(|data| data.insert_temp(egui::Id::new(("choice-tile", label)), rect));
    response
}

/// Large drawings with a name and one explanation, for choosing what to add.
/// Returns the tile pressed in this frame.
pub(super) fn gallery<T: Copy>(
    ui: &mut Ui,
    choices: &[(T, String, String, ChoiceDrawing)],
    per_row: usize,
) -> Option<T> {
    let width = tile_width(ui, per_row);
    let drawing = DRAWING * ((width - 2. * PADDING) / DRAWING.x).min(1.5);
    let explain = |ui: &Ui, text: &str| {
        let font = egui::TextStyle::Small.resolve(ui.style());
        let mut job = egui::text::LayoutJob::simple(
            text.to_owned(),
            font,
            ui.visuals().weak_text_color(),
            (width - 2. * PADDING).max(1.),
        );
        job.halign = egui::Align::Center;
        ui.fonts(|fonts| fonts.layout_job(job))
    };
    let names = choices
        .iter()
        .map(|(_, label, _, _)| caption(ui, label, width).size().y)
        .fold(0., f32::max);
    let notes = choices
        .iter()
        .map(|(_, _, about, _)| explain(ui, about).size().y)
        .fold(0., f32::max);
    let height = PADDING + drawing.y + 4. + names + 2. + notes + PADDING;
    let mut picked = None;
    for chunk in choices.chunks(per_row.max(1)) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for (value, label, about, kind) in chunk {
                let (rect, response) =
                    ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
                if response.clicked() {
                    picked = Some(*value);
                }
                let described = format!("{label}. {about}");
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &described)
                });
                if ui.is_rect_visible(rect) {
                    frame(ui, rect, &response, false);
                    let area = Rect::from_center_size(
                        Pos2::new(rect.center().x, rect.top() + PADDING + drawing.y / 2.),
                        drawing,
                    );
                    paint(ui, area, *kind);
                    let at = Pos2::new(rect.center().x, rect.top() + PADDING + drawing.y + 4.);
                    ui.painter()
                        .galley(at, caption(ui, label, width), ui.visuals().text_color());
                    let note = Pos2::new(at.x, at.y + names + 2.);
                    ui.painter()
                        .galley(note, explain(ui, about), ui.visuals().weak_text_color());
                }
                #[cfg(test)]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::new(("choice-tile", label.as_str())), rect)
                });
            }
        });
    }
    picked
}

fn tile_width(ui: &Ui, per_row: usize) -> f32 {
    let count = per_row.max(1) as f32;
    ((ui.available_width() - GAP * (count - 1.)) / count)
        .floor()
        .max(1.)
}

fn caption(ui: &Ui, label: &str, width: f32) -> std::sync::Arc<egui::Galley> {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let mut job = egui::text::LayoutJob::simple(
        label.to_owned(),
        font,
        Color32::PLACEHOLDER,
        (width - 4.).max(1.),
    );
    job.halign = egui::Align::Center;
    ui.fonts(|fonts| fonts.layout_job(job))
}

fn tallest_caption<T>(ui: &Ui, choices: &[(T, String, ChoiceDrawing, bool)], width: f32) -> f32 {
    choices
        .iter()
        .map(|(_, label, _, _)| caption(ui, label, width).size().y)
        .fold(0., f32::max)
}

fn row<T: Copy + PartialEq>(
    ui: &mut Ui,
    selected: &mut T,
    choices: &[(T, String, ChoiceDrawing, bool)],
    (width, caption_height): (f32, f32),
    disabled_reason: &str,
) -> bool {
    let height = PADDING + DRAWING.y + 2. + caption_height + PADDING;
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        for (value, label, drawing, available) in choices {
            ui.add_enabled_ui(*available, |ui| {
                let (rect, response) =
                    ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
                let response = if disabled_reason.is_empty() {
                    response
                } else {
                    response.on_disabled_hover_text(disabled_reason)
                };
                if response.clicked() && *selected != *value {
                    *selected = *value;
                    changed = true;
                }
                let active = *selected == *value;
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::RadioButton,
                        ui.is_enabled(),
                        active,
                        label,
                    )
                });
                if ui.is_rect_visible(rect) {
                    frame(ui, rect, &response, active);
                    let area = Rect::from_center_size(
                        Pos2::new(rect.center().x, rect.top() + PADDING + DRAWING.y / 2.),
                        DRAWING * (width / DRAWING.x).min(1.),
                    );
                    paint(ui, area, *drawing);
                    // The galley is centered on the position it is painted at.
                    let at = Pos2::new(rect.center().x, rect.top() + PADDING + DRAWING.y + 2.);
                    ui.painter()
                        .galley(at, caption(ui, label, width), ui.visuals().text_color());
                }
                #[cfg(test)]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(egui::Id::new(("choice-tile", label.as_str())), rect)
                });
            });
        }
    });
    changed
}

fn frame(ui: &Ui, rect: Rect, response: &Response, active: bool) {
    frame_with_accent(ui, rect, response, active, super::ui::TOOL_BLUE);
}

pub(super) fn frame_with_accent(
    ui: &Ui,
    rect: Rect,
    response: &Response,
    active: bool,
    color: Color32,
) {
    let visuals = ui.visuals();
    let accent = super::icons::semantic_color(visuals.dark_mode, color);
    let fill = if active {
        accent.gamma_multiply(0.16)
    } else {
        super::form_controls::field_fill(ui)
    };
    let stroke = if response.has_focus() {
        super::form_controls::focus_stroke(ui)
    } else if active {
        Stroke::new(2., accent)
    } else if response.hovered() {
        Stroke::new(1., accent)
    } else {
        visuals.widgets.inactive.bg_stroke
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(4),
        fill,
        stroke,
        StrokeKind::Inside,
    );
    // Focus keeps the chosen state visible underneath its own outline.
    if response.has_focus() && active {
        ui.painter().rect_stroke(
            rect.shrink(2.),
            CornerRadius::same(3),
            Stroke::new(1., accent),
            StrokeKind::Inside,
        );
    }
}

fn paint(ui: &Ui, area: Rect, drawing: ChoiceDrawing) {
    use ChoiceDrawing::*;
    let scale = area.width() / DRAWING.x;
    let at = |x: f32, y: f32| area.min + Vec2::new(x, y) * scale;
    let dark = ui.visuals().dark_mode;
    let result = super::icons::semantic_color(dark, super::ui::TOOL_BLUE);
    let source = Stroke::new(1.2, ui.visuals().weak_text_color());
    let output = Stroke::new(2.2, result);
    let painter = ui.painter();
    let line = |points: &[(f32, f32)], stroke: Stroke| {
        painter.add(egui::Shape::line(
            points.iter().map(|&(x, y)| at(x, y)).collect(),
            stroke,
        ));
    };
    let outline = |x0: f32, y0: f32, x1: f32, y1: f32, radius: f32, stroke: Stroke| {
        painter.rect_stroke(
            Rect::from_min_max(at(x0, y0), at(x1, y1)),
            radius * scale,
            stroke,
            StrokeKind::Middle,
        );
    };
    let area_fill = |x0: f32, y0: f32, x1: f32, y1: f32| {
        painter.rect_filled(
            Rect::from_min_max(at(x0, y0), at(x1, y1)),
            0.,
            result.gamma_multiply(0.45),
        );
    };
    match drawing {
        Carton(model) => carton::paint(ui, area, model, source, output),
        DeleteLayerObjects | MoveLayerObjects => {
            outline(2., 6., 23., 20., 2., source);
            painter.circle_stroke(at(16., 26.), 8. * scale, source);
            if drawing == DeleteLayerObjects {
                super::icons::paint(
                    ui,
                    "delete",
                    Rect::from_min_max(at(30., 4.), at(62., 36.)),
                    super::ui::DELETE_RED,
                );
            } else {
                line(&[(24., 20.), (38., 20.)], output);
                line(&[(32., 14.), (38., 20.), (32., 26.)], output);
                outline(41., 6., 62., 20., 2., output);
                painter.circle_stroke(at(55., 26.), 8. * scale, output);
            }
        }
        DuplicateInPlace => {
            // Coincident contours with a shared center.
            outline(17., 5., 47., 35., 3., Stroke::new(5., source.color));
            outline(17., 5., 47., 35., 3., output);
            line(&[(25., 20.), (39., 20.)], output);
            line(&[(32., 13.), (32., 27.)], output);
        }
        DuplicateRelative => {
            outline(4., 17., 22., 35., 2., source);
            outline(42., 5., 60., 23., 2., output);
            line(&[(18., 24.), (36., 15.)], output);
            line(&[(28., 12.), (36., 15.), (33., 23.)], output);
        }
        DuplicateAbsolute => {
            line(&[(9., 4.), (9., 34.), (59., 34.)], source);
            line(&[(5., 9.), (9., 4.), (13., 9.)], source);
            line(&[(54., 30.), (59., 34.), (54., 38.)], source);
            for x in [12., 18., 24.] {
                line(&[(x, 14.), (x + 3., 14.)], source);
            }
            for y in [25., 30.] {
                line(&[(40., y), (40., y + 2.)], source);
            }
            outline(31., 5., 49., 23., 2., output);
            painter.circle_filled(at(40., 14.), 2.4 * scale, result);
        }
        RoundedRect | Capsule => {
            outline(
                5.,
                5.,
                59.,
                35.,
                if drawing == Capsule { 15. } else { 6. },
                output,
            );
        }
        RoundedPolygon | StepStar => {
            let vertex = |i: usize| {
                let angle = std::f32::consts::TAU * i as f32 / 5.;
                at(32. + 19. * angle.sin(), 21. - 19. * angle.cos())
            };
            let mut points = Vec::new();
            for i in 0..5 {
                if drawing == StepStar {
                    points.push(vertex(2 * i % 5));
                } else {
                    let p = vertex(i);
                    let a = p.lerp(vertex((i + 4) % 5), 0.26);
                    let b = p.lerp(vertex((i + 1) % 5), 0.26);
                    for j in 0..=6 {
                        let t = j as f32 / 6.;
                        points.push(a.lerp(p, t).lerp(p.lerp(b, t), t));
                    }
                }
            }
            painter.add(egui::Shape::closed_line(points, output));
        }
        PatternFill | PatternKeep | PatternSingle => {
            line(&[(3., 31.), (61., 31.)], source);
            line(&[(3., 27.), (3., 35.)], source);
            line(&[(61., 27.), (61., 35.)], source);
            let (count, width) = match drawing {
                PatternFill => (3, 18.),
                PatternKeep => (3, 12.),
                _ => (1, 58.),
            };
            let start = 32. - (count as f32 * (width + 2.) - 2.) * 0.5;
            for i in 0..count {
                let x = start + i as f32 * (width + 2.);
                line(
                    &[(x, 25.), (x + width * 0.5, 7.), (x + width, 25.), (x, 25.)],
                    output,
                );
            }
        }
        Circle | Ring | Sector | Spiral | Rosette | Gear => {
            // Samples are screen illustrations. Only the live-shape command builds artwork.
            let polar = |turns: f32, radius: f32| {
                let (s, c) = (turns * std::f32::consts::TAU).sin_cos();
                (32. + radius * c, 20. - radius * s)
            };
            let radius = 17.;
            match drawing {
                Circle | Ring => {
                    painter.circle_stroke(at(32., 20.), radius * scale, output);
                    if drawing == Ring {
                        painter.circle_stroke(at(32., 20.), radius * 0.5 * scale, output);
                    }
                }
                Sector => {
                    let mut slice = vec![(32., 20.)];
                    slice.extend((0..=32).map(|i| polar(i as f32 / 48., radius)));
                    slice.push((32., 20.));
                    line(&slice, output);
                }
                Spiral | Rosette => {
                    let points: Vec<_> = (0..=96)
                        .map(|i| {
                            let t = i as f32 / 96.;
                            if drawing == Spiral {
                                polar(t * 2.5, 2. + (radius - 2.) * t)
                            } else {
                                polar(t, 12.5 + 4.5 * (6. * std::f32::consts::TAU * t).cos())
                            }
                        })
                        .collect();
                    line(&points, output);
                }
                Gear => {
                    let mut teeth = Vec::with_capacity(33);
                    for i in 0..8 {
                        for (offset, r) in
                            [(-0.15, radius), (0.15, radius), (0.35, 12.), (0.65, 12.)]
                        {
                            teeth.push(polar((i as f32 + offset) / 8., r));
                        }
                    }
                    teeth.push(teeth[0]);
                    line(&teeth, output);
                }
                _ => unreachable!(),
            }
        }
        JoinRound | JoinBevel | JoinMiter => {
            line(&[(22., 36.), (22., 18.), (58., 18.)], source);
            match drawing {
                JoinRound => {
                    let mut points = vec![(10., 36.)];
                    // Quarter circle around the original corner.
                    points.extend((0..=8).map(|step| {
                        let angle = std::f32::consts::FRAC_PI_2 * step as f32 / 8.;
                        (22. - 12. * angle.cos(), 18. - 12. * angle.sin())
                    }));
                    points.push((58., 6.));
                    line(&points, output);
                }
                JoinBevel => line(&[(10., 36.), (10., 18.), (22., 6.), (58., 6.)], output),
                _ => line(&[(10., 36.), (10., 6.), (58., 6.)], output),
            }
        }
        Outward => {
            outline(20., 12., 44., 28., 0., source);
            outline(12., 4., 52., 36., 8., output);
        }
        Inward => {
            outline(12., 4., 52., 36., 0., source);
            outline(20., 12., 44., 28., 0., output);
        }
        BothSides => {
            outline(18., 10., 46., 30., 0., source);
            outline(11., 3., 53., 37., 7., output);
            outline(25., 16., 39., 24., 0., output);
        }
        // An open path drawn left to right: its right side is below.
        RightOfPath | LeftOfPath | BothOfPath => {
            line(&[(10., 20.), (52., 20.)], source);
            line(&[(46., 16.), (52., 20.), (46., 24.)], source);
            if drawing != LeftOfPath {
                line(&[(10., 31.), (52., 31.)], output);
            }
            if drawing != RightOfPath {
                line(&[(10., 9.), (52., 9.)], output);
            }
        }
        CapStraight => {
            outline(8., 10., 46., 30., 0., output);
            line(&[(8., 20.), (46., 20.)], source);
        }
        CapRound => {
            outline(8., 10., 56., 30., 10., output);
            line(&[(18., 20.), (46., 20.)], source);
        }
        // Box lids as a section seen from the front: walls and dividers grey,
        // lid parts blue. Walls stand at x 18 and 46, the rim at y 15.
        LidNone | LidFlat | LidCap | LidRaised | LidBrim | LidTabs | LidInset => {
            let wall = Stroke::new(2., source.color);
            line(&[(18., 15.), (18., 36.), (46., 36.), (46., 15.)], wall);
            match drawing {
                // A plate on the rim and a locating plate just inside it.
                LidFlat => {
                    line(&[(16., 12.), (48., 12.)], output);
                    line(&[(21., 18.), (43., 18.)], output);
                }
                // A cap whose sides drop outside the walls.
                LidCap => line(&[(13., 24.), (13., 12.), (51., 12.), (51., 24.)], output),
                // Sides continue above the rim, held by supports inside it.
                LidRaised => {
                    line(&[(18., 13.), (18., 4.), (46., 4.), (46., 13.)], output);
                    line(&[(22., 15.), (22., 21.)], output);
                    line(&[(42., 15.), (42., 21.)], output);
                }
                // A continuous inner rim under the plate.
                LidBrim => {
                    line(&[(16., 12.), (48., 12.)], output);
                    line(&[(22., 13.), (22., 25.), (42., 25.), (42., 13.)], output);
                }
                // Short tabs under the corners only.
                LidTabs => {
                    line(&[(16., 12.), (48., 12.)], output);
                    line(&[(22., 13.), (22., 20.), (26., 20.)], output);
                    line(&[(42., 13.), (42., 20.), (38., 20.)], output);
                }
                // A panel inside the walls, resting on the dividers.
                LidInset => {
                    line(&[(32., 36.), (32., 24.)], wall);
                    line(&[(21., 23.), (43., 23.)], output);
                }
                _ => {}
            }
        }
        // Two overlapping squares: A spans (10,4)-(40,28), B spans (24,14)-(54,38).
        Union => {
            area_fill(10., 4., 40., 28.);
            area_fill(40., 14., 54., 28.);
            area_fill(24., 28., 54., 38.);
            line(
                &[
                    (10., 4.),
                    (40., 4.),
                    (40., 14.),
                    (54., 14.),
                    (54., 38.),
                    (24., 38.),
                    (24., 28.),
                    (10., 28.),
                    (10., 4.),
                ],
                output,
            );
        }
        Difference => {
            area_fill(10., 4., 40., 14.);
            area_fill(10., 14., 24., 28.);
            outline(24., 14., 54., 38., 0., source);
            line(
                &[
                    (10., 4.),
                    (40., 4.),
                    (40., 14.),
                    (24., 14.),
                    (24., 28.),
                    (10., 28.),
                    (10., 4.),
                ],
                output,
            );
        }
        Intersection => {
            outline(10., 4., 40., 28., 0., source);
            outline(24., 14., 54., 38., 0., source);
            area_fill(24., 14., 40., 28.);
            outline(24., 14., 40., 28., 0., output);
        }
        // The grey square is the artwork; blue is what the effect makes of it.
        EffectAffine => {
            outline(8., 10., 40., 32., 0., source);
            line(
                &[(24., 8.), (58., 8.), (42., 32.), (8., 32.), (24., 8.)],
                output,
            );
        }
        EffectPerspective => {
            outline(14., 8., 50., 32., 0., source);
            line(
                &[(22., 8.), (42., 8.), (58., 34.), (6., 34.), (22., 8.)],
                output,
            );
        }
        EffectEnvelope => {
            outline(14., 9., 50., 31., 0., source);
            let corners = [(8., 4.), (54., 12.), (48., 37.), (18., 28.)];
            line(
                &[corners[0], corners[1], corners[2], corners[3], corners[0]],
                output,
            );
            for (x, y) in corners {
                painter.circle_filled(at(x, y), 2.6 * scale, result);
            }
        }
        EffectCurved => {
            outline(14., 10., 50., 30., 0., source);
            // Wavy upper and lower edges between straight sides.
            let wave = |base: f32| {
                (0..=16)
                    .map(|step| {
                        let t = step as f32 / 16.;
                        let bend = 5. * (std::f32::consts::TAU * t).sin();
                        (10. + 44. * t, base - bend)
                    })
                    .collect::<Vec<_>>()
            };
            let top = wave(9.);
            let bottom = wave(31.);
            line(&top, output);
            line(&bottom, output);
            line(&[top[0], bottom[0]], output);
            line(&[top[16], bottom[16]], output);
        }
        EffectBend => {
            outline(8., 28., 56., 37., 0., source);
            let arc = |radius: f32| {
                (0..=16)
                    .map(|step| {
                        let angle = std::f32::consts::PI * (0.15 + 0.7 * step as f32 / 16.);
                        (32. - radius * angle.cos(), 36. - radius * angle.sin())
                    })
                    .collect::<Vec<_>>()
            };
            let outer = arc(32.);
            let inner = arc(21.);
            line(&outer, output);
            line(&inner, output);
            line(&[outer[0], inner[0]], output);
            line(&[outer[16], inner[16]], output);
        }
        CornerRound | CornerChamfer | CornerInverse | CornerDogbone => {
            line(&[(20., 40.), (20., 12.), (52., 12.)], source);
            // Points on a circle, angles in screen orientation (y downwards).
            let arc = |center: (f32, f32), radius: f32, from: f32, to: f32| {
                (0..=12)
                    .map(|step| {
                        let angle = (from + (to - from) * step as f32 / 12.).to_radians();
                        (
                            center.0 + radius * angle.cos(),
                            center.1 + radius * angle.sin(),
                        )
                    })
                    .collect::<Vec<_>>()
            };
            let mut points = vec![(20., 40.)];
            match drawing {
                CornerRound => points.extend(arc((34., 26.), 14., 180., 270.)),
                CornerChamfer => points.extend([(20., 26.), (34., 12.)]),
                CornerInverse => points.extend(arc((20., 12.), 14., 90., 0.)),
                _ => points.extend(arc((26., 18.), 8.5, 135., 315.)),
            }
            points.push((52., 12.));
            line(&points, output);
        }
        EffectLattice => {
            // A three by three grid with one inner node pulled.
            let node = |i: usize, j: usize| {
                let base = (10. + 14.7 * i as f32, 8. + 10.7 * j as f32);
                match (i, j) {
                    (1, 1) => (base.0 + 5., base.1 - 5.),
                    (2, 2) => (base.0 + 3., base.1 + 5.),
                    _ => base,
                }
            };
            for k in 0..4 {
                line(&(0..4).map(|i| node(i, k)).collect::<Vec<_>>(), output);
                line(&(0..4).map(|j| node(k, j)).collect::<Vec<_>>(), output);
            }
        }
        EffectMirror => {
            line(&[(32., 4.), (32., 42.)], source);
            line(&[(10., 36.), (26., 12.), (26., 36.), (10., 36.)], output);
            line(&[(54., 36.), (38., 12.), (38., 36.), (54., 36.)], output);
        }
        EffectHinge => {
            outline(10., 6., 54., 40., 0., source);
            for column in 0..7 {
                let x = 14. + 6. * column as f32;
                if column % 2 == 0 {
                    line(&[(x, 10.), (x, 36.)], output);
                } else {
                    line(&[(x, 6.), (x, 20.)], output);
                    line(&[(x, 26.), (x, 40.)], output);
                }
            }
        }
        EffectRotate => {
            for step in 0..6 {
                let angle = std::f32::consts::TAU * step as f32 / 6.;
                let at = |radius: f32, turn: f32| {
                    (
                        32. + radius * (angle + turn).cos(),
                        23. + radius * (angle + turn).sin(),
                    )
                };
                line(
                    &[at(7., 0.), at(20., -0.22), at(20., 0.22), at(7., 0.)],
                    output,
                );
            }
        }
        EffectKnot => {
            // Two crossing cords; the falling one is interrupted.
            line(&[(12., 38.), (52., 8.)], output);
            line(&[(12., 8.), (26., 18.5)], output);
            line(&[(38., 27.5), (52., 38.)], output);
        }
        EffectRoughen => {
            line(&[(8., 14.), (56., 14.)], source);
            let jagged = (0..=16)
                .map(|step| {
                    let offset = [0., -5., 3., -2., 5., -4., 1., 4.][step % 8];
                    (8. + 3. * step as f32, 34. + offset)
                })
                .collect::<Vec<_>>();
            line(&jagged, output);
        }
        EffectSimplify => {
            // A jagged many-node line above, one smooth curve below.
            let wave = |x: f32| 8. * (std::f32::consts::TAU * x).sin();
            let jagged = (0..=24)
                .map(|step| {
                    let t = step as f32 / 24.;
                    let tooth = if step % 2 == 0 { 1.5 } else { -1.5 };
                    (8. + 48. * t, 15. - wave(t) + tooth)
                })
                .collect::<Vec<_>>();
            line(&jagged, source);
            let smooth = (0..=24)
                .map(|step| {
                    let t = step as f32 / 24.;
                    (8. + 48. * t, 34. - wave(t))
                })
                .collect::<Vec<_>>();
            line(&smooth, output);
        }
        EffectGuideBend => {
            // An open guide and the band that follows it.
            let guide = |offset: f32| {
                (0..=20)
                    .map(|step| {
                        let t = step as f32 / 20.;
                        let swing = 8. * (std::f32::consts::TAU * t).sin();
                        (8. + 48. * t, 20. - swing + offset)
                    })
                    .collect::<Vec<_>>()
            };
            line(&guide(0.), source);
            let upper = guide(-7.);
            let lower = guide(7.);
            line(&upper, output);
            line(&lower, output);
            line(&[upper[0], lower[0]], output);
            line(&[upper[20], lower[20]], output);
        }
        Exclusion => {
            area_fill(10., 4., 40., 14.);
            area_fill(10., 14., 24., 28.);
            area_fill(40., 14., 54., 28.);
            area_fill(24., 28., 54., 38.);
            outline(10., 4., 40., 28., 0., output);
            outline(24., 14., 54., 38., 0., output);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame_with(
        ctx: &egui::Context,
        selected: &mut u8,
        events: Vec<egui::Event>,
    ) -> (bool, [Rect; 3]) {
        let labels = ["One", "Two with a longer caption", "Three"];
        let mut changed = false;
        let _ = ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(340., 400.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    changed = show(
                        ui,
                        selected,
                        &[
                            (0, labels[0].into(), ChoiceDrawing::JoinRound),
                            (1, labels[1].into(), ChoiceDrawing::JoinBevel),
                            (2, labels[2].into(), ChoiceDrawing::JoinMiter),
                        ],
                    );
                });
            },
        );
        let rects = labels.map(|label| {
            ctx.data(|data| data.get_temp(egui::Id::new(("choice-tile", label))))
                .unwrap()
        });
        (changed, rects)
    }

    #[test]
    fn a_click_chooses_one_equal_tile_inside_the_available_width() {
        let ctx = egui::Context::default();
        let mut selected = 0;
        let (_, rects) = frame_with(&ctx, &mut selected, vec![]);
        for rect in rects {
            assert_eq!(rect.size(), rects[0].size(), "{rects:?}");
            assert_eq!(rect.top(), rects[0].top());
            assert!(rect.right() <= 340., "{rect:?}");
        }
        let at = rects[2].center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (changed, _) = frame_with(
            &ctx,
            &mut selected,
            vec![egui::Event::PointerMoved(at), button(true), button(false)],
        );
        assert!(changed);
        assert_eq!(selected, 2);
        // Clicking the chosen tile again reports no change.
        let (changed, _) = frame_with(&ctx, &mut selected, vec![button(true), button(false)]);
        assert!(!changed);
        assert_eq!(selected, 2);
    }
}
