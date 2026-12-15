//! Schematic flat blanks for the carton list, independent of the draft.
use super::{Pos2, Rect, Stroke, StrokeKind, Ui, Vec2, DRAWING};
use sparkline_box_design::carton::CartonModel;

pub(super) fn paint(ui: &Ui, area: Rect, model: CartonModel, fold: Stroke, cut: Stroke) {
    use CartonModel::*;
    let scale = area.width() / DRAWING.x;
    let at = |x: f32, y: f32| -> Pos2 { area.min + Vec2::new(x, y) * scale };
    let painter = ui.painter();
    let line = |x, y, u, v, stroke| painter.line_segment([at(x, y), at(u, v)], stroke);
    let rect = |x, y, u, v, stroke| {
        painter.rect_stroke(
            Rect::from_min_max(at(x, y), at(u, v)),
            0.,
            stroke,
            StrokeKind::Middle,
        )
    };
    match model {
        StraightTuck | ReverseTuck | SnapLock0215 | Sleeve | Slotted0201 | HalfSlotted0200
        | FullOverlap0203 => {
            rect(6., 11., 60., 29., cut);
            for x in [9., 26., 34., 51.] {
                line(x, 11., x, 29., fold);
            }
            if model == Sleeve {
                return;
            }
            for (edge, dir) in [(11., -1.), (29., 1.)] {
                if model == HalfSlotted0200 && dir < 0. {
                    continue;
                }
                if model == SnapLock0215 && dir > 0. {
                    for (a, b) in [
                        ((10., 29.), (14., 35.)),
                        ((14., 35.), (21., 35.)),
                        ((21., 35.), (25., 29.)),
                        ((35., 29.), (35., 37.)),
                        ((35., 37.), (40., 37.)),
                        ((40., 37.), (40., 33.)),
                        ((40., 33.), (45., 33.)),
                        ((45., 33.), (45., 37.)),
                        ((45., 37.), (50., 37.)),
                        ((50., 37.), (50., 29.)),
                    ] {
                        line(a.0, a.1, b.0, b.1, cut);
                    }
                    for x in [27., 52.] {
                        rect(x, edge, x + 5., 33., cut);
                    }
                } else if matches!(model, StraightTuck | ReverseTuck | SnapLock0215) {
                    let left = if model == ReverseTuck && dir > 0. {
                        9.
                    } else {
                        34.
                    };
                    rect(left, edge, left + 17., edge + dir * 6., cut);
                    rect(left + 2., edge + dir * 6., left + 15., edge + dir * 9., cut);
                    for x in [26., 51.] {
                        rect(x + 1., edge, x + 7., edge + dir * 4., cut);
                    }
                } else {
                    for (left, right) in [(9., 26.), (26., 34.), (34., 51.), (51., 60.)] {
                        let h = if model == FullOverlap0203 && right - left > 10. {
                            9.
                        } else {
                            5.
                        };
                        rect(left + 0.7, edge, right - 0.7, edge + dir * h, cut);
                    }
                }
            }
        }
        GluedTray | TrayWithLid => {
            let tray = |l: f32, r: f32, h: f32| {
                let w = 5.;
                rect(l, 20. - h, r, 20. + h, cut);
                rect(l + w, 20. - h + w, r - w, 20. + h - w, fold);
                for x in [l + w, r - w] {
                    for sign in [-1., 1.] {
                        line(x, 20. + sign * h, x, 20. + sign * (h - w), cut);
                    }
                }
            };
            if model == GluedTray {
                tray(7., 57., 16.)
            } else {
                tray(2., 30., 13.);
                tray(34., 62., 13.)
            }
        }
        LockTray => {
            rect(15., 10., 49., 30., fold);
            rect(6., 10., 15., 30., cut);
            rect(49., 10., 58., 30., cut);
            for x in [10., 54.] {
                for y in [14., 24.] {
                    line(x, y, x, y + 3., cut);
                }
            }
            for y in [2., 30.] {
                rect(15., y, 49., y + 8., cut);
                for (x, d) in [(15., -1.), (49., 1.)] {
                    line(x, y + 1., x + d * 9., y + 4., cut);
                    line(x + d * 9., y + 4., x, y + 7., cut);
                }
            }
        }
        Mailer0427 => {
            rect(19., 2., 45., 38., cut);
            for y in [7., 18., 22., 33.] {
                line(19., y, 45., y, fold);
            }
            for (x, sign) in [(19_f32, -1.), (45., 1.)] {
                for (top, bottom, delta) in [(3., 6., 6.), (8., 17., 5.), (22., 33., 13.)] {
                    rect(
                        x.min(x + sign * delta),
                        top,
                        x.max(x + sign * delta),
                        bottom,
                        cut,
                    );
                }
                line(x + 6. * sign, 22., x + 6. * sign, 33., fold);
                for y in [24., 29.] {
                    line(x + 13. * sign, y, x + 16. * sign, y, cut);
                }
            }
        }
        Pillow => {
            for x in [6., 32.] {
                line(x, 7., x, 33., fold);
                for (y, d) in [(7., 1.), (33., -1.)] {
                    for (dir, stroke) in [(d, fold), (-d, cut)] {
                        let points: Vec<_> = (0..=12)
                            .map(|k| {
                                let t = k as f32 / 12.;
                                at(x + 26. * t, y + dir * 20. * t * (1. - t))
                            })
                            .collect();
                        painter.add(eframe::egui::Shape::line(points, stroke));
                    }
                }
            }
            line(58., 7., 58., 33., cut);
            rect(2., 11., 6., 29., cut);
        }
        CrossDividers => {
            for (top, base) in [(4., 17.), (36., 23.)] {
                rect(5., top, 59., base, cut);
                for x in [23., 41.] {
                    line(x, top, x, (top + base) * 0.5, cut);
                }
            }
        }
        CreaseTest => {
            rect(4., 11., 60., 29., cut);
            for x in [18., 32., 46.] {
                line(x, 11., x, 29., fold);
            }
        }
    }
}
