//! Camera-only navigation shared by the artwork and Preview viewports.
use crate::preferences::ScrollNavigation;
use eframe::egui;
use egui::{Event, MouseWheelUnit, Pos2, Rect, Vec2};

pub(super) fn zoom_at(
    zoom: f32,
    offset: Vec2,
    pointer: Pos2,
    origin: Pos2,
    factor: f32,
    limits: [f32; 2],
) -> (f32, Vec2) {
    if !factor.is_finite() || factor <= 0. || !zoom.is_finite() || zoom <= 0. {
        return (zoom, offset);
    }
    let next = (zoom * factor).clamp(limits[0], limits[1]);
    let anchor = pointer - origin;
    let offset = anchor - (anchor - offset) * (next / zoom);
    (next, offset)
}

impl super::Studio {
    pub(super) fn zoom_view(&mut self, factor: f32) {
        let rect = self.view_zoom_rect.unwrap_or(Rect::ZERO);
        (self.zoom, self.offset) = zoom_at(
            self.zoom,
            self.offset,
            rect.center(),
            rect.min,
            factor,
            [0.05, 16.],
        );
    }
}

pub(super) fn navigate(
    events: &[Event],
    mode: ScrollNavigation,
    pointer: Pos2,
    viewport: Rect,
    camera: &mut (f32, Vec2),
    limits: [f32; 2],
) -> bool {
    if !viewport.contains(pointer) || !pointer.is_finite() {
        return false;
    }
    let before = *camera;
    for event in events {
        match event {
            Event::Zoom(factor) => {
                *camera = zoom_at(camera.0, camera.1, pointer, viewport.min, *factor, limits);
            }
            Event::MouseWheel {
                unit,
                delta,
                modifiers,
            } if delta.is_finite() => {
                let zoom = modifiers.ctrl
                    || modifiers.command
                    || match mode {
                        ScrollNavigation::Automatic => *unit != MouseWheelUnit::Point,
                        ScrollNavigation::Pan => false,
                        ScrollNavigation::Zoom => true,
                    };
                let delta = *delta
                    * match unit {
                        MouseWheelUnit::Point => 1.,
                        MouseWheelUnit::Line => 40.,
                        MouseWheelUnit::Page => viewport.height(),
                    };
                if zoom {
                    // Bound the exponent, not the camera anchor or geometry precision.
                    let factor = (delta.y * 0.003).clamp(-20., 20.).exp();
                    *camera = zoom_at(camera.0, camera.1, pointer, viewport.min, factor, limits);
                } else {
                    let next = camera.1 + delta;
                    if next.is_finite() {
                        camera.1 = next;
                    }
                }
            }
            _ => {}
        }
    }
    *camera != before
}

/// Exclusive chat work permits camera gestures, never artwork pointer handlers.
pub(super) fn owned_pan(
    events: &[Event],
    over_canvas: bool,
    pan: bool,
    last: &mut Option<Pos2>,
    offset: &mut Vec2,
) {
    for event in events {
        match event {
            Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                ..
            } if over_canvas && pan => *last = Some(*pos),
            Event::PointerMoved(pos) => {
                if let Some(previous) = *last {
                    *offset += *pos - previous;
                    *last = Some(*pos);
                }
            }
            Event::PointerButton { pressed: false, .. }
            | Event::PointerGone
            | Event::WindowFocused(false) => *last = None,
            _ => {}
        }
    }
}

/// Adapt a camera whose offset is measured from the viewport center.
pub(super) fn navigate_centered(
    ui: &egui::Ui,
    response: &egui::Response,
    camera: &mut (f32, Vec2),
    limits: [f32; 2],
) -> bool {
    if !ui.is_enabled() || !response.hovered() {
        return false;
    }
    let Some(pointer) = ui.ctx().pointer_hover_pos() else {
        return false;
    };
    let mode = ui
        .ctx()
        .data_mut(|data| {
            data.get_temp::<ScrollNavigation>(egui::Id::new("sparkline-scroll-navigation"))
        })
        .unwrap_or_default();
    let center = response.rect.size() / 2.;
    let mut adapted = (camera.0, camera.1 + center);
    let changed = ui.input(|input| {
        navigate(
            &input.events,
            mode,
            pointer,
            response.rect,
            &mut adapted,
            limits,
        )
    });
    if changed {
        *camera = (adapted.0, adapted.1 - center);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn centered_adapter_pans_trackpad_and_preserves_pointer_during_pinch() {
        let ctx = egui::Context::default();
        let mut camera = (1., Vec2::ZERO);
        let frame = |camera: &mut (f32, Vec2), events: Vec<Event>| {
            let mut rect = Rect::NOTHING;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let response =
                            ui.allocate_response(Vec2::new(600., 400.), egui::Sense::hover());
                        rect = response.rect;
                        navigate_centered(ui, &response, camera, [0.1, 20.]);
                    });
                },
            );
            rect
        };
        let rect = frame(&mut camera, vec![]);
        let pointer = rect.center() + Vec2::new(50., 30.);
        frame(&mut camera, vec![Event::PointerMoved(pointer)]);
        frame(
            &mut camera,
            vec![wheel(
                MouseWheelUnit::Point,
                Vec2::new(20., 10.),
                egui::Modifiers::NONE,
            )],
        );
        assert_eq!(camera, (1., Vec2::new(20., 10.)));
        let anchor_before = (pointer - rect.center() - camera.1) / camera.0;
        frame(&mut camera, vec![Event::Zoom(1.5)]);
        assert_eq!(camera.0, 1.5);
        let anchor_after = (pointer - rect.center() - camera.1) / camera.0;
        assert!((anchor_after - anchor_before).length() < 1e-5);
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("sparkline-scroll-navigation"),
                ScrollNavigation::Pan,
            )
        });
        let zoom = camera.0;
        frame(
            &mut camera,
            vec![wheel(
                MouseWheelUnit::Line,
                Vec2::new(0., 1.),
                egui::Modifiers::NONE,
            )],
        );
        assert_eq!(camera.0, zoom);
        frame(
            &mut camera,
            vec![wheel(
                MouseWheelUnit::Line,
                Vec2::new(0., 1.),
                egui::Modifiers::CTRL,
            )],
        );
        assert!(camera.0 > zoom);
    }

    fn wheel(unit: MouseWheelUnit, delta: Vec2, modifiers: egui::Modifiers) -> Event {
        Event::MouseWheel {
            unit,
            delta,
            modifiers,
        }
    }
    #[test]
    fn continuous_pan_and_native_pinch_are_independent_and_anchored() {
        let viewport = Rect::from_min_size(Pos2::new(10., 20.), Vec2::new(600., 400.));
        let p = Pos2::new(150., 100.);
        let mut camera = (2., Vec2::new(30., 40.));
        let events = [wheel(
            MouseWheelUnit::Point,
            Vec2::new(12., -9.),
            egui::Modifiers::NONE,
        )];
        assert!(navigate(
            &events,
            ScrollNavigation::Automatic,
            p,
            viewport,
            &mut camera,
            [0.05, 50.]
        ));
        assert_eq!(camera, (2., Vec2::new(42., 31.)));
        let point = (p - viewport.min - camera.1) / camera.0;
        navigate(
            &[Event::Zoom(1.5)],
            ScrollNavigation::Automatic,
            p,
            viewport,
            &mut camera,
            [0.05, 50.],
        );
        assert!(((p - viewport.min - camera.1) / camera.0 - point).length() < 0.0001);
        assert_eq!(camera.0, 3.);
        let unchanged = camera;
        assert!(!navigate(
            &[],
            ScrollNavigation::Automatic,
            p,
            viewport,
            &mut camera,
            [0.05, 50.]
        ));
        assert_eq!(camera, unchanged);
    }
    #[test]
    fn wheel_modifiers_and_explicit_preferences_preserve_choice() {
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::splat(600.));
        for (unit, mode, modifiers, expected_zoom) in [
            (
                MouseWheelUnit::Line,
                ScrollNavigation::Automatic,
                egui::Modifiers::NONE,
                true,
            ),
            (
                MouseWheelUnit::Point,
                ScrollNavigation::Automatic,
                egui::Modifiers::CTRL,
                true,
            ),
            (
                MouseWheelUnit::Point,
                ScrollNavigation::Zoom,
                egui::Modifiers::NONE,
                true,
            ),
            (
                MouseWheelUnit::Line,
                ScrollNavigation::Pan,
                egui::Modifiers::NONE,
                false,
            ),
        ] {
            let mut camera = (1., Vec2::ZERO);
            navigate(
                &[wheel(unit, Vec2::new(2., 1.), modifiers)],
                mode,
                viewport.center(),
                viewport,
                &mut camera,
                [0.1, 20.],
            );
            assert_eq!(camera.0 > 1., expected_zoom);
            if !expected_zoom {
                assert_eq!(camera.1, Vec2::new(80., 40.));
            }
        }
    }
    #[test]
    fn invalid_events_and_outside_pointer_cannot_corrupt_camera() {
        let viewport = Rect::from_min_size(Pos2::ZERO, Vec2::splat(600.));
        let mut camera = (1., Vec2::ZERO);
        assert!(!navigate(
            &[
                Event::Zoom(f32::NAN),
                Event::Zoom(-1.),
                wheel(MouseWheelUnit::Point, Vec2::NAN, egui::Modifiers::NONE)
            ],
            ScrollNavigation::Automatic,
            viewport.center(),
            viewport,
            &mut camera,
            [0.1, 20.]
        ));
        assert!(!navigate(
            &[Event::Zoom(2.)],
            ScrollNavigation::Automatic,
            Pos2::new(-1., 0.),
            viewport,
            &mut camera,
            [0.1, 20.]
        ));
        navigate(
            &[Event::Zoom(100.)],
            ScrollNavigation::Automatic,
            viewport.center(),
            viewport,
            &mut camera,
            [0.1, 20.],
        );
        assert_eq!(camera.0, 20.);
    }
}

/// Captured in Page millimetres and UI-scale-independent screen units.
#[derive(Clone, Copy)]
pub(super) struct PageView {
    pub(super) center: kurbo::Point,
    pub(super) scale: f32,
}

impl super::Studio {
    pub(super) fn remember_page_view(&mut self, frame: crate::workspace_canvas::PageFrame) {
        let Some(rect) = self.view_zoom_rect else {
            return;
        };
        if self.fit || self.editing_pool.is_some() || !rect.is_positive() || self.zoom <= 0. {
            return;
        }
        let scale = self.zoom * self.canvas_interface_zoom;
        let half = rect.size() * 0.5;
        let world = (half - self.offset) / self.zoom;
        let center = frame.workspace_to_page(kurbo::Point::new(world.x as f64, world.y as f64));
        // A gesture across the free workspace must not replace the previous
        // view with one in which this Page is no longer visible.
        if scale.is_finite() && scale > 0. && self.intersects_view(frame, rect) {
            self.page_views.insert(frame.id, PageView { center, scale });
        }
    }

    fn intersects_view(&self, frame: crate::workspace_canvas::PageFrame, rect: Rect) -> bool {
        let r = frame.rect();
        let bounds = Rect::from_two_pos(
            self.workspace_screen(r.origin(), rect),
            self.workspace_screen(kurbo::Point::new(r.x1, r.y1), rect),
        );
        bounds.is_finite() && bounds.intersects(rect)
    }

    pub(super) fn recall_page_view(&mut self) {
        let Some(rect) = self.view_zoom_rect else {
            return;
        };
        let Some(frame) =
            crate::workspace_canvas::WorkspaceLayout::from_document(&self.doc).active()
        else {
            return;
        };
        self.fit_area = None;
        self.fit_artwork = false;
        self.fit = true;
        if let Some(view) = self.page_views.get(&frame.id) {
            let world = frame.page_to_workspace(view.center);
            let scale = view.scale / self.canvas_interface_zoom;
            let offset = rect.size() * 0.5 - egui::vec2(world.x as f32, world.y as f32) * scale;
            if offset.is_finite() && scale.is_finite() && scale > 0. {
                let previous = (self.zoom, self.offset);
                (self.zoom, self.offset) = (scale, offset);
                if self.intersects_view(frame, rect) {
                    self.fit = false;
                } else {
                    (self.zoom, self.offset) = previous;
                }
            }
        }
    }
}
