//! Explicit staged conics; preview is constant-size and publication shares history.
use super::*;
use crate::conic_construction::{self, Error, Mode};
use crate::document::ArtworkLocation;
use crate::geometry::PrimitiveFrame;

pub(super) struct Session {
    mode: Mode,
    points: Vec<Point>,
    hover: Option<Point>,
    frame: Option<PrimitiveFrame>,
    pressed: Option<Pos2>,
    context: Option<(u64, ArtworkLocation)>,
    owned_notice: String,
}
impl Session {
    pub(super) fn clear_pointer(&mut self) {
        self.pressed = None;
        self.hover = None;
        self.frame = None;
    }
    pub(super) fn reset(&mut self) {
        self.points.clear();
        self.hover = None;
        self.frame = None;
        self.pressed = None;
        self.context = None;
    }
    fn prompt(&self) -> &'static str {
        match (self.mode, self.points.len()) {
            (Mode::CircleThreePoints, 0) => "conic.circle.first",
            (Mode::CircleThreePoints, 1) => "conic.circle.second",
            (Mode::CircleThreePoints, _) => "conic.circle.third",
            (Mode::EllipseCenterAxes, 0) => "conic.ellipse.center",
            (Mode::EllipseCenterAxes, 1) => "conic.ellipse.axis",
            (Mode::EllipseCenterAxes, _) => "conic.ellipse.width",
        }
    }
    pub(super) fn established(&self) -> bool {
        !self.points.is_empty()
    }
}
impl Studio {
    pub(super) fn start_conic(&mut self, mode: Mode) {
        if self.reject_pending_node_job() {
            return;
        }
        if self.conic_mode() == Some(mode) && self.conic_input_in_progress() {
            return;
        }
        self.activate_tool(match mode {
            Mode::CircleThreePoints => Tool::Circle,
            Mode::EllipseCenterAxes => Tool::Ellipse,
        });
        let mut session = Session {
            mode,
            points: Vec::with_capacity(2),
            hover: None,
            frame: None,
            pressed: None,
            context: None,
            owned_notice: String::new(),
        };
        session.owned_notice = self.notice_text(session.prompt());
        self.notice = session.owned_notice.clone();
        self.conic = Some(session);
    }
    pub(super) fn conic_mode(&self) -> Option<Mode> {
        self.conic
            .as_ref()
            .filter(|s| {
                self.tool
                    == match s.mode {
                        Mode::CircleThreePoints => Tool::Circle,
                        Mode::EllipseCenterAxes => Tool::Ellipse,
                    }
            })
            .map(|s| s.mode)
    }
    pub(super) fn conic_press(&mut self, ctx: &egui::Context, pos: Pos2) {
        let owner = (self.revision, self.editing_location());
        if self
            .conic
            .as_ref()
            .is_some_and(|s| s.context.is_some_and(|old| old != owner))
        {
            self.conic.as_mut().unwrap().reset();
        }
        if self.conic.as_ref().is_some_and(|s| s.points.is_empty()) {
            self.end_live_shape();
        }
        let owner = (self.revision, self.editing_location());
        if let Some(s) = &mut self.conic {
            s.context = Some(owner);
            s.pressed = Some(pos);
            s.owned_notice = localization::text(ctx, s.prompt());
            self.notice = s.owned_notice.clone();
        }
    }
    pub(super) fn conic_hover(
        &mut self,
        ctx: &egui::Context,
        raw: [f64; 2],
        modifiers: egui::Modifiers,
    ) {
        let owner = (self.revision, self.editing_location());
        if self
            .conic
            .as_ref()
            .is_some_and(|s| s.context.is_some_and(|old| old != owner))
        {
            self.conic.as_mut().unwrap().reset();
        }
        let point = self.drawing_snap_point(ctx, raw, false, super::snap_modifier::held(modifiers));
        let Some(s) = &mut self.conic else {
            return;
        };
        s.hover = Some(point);
        s.frame = if let [a, b] = s.points.as_slice() {
            conic_construction::evaluate(s.mode, [*a, *b, point]).ok()
        } else {
            None
        };
        if (s.frame.is_some() || s.points.len() < 2) && self.notice == s.owned_notice {
            s.owned_notice = localization::text(ctx, s.prompt());
            self.notice = s.owned_notice.clone();
        }
    }
    pub(super) fn conic_release(
        &mut self,
        ctx: &egui::Context,
        rect: Rect,
        pos: Pos2,
        modifiers: egui::Modifiers,
    ) {
        let owner = (self.revision, self.editing_location());
        if self
            .conic
            .as_ref()
            .is_some_and(|s| s.context != Some(owner))
        {
            self.conic.as_mut().unwrap().reset();
            return;
        }
        let pressed = self.conic.as_mut().and_then(|s| s.pressed.take());
        if pressed.is_none_or(|p| p.distance(pos) > 4.) || !rect.contains(pos) {
            return;
        }
        self.conic_hover(ctx, self.world(pos, rect), modifiers);
        let owner = (self.revision, self.editing_location());
        let Some(mut session) = self.conic.take() else {
            return;
        };
        let Some(point) = session.hover else {
            self.conic = Some(session);
            return;
        };
        let result = if session.points.iter().any(|p| p.distance(point) <= 1e-9) {
            Err(Error::Coincident)
        } else if let [a, b] = session.points.as_slice() {
            conic_construction::evaluate(session.mode, [*a, *b, point]).map(Some)
        } else {
            session.points.push(point);
            session.context = Some(owner);
            Ok(None)
        };
        match result {
            Ok(Some(frame)) => {
                let name = match session.mode {
                    Mode::CircleThreePoints => "Circle",
                    Mode::EllipseCenterAxes => "Ellipse",
                };
                if self.commit_primitive(name, owner.1, self.doc.active_layer_id(), frame) {
                    session.reset();
                    session.owned_notice = localization::text(ctx, "conic.created");
                } else {
                    // Validation already restored the exact document. Keep points for retry.
                    session.frame = None;
                    session.owned_notice = self.notice.clone();
                }
            }
            Ok(None) => {
                session.frame = None;
                session.owned_notice = localization::text(ctx, session.prompt());
            }
            Err(error) => {
                session.frame = None;
                session.owned_notice = localization::text(
                    ctx,
                    match error {
                        Error::Coincident => "conic.error.coincident",
                        Error::Collinear => "conic.error.collinear",
                        Error::DegenerateAxis => "conic.error.axis",
                        Error::NonFinite | Error::UnsupportedRange => "conic.error.range",
                    },
                );
            }
        }
        self.notice = session.owned_notice.clone();
        self.conic = Some(session);
    }
    pub(super) fn conic_input_in_progress(&self) -> bool {
        self.conic
            .as_ref()
            .is_some_and(|s| s.established() || s.pressed.is_some())
    }
    pub(super) fn conic_escape(&mut self, ctx: &egui::Context) {
        if self.conic_input_in_progress() {
            let session = self.conic.as_mut().unwrap();
            session.reset();
            session.owned_notice = localization::text(ctx, session.prompt());
            self.notice = session.owned_notice.clone();
            self.snap_feedback = None;
        } else {
            self.activate_tool(Tool::Select);
        }
    }
    pub(super) fn conic_sidebar(&mut self, ctx: &egui::Context) -> bool {
        if self.conic.is_some() && self.conic_mode().is_none() {
            self.conic = None;
        }
        let Some(session) = self.conic.as_ref() else {
            return false;
        };
        let owner = (self.revision, self.editing_location());
        if session.context.is_some_and(|old| old != owner) {
            self.conic.as_mut().unwrap().reset();
        }
        let session = self.conic.as_ref().unwrap();
        super::ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            super::ui::header(
                ui,
                &localization::text(
                    ctx,
                    match session.mode {
                        Mode::CircleThreePoints => "rail.circle_three",
                        Mode::EllipseCenterAxes => "rail.ellipse_center_axes",
                    },
                ),
            );
            ui.label(localization::text(ctx, session.prompt()));
            ui.add_space(12.);
            ui.small(localization::text(ctx, "conic.help"));
        });
        true
    }
    pub(super) fn paint_conic(&self, painter: &egui::Painter, rect: Rect) {
        let Some(session) = self.conic.as_ref().filter(|s| {
            s.context
                .is_none_or(|v| v == (self.revision, self.editing_location()))
        }) else {
            return;
        };
        if let Some(frame) = session.frame {
            self.paint_overlay_path(painter, rect, &frame.path());
        }
        let stroke = Stroke::new(1., super::ui::TOOL_BLUE);
        for points in session.points.windows(2) {
            painter.line_segment(
                [
                    self.screen([points[0].x, points[0].y], rect),
                    self.screen([points[1].x, points[1].y], rect),
                ],
                stroke,
            );
        }
        if let (Some(a), Some(b)) = (session.points.last(), session.hover) {
            painter.line_segment(
                [self.screen([a.x, a.y], rect), self.screen([b.x, b.y], rect)],
                stroke,
            );
        }
        for point in &session.points {
            painter.circle_filled(
                self.screen([point.x, point.y], rect),
                3.,
                super::ui::TOOL_BLUE,
            );
        }
    }
}

#[cfg(test)]
mod tests;
