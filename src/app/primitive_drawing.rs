//! Transient pointer acquisition of analytic shapes.
use super::{cad_tools::field, localization::text, ui, Studio, Tool};
use crate::document::{ArtworkLocation, LayerId};
use crate::geometry::{PrimitiveFrame, PrimitiveKind};
use crate::measurement::{SnapKind, SnapResult};
use eframe::egui::{self, Pos2, Rect};
use kurbo::Point;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Rectangle,
    CircleRadius,
    CircleDiameter,
    EllipseCorners,
    EllipseAxes { ratio: f64 },
}

#[derive(Clone, Copy)]
pub(super) struct RectangleInput {
    location: ArtworkLocation,
    center: [f64; 2],
    size: [f64; 2],
}

pub(super) struct Draft {
    mode: Mode,
    location: ArtworkLocation,
    layer_id: LayerId,
    revision: u64,
    pointer_start: Pos2,
    start: [f64; 2],
    started: bool,
    frame: Option<PrimitiveFrame>,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Rectangle => "Rectangle",
            Self::CircleRadius | Self::CircleDiameter => "Circle",
            Self::EllipseCorners | Self::EllipseAxes { .. } => "Ellipse",
        }
    }

    fn frame(
        self,
        start: [f64; 2],
        point: [f64; 2],
        shift: bool,
    ) -> Option<(PrimitiveFrame, Point)> {
        let delta = [point[0] - start[0], point[1] - start[1]];
        if delta == [0., 0.] || delta.iter().any(|value| !value.is_finite()) {
            return None;
        }
        let (frame, contact) = match self {
            Self::Rectangle | Self::EllipseCorners => {
                let (origin, size) = corner_frame(start, delta, shift);
                let kind = if self == Self::Rectangle {
                    PrimitiveKind::Rectangle
                } else {
                    PrimitiveKind::Ellipse
                };
                let contact = Point::new(
                    if delta[0] < 0. {
                        origin[0]
                    } else {
                        origin[0] + size[0]
                    },
                    if delta[1] < 0. {
                        origin[1]
                    } else {
                        origin[1] + size[1]
                    },
                );
                (PrimitiveFrame::axis_aligned(kind, origin, size), contact)
            }
            Self::CircleRadius => circle_frame(start, delta),
            Self::CircleDiameter => {
                let half = [delta[0] * 0.5, delta[1] * 0.5];
                let center = [start[0] + half[0], start[1] + half[1]];
                (circle_frame(center, half).0, Point::new(point[0], point[1]))
            }
            Self::EllipseAxes { ratio } => {
                let (origin, size, placement, contact) =
                    super::live_shapes::axis_ellipse_frame(start, delta, ratio, shift)?;
                (
                    PrimitiveFrame {
                        kind: PrimitiveKind::Ellipse,
                        origin,
                        size,
                        placement,
                    },
                    contact,
                )
            }
        };
        Some((frame, contact))
    }
}

fn corner_frame(start: [f64; 2], delta: [f64; 2], equal: bool) -> ([f64; 2], [f64; 2]) {
    let [mut dx, mut dy] = delta;
    if equal {
        let extent = dx.abs().max(dy.abs());
        dx = if dx < 0. { -extent } else { extent };
        dy = if dy < 0. { -extent } else { extent };
    }
    (
        [start[0] + dx.min(0.), start[1] + dy.min(0.)],
        [dx.abs().max(0.1), dy.abs().max(0.1)],
    )
}

fn circle_frame(center: [f64; 2], delta: [f64; 2]) -> (PrimitiveFrame, Point) {
    let length = delta[0].hypot(delta[1]);
    let radius = length.max(0.05);
    let contact = if length > 0. {
        Point::new(
            center[0] + delta[0] * radius / length,
            center[1] + delta[1] * radius / length,
        )
    } else {
        Point::new(center[0] + radius, center[1])
    };
    (
        PrimitiveFrame::axis_aligned(
            PrimitiveKind::Ellipse,
            [center[0] - radius, center[1] - radius],
            [2. * radius; 2],
        ),
        contact,
    )
}

impl Studio {
    fn primitive_mode(&self) -> Option<Mode> {
        match self.tool {
            Tool::Rectangle => Some(Mode::Rectangle),
            Tool::Circle if self.circle_diameter => Some(Mode::CircleDiameter),
            Tool::Circle => Some(Mode::CircleRadius),
            Tool::Ellipse => Some(
                self.ellipse_axis_ratio
                    .map_or(Mode::EllipseCorners, |ratio| Mode::EllipseAxes { ratio }),
            ),
            _ => None,
        }
    }

    fn primitive_draft_current(&self, draft: &Draft) -> bool {
        draft.revision == self.revision
            && draft.location == self.editing_location()
            && draft.layer_id == self.doc.active_layer_id()
            && self.primitive_mode() == Some(draft.mode)
    }

    fn insert_rectangle(&mut self, input: RectangleInput) -> bool {
        if input.location != self.doc.active_page.into() || self.primitive_drag.is_some() {
            return false;
        }
        let [x, y] = self.page_device_point(input.location, input.center, true);
        let [w, h] = input.size;
        let frame = PrimitiveFrame::axis_aligned(
            PrimitiveKind::Rectangle,
            [x - w / 2., y - h / 2.],
            input.size,
        );
        self.commit_primitive(
            Mode::Rectangle.name(),
            input.location,
            self.doc.active_layer_id(),
            frame,
        )
    }

    pub(super) fn rectangle_sidebar(&mut self, ctx: &egui::Context) {
        let location = self.doc.active_page.into();
        let [w, h] = self.doc.page_size();
        let mut input = self
            .rectangle_input
            .filter(|input| input.location == location)
            .unwrap_or_else(|| RectangleInput {
                location,
                center: self.page_device_point(location, [w / 2., h / 2.], false),
                size: [30_f64.min(w), 20_f64.min(h)],
            });
        ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            ui::header(ui, &text(ctx, "rectangle"));
            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.label(text(ctx, "cad.rectangle_hint"));
                ui.separator();
                field(ui, "cad.center_x", &mut input.center[0], " mm");
                field(ui, "cad.center_y", &mut input.center[1], " mm");
                ui.separator();
                field(ui, "common.width", &mut input.size[0], " mm");
                field(ui, "common.height", &mut input.size[1], " mm");
                let valid = input.size.iter().all(|v| v.is_finite() && *v > 0.);
                ui.separator();
                if ui
                    .add_enabled(
                        valid && self.primitive_drag.is_none(),
                        egui::Button::new(text(ctx, "cad.insert_rectangle")),
                    )
                    .clicked()
                {
                    self.insert_rectangle(input);
                }
            });
        });
        self.rectangle_input = Some(input);
    }

    pub(super) fn start_primitive_drag(&mut self, pointer_start: Pos2, start: [f64; 2]) {
        let Some(mode) = self.primitive_mode() else {
            return;
        };
        self.end_live_shape();
        self.primitive_drag = Some(Draft {
            mode,
            location: self.doc.active_page.into(),
            layer_id: self.doc.active_layer_id(),
            revision: self.revision,
            pointer_start,
            start,
            started: false,
            frame: None,
        });
    }

    pub(super) fn update_primitive_drag(
        &mut self,
        pos: Pos2,
        rect: Rect,
        control: bool,
        shift: bool,
    ) {
        let Some(draft) = self.primitive_drag.as_ref() else {
            return;
        };
        if !self.primitive_draft_current(draft) {
            self.cancel_primitive_drag();
            return;
        }
        if !draft.started && pos.distance(draft.pointer_start) < 4. {
            return;
        }
        let raw = self.world(pos, rect);
        let snap = self.snap_result_with_control(raw, control);
        let point = snap.map_or(raw, |result| [result.point.x, result.point.y]);
        let frame = draft.mode.frame(draft.start, point, shift);
        let draft = self
            .primitive_drag
            .as_mut()
            .expect("active primitive draft");
        draft.started = true;
        draft.frame = frame.map(|(frame, _)| frame);
        self.snap_feedback = match frame {
            Some((_, contact)) if contact.distance(Point::new(point[0], point[1])) > 1e-9 => {
                Some(SnapResult {
                    point: contact,
                    kind: SnapKind::AngularConstraint,
                    distance_mm: Point::new(raw[0], raw[1]).distance(contact),
                })
            }
            _ => snap,
        };
    }

    pub(super) fn finish_primitive_drag(&mut self) {
        let Some(draft) = self.primitive_drag.take() else {
            return;
        };
        if let Some(frame) = draft.frame.filter(|_| self.primitive_draft_current(&draft)) {
            self.commit_primitive(draft.mode.name(), draft.location, draft.layer_id, frame);
        } else {
            self.snap_feedback = None;
        }
    }

    pub(super) fn cancel_primitive_drag(&mut self) {
        if self.primitive_drag.take().is_some() {
            self.snap_feedback = None;
        }
    }

    pub(super) fn paint_primitive_drag(&self, painter: &egui::Painter, rect: Rect) {
        let Some(draft) = self.primitive_drag.as_ref().filter(|draft| {
            self.primitive_draft_current(draft)
                && self
                    .doc
                    .layer(draft.layer_id)
                    .is_some_and(|layer| layer.view_enabled)
        }) else {
            return;
        };
        if let Some(frame) = draft.frame {
            self.paint_overlay_path(painter, rect, &frame.path());
            if draft.mode == Mode::Rectangle {
                let [x, y] = frame.origin;
                let [w, h] = frame.size;
                let a = self.screen([x, y], rect);
                let b = self.screen([x + w, y + h], rect);
                let label = format!(
                    "{} × {} mm",
                    ui::format_measurement(painter.ctx(), w),
                    ui::format_measurement(painter.ctx(), h)
                );
                let at = egui::pos2(
                    (a.x + b.x) / 2.,
                    if a.y >= rect.top() + 28. {
                        a.y - 15.
                    } else {
                        a.y + 15.
                    },
                );
                super::measure_editor::paint_dimension(painter, at, 0., label, super::BLUE);
            }
        }
    }

    pub(super) fn commit_primitive(
        &mut self,
        name: &str,
        location: ArtworkLocation,
        layer_id: LayerId,
        frame: PrimitiveFrame,
    ) -> bool {
        let mut draft = self.doc.clone();
        let id = match crate::commands::drawing::insert_primitive(
            &mut draft, name, location, layer_id, frame,
        ) {
            Ok(id) => id,
            Err(error) => {
                self.fail_notice("command.notice.failed", error);
                return false;
            }
        };
        let before = std::mem::replace(&mut self.doc, draft);
        if !self.commit_change(before) {
            return false;
        }
        self.select_single(Some(id));
        self.bind_created_shape(id);
        true
    }
}

#[cfg(test)]
mod tests;
