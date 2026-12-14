//! Selection-scoped rotation gestures; document mutation occurs only on release.
use super::rotation_controls::RotationContext;
use super::*;

#[derive(Default)]
pub(super) struct RotationHandles {
    pub enabled: bool,
    pub drag: Option<RotationDrag>,
    pub body_click: bool,
    pending_mode: Option<(f64, u64, Vec<u64>, crate::document::ArtworkLocation)>,
}
pub(super) struct RotationDrag {
    revision: u64,
    ids: Vec<u64>,
    location: crate::document::ArtworkLocation,
    canvas_origin: Pos2,
    zoom: f32,
    offset: Vec2,
    pivot: [f64; 2],
    start_angle: f64,
    snapping: super::rotation_snapping::RotationSnap,
    snap_edge: Option<[Point; 2]>,
    angle: f64,
    centre_only: bool,
    shear: Option<ShearDraft>,
    draft_pivot: [f64; 2],
    outlines: Vec<Vec<[f64; 2]>>,
}
impl RotationDrag {
    pub(super) fn hint_key(&self) -> &'static str {
        if self.centre_only {
            "status.move_pivot"
        } else if self.shear.is_some() {
            "status.shear"
        } else {
            "status.rotate"
        }
    }

    pub(super) fn snap_override_applies(
        &self,
        preferences: &crate::preferences::SnapPreferences,
    ) -> bool {
        self.centre_only || self.shear.is_some() || self.snapping.available(preferences)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum RotationTarget {
    Pivot,
    Corner(usize),
    Shear {
        axis: usize,
        opposite: f64,
        extent: f64,
    },
}

fn rotation_target_at(
    targets: &[(Pos2, RotationTarget)],
    rect: Rect,
    pointer: Pos2,
) -> Option<RotationTarget> {
    if !rect.contains(pointer) {
        return None;
    }
    targets
        .iter()
        .filter_map(|&(center, target)| {
            let radius = match target {
                RotationTarget::Shear { .. } => 8.,
                _ => 9.,
            };
            let distance = center.distance_sq(pointer);
            (distance <= radius * radius).then_some((distance, target))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, target)| target)
}

#[derive(Clone, Copy)]
struct ShearDraft {
    axis: usize,
    opposite: f64,
    extent: f64,
    press_position: Pos2,
    start: [f64; 2],
    factor: f64,
}
impl ShearDraft {
    fn update(&mut self, point: [f64; 2]) {
        self.factor = (point[self.axis] - self.start[self.axis]) / self.extent;
    }
    fn transform(self) -> Option<kurbo::Affine> {
        if !self.factor.is_finite() || self.factor.atan().abs().to_degrees() >= 89. {
            return None;
        }
        Some(if self.axis == 0 {
            kurbo::Affine::new([1., 0., self.factor, 1., -self.factor * self.opposite, 0.])
        } else {
            kurbo::Affine::new([1., self.factor, 0., 1., 0., -self.factor * self.opposite])
        })
    }
}

fn angle(point: [f64; 2], pivot: [f64; 2]) -> f64 {
    (point[1] - pivot[1]).atan2(point[0] - pivot[0])
}

fn transform_snap_feedback(
    raw: [f64; 2],
    candidate: Option<crate::measurement::SnapResult>,
    accepted: [f64; 2],
) -> Option<crate::measurement::SnapResult> {
    let input = candidate
        .map(|result| [result.point.x, result.point.y])
        .unwrap_or(raw);
    let accepted = Point::new(accepted[0], accepted[1]);
    if accepted.distance(Point::new(input[0], input[1])) > 1e-9 {
        Some(crate::measurement::SnapResult {
            point: accepted,
            kind: crate::measurement::SnapKind::AngularConstraint,
            distance_mm: accepted.distance(Point::new(raw[0], raw[1])),
        })
    } else {
        candidate.map(|mut result| {
            result.point = accepted;
            result
        })
    }
}

impl Studio {
    pub(super) fn transform_snap_override_active(&self) -> bool {
        self.scale_handles.drag.is_some()
            || self
                .rotation_handles
                .drag
                .as_ref()
                .is_some_and(|drag| drag.shear.is_some() || drag.centre_only)
    }

    pub(super) fn cancel_selector_click(&mut self) {
        self.rotation_handles.body_click = false;
        self.rotation_handles.pending_mode = None;
    }

    pub(super) fn queue_selector_click(&mut self, ctx: &egui::Context) {
        if !self.rotation_handles.body_click {
            return;
        }
        self.rotation_handles.body_click = false;
        let mut ids = self.selected_ids();
        ids.sort_unstable();
        let delay = ctx.options(|options| options.input_options.max_double_click_delay);
        let deadline = ctx.input(|input| input.time) + delay;
        self.rotation_handles.pending_mode =
            Some((deadline, self.revision, ids, self.editing_location()));
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(delay));
    }

    pub(super) fn advance_selector_click(&mut self, ctx: &egui::Context) {
        let Some((deadline, revision, ids, location)) = &self.rotation_handles.pending_mode else {
            return;
        };
        let mut current = self.selected_ids();
        current.sort_unstable();
        if *revision != self.revision
            || *ids != current
            || *location != self.editing_location()
            || !self.selection_transform_available()
        {
            self.cancel_selector_click();
        } else if ctx.input(|input| input.time) >= *deadline {
            self.rotation_handles.enabled = !self.rotation_handles.enabled;
            self.rotation_handles.pending_mode = None;
            ctx.request_repaint();
        } else {
            // A native wake can arrive just before the deadline. Keep it armed;
            // otherwise an idle canvas would wait for an unrelated input event.
            let remaining = *deadline - ctx.input(|input| input.time);
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(remaining));
        }
    }

    fn rotation_drag_current(&self, drag: &RotationDrag, rect: Rect) -> bool {
        self.selection_controls_idle()
            && drag.revision == self.revision
            && drag.location == self.editing_location()
            && drag.canvas_origin == rect.min
            && drag.zoom == self.zoom
            && drag.offset == self.offset
            && self
                .numeric_selection()
                .is_some_and(|selection| selection.ids.as_ref() == drag.ids.as_slice())
    }

    pub(super) fn rotation_handle_event(
        &mut self,
        event: &egui::Event,
        rect: Rect,
        allow_start: bool,
        control: bool,
    ) -> bool {
        if let Some(drag) = &self.rotation_handles.drag {
            if !self.rotation_drag_current(drag, rect) {
                self.rotation_handles.drag = None;
                self.snap_feedback = None;
                return false;
            }
            match event {
                egui::Event::PointerGone
                | egui::Event::WindowFocused(false)
                | egui::Event::Key {
                    key: Key::Escape,
                    pressed: true,
                    repeat: false,
                    ..
                }
                | egui::Event::PointerButton {
                    button: egui::PointerButton::Secondary,
                    pressed: true,
                    ..
                } => {
                    self.rotation_handles.drag = None;
                    self.snap_feedback = None;
                    return true;
                }
                egui::Event::PointerMoved(pos) => {
                    if let Some(mut shear) = drag.shear.filter(|shear| *pos == shear.press_position)
                    {
                        shear.factor = 0.;
                        self.rotation_handles.drag.as_mut().unwrap().shear = Some(shear);
                        self.snap_feedback = None;
                        self.clear_point_snap_metadata();
                        return true;
                    }
                    let raw = self.world(*pos, rect);
                    let candidate = self.snap_result_with_control(raw, control);
                    let snap = candidate
                        .map(|result| [result.point.x, result.point.y])
                        .unwrap_or(raw);
                    let drag = self.rotation_handles.drag.as_mut().unwrap();
                    if let Some(shear) = &mut drag.shear {
                        shear.update(snap);
                        let mut accepted = shear.start;
                        accepted[shear.axis] = snap[shear.axis];
                        self.snap_feedback = transform_snap_feedback(raw, candidate, accepted);
                    } else if drag.centre_only {
                        drag.draft_pivot = snap;
                        self.snap_feedback = transform_snap_feedback(raw, candidate, snap);
                    } else {
                        // A rotation must not display the pointer picker's unrelated layout guides.
                        self.layout_snap_guides.set([None; 2]);
                        self.move_snap_contact.set(None);
                        let (accepted, snapped, edge) = drag.snapping.resolve(
                            angle(raw, drag.pivot) - drag.start_angle,
                            &self.doc.snapping,
                            self.snap ^ control,
                            self.zoom,
                        );
                        drag.angle = accepted;
                        drag.snap_edge = edge;
                        self.snap_feedback = snapped.then(|| {
                            let pivot = Point::new(drag.pivot[0], drag.pivot[1]);
                            let point = kurbo::Affine::rotate_about(
                                accepted - (angle(raw, drag.pivot) - drag.start_angle),
                                pivot,
                            ) * Point::new(raw[0], raw[1]);
                            crate::measurement::SnapResult {
                                point,
                                kind: crate::measurement::SnapKind::AngularConstraint,
                                distance_mm: point.distance(Point::new(raw[0], raw[1])),
                            }
                        });
                    }
                    return true;
                }
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers,
                    ..
                } => {
                    let point = self.world(*pos, rect);
                    let drag = self.rotation_handles.drag.take().unwrap();
                    self.snap_feedback = None;
                    if let Some(mut shear) = drag.shear {
                        if *pos == shear.press_position {
                            self.clear_point_snap_metadata();
                            return true;
                        }
                        shear.update(self.snap_point_with_control(
                            point,
                            super::snap_modifier::held(*modifiers),
                        ));
                        if let Some(transform) = shear.transform() {
                            let _ = transform;
                            self.apply_artwork(crate::commands::ArtworkCommand::Shear {
                                axis: if shear.axis == 0 {
                                    crate::commands::Axis::Horizontal
                                } else {
                                    crate::commands::Axis::Vertical
                                },
                                factor: shear.factor,
                                opposite: shear.opposite,
                            });
                        } else {
                            self.notice = self.notice_text("transform.notice.shear_limit");
                        }
                    } else if drag.centre_only {
                        let point = self
                            .snap_point_with_control(point, super::snap_modifier::held(*modifiers));
                        if let Err(error) = self.rotation_pivot.set(point) {
                            self.fail_notice("transform.notice.failed", error);
                        }
                    } else {
                        let (accepted, _, _) = drag.snapping.resolve(
                            angle(point, drag.pivot) - drag.start_angle,
                            &self.doc.snapping,
                            self.snap ^ super::snap_modifier::held(*modifiers),
                            self.zoom,
                        );
                        let degrees = accepted.to_degrees();
                        self.apply_artwork(crate::commands::ArtworkCommand::RotateAbout {
                            degrees,
                            pivot: drag.pivot,
                        });
                    }
                    return true;
                }
                _ => return false,
            }
        }
        if !allow_start || !self.rotation_handles.enabled {
            return false;
        }
        let egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            ..
        } = event
        else {
            return false;
        };
        let Some(context) = self.rotation_context() else {
            return false;
        };
        let targets = self.visible_rotation_targets(&context, rect);
        let Some(target) = rotation_target_at(&targets, rect, *pos) else {
            return false;
        };
        self.cancel_selector_click();
        let centre_only = target == RotationTarget::Pivot;
        let point = self.world(*pos, rect);
        let shear = match target {
            RotationTarget::Shear {
                axis,
                opposite,
                extent,
            } => {
                if context.linked_output {
                    self.notice = self.notice_text("transform.notice.linked");
                    return true;
                }
                Some(ShearDraft {
                    axis,
                    opposite,
                    extent,
                    press_position: *pos,
                    start: self.snap_point(point),
                    factor: 0.,
                })
            }
            _ => None,
        };
        if !centre_only && (point[0] - context.pivot[0]).hypot(point[1] - context.pivot[1]) < 1e-9 {
            return false;
        }
        let mut outlines = Vec::new();
        let mut count = 0usize;
        if !centre_only {
            let selected = context
                .ids
                .iter()
                .copied()
                .collect::<std::collections::HashSet<_>>();
            for object in self.doc.objects.iter().filter(|o| selected.contains(&o.id)) {
                let path = object.path();
                let mut line = Vec::new();
                kurbo::flatten(
                    path.elements().iter().copied(),
                    0.2 / f64::from(self.zoom),
                    |el| {
                        if count > 250_000 {
                            return;
                        }
                        match el {
                            kurbo::PathEl::MoveTo(p) => {
                                if !line.is_empty() {
                                    outlines.push(std::mem::take(&mut line));
                                }
                                line.push([p.x, p.y]);
                                count += 1;
                            }
                            kurbo::PathEl::LineTo(p) => {
                                line.push([p.x, p.y]);
                                count += 1;
                            }
                            kurbo::PathEl::ClosePath => {
                                if let Some(first) = line.first().copied() {
                                    line.push(first);
                                    count += 1;
                                }
                            }
                            _ => {}
                        }
                    },
                );
                if !line.is_empty() {
                    outlines.push(line);
                }
                if count > 250_000 {
                    self.notice = self.notice_text("transform.notice.rotation_budget");
                    return true;
                }
            }
        }
        let pivot = Point::new(context.pivot[0], context.pivot[1]);
        let radius = [
            context.bounds.origin(),
            Point::new(context.bounds.x1, context.bounds.y0),
            Point::new(context.bounds.x0, context.bounds.y1),
            Point::new(context.bounds.x1, context.bounds.y1),
        ]
        .into_iter()
        .map(|point| point.distance(pivot))
        .fold(0., f64::max);
        let snapping = if !centre_only && shear.is_none() {
            super::rotation_snapping::RotationSnap::capture(
                self,
                &context.ids,
                -context.common_ccw.unwrap_or(0.).to_radians(),
                radius,
            )
        } else {
            super::rotation_snapping::RotationSnap::default()
        };
        if snapping.limited {
            self.notice = self.notice_text("snap.rotation_limit");
        }
        self.rotation_handles.drag = Some(RotationDrag {
            revision: self.revision,
            ids: context.ids.to_vec(),
            location: context.location,
            canvas_origin: rect.min,
            zoom: self.zoom,
            offset: self.offset,
            pivot: context.pivot,
            start_angle: angle(point, context.pivot),
            snapping,
            snap_edge: None,
            angle: 0.,
            centre_only,
            shear,
            draft_pivot: context.pivot,
            outlines,
        });
        self.snap_feedback = None;
        true
    }

    fn rotation_corner_handles(&self, bounds: kurbo::Rect, rect: Rect) -> [Pos2; 4] {
        [
            ([bounds.x0, bounds.y0], [-12., -12.]),
            ([bounds.x1, bounds.y0], [12., -12.]),
            ([bounds.x0, bounds.y1], [-12., 12.]),
            ([bounds.x1, bounds.y1], [12., 12.]),
        ]
        .map(|(p, delta)| self.screen(p, rect) + Vec2::new(delta[0], delta[1]))
    }

    fn shear_handles(
        &self,
        b: kurbo::Rect,
        rect: Rect,
    ) -> impl Iterator<Item = (Pos2, usize, f64, f64)> {
        (b.width() > 1e-9 && b.height() > 1e-9)
            .then(|| {
                [
                    (
                        self.screen([b.center().x, b.y0], rect) - Vec2::new(0., 12.),
                        0,
                        b.y1,
                        -b.height(),
                    ),
                    (
                        self.screen([b.center().x, b.y1], rect) + Vec2::new(0., 12.),
                        0,
                        b.y0,
                        b.height(),
                    ),
                    (
                        self.screen([b.x0, b.center().y], rect) - Vec2::new(12., 0.),
                        1,
                        b.x1,
                        -b.width(),
                    ),
                    (
                        self.screen([b.x1, b.center().y], rect) + Vec2::new(12., 0.),
                        1,
                        b.x0,
                        b.width(),
                    ),
                ]
            })
            .into_iter()
            .flatten()
    }

    fn visible_rotation_targets(
        &self,
        context: &RotationContext,
        rect: Rect,
    ) -> Vec<(Pos2, RotationTarget)> {
        let pivot = (self.screen(context.pivot, rect), RotationTarget::Pivot);
        let corners = self
            .rotation_corner_handles(context.bounds, rect)
            .into_iter()
            .enumerate()
            .map(|(index, position)| (position, RotationTarget::Corner(index)));
        let sides =
            self.shear_handles(context.bounds, rect)
                .map(|(position, axis, opposite, extent)| {
                    (
                        position,
                        RotationTarget::Shear {
                            axis,
                            opposite,
                            extent,
                        },
                    )
                });
        std::iter::once(pivot)
            .chain(corners)
            .chain(sides)
            .filter(|(center, _)| rect.contains(*center))
            .collect()
    }

    pub(super) fn paint_rotation_handles(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        rect: Rect,
        pointer: Option<Pos2>,
    ) -> Option<egui::CursorIcon> {
        if self
            .rotation_handles
            .drag
            .as_ref()
            .is_some_and(|drag| !self.rotation_drag_current(drag, rect))
        {
            self.rotation_handles.drag = None;
            self.snap_feedback = None;
        }
        if let Some(drag) = &self.rotation_handles.drag {
            let affine = if let Some(shear) = drag.shear {
                let Some(transform) = shear.transform() else {
                    return Some(egui::CursorIcon::Grabbing);
                };
                transform
            } else {
                kurbo::Affine::rotate_about(
                    drag.angle,
                    kurbo::Point::new(drag.pivot[0], drag.pivot[1]),
                )
            };
            for line in &drag.outlines {
                let points = line
                    .iter()
                    .map(|p| {
                        let p = affine * kurbo::Point::new(p[0], p[1]);
                        self.screen([p.x, p.y], rect)
                    })
                    .collect::<Vec<_>>();
                if points.len() > 1 {
                    painter.add(egui::Shape::line(points, Stroke::new(1.5, ORANGE)));
                }
            }
            if let Some(edge) = drag.snap_edge {
                painter.line_segment(
                    edge.map(|point| self.screen([point.x, point.y], rect)),
                    Stroke::new(2., BLUE),
                );
            }
            let p = self.screen(drag.draft_pivot, rect);
            if !drag.centre_only && drag.shear.is_none() {
                painter.text(
                    p + Vec2::new(12., -12.),
                    egui::Align2::LEFT_BOTTOM,
                    format!("{:.1}°", drag.angle.to_degrees()),
                    egui::FontId::proportional(12.),
                    ORANGE,
                );
            }
            paint_centre(painter, p, ORANGE);
            return Some(egui::CursorIcon::Grabbing);
        }
        if !self.rotation_handles.enabled {
            return None;
        }
        let context = self.rotation_context()?;
        let targets = self.visible_rotation_targets(&context, rect);
        let hovered = pointer.and_then(|pos| rotation_target_at(&targets, rect, pos));
        for (position, target) in targets {
            let opacity = if hovered == Some(target) { 1. } else { 0.6 };
            match target {
                RotationTarget::Pivot => {
                    paint_centre(painter, position, BLUE.gamma_multiply(opacity))
                }
                RotationTarget::Corner(index) => {
                    paint_rotation_corner(painter, position, index, opacity)
                }
                RotationTarget::Shear { axis, .. } => {
                    let direction = if axis == 0 { Vec2::X } else { Vec2::Y };
                    let color = if context.linked_output {
                        ui.visuals().weak_text_color()
                    } else {
                        BLUE
                    };
                    super::scale_handles::paint_transform_arrow(
                        painter, position, direction, color, opacity,
                    );
                }
            }
        }
        hovered.map(|target| match target {
            RotationTarget::Shear { .. } if context.linked_output => egui::CursorIcon::NotAllowed,
            _ => egui::CursorIcon::Grab,
        })
    }
}
fn paint_rotation_corner(painter: &egui::Painter, position: Pos2, index: usize, opacity: f32) {
    let sx = if index.is_multiple_of(2) { -1. } else { 1. };
    let sy = if index < 2 { -1. } else { 1. };
    let points: Vec<_> = (0..=12)
        .map(|step| {
            let t = step as f32 / 12. * std::f32::consts::FRAC_PI_2;
            position + Vec2::new(sx * (t.cos() * 9. - 4.5), sy * (t.sin() * 9. - 4.5))
        })
        .collect();
    let first = points[0];
    let last = points[12];
    let heads = [
        [first, first + Vec2::new(-sx * 3., sy * 4.)],
        [first, first + Vec2::new(sx * 3., sy * 4.)],
        [last, last + Vec2::new(sx * 4., -sy * 3.)],
        [last, last + Vec2::new(sx * 4., sy * 3.)],
    ];
    let stroke = Stroke::new(1.25, BLUE.gamma_multiply(opacity));
    painter.add(egui::Shape::line(
        points.clone(),
        Stroke::new(2.5, Color32::WHITE.gamma_multiply(opacity * 0.8)),
    ));
    painter.add(egui::Shape::line(points, stroke));
    for line in heads {
        painter.line_segment(line, stroke);
    }
}

fn paint_centre(painter: &egui::Painter, p: Pos2, color: Color32) {
    let stroke = Stroke::new(1.2, color);
    painter.circle_stroke(p, 5., stroke);
    painter.line_segment([p - Vec2::new(8., 0.), p + Vec2::new(8., 0.)], stroke);
    painter.line_segment([p - Vec2::new(0., 8.), p + Vec2::new(0., 8.)], stroke);
}

#[cfg(test)]
mod tests {
    mod event_order;
    use super::*;
    fn setup() -> (Studio, Rect, Pos2, Pos2) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [40., 50.], [60., 30.]);
        app.select_single(Some(id));
        app.zoom = 2.;
        app.offset = Vec2::ZERO;
        app.snap = false;
        app.rotation_handles.enabled = true;
        let rect = Rect::from_min_size(Pos2::new(0., 0.), Vec2::new(800., 600.));
        let c = app.rotation_context().unwrap();
        let start = app.rotation_corner_handles(c.bounds, rect)[0];
        let p = app.screen(c.pivot, rect);
        let delta = start - p;
        let end = p + Vec2::new(-delta.y, delta.x);
        (app, rect, start, end)
    }
    fn button(pos: Pos2, pressed: bool) -> egui::Event {
        button_with_control(pos, pressed, false)
    }
    fn button_with_control(pos: Pos2, pressed: bool, control: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: if control {
                super::super::snap_modifier::primary_test_modifiers()
            } else {
                egui::Modifiers::NONE
            },
        }
    }

    #[test]
    fn rotation_cursor_and_press_choose_the_nearest_visible_handle() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app.doc.add(
            "Tiny rectangle",
            Geometry::Rectangle,
            [40., 50.],
            [0.1, 0.1],
        );
        app.select_single(Some(id));
        app.zoom = 2.;
        app.offset = Vec2::ZERO;
        app.fit = false;
        app.snap = false;
        app.rotation_handles.enabled = true;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
        let rect = super::super::canvas_rulers::content_rect(
            screen,
            app.preferences.display.rulers_visible,
        );
        let context = app.rotation_context().unwrap();
        let side = app.shear_handles(context.bounds, rect).next().unwrap().0;
        let corner = app.rotation_corner_handles(context.bounds, rect)[0];
        let outside = corner - Vec2::splat(7.);
        let overlap = side + Vec2::new(0., 5.);
        assert!(app.screen(context.pivot, rect).distance(overlap) < 9.);
        let render = |app: &mut Studio, events, time| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| app.canvas(ctx),
            )
        };
        assert_eq!(
            render(&mut app, vec![egui::Event::PointerMoved(outside)], 1.)
                .platform_output
                .cursor_icon,
            egui::CursorIcon::Default
        );
        assert_eq!(
            render(&mut app, vec![egui::Event::PointerMoved(overlap)], 2.)
                .platform_output
                .cursor_icon,
            egui::CursorIcon::Grab
        );
        let _ = render(&mut app, vec![button(overlap, true)], 3.);
        assert_eq!(
            app.rotation_handles
                .drag
                .take()
                .unwrap()
                .shear
                .unwrap()
                .axis,
            0
        );

        app.offset.y += rect.top() - side.y - 1.;
        let center_outside = app.shear_handles(context.bounds, rect).next().unwrap().0;
        let just_inside = center_outside + Vec2::new(0., 3.);
        assert!(rect.contains(just_inside) && !rect.contains(center_outside));
        assert!(!app.rotation_handle_event(&button(just_inside, true), rect, true, false));
    }

    #[test]
    fn shear_keeps_opposite_edge_and_commits_once_without_opening_editor() {
        let (mut app, rect, _, _) = setup();
        let before = app.doc.clone();
        let bounds = app.doc.objects[0].bounds();
        for (axis, opposite, extent) in [
            (0, bounds.y1, -bounds.height()),
            (1, bounds.x0, bounds.width()),
        ] {
            let mut draft = ShearDraft {
                axis,
                opposite,
                extent,
                press_position: Pos2::ZERO,
                start: [0., 0.],
                factor: 0.,
            };
            let mut point = [0., 0.];
            point[axis] = 10.;
            draft.update(point);
            let transform = draft.transform().unwrap();
            let fixed = if axis == 0 {
                Point::new(65., opposite)
            } else {
                Point::new(opposite, 65.)
            };
            assert!((transform * fixed).distance(fixed) < 1e-10);
        }
        let start = app.shear_handles(bounds, rect).next().unwrap().0;
        assert!(app.rotation_handle_event(&button(start, true), rect, true, false));
        let end = start + Vec2::new(20., 0.);
        assert!(app.rotation_handle_event(&egui::Event::PointerMoved(end), rect, true, false,));
        assert_eq!(app.doc, before);
        assert!(app.rotation_handle_event(&button(end, false), rect, true, false));
        assert_eq!(app.history.undo.len(), 1);
        assert!(app.effect_editor.is_none());
        assert_eq!(app.doc.objects[0].geometry, before.objects[0].geometry);
        assert!(app.rotation_handles.drag.is_none());
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn selector_mode_waits_for_double_click_window_and_rejects_stale_context() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [40., 50.], [60., 30.]);
        app.select_single(Some(id));
        let _ = ctx.run(
            egui::RawInput {
                time: Some(1.),
                ..Default::default()
            },
            |ctx| {
                app.rotation_handles.body_click = true;
                app.queue_selector_click(ctx);
                app.advance_selector_click(ctx);
                assert!(!app.rotation_handles.enabled);
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                time: Some(2.),
                ..Default::default()
            },
            |ctx| app.advance_selector_click(ctx),
        );
        assert!(app.rotation_handles.enabled);
        let _ = ctx.run(
            egui::RawInput {
                time: Some(3.),
                ..Default::default()
            },
            |ctx| {
                app.rotation_handles.body_click = true;
                app.queue_selector_click(ctx);
                app.cancel_selector_click();
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                time: Some(4.),
                ..Default::default()
            },
            |ctx| app.advance_selector_click(ctx),
        );
        assert!(app.rotation_handles.enabled);
        let _ = ctx.run(
            egui::RawInput {
                time: Some(5.),
                ..Default::default()
            },
            |ctx| {
                app.rotation_handles.body_click = true;
                app.queue_selector_click(ctx);
                app.revision += 1;
            },
        );
        let _ = ctx.run(
            egui::RawInput {
                time: Some(6.),
                ..Default::default()
            },
            |ctx| app.advance_selector_click(ctx),
        );
        assert!(app.rotation_handles.enabled);
        assert!(app.rotation_handles.pending_mode.is_none());
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn scale_mode_has_no_rotation_target_or_centre_capture() {
        let (mut app, rect, start, _) = setup();
        app.rotation_handles.enabled = false;
        let context = app.rotation_context().unwrap();
        let pivot = app.screen(context.pivot, rect);
        let before = app.doc.clone();
        assert!(!app.rotation_handle_event(&button(pivot, true), rect, true, false));
        assert!(!app.rotation_handle_event(&button(start, true), rect, true, false));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn canvas_dispatches_coalesced_rotation_events_without_starting_resize() {
        let (mut app, rect, start, end) = setup();
        let shift =
            super::super::canvas_rulers::content_rect(rect, app.preferences.display.rulers_visible)
                .min
                - rect.min;
        let start = start + shift;
        let end = end + shift;
        app.fit = false;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let raw = |events, time| egui::RawInput {
            events,
            time: Some(time),
            screen_rect: Some(rect),
            ..Default::default()
        };
        let _ = ctx.run(raw(vec![egui::Event::PointerMoved(start)], 1.), |ctx| {
            app.canvas(ctx)
        });
        let before = app.doc.clone();
        let _ = ctx.run(
            raw(
                vec![
                    button(start, true),
                    egui::Event::PointerMoved(end),
                    button(end, false),
                ],
                2.,
            ),
            |ctx| app.canvas(ctx),
        );
        assert!(app.drag.is_none());
        assert!(app.rotation_handles.drag.is_none());
        assert_eq!(app.history.undo.len(), 1);
        assert!((app.doc.objects[0].bounds().width() - 30.).abs() < 1e-6);
        app.undo_action();
        assert_eq!(app.doc, before);
    }
    #[test]
    fn ordered_drag_is_preview_only_until_release_and_has_one_undo() {
        let (mut app, rect, start, end) = setup();
        let before = app.doc.clone();
        assert!(app.rotation_handle_event(&button(start, true), rect, true, false));
        assert!(app.rotation_handle_event(&egui::Event::PointerMoved(end), rect, true, false,));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.rotation_handle_event(&button(end, false), rect, true, false));
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.doc.objects[0].geometry, before.objects[0].geometry);
        assert!((app.doc.objects[0].bounds().width() - 30.).abs() < 1e-7);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert!((app.doc.objects[0].bounds().width() - 30.).abs() < 1e-7);
    }
    #[test]
    fn cancellation_and_stale_camera_never_commit_delayed_release() {
        for cancel in [
            egui::Event::PointerGone,
            egui::Event::WindowFocused(false),
            egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: Pos2::ZERO,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ] {
            let (mut app, rect, start, end) = setup();
            let before = app.doc.clone();
            assert!(app.rotation_handle_event(&button(start, true), rect, true, false));
            app.rotation_handle_event(&egui::Event::PointerMoved(end), rect, true, false);
            assert!(app.rotation_handle_event(&cancel, rect, false, false));
            assert!(!app.rotation_handle_event(&button(end, false), rect, true, false));
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
        let (mut app, rect, start, end) = setup();
        let before = app.doc.clone();
        app.rotation_handle_event(&button(start, true), rect, true, false);
        app.zoom = 3.;
        assert!(!app.rotation_handle_event(&button(end, false), rect, true, false));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn footer_growth_preserves_rotation_and_a_moved_canvas_origin_cancels() {
        for moved in [false, true] {
            let (mut app, rect, start, end) = setup();
            let before = app.doc.clone();
            let mut after = Rect::from_min_max(rect.min, rect.max - Vec2::new(0., 32.));
            if moved {
                after = after.translate(Vec2::new(0., 10.));
            }
            assert!(app.rotation_handle_event(&button(start, true), rect, true, false));
            assert_eq!(
                app.rotation_handle_event(&button(end, false), after, true, false),
                !moved
            );
            if !moved {
                let matrix = app.doc.objects[0].placement.matrix;
                assert!((matrix[1].atan2(matrix[0]).abs().to_degrees() - 90.).abs() < 1e-7);
                assert_eq!(app.history.undo.len(), 1);
                app.undo_action();
            }
            assert_eq!(app.doc, before);
        }
    }
    #[test]
    fn pivot_drag_is_transient_and_uses_page_coordinates() {
        let (mut app, rect, _, _) = setup();
        let before = app.doc.clone();
        let c = app.rotation_context().unwrap();
        let start = app.screen(c.pivot, rect);
        let end = start + Vec2::new(20., -10.);
        app.rotation_handle_event(&button(start, true), rect, true, false);
        app.rotation_handle_event(&egui::Event::PointerMoved(end), rect, true, false);
        assert_eq!(app.rotation_pivot.point(c.pivot), c.pivot);
        app.rotation_handle_event(&button(end, false), rect, true, false);
        let p = app.rotation_context().unwrap().pivot;
        assert!((p[0] - c.pivot[0] - 10.).abs() < 1e-6);
        assert!((p[1] - c.pivot[1] + 5.).abs() < 1e-6);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn pivot_control_inverts_configured_snap_on_move_and_release() {
        for (configured, control) in [(true, false), (true, true), (false, false), (false, true)] {
            let (mut app, rect, _, _) = setup();
            app.doc.snapping.grid = true;
            app.doc.snapping.grid_step_mm = 10.;
            let context = app.rotation_context().unwrap();
            let start = app.screen(context.pivot, rect);
            assert!(app.rotation_handle_event(&button(start, true), rect, true, false));
            app.snap = configured;
            app.doc.snapping.enabled = configured;
            let raw = app.screen([77.4, 62.6], rect);
            let raw_point = app.world(raw, rect);
            assert!(app.rotation_handle_event(
                &egui::Event::PointerMoved(raw),
                rect,
                true,
                control,
            ));
            let expected = if configured ^ control {
                [80., 60.]
            } else {
                raw_point
            };
            assert_eq!(
                app.rotation_handles.drag.as_ref().unwrap().draft_pivot,
                expected
            );
            if configured ^ control {
                assert_eq!(
                    app.snap_feedback.unwrap().point,
                    Point::new(expected[0], expected[1])
                );
            } else {
                assert!(app.snap_feedback.is_none());
            }
            assert!(app.rotation_handle_event(
                &button_with_control(raw, false, control),
                rect,
                true,
                !control,
            ));
            assert_eq!(app.rotation_context().unwrap().pivot, expected);
            assert_eq!(app.snap, configured);
            assert!(app.history.undo.is_empty());
            assert!(app.snap_feedback.is_none());
        }
    }

    #[test]
    fn shear_control_inverts_configured_snap_on_move_and_release() {
        for (configured, control) in [(true, false), (true, true), (false, false), (false, true)] {
            let (mut app, rect, _, _) = setup();
            app.doc.snapping.grid = true;
            app.doc.snapping.grid_step_mm = 10.;
            let bounds = app.doc.objects[0].bounds();
            let start = app.shear_handles(bounds, rect).next().unwrap().0;
            assert!(app.rotation_handle_event(&button(start, true), rect, true, false));
            app.snap = configured;
            app.doc.snapping.enabled = configured;
            let raw = app.screen([83.4, 44.], rect);
            let raw_point = app.world(raw, rect);
            assert!(app.rotation_handle_event(
                &egui::Event::PointerMoved(raw),
                rect,
                true,
                control,
            ));
            let expected_point = if configured ^ control {
                [80., 40.]
            } else {
                raw_point
            };
            let draft = app.rotation_handles.drag.as_ref().unwrap().shear.unwrap();
            let expected_factor =
                (expected_point[draft.axis] - draft.start[draft.axis]) / draft.extent;
            assert!((draft.factor - expected_factor).abs() < 1e-10);
            let mut accepted = draft.start;
            accepted[draft.axis] = expected_point[draft.axis];
            if configured ^ control {
                assert_eq!(
                    app.snap_feedback.unwrap().point,
                    Point::new(accepted[0], accepted[1])
                );
            } else {
                assert!(app.snap_feedback.is_none());
            }
            assert!(app.rotation_handle_event(
                &button_with_control(raw, false, control),
                rect,
                true,
                !control,
            ));
            let expected = if draft.axis == 0 {
                [
                    1.,
                    0.,
                    expected_factor,
                    1.,
                    -expected_factor * draft.opposite,
                    0.,
                ]
            } else {
                [
                    1.,
                    expected_factor,
                    0.,
                    1.,
                    0.,
                    -expected_factor * draft.opposite,
                ]
            };
            assert_eq!(app.doc.objects[0].placement.matrix, expected);
            assert_eq!(app.snap, configured);
            assert_eq!(app.history.undo.len(), 1);
            assert!(app.snap_feedback.is_none());
        }
    }

    #[test]
    fn shear_returns_to_the_press_position_with_snap_inverted() {
        let (mut app, rect, _, _) = setup();
        app.snap = true;
        app.doc.snapping.grid = true;
        app.doc.snapping.grid_step_mm = 10.;
        let before = app.doc.clone();
        let bounds = app.doc.objects[0].bounds();
        let start = app.shear_handles(bounds, rect).next().unwrap().0 + Vec2::new(5., 0.);
        let configured_start = app.snap_point(app.world(start, rect));
        assert_ne!(configured_start[0], app.world(start, rect)[0]);
        assert!(app.rotation_handle_event(
            &button_with_control(start, true, true),
            rect,
            true,
            true
        ));
        assert_eq!(
            app.rotation_handles
                .drag
                .as_ref()
                .unwrap()
                .shear
                .unwrap()
                .start,
            configured_start
        );
        for (point, unchanged) in [
            (start, true),
            (start + Vec2::new(30., 0.), false),
            (start, true),
        ] {
            assert!(app.rotation_handle_event(&egui::Event::PointerMoved(point), rect, true, true));
            let draft = app.rotation_handles.drag.as_ref().unwrap().shear.unwrap();
            assert_eq!(draft.factor == 0., unchanged);
        }
        assert!(app.snap_feedback.is_none());
        assert!(app.rotation_handle_event(
            &button_with_control(start, false, true),
            rect,
            true,
            false
        ));
        assert_eq!(app.doc, before);
        assert!(app.snap && app.history.undo.is_empty());
    }

    #[test]
    fn rotation_preview_release_steps_and_single_undo_340() {
        for step in [5, 10, 15, 30] {
            let (mut app, rect, start, _) = setup();
            app.snap = true;
            app.doc.snapping.rotation_angles = true;
            app.doc.snapping.rotation_step_degrees = step;
            let before = app.doc.clone();
            let pivot = app.rotation_context().unwrap().pivot;
            let start_world = app.world(start, rect);
            let raw = kurbo::Affine::rotate_about(
                (f64::from(step) * 1.3).to_radians(),
                Point::new(pivot[0], pivot[1]),
            ) * Point::new(start_world[0], start_world[1]);
            let end = app.screen([raw.x, raw.y], rect);
            assert!(app.rotation_handle_event(&button(start, true), rect, true, false));
            assert!(app.rotation_handle_event(&egui::Event::PointerMoved(end), rect, true, false));
            assert!(
                (app.rotation_handles
                    .drag
                    .as_ref()
                    .unwrap()
                    .angle
                    .to_degrees()
                    - f64::from(step))
                .abs()
                    < 1e-10
            );
            assert_eq!(app.doc, before);
            assert!(app.snap_feedback.is_some());
            assert!(app.rotation_handle_event(&button(end, false), rect, true, false));
            assert_eq!(app.history.undo.len(), 1);
            let after = app.doc.clone();
            let matrix = app.doc.objects[0].placement.matrix;
            assert!((matrix[1].atan2(matrix[0]).to_degrees() - f64::from(step)).abs() < 1e-10);
            assert_eq!(app.doc.objects[0].geometry, before.objects[0].geometry);
            app.undo_action();
            assert_eq!(app.doc, before);
            app.redo_action();
            assert_eq!(app.doc, after);
        }
    }

    #[test]
    fn real_edge_alignment_commits_the_preview_angle_340() {
        let (mut app, rect, start, _) = setup();
        app.snap = true;
        app.doc.snapping.rotation_alignment = true;
        let target = app.doc.add(
            "Angled target",
            Geometry::Path {
                ops: vec![
                    crate::geometry::Op::M([0., 0.]),
                    crate::geometry::Op::L([1., 0.]),
                ],
            },
            [140., 50.],
            [40., 1.],
        );
        app.doc
            .objects
            .iter_mut()
            .find(|object| object.id == target)
            .unwrap()
            .placement = crate::placement::AffinePlacement::identity()
            .rotate_about_world(20f64.to_radians(), Point::ORIGIN)
            .unwrap();
        let target_before = app
            .doc
            .objects
            .iter()
            .find(|object| object.id == target)
            .unwrap()
            .clone();
        let pivot = app.rotation_context().unwrap().pivot;
        let begin = app.world(start, rect);
        let raw = kurbo::Affine::rotate_about(19f64.to_radians(), Point::new(pivot[0], pivot[1]))
            * Point::new(begin[0], begin[1]);
        let end = app.screen([raw.x, raw.y], rect);
        assert!(app.rotation_handle_event(&button(start, true), rect, true, false));
        assert!(app.rotation_handle_event(&egui::Event::PointerMoved(end), rect, true, false));
        assert!(
            (app.rotation_handles
                .drag
                .as_ref()
                .unwrap()
                .angle
                .to_degrees()
                - 20.)
                .abs()
                < 1e-8
        );
        assert!(app
            .rotation_handles
            .drag
            .as_ref()
            .unwrap()
            .snap_edge
            .is_some());
        assert!(app.rotation_handle_event(&button(end, false), rect, true, false));
        let matrix = app.doc.objects[0].placement.matrix;
        assert!((matrix[1].atan2(matrix[0]).to_degrees() - 20.).abs() < 1e-8);
        assert_eq!(
            *app.doc
                .objects
                .iter()
                .find(|object| object.id == target)
                .unwrap(),
            target_before
        );
        assert_eq!(app.history.undo.len(), 1);
    }

    #[test]
    fn release_control_recomputes_rotation_and_cancel_keeps_source_340() {
        let (mut app, rect, start, _) = setup();
        app.snap = true;
        app.doc.snapping.rotation_angles = true;
        let pivot = app.rotation_context().unwrap().pivot;
        let begin = app.world(start, rect);
        let raw = kurbo::Affine::rotate_about(17f64.to_radians(), Point::new(pivot[0], pivot[1]))
            * Point::new(begin[0], begin[1]);
        let end = app.screen([raw.x, raw.y], rect);
        assert!(app.rotation_handle_event(&button(start, true), rect, true, false));
        let ctx = egui::Context::default();
        assert_eq!(
            app.canvas_guidance_keys(&ctx),
            [Some("status.rotate"), Some("status.snap_override_hint")]
        );
        assert!(app.rotation_handle_event(&egui::Event::PointerMoved(end), rect, true, false));
        assert!(app.rotation_handle_event(
            &button_with_control(end, false, true),
            rect,
            true,
            false
        ));
        let matrix = app.doc.objects[0].placement.matrix;
        assert!((matrix[1].atan2(matrix[0]).to_degrees() - 17.).abs() < 1e-4);
        app.undo_action();
        let before = app.doc.clone();
        assert!(app.rotation_handle_event(&button(start, true), rect, true, false));
        assert!(app.rotation_handle_event(&egui::Event::PointerMoved(end), rect, true, false));
        assert!(app.rotation_handle_event(&egui::Event::PointerGone, rect, true, false));
        assert_eq!(app.doc, before);
        assert!(app.rotation_handles.drag.is_none() && app.snap_feedback.is_none());
    }

    #[test]
    fn grid_only_rotation_hides_snap_guidance_and_ignores_control() {
        let mut placements = Vec::new();
        for control in [false, true] {
            let (mut app, rect, start, end) = setup();
            app.snap = true;
            app.doc.snapping.grid = true;
            app.doc.snapping.grid_step_mm = 100.;
            assert!(app.rotation_handle_event(&button(start, true), rect, true, false));
            let ctx = egui::Context::default();
            assert_eq!(
                app.canvas_guidance_keys(&ctx),
                [Some("status.rotate"), None]
            );
            assert!(app.rotation_handle_event(
                &egui::Event::PointerMoved(end),
                rect,
                true,
                control,
            ));
            assert!(app.snap_feedback.is_none());
            assert!(app.rotation_handle_event(
                &button_with_control(end, false, control),
                rect,
                true,
                !control,
            ));
            placements.push(app.doc.objects[0].placement);
            assert_eq!(app.history.undo.len(), 1);
        }
        assert_eq!(placements[0], placements[1]);
    }

    #[test]
    fn pivot_control_cancel_preserves_source_history_and_snap_preference() {
        let (mut app, rect, _, _) = setup();
        app.snap = false;
        app.doc.snapping.grid = true;
        let before = app.doc.clone();
        let context = app.rotation_context().unwrap();
        let start = app.screen(context.pivot, rect);
        assert!(app.rotation_handle_event(&button(start, true), rect, true, false));
        assert!(app.rotation_handle_event(
            &egui::Event::PointerMoved(start + Vec2::new(37., 19.)),
            rect,
            true,
            true,
        ));
        assert!(app.rotation_handle_event(
            &egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers {
                    ctrl: true,
                    ..Default::default()
                },
            },
            rect,
            false,
            true,
        ));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(!app.snap);
        assert!(app.rotation_handles.drag.is_none());
        assert!(app.snap_feedback.is_none());
    }
}
