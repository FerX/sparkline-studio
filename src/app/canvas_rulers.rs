//! Viewport decoration only; all values are derived from the existing camera.
use super::*;

const TOP: f32 = 24.;
const LEFT: f32 = 44.;
const LIGHT_SURFACE: Color32 = Color32::from_rgb(240, 243, 245);
const LIGHT_INK: Color32 = Color32::from_rgb(75, 87, 96);

fn ruler_palette(ctx: &egui::Context) -> (Color32, Color32) {
    if ctx.style().visuals.dark_mode {
        (ui::panel_fill(ctx), ctx.style().visuals.text_color())
    } else {
        (LIGHT_SURFACE, LIGHT_INK)
    }
}

pub(super) fn content_rect(outer: Rect, visible: bool) -> Rect {
    if !visible {
        return outer;
    }
    Rect::from_min_max(
        outer.min
            + Vec2::new(
                LEFT.min(outer.width().max(0.)),
                TOP.min(outer.height().max(0.)),
            ),
        outer.max,
    )
}

#[derive(Debug)]
struct Tick {
    position: f32,
    value: f64,
    major: bool,
}

fn ticks(start: f32, end: f32, zero: f32, zoom: f32, display_offset: f64) -> Vec<Tick> {
    if ![start, end, zero, zoom].iter().all(|x| x.is_finite())
        || zoom <= 0.
        || end <= start
        || !display_offset.is_finite()
    {
        return Vec::new();
    }
    let minimum = (72. / f64::from(zoom)).max(1.);
    let decade = 10_f64.powf(minimum.log10().floor());
    let Some(major_step) = [1., 2., 5., 10.]
        .into_iter()
        .map(|x| x * decade)
        .find(|step| *step >= minimum)
    else {
        return Vec::new();
    };
    let step = major_step / 5.;
    let low = f64::from(start - zero) / f64::from(zoom) + display_offset;
    let high = f64::from(end - zero) / f64::from(zoom) + display_offset;
    let first = (low / step).ceil();
    let count = ((high / step).floor() - first + 1.).clamp(0., 512.) as usize;
    (0..count)
        .filter_map(|n| {
            let index = first + n as f64;
            let value = if index == 0. { 0. } else { index * step };
            let position = f64::from(zero) + (value - display_offset) * f64::from(zoom);
            (position.is_finite() && position >= f64::from(start) && position <= f64::from(end))
                .then_some(Tick {
                    position: position as f32,
                    value,
                    major: index.rem_euclid(5.) < 0.5,
                })
        })
        .collect()
}

impl Studio {
    pub(super) fn paint_canvas_rulers(&self, ui: &egui::Ui, outer: Rect, content: Rect) {
        if !self.preferences.display.rulers_visible || !content.is_positive() {
            return;
        }
        let top = Rect::from_min_max(Pos2::new(content.left(), outer.top()), content.right_top());
        let left = Rect::from_min_max(
            Pos2::new(outer.left(), content.top()),
            content.left_bottom(),
        );
        let corner = Rect::from_min_max(outer.min, content.min);
        let painter = ui.painter_at(outer);
        let (surface, ink) = ruler_palette(ui.ctx());
        for band in [top, left, corner] {
            painter.rect_filled(band, 0., surface);
        }
        painter.line_segment(
            [content.left_top(), content.right_top()],
            Stroke::new(1., ink.gamma_multiply(0.35)),
        );
        painter.line_segment(
            [content.left_top(), content.left_bottom()],
            Stroke::new(1., ink.gamma_multiply(0.35)),
        );
        painter.text(
            corner.center(),
            Align2::CENTER_CENTER,
            "mm",
            FontId::proportional(10.),
            ink,
        );
        let location = self.editing_location();
        let origin = self.page_device_point(location, [0., 0.], true);
        let unit = self.page_device_point(location, [1., 1.], true);
        let signs = [
            (unit[0] - origin[0]).signum(),
            (unit[1] - origin[1]).signum(),
        ];
        let zero = self.screen(origin, content);
        let offset = self.position_display_offset(location);
        let cursor = ui
            .ctx()
            .pointer_hover_pos()
            .filter(|p| content.contains(*p) && ui.ctx().layer_id_at(*p) == Some(ui.layer_id()));
        let horizontal = painter.with_clip_rect(top);
        let vertical = painter.with_clip_rect(left);
        for tick in ticks(
            content.left(),
            content.right(),
            zero.x,
            self.zoom,
            offset[0],
        ) {
            horizontal.line_segment(
                [
                    Pos2::new(tick.position, content.top()),
                    Pos2::new(
                        tick.position,
                        content.top() - if tick.major { 7. } else { 3. },
                    ),
                ],
                Stroke::new(1., ink.gamma_multiply(0.6)),
            );
            if tick.major && cursor.is_none_or(|p| (p.x - tick.position).abs() > 36.) {
                horizontal.text(
                    Pos2::new(tick.position + 2., outer.top() + 2.),
                    Align2::LEFT_TOP,
                    format!(
                        "{:.0}",
                        if tick.value == 0. {
                            0.
                        } else {
                            tick.value * signs[0]
                        }
                    ),
                    FontId::proportional(10.),
                    ink,
                );
            }
        }
        for tick in ticks(
            content.top(),
            content.bottom(),
            zero.y,
            self.zoom,
            offset[1],
        ) {
            vertical.line_segment(
                [
                    Pos2::new(content.left(), tick.position),
                    Pos2::new(
                        content.left() - if tick.major { 7. } else { 3. },
                        tick.position,
                    ),
                ],
                Stroke::new(1., ink.gamma_multiply(0.6)),
            );
            if tick.major && cursor.is_none_or(|p| (p.y - tick.position).abs() > 14.) {
                vertical.text(
                    Pos2::new(content.left() - 9., tick.position),
                    Align2::RIGHT_CENTER,
                    format!(
                        "{:.0}",
                        if tick.value == 0. {
                            0.
                        } else {
                            tick.value * signs[1]
                        }
                    ),
                    FontId::proportional(10.),
                    ink,
                );
            }
        }
        if let Some(cursor) = cursor {
            let local =
                self.page_device_point(self.editing_location(), self.world(cursor, content), false);
            horizontal.line_segment(
                [
                    Pos2::new(cursor.x, content.top() - 8.),
                    Pos2::new(cursor.x, content.top()),
                ],
                Stroke::new(1., BLUE),
            );
            vertical.line_segment(
                [
                    Pos2::new(content.left() - 8., cursor.y),
                    Pos2::new(content.left(), cursor.y),
                ],
                Stroke::new(1., BLUE),
            );
            horizontal.text(
                Pos2::new(
                    cursor.x.clamp(
                        content.left() + 18.,
                        content.right().max(content.left() + 36.) - 18.,
                    ),
                    outer.top() + 2.,
                ),
                Align2::CENTER_TOP,
                format!("{:.0}", local[0] + offset[0]),
                FontId::proportional(10.),
                BLUE,
            );
            vertical.text(
                Pos2::new(content.left() - 10., cursor.y),
                Align2::RIGHT_CENTER,
                format!("{:.0}", local[1] + offset[1]),
                FontId::proportional(10.),
                BLUE,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dark_ruler_surfaces_and_ticks_use_readable_shared_roles() {
        let ctx = egui::Context::default();
        for dark in [false, true] {
            let mut preferences = crate::preferences::Preferences::default();
            preferences.display.theme = if dark {
                crate::preferences::ThemePreference::Dark
            } else {
                crate::preferences::ThemePreference::Light
            };
            ui::apply_visual_preferences(&ctx, &preferences);
            let (surface, ink) = ruler_palette(&ctx);
            if dark {
                assert!(surface.r() < 64 && surface.g() < 64 && surface.b() < 64);
                assert!(ink.r() > 180 && ink.g() > 180 && ink.b() > 180);
            } else {
                assert_eq!(surface, LIGHT_SURFACE);
                assert_eq!(ink, LIGHT_INK);
            }
        }
    }
    #[test]
    fn bounded_ticks_cover_negative_coordinates_and_large_pages() {
        for zoom in [0.0001, 0.05, 1., 5., 500., 100_000.] {
            let ticks = ticks(44., 1700., 850., zoom, -123.125);
            if zoom < 10_000. {
                assert!(!ticks.is_empty(), "zoom={zoom}");
            }
            assert!(ticks.len() <= 512);
            assert!(ticks.windows(2).all(|p| p[0].position < p[1].position));
            for tick in &ticks {
                let back = f64::from(tick.position - 850.) / f64::from(zoom) - 123.125;
                assert!((back - tick.value).abs() <= 0.001 / f64::from(zoom));
            }
            let majors: Vec<_> = ticks.iter().filter(|t| t.major).collect();
            assert!(majors
                .windows(2)
                .all(|p| p[1].position - p[0].position >= 71.9));
        }
        assert!(ticks(0., 100., 0., f32::NAN, 0.).is_empty());
        assert!(ticks(0., 100., 0., 0., 0.).is_empty());
    }

    #[test]
    fn native_input_in_ruler_bands_cannot_start_drawing_or_change_the_document() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.start_drawing(crate::drawing::DrawingKind::Line);
        app.fit = false;
        app.zoom = 2.;
        app.offset = Vec2::new(100., 80.);
        let before = app.doc.clone();
        let outer = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600., 900.));
        let input = |events| egui::RawInput {
            screen_rect: Some(outer),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input(vec![]), |ctx| app.canvas(ctx));
        for pos in [Pos2::new(120., 10.), Pos2::new(10., 120.)] {
            let _ = ctx.run(
                input(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]),
                |ctx| app.canvas(ctx),
            );
        }
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(
            app.drawing_session.as_ref().unwrap().source_point_count(),
            0
        );
        let content = content_rect(outer, true);
        app.doc.pages[0].origin = [-123., 456.];
        for local in [[-40., 17.], [0., 0.], [37.125, 80.5]] {
            let screen = app.screen(local, content);
            let back = app.world(screen, content);
            assert!((local[0] - back[0]).abs() < 1e-5 && (local[1] - back[1]).abs() < 1e-5);
        }
    }

    #[test]
    fn reserved_bands_are_not_artwork_and_hidden_rulers_reclaim_space() {
        let outer = Rect::from_min_size(Pos2::new(30., 80.), Vec2::new(1600., 900.));
        let content = content_rect(outer, true);
        assert_eq!(content.min, outer.min + Vec2::new(44., 24.));
        assert_eq!(content.max, outer.max);
        assert!(!content.contains(outer.min + Vec2::new(10., 50.)));
        assert!(!content.contains(outer.min + Vec2::new(100., 10.)));
        assert_eq!(content_rect(outer, false), outer);
    }
}
