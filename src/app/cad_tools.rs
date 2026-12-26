//! Session-owned CAD drafts. The document is touched only on acceptance.
mod joinery;
pub(super) mod palette;
mod panel;
pub(super) use panel::field;
mod profile;
mod sketches;
#[cfg(test)]
mod tests;

use super::localization::text;
use super::*;
use crate::cad::{self, Error, Mode, Pick, Primitive, Values};
use crate::commands::cad as commands;
use Mode::*;

#[derive(Default)]
pub(super) struct State {
    pub(super) mode: Mode,
    values: Values,
    point_input: [f64; 2],
    line_count: Option<(crate::document::PageId, usize)>,
    profile: profile::Profile,
    joinery: joinery::Joinery,
    pub(super) picks: Vec<Pick>,
    preview: Vec<Primitive>,
    hovered: Option<Primitive>,
    error: Option<Error>,
    quick: Option<Pos2>,
    recent: Vec<Mode>,
    favorites: Vec<Mode>,
}

const GROUPS: &[(&str, &[Mode])] = &[
    (
        "cad.lines",
        &[
            Axes,
            Through,
            Horizontal,
            Vertical,
            Parallel,
            Perpendicular,
            Bisector,
            Angle,
            Segment,
        ],
    ),
    (
        "cad.round",
        &[Radius, Diameter, ThreePoints, Concentric, ArcThree, Half],
    ),
    (
        "cad.tangents",
        &[TangentPoint, TangentPair, TangentThree, Common],
    ),
    ("cad.profiles", &[Trace, Region]),
    (
        "cad.joinery",
        &[Fingers, ResizeSlots, ResizeTabs, CurvedSlot],
    ),
];

fn info(mode: Mode) -> (&'static str, Key) {
    match mode {
        Fingers => ("cad.fingers", Key::F),
        ResizeSlots => ("cad.slots", Key::X),
        ResizeTabs => ("cad.tabs", Key::Y),
        CurvedSlot => ("cad.curved", Key::Q),
        Trace => ("cad.trace", Key::E),
        Region => ("cad.region", Key::R),
        Axes => ("cad.axes", Key::A),
        Through => ("cad.through", Key::L),
        Horizontal => ("cad.horizontal", Key::H),
        Vertical => ("cad.vertical", Key::V),
        Parallel => ("cad.parallel", Key::P),
        Perpendicular => ("cad.perpendicular", Key::N),
        Bisector => ("cad.bisector", Key::B),
        Angle => ("cad.angle", Key::I),
        Segment => ("cad.segment", Key::S),
        Radius => ("cad.radius", Key::C),
        Diameter => ("cad.diameter", Key::D),
        ThreePoints => ("cad.three", Key::U),
        Concentric => ("cad.concentric", Key::O),
        ArcThree => ("cad.arc", Key::K),
        Half => ("cad.half", Key::M),
        TangentPoint => ("cad.tangent_point", Key::Num1),
        TangentPair => ("cad.tangent_pair", Key::Num2),
        TangentThree => ("cad.tangent_three", Key::Num3),
        Common => ("cad.common", Key::T),
    }
}
fn explanation(error: Error) -> &'static str {
    match error {
        Error::OutsidePage => "cad.outside_page",
        Error::Degenerate => "cad.degenerate",
        Error::ClosedRequired => "cad.closed",
        Error::DoesNotFit => "cad.fit",
        Error::NoMatch => "cad.no_match",
        Error::DifferentParts => "cad.different",
        Error::Protected => "cad.protected",
        Error::Incompatible => "cad.incompatible",
        Error::NoRegion => "cad.no_region",
        Error::Boundary => "cad.boundary",
        Error::NeedGuides => "cad.need_guides",
        Error::Disconnected => "cad.disconnected",
        Error::Overlap => "cad.overlap",
        Error::Cancelled => "cad.cancelled",
        Error::Busy => "cad.busy",
        Error::NeedCircle => "cad.pick_circle",
        Error::NeedEdge => "cad.pick_edge",
        Error::NoSolution => "cad.no_solution",
        Error::NeedLine => "cad.pick_line",
        Error::Invalid => "cad.invalid",
        Error::WorkLayer => "cad.work_layer",
        Error::Hidden => "cad.hidden",
        Error::TooComplex => "cad.too_complex",
    }
}

impl State {
    pub(super) fn quick_open(&self) -> bool {
        self.quick.is_some()
    }
    pub(super) fn cancel(&mut self) {
        self.line_count = None;
        self.joinery.clear();
        self.profile.clear();
        self.picks.clear();
        self.preview.clear();
        self.hovered = None;
        self.error = None;
        self.quick = None;
    }
    pub(super) fn reference(&self) -> Option<Point> {
        self.picks.last().map(|p| p.point)
    }
    pub(super) fn snap_locked(&self) -> bool {
        !self.joinery.edges.is_empty() || !self.profile.chain.edges.is_empty()
    }
    pub(super) fn snap_hint_active(&self) -> bool {
        self.quick.is_none() && self.snaps_point()
    }
    fn snaps_point(&self) -> bool {
        if self.mode.reference(self.picks.len()) {
            return false;
        }
        match self.mode {
            Trace | Region | Fingers | ResizeSlots | ResizeTabs => false,
            Horizontal | Vertical => !self.values.exact,
            Common | TangentThree | TangentPair | TangentPoint | Concentric => {
                self.picks.len() + 1 != self.mode.count()
            }
            _ => true,
        }
    }
    fn hint(&self) -> &'static str {
        match (self.mode, self.picks.len()) {
            (CurvedSlot, _) => "cad.pivot",
            (Fingers, _) if self.joinery.edges.is_empty() => "cad.first_edge",
            (Fingers, _) if self.joinery.edges.len() == 1 => "cad.second_edge",
            (ResizeSlots | ResizeTabs, _) if self.joinery.edges.is_empty() => "cad.pick_profile",
            (Fingers | ResizeSlots | ResizeTabs, _) => "cad.confirm",
            (Trace, _) if !self.profile.chain.edges.is_empty() => "cad.continue",
            (Trace, _) => "cad.begin",
            (Region, _) => "cad.inside",
            (Radius | Diameter, _) => "cad.center",
            (ThreePoints | ArcThree | Half, 0) => "cad.first",
            (ThreePoints | ArcThree | Half, 1) => "cad.second",
            (ThreePoints | ArcThree, _) => "cad.third",
            (Concentric, 0) | (Common, 0 | 1) => "cad.pick_circle",
            (Concentric, _) => "cad.inner_outer",
            (TangentPoint, 1) => "cad.on_circle",
            (TangentPoint | TangentPair | TangentThree, i) if self.mode.reference(i) => {
                "cad.pick_edge"
            }
            (Common, _) => "cad.choose_line",
            (TangentPoint | TangentPair | TangentThree, _) => "cad.choose",
            (Axes, _) => "cad.origin",
            (Parallel | Perpendicular, 0) => "cad.pick_line",
            (Parallel, _) => "cad.side",
            (Through | Bisector, 0) => "cad.first",
            (Through, _) => "cad.second",
            (Bisector, 1) => "cad.vertex",
            (Bisector, _) => "cad.last",
            (Segment, _) => "cad.start",
            (Vertical | Horizontal, _) if self.values.exact => "cad.place",
            _ => "cad.point",
        }
    }
}

impl Studio {
    fn choose_cad_mode(&mut self, mode: Mode) {
        if self.tool == Tool::Cad
            && self.cad.mode == mode
            && (self.cad.reference().is_some() || self.cad.snap_locked())
        {
            self.cad.quick = None;
            self.contextual_family = Some(contextual_rail::Family::from_cad(mode));
            return;
        }
        self.activate_cad(mode);
    }

    pub(super) fn activate_cad(&mut self, mode: Mode) {
        if self.tool != Tool::Cad {
            self.activate_tool(Tool::Cad)
        }
        if self.tool != Tool::Cad {
            return;
        }
        self.cad.cancel();
        self.cad.mode = mode;
        self.contextual_family = Some(contextual_rail::Family::from_cad(mode));
        self.cad.recent.retain(|&m| m != mode);
        self.cad.recent.insert(0, mode);
        self.cad.recent.truncate(4);
        self.notice = self.notice_text(self.cad.hint());
    }
    pub(super) fn cad_shortcuts(&mut self, ctx: &egui::Context) -> bool {
        if ctx
            .memory(|m| m.focused())
            .is_some_and(|id| egui::text_edit::TextEditState::load(ctx, id).is_some())
        {
            self.cad.quick = None;
            return false;
        }
        let quick = self.cad.quick.is_some();
        let tracing = !self.cad.profile.chain.edges.is_empty();
        if tracing && !quick {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Backspace)) {
                self.cad.profile.chain.pop();
                self.cad.error = None;
                return true;
            }
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Enter)) {
                self.cad.error = self.finish_cad_trace().err();
                return true;
            }
        }
        if (quick
            || tracing
            || !self.cad.joinery.edges.is_empty()
            || self.cad.reference().is_some()
            || self.cad.error.is_some())
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            if quick {
                self.cad.quick = None
            } else {
                self.cad.cancel();
                self.notice = self.notice_text(self.cad.hint());
            }
            return true;
        }
        if !self.tool_switch_available(ctx) {
            self.cad.quick = None;
            return false;
        }
        if self.tool == Tool::Cad && !quick && Self::plain_key_pressed(ctx, Key::F3) {
            self.toggle_cad_snap(ctx);
            return true;
        }
        if Self::plain_key_pressed(ctx, Key::G) {
            self.cad.quick = if quick {
                None
            } else {
                Some(
                    ctx.pointer_hover_pos()
                        .unwrap_or(ctx.screen_rect().center())
                        + Vec2::splat(6.),
                )
            };
        } else if !quick {
            return false;
        }
        if self.cad.quick.is_some() {
            for &(_, modes) in GROUPS {
                if let Some(&mode) = modes
                    .iter()
                    .find(|&&mode| Self::plain_key_pressed(ctx, info(mode).1))
                {
                    self.choose_cad_mode(mode);
                    break;
                }
            }
        }
        true
    }

    fn cad_pick(
        &mut self,
        ctx: &egui::Context,
        rect: Rect,
        pos: Pos2,
        modifiers: egui::Modifiers,
    ) -> cad::Result<Pick> {
        let p = self.world(pos, rect);
        let point = Point::new(p[0], p[1]);
        if self.cad.mode.reference(self.cad.picks.len()) {
            self.snap_feedback = None;
            let primitive = commands::pick(&self.doc, point, 8. / self.zoom as f64, self.cad.mode)?;
            return Ok(Pick {
                point,
                primitive: Some(primitive),
            });
        }
        if !self.cad.snaps_point() {
            self.snap_feedback = None;
            return Ok(Pick::at(point));
        }
        Ok(Pick::at(self.drawing_snap_point(
            ctx,
            p,
            modifiers.shift,
            snap_modifier::held(modifiers),
        )))
    }
    pub(super) fn cad_pointer(
        &mut self,
        ctx: &egui::Context,
        rect: Rect,
        pos: Option<Pos2>,
        accept: bool,
        modifiers: egui::Modifiers,
    ) {
        if self.cad.mode.joint() {
            self.cad_joinery_input(ctx, rect, pos, accept, modifiers);
            return;
        }
        if matches!(self.cad.mode, Trace | Region) {
            self.cad_profile_input(ctx, rect, pos, accept);
            return;
        }
        self.cad.preview.clear();
        self.cad.hovered = None;
        let Some(pos) = pos.filter(|_| self.cad.quick.is_none()) else {
            self.snap_feedback = None;
            if !accept
                && self.cad.quick.is_none()
                && self.cad.values.exact
                && matches!(self.cad.mode, Horizontal | Vertical)
            {
                let _ = self.cad_step(Pick::at(Point::ORIGIN), false);
            }
            return;
        };
        let result = self
            .cad_pick(ctx, rect, pos, modifiers)
            .and_then(|pick| self.cad_step(pick, accept));
        if accept {
            self.cad.error = result.err();
            self.notice = self.notice_text(
                self.cad
                    .error
                    .map(explanation)
                    .unwrap_or_else(|| self.cad.hint()),
            );
            ctx.request_repaint();
        }
    }
    fn cad_step(&mut self, pick: Pick, accept: bool) -> cad::Result<()> {
        let mode = self.cad.mode;
        self.cad.hovered = pick.primitive;
        let mut picks = self.cad.picks.clone();
        picks.push(pick);
        if picks.len() < mode.count() {
            if accept {
                self.cad.picks = picks
            }
            return Ok(());
        }
        let mut v = self.cad.values;
        if v.exact && matches!(mode, Horizontal | Vertical) {
            [v.x, v.y] = self.page_device_point(self.doc.active_page, [v.x, v.y], true);
        }
        let items = cad::construct(mode, &picks, v, self.doc.page_size())?;
        if accept {
            let proposal = commands::create(&self.doc, &items, mode.guide(v), mode)?;
            self.adopt_artwork_proposal(proposal);
        } else {
            self.cad.preview = items;
        }
        Ok(())
    }

    pub(super) fn paint_cad(&self, painter: &egui::Painter, rect: Rect) {
        if self.tool != Tool::Cad {
            return;
        }
        self.paint_joinery(painter, rect);
        if let Some(path) = &self.cad.profile.hover {
            self.paint_overlay_path_color(painter, rect, path, BLUE);
        }
        for e in &self.cad.profile.chain.edges {
            self.paint_overlay_path_color(painter, rect, &e.path(), BLUE);
        }
        if let Some(e) = self.cad.profile.chain.edges.last() {
            let end = e.at(1.);
            painter.circle_filled(self.screen([end.x, end.y], rect), 4., BLUE);
        }
        let color = if self.cad.mode.guide(self.cad.values) {
            ORANGE
        } else {
            BLUE
        };
        let sheet = Rect::from_two_pos(
            self.screen([0.; 2], rect),
            self.screen(self.doc.page_size(), rect),
        );
        let clipped = painter.with_clip_rect(sheet);
        for shape in &self.cad.preview {
            let painter = if self.cad.mode.construction_line() {
                &clipped
            } else {
                painter
            };
            self.paint_overlay_path_color(painter, rect, &shape.path(), color);
            if let Primitive::Round(r) = shape {
                let center = self.screen([r.center.x, r.center.y], rect);
                painter.circle_stroke(center, 3.5, Stroke::new(1.5, color));
                if matches!(
                    self.cad.mode,
                    TangentPoint | TangentPair | TangentThree | Concentric | ThreePoints
                ) {
                    let pos = self.screen([r.center.x, r.center.y - r.radius], rect);
                    let label = format!(
                        "Ø {} mm",
                        ui::format_measurement(painter.ctx(), 2. * r.radius)
                    );
                    let galley =
                        painter.layout_no_wrap(label, FontId::proportional(13.), Color32::WHITE);
                    let start = pos - Vec2::new(galley.size().x / 2., galley.size().y + 10.);
                    painter.rect_filled(
                        Rect::from_min_size(start, galley.size()).expand(4.),
                        3.,
                        BLUE,
                    );
                    painter.galley(start, galley, Color32::WHITE);
                }
            }
        }
        for shape in self
            .cad
            .picks
            .iter()
            .filter_map(|p| p.primitive)
            .chain(self.cad.hovered)
        {
            if let Primitive::Line(line) = shape {
                let mut ends = [line.p0, line.p1].map(|p| self.screen([p.x, p.y], rect));
                if !ends.iter().all(|p| sheet.contains(*p))
                    && self.doc.objects_at(self.doc.active_page.into()).any(|o| {
                        self.doc.construction_guide(o).is_some() && o.single_line() == Some(line)
                    })
                {
                    let Some(visible) = cad::visible_line(line, self.doc.page_size()) else {
                        continue;
                    };
                    ends = [visible.p0, visible.p1].map(|p| self.screen([p.x, p.y], rect));
                }
                let ink = painter.ctx().style().visuals.hyperlink_color;
                painter.line_segment(ends, Stroke::new(8., ink.gamma_multiply(0.23)));
                painter.line_segment(ends, Stroke::new(2.6, ink));
                for end in ends {
                    painter.circle_filled(end, 3., ink);
                }
            } else {
                self.paint_overlay_path_color(painter, rect, &shape.path(), BLUE);
            }
        }
        for pick in self.cad.picks.iter().filter(|p| p.primitive.is_none()) {
            painter.circle_filled(self.screen([pick.point.x, pick.point.y], rect), 4., color);
        }
    }
}
