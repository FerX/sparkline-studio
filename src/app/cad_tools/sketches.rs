use super::*;
pub(super) fn diagram(ui: &egui::Ui, rect: Rect, mode: Mode, accent: Color32) {
    let painter = ui.painter();
    let source = Stroke::new(1.35, ui.visuals().text_color().gamma_multiply(0.78));
    let output = Stroke::new(2., icons::semantic_color(ui.visuals().dark_mode, accent));
    // Fit the original 64 x 40 vector sketches into a square target. Circular
    // symbols have narrower bounds, so their small contact points stay legible.
    let span = match mode {
        Radius | Diameter | ThreePoints | Concentric => 44.,
        Vertical => 46.,
        Trace | Region | Half | ArcThree => 56.,
        _ => 64.,
    };
    let scale = (rect.width() - form_controls::TOOLBAR_ROW_GAP) / span;
    let pt = |x, y| rect.center() + Vec2::new(x - 32., y - 20.) * scale;
    let line = |x, y, u, v, s| {
        painter.line_segment([pt(x, y), pt(u, v)], s);
    };
    let dot = |x, y| {
        painter.circle_filled(pt(x, y), (3.4 * scale).max(1.7), source.color);
    };
    let circle = |x, y, r, s| {
        painter.circle_stroke(pt(x, y), r * scale, s);
    };
    let arc = |x: f32, y: f32, r: f32, start: f32, sweep: f32, s| {
        painter.add(egui::Shape::line(
            (0..=32)
                .map(|i| {
                    let a = start + sweep * i as f32 / 32.;
                    pt(x + r * a.cos(), y + r * a.sin())
                })
                .collect(),
            s,
        ));
    };
    match mode {
        Fingers | ResizeSlots | ResizeTabs => {
            let tooth = |y: f32, h: f32, s| {
                let points = [
                    (5., y),
                    (17., y),
                    (17., y + h),
                    (27., y + h),
                    (27., y),
                    (37., y),
                    (37., y + h),
                    (47., y + h),
                    (47., y),
                    (59., y),
                ];
                painter.add(egui::Shape::line(points.map(|(x, y)| pt(x, y)).to_vec(), s));
            };
            if mode == Fingers {
                tooth(6., 10., output);
                tooth(23., 10., source);
            } else {
                let h = if mode == ResizeTabs { -14. } else { 14. };
                let y = 20. - h * 0.5;
                tooth(y, h, output);
                line(6., y, 6., y - h * 0.75, source);
                line(58., y, 58., y - h * 0.75, source);
                line(17., y + h * 1.35, 27., y + h * 1.35, source);
            }
        }
        CurvedSlot => {
            let pi = std::f32::consts::PI;
            arc(32., 31., 25., pi, pi, output);
            arc(32., 31., 15., pi, pi, output);
            arc(12., 31., 5., 0., pi, output);
            arc(52., 31., 5., 0., pi, output);
            dot(32., 31.);
            line(32., 31., 32., 11., source);
        }
        Trace | Region => {
            circle(32., 20., 16., source);
            line(7., 20., 57., 20., source);
            line(32., 2., 32., 38., source);
            arc(32., 20., 16., 0., std::f32::consts::FRAC_PI_2, output);
            if mode == Region {
                line(32., 20., 48., 20., output);
                line(32., 20., 32., 36., output);
                dot(38., 26.);
            } else {
                dot(48., 20.);
                dot(32., 36.);
            }
        }
        Radius | Diameter | Concentric | ThreePoints => {
            circle(32., 20., 16., output);
            match mode {
                Radius => {
                    dot(32., 20.);
                    line(32., 20., 48., 20., source);
                }
                Diameter => {
                    line(16., 20., 48., 20., source);
                    dot(16., 20.);
                    dot(48., 20.);
                }
                Concentric => circle(32., 20., 9., source),
                _ => {
                    dot(32., 4.);
                    dot(18., 28.);
                    dot(46., 28.);
                }
            }
        }
        ArcThree | Half => {
            arc(
                32.,
                31.,
                22.,
                std::f32::consts::PI,
                std::f32::consts::PI,
                output,
            );
            dot(10., 31.);
            dot(54., 31.);
            if mode == ArcThree {
                dot(32., 9.);
            } else {
                line(10., 31., 54., 31., source);
            }
        }
        TangentPoint | TangentPair => {
            line(5., 34., 59., 34., source);
            circle(32., 20., 14., output);
            if mode == TangentPoint {
                dot(46., 20.);
            } else {
                line(5., 6., 59., 6., source);
            }
        }
        TangentThree => {
            circle(12., 20., 9., source);
            circle(52., 20., 9., source);
            circle(32., 37., 6., source);
            circle(32., 20., 11., output);
        }
        Common => {
            circle(17., 22., 13., source);
            circle(48., 18., 9., source);
            line(4., 9., 60., 9., output);
        }
        Axes | Horizontal | Vertical => {
            if mode != Vertical {
                line(5., 20., 59., 20., output)
            }
            if mode != Horizontal {
                line(32., 3., 32., 37., output)
            }
            dot(32., 20.);
        }
        Through | Angle | Segment => {
            if mode == Angle {
                line(7., 32., 59., 32., source);
                line(7., 32., 57., 5., output);
                dot(7., 32.);
            } else {
                if mode == Segment {
                    line(15., 29., 49., 12., output)
                } else {
                    line(3., 35., 61., 6., output)
                }
                dot(15., 29.);
                dot(49., 12.);
            }
        }
        Parallel => {
            line(7., 34., 57., 20., source);
            line(7., 20., 57., 6., output);
            line(33., 14., 36., 26., source);
        }
        Perpendicular => {
            line(5., 30., 59., 17., source);
            line(28., 4., 36., 37., output);
            line(31., 18., 39., 16., source);
            line(39., 16., 41., 22., source);
        }
        Bisector => {
            line(5., 34., 32., 3., source);
            line(5., 34., 59., 34., source);
            line(5., 34., 58., 10., output);
            dot(5., 34.);
        }
    }
}
