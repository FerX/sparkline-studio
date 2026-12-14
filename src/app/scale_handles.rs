//! Selection-wide affine scale drafts. Editable sources mutate only on release.
use super::*;
use crate::document::ArtworkLocation;

#[derive(Default)]
pub(super) struct ScaleHandles {
    pub drag: Option<ScaleDrag>,
}
pub(super) struct ScaleDrag {
    revision: u64,
    ids: Vec<u64>,
    location: ArtworkLocation,
    canvas_origin: Pos2,
    zoom: f32,
    offset: Vec2,
    target: ScaleTarget,
    press_position: Pos2,
    start: [f64; 2],
    pivot: [f64; 2],
    locked: bool,
    factors: Option<[f64; 2]>,
    outlines: Vec<Vec<[f64; 2]>>,
}
impl ScaleDrag {
    pub(super) fn hint_key(&self) -> &'static str {
        match self.target.axes {
            [true, false] => "status.scale_width",
            [false, true] => "status.scale_height",
            _ if self.locked => "status.scale_proportional",
            _ => "status.scale_free",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
struct ScaleTarget {
    point: [f64; 2],
    opposite: [f64; 2],
    axes: [bool; 2],
}

impl ScaleTarget {
    fn direction(self) -> Vec2 {
        let [x, y] = [0, 1].map(|axis| {
            if self.axes[axis] {
                (self.point[axis] - self.opposite[axis]).signum() as f32
            } else {
                0.
            }
        });
        Vec2::new(x, y)
    }
}

fn scale_targets(bounds: kurbo::Rect) -> Vec<ScaleTarget> {
    let centre = bounds.center();
    let width = bounds.width() > 0.;
    let height = bounds.height() > 0.;
    let mut targets = Vec::new();
    if width && height {
        for (x, y, ox, oy) in [
            (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
            (bounds.x1, bounds.y0, bounds.x0, bounds.y1),
            (bounds.x0, bounds.y1, bounds.x1, bounds.y0),
            (bounds.x1, bounds.y1, bounds.x0, bounds.y0),
        ] {
            targets.push(ScaleTarget {
                point: [x, y],
                opposite: [ox, oy],
                axes: [true, true],
            });
        }
    }
    if width {
        for (x, opposite) in [(bounds.x0, bounds.x1), (bounds.x1, bounds.x0)] {
            targets.push(ScaleTarget {
                point: [x, centre.y],
                opposite: [opposite, centre.y],
                axes: [true, false],
            });
        }
    }
    if height {
        for (y, opposite) in [(bounds.y0, bounds.y1), (bounds.y1, bounds.y0)] {
            targets.push(ScaleTarget {
                point: [centre.x, y],
                opposite: [centre.x, opposite],
                axes: [false, true],
            });
        }
    }
    targets
}

fn scale_factors(
    target: ScaleTarget,
    start: [f64; 2],
    point: [f64; 2],
    locked: bool,
) -> Option<[f64; 2]> {
    let mut factors = [1., 1.];
    for axis in 0..2 {
        if target.axes[axis] {
            let extent = target.point[axis] - target.opposite[axis];
            factors[axis] = 1. + (point[axis] - start[axis]) / extent;
        }
    }
    if factors
        .iter()
        .any(|factor| !factor.is_finite() || *factor <= 0.)
    {
        return None;
    }
    if locked && target.axes == [true, true] {
        let factor = if (factors[0] - 1.).abs() >= (factors[1] - 1.).abs() {
            factors[0]
        } else {
            factors[1]
        };
        factors = [factor; 2];
    }
    Some(factors)
}

fn scale_accepted_point(target: ScaleTarget, start: [f64; 2], factors: [f64; 2]) -> [f64; 2] {
    let mut accepted = start;
    for axis in 0..2 {
        if target.axes[axis] {
            let extent = target.point[axis] - target.opposite[axis];
            accepted[axis] = start[axis] + (factors[axis] - 1.) * extent;
        }
    }
    accepted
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
    // Keep the interaction target outside the source bounds in logical pixels.
    // The world anchor remains unchanged: the detached glyph never changes scale.
    fn scale_target_screen(&self, target: ScaleTarget, rect: Rect) -> Pos2 {
        self.screen(target.point, rect) + target.direction() * 12.
    }
    fn visible_scale_targets(&self, bounds: kurbo::Rect, rect: Rect) -> Vec<ScaleTarget> {
        let mut result: Vec<ScaleTarget> = Vec::new();
        for target in scale_targets(bounds) {
            let p = self.scale_target_screen(target, rect);
            if rect.contains(p)
                && !result
                    .iter()
                    .any(|other| self.scale_target_screen(*other, rect).distance(p) < 18.)
            {
                result.push(target);
            }
        }
        result
    }
    fn scale_target_at(
        &self,
        targets: &[ScaleTarget],
        rect: Rect,
        pos: Pos2,
    ) -> Option<ScaleTarget> {
        if !rect.contains(pos) {
            return None;
        }
        targets
            .iter()
            .copied()
            .find(|target| self.scale_target_screen(*target, rect).distance_sq(pos) <= 8. * 8.)
    }
    fn scale_drag_current(&self, drag: &ScaleDrag, rect: Rect) -> bool {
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
    pub(super) fn scale_handle_event(
        &mut self,
        event: &egui::Event,
        rect: Rect,
        allow_start: bool,
        _numeric_locked: bool,
        control: bool,
    ) -> bool {
        if let Some(drag) = &self.scale_handles.drag {
            if !self.scale_drag_current(drag, rect) {
                self.scale_handles.drag = None;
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
                    button: PointerButton::Secondary,
                    pressed: true,
                    ..
                } => {
                    self.scale_handles.drag = None;
                    self.snap_feedback = None;
                    return true;
                }
                egui::Event::PointerMoved(pos) => {
                    if *pos == drag.press_position {
                        self.scale_handles.drag.as_mut().unwrap().factors = Some([1., 1.]);
                        self.snap_feedback = None;
                        self.clear_point_snap_metadata();
                        return true;
                    }
                    let raw = self.world(*pos, rect);
                    let candidate = self.snap_result_with_control(raw, control);
                    let point = candidate
                        .map(|result| [result.point.x, result.point.y])
                        .unwrap_or(raw);
                    let drag = self.scale_handles.drag.as_mut().unwrap();
                    drag.factors = scale_factors(drag.target, drag.start, point, drag.locked);
                    self.snap_feedback = drag.factors.and_then(|factors| {
                        transform_snap_feedback(
                            raw,
                            candidate,
                            scale_accepted_point(drag.target, drag.start, factors),
                        )
                    });
                    return true;
                }
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers,
                    ..
                } => {
                    let drag = self.scale_handles.drag.take().unwrap();
                    self.snap_feedback = None;
                    if *pos == drag.press_position {
                        self.clear_point_snap_metadata();
                        return true;
                    }
                    let point = self.snap_point_with_control(
                        self.world(*pos, rect),
                        super::snap_modifier::held(*modifiers),
                    );
                    if let Some(factors) =
                        scale_factors(drag.target, drag.start, point, drag.locked)
                    {
                        self.apply_artwork(crate::commands::ArtworkCommand::ScaleAbout {
                            factors,
                            pivot: drag.pivot,
                        });
                    } else {
                        self.notice = self.notice_text("transform.notice.scale_collapse");
                    }
                    return true;
                }
                _ => return false,
            }
        }
        if !allow_start || self.rotation_handles.enabled {
            return false;
        }
        let egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers,
            ..
        } = event
        else {
            return false;
        };
        let Some(context) = self.rotation_context() else {
            return false;
        };
        let targets = self.visible_scale_targets(context.bounds, rect);
        let Some(target) = self.scale_target_at(&targets, rect, *pos) else {
            return false;
        };
        self.cancel_selector_click();
        if context.linked_output {
            self.notice = self.notice_text("transform.notice.linked");
            return true;
        }
        let mut outlines = Vec::new();
        let mut count = 0usize;
        let selected: std::collections::HashSet<_> = context.ids.iter().copied().collect();
        for object in self
            .doc
            .objects
            .iter()
            .filter(|object| selected.contains(&object.id))
        {
            let mut line = Vec::new();
            kurbo::flatten(
                object.path().elements().iter().copied(),
                0.2 / f64::from(self.zoom),
                |element| {
                    if count > 250_000 {
                        return;
                    }
                    match element {
                        kurbo::PathEl::MoveTo(point) => {
                            if !line.is_empty() {
                                outlines.push(std::mem::take(&mut line));
                            }
                            line.push([point.x, point.y]);
                            count += 1;
                        }
                        kurbo::PathEl::LineTo(point) => {
                            line.push([point.x, point.y]);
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
                self.notice = self.notice_text("transform.notice.scale_budget");
                return true;
            }
        }
        self.scale_handles.drag = Some(ScaleDrag {
            revision: self.revision,
            ids: context.ids.to_vec(),
            location: context.location,
            canvas_origin: rect.min,
            zoom: self.zoom,
            offset: self.offset,
            target,
            press_position: *pos,
            start: self.snap_point(self.world(*pos, rect)),
            pivot: target.opposite,
            // Pointer handle roles are independent of the numeric W/H aspect lock.
            locked: target.axes == [true, true] && !modifiers.shift,
            factors: Some([1., 1.]),
            outlines,
        });
        self.snap_feedback = None;
        true
    }
    pub(super) fn paint_scale_handles(
        &mut self,
        ui: &egui::Ui,
        painter: &egui::Painter,
        rect: Rect,
        pointer: Option<Pos2>,
    ) -> Option<egui::CursorIcon> {
        if self
            .scale_handles
            .drag
            .as_ref()
            .is_some_and(|drag| !self.scale_drag_current(drag, rect))
        {
            self.scale_handles.drag = None;
            self.snap_feedback = None;
        }
        if let Some(drag) = &self.scale_handles.drag {
            if let Some(factors) = drag.factors {
                let transform = crate::commands::scale_about_transform(factors, drag.pivot);
                if let Ok(transform) = transform {
                    for line in &drag.outlines {
                        let points: Vec<_> = line
                            .iter()
                            .map(|point| {
                                let point = transform.map_point(Point::new(point[0], point[1]));
                                self.screen([point.x, point.y], rect)
                            })
                            .collect();
                        if points.len() > 1 {
                            painter.add(egui::Shape::line(points, Stroke::new(1.5, ORANGE)));
                        }
                    }
                }
            }
            return Some(egui::CursorIcon::Grabbing);
        }
        if self.rotation_handles.enabled {
            return None;
        }
        let context = self.rotation_context()?;
        let enabled = !context.linked_output;
        let color = if enabled {
            BLUE
        } else {
            ui.visuals().weak_text_color()
        };
        let targets = self.visible_scale_targets(context.bounds, rect);
        let hovered = pointer.and_then(|pos| self.scale_target_at(&targets, rect, pos));
        for target in targets {
            let opacity = if hovered == Some(target) { 1. } else { 0.6 };
            paint_transform_arrow(
                painter,
                self.scale_target_screen(target, rect),
                target.direction().normalized(),
                color,
                opacity,
            );
        }
        hovered.map(|target| {
            if !enabled {
                return egui::CursorIcon::NotAllowed;
            }
            let direction = target.direction();
            match target.axes {
                [true, false] => egui::CursorIcon::ResizeHorizontal,
                [false, true] => egui::CursorIcon::ResizeVertical,
                _ if direction.x * direction.y > 0. => egui::CursorIcon::ResizeNwSe,
                _ => egui::CursorIcon::ResizeNeSw,
            }
        })
    }
}

pub(super) fn paint_transform_arrow(
    painter: &egui::Painter,
    center: Pos2,
    direction: Vec2,
    color: Color32,
    opacity: f32,
) {
    let normal = Vec2::new(-direction.y, direction.x);
    let start = center - direction * 6.;
    let end = center + direction * 6.;
    for segment in [
        [start, end],
        [start, start + direction * 4. + normal * 3.],
        [start, start + direction * 4. - normal * 3.],
        [end, end - direction * 4. + normal * 3.],
        [end, end - direction * 4. - normal * 3.],
    ] {
        painter.line_segment(
            segment,
            Stroke::new(2.5, Color32::WHITE.gamma_multiply(opacity * 0.8)),
        );
        painter.line_segment(segment, Stroke::new(1.25, color.gamma_multiply(opacity)));
    }
}

#[cfg(test)]
mod tests {
    mod side_policy_tests;
    use super::*;
    fn setup() -> (Studio, Rect) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [40., 50.], [60., 30.]);
        app.select_single(Some(id));
        app.zoom = 2.;
        app.offset = Vec2::ZERO;
        app.snap = false;
        app.fit = false;
        (app, Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.)))
    }
    fn button(pos: Pos2, pressed: bool) -> egui::Event {
        button_with_control(pos, pressed, false)
    }
    fn button_with_control(pos: Pos2, pressed: bool, control: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: if control {
                super::super::snap_modifier::primary_test_modifiers()
            } else {
                egui::Modifiers::NONE
            },
        }
    }
    fn corner(app: &mut Studio, rect: Rect) -> Pos2 {
        let context = app.rotation_context().unwrap();
        app.scale_target_screen(scale_targets(context.bounds)[3], rect)
    }
    #[test]
    fn all_eight_handles_and_flat_tiny_targets_have_unambiguous_hits() {
        let (app, rect) = setup();
        assert_eq!(
            app.visible_scale_targets(kurbo::Rect::new(40., 50., 100., 80.), rect)
                .len(),
            8
        );
        let flat = scale_targets(kurbo::Rect::new(10., 20., 80., 20.));
        assert_eq!(flat.len(), 2);
        assert!(flat.iter().all(|target| target.axes == [true, false]));
        assert!(scale_targets(kurbo::Rect::new(10., 20., 10., 20.)).is_empty());
        let tiny = app.visible_scale_targets(kurbo::Rect::new(40., 50., 40.1, 50.1), rect);
        assert!(tiny.len() >= 4);
    }
    #[test]
    fn detached_targets_keep_screen_spacing_and_world_anchor_at_every_zoom() {
        let (mut app, rect) = setup();
        let target = scale_targets(kurbo::Rect::new(40., 50., 100., 80.))[3];
        for zoom in [0.25, 1., 4., 20.] {
            app.zoom = zoom;
            let anchor = app.screen(target.point, rect);
            let hit = app.scale_target_screen(target, rect);
            assert_eq!(hit - anchor, Vec2::splat(12.));
            let start = app.world(hit, rect);
            assert_eq!(scale_factors(target, start, start, false), Some([1., 1.]));
            let end = [start[0] + 30., start[1] + 15.];
            assert_eq!(scale_factors(target, start, end, false), Some([1.5, 1.5]));
        }
    }
    #[test]
    fn corner_preview_is_transient_and_release_has_one_undo() {
        let (mut app, rect) = setup();
        let before = app.doc.clone();
        let start = corner(&mut app, rect);
        let end = start + Vec2::new(60., 30.);
        assert!(app.scale_handle_event(&button(start, true), rect, true, false, false));
        assert_eq!(
            app.scale_handles.drag.as_ref().unwrap().hint_key(),
            "status.scale_proportional"
        );
        assert!(app.scale_handle_event(&egui::Event::PointerMoved(end), rect, true, false, false,));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.scale_handle_event(&button(end, false), rect, true, false, false));
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.doc.objects[0].geometry, before.objects[0].geometry);
        let b = app.doc.objects[0].bounds();
        assert!((b.width() - 90.).abs() < 1e-8);
        assert!((b.height() - 45.).abs() < 1e-8);
        assert_eq!([b.x0, b.y0], [40., 50.]);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert!((app.doc.objects[0].bounds().width() - 90.).abs() < 1e-8);
    }

    #[test]
    fn footer_growth_preserves_a_scale_drag_with_the_same_camera() {
        let (mut app, rect) = setup();
        let before = app.doc.clone();
        let press = corner(&mut app, rect);
        let release = press + Vec2::new(60., 30.);
        let shorter = Rect::from_min_max(rect.min, rect.max - Vec2::new(0., 32.));
        assert!(app.scale_handle_event(&button(press, true), rect, true, false, false));
        assert!(app.scale_handle_event(&button(release, false), shorter, true, false, false));
        assert_eq!(
            app.doc.objects[0].bounds().size(),
            kurbo::Size::new(90., 45.)
        );
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn scale_guidance_reports_captured_corner_or_side_and_clears_on_escape() {
        let ctx = egui::Context::default();
        for (index, shift, expected) in [
            (3, false, "status.scale_proportional"),
            (3, true, "status.scale_free"),
            (5, true, "status.scale_width"),
            (7, false, "status.scale_height"),
        ] {
            let (mut app, rect) = setup();
            let before = app.doc.clone();
            let target = scale_targets(app.rotation_context().unwrap().bounds)[index];
            let pos = app.scale_target_screen(target, rect);
            let start = egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: if shift {
                    egui::Modifiers::SHIFT
                } else {
                    egui::Modifiers::NONE
                },
            };
            assert!(app.scale_handle_event(&start, rect, true, false, false));
            assert_eq!(app.canvas_guidance_keys(&ctx)[0], Some(expected));
            let _ = ctx.run(
                egui::RawInput {
                    modifiers: if shift {
                        egui::Modifiers::NONE
                    } else {
                        egui::Modifiers::SHIFT
                    },
                    ..Default::default()
                },
                |ctx| {
                    assert_eq!(app.canvas_guidance_keys(ctx)[0], Some(expected));
                },
            );
            assert!(app.scale_handle_event(
                &egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                rect,
                false,
                false,
                false
            ));
            assert_eq!(app.canvas_guidance_keys(&ctx), [None, None]);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }
    #[test]
    fn invalid_release_never_commits_last_good_preview() {
        let (mut app, rect) = setup();
        let before = app.doc.clone();
        let start = corner(&mut app, rect);
        app.scale_handle_event(&button(start, true), rect, true, false, false);
        app.scale_handle_event(
            &egui::Event::PointerMoved(start + Vec2::splat(20.)),
            rect,
            true,
            false,
            false,
        );
        let invalid = app.screen([30., 40.], rect);
        app.scale_handle_event(&button(invalid, false), rect, true, false, false);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(
            app.notice,
            app.notice_text("transform.notice.scale_collapse")
        );
    }
    #[test]
    fn side_factors_ignore_numeric_lock_and_keep_the_fixed_opposite_midpoint() {
        let bounds = kurbo::Rect::new(40., 50., 100., 80.);
        let target = scale_targets(bounds)
            .into_iter()
            .find(|t| t.point == [100., 65.])
            .unwrap();
        assert_eq!(
            scale_factors(target, target.point, [130., 65.], false),
            Some([1.5, 1.])
        );
        assert_eq!(
            scale_factors(target, target.point, [130., 65.], true),
            Some([1.5, 1.])
        );
        assert_eq!(target.opposite, [40., 65.]);
    }
    #[test]
    fn cancel_camera_context_and_selection_changes_cannot_publish() {
        for mutation in 0..11 {
            let (mut app, rect) = setup();
            let before = app.doc.clone();
            let start = corner(&mut app, rect);
            assert!(app.scale_handle_event(&button(start, true), rect, true, false, false));
            match mutation {
                0 => {
                    app.scale_handle_event(&egui::Event::PointerGone, rect, false, false, false);
                }
                1 => {
                    app.scale_handle_event(
                        &egui::Event::WindowFocused(false),
                        rect,
                        false,
                        false,
                        false,
                    );
                }
                2 => app.zoom = 3.,
                3 => app.offset = Vec2::splat(10.),
                4 => app.revision += 1,
                5 => app.select_single(None),
                6 => app.tool = Tool::Pan,
                7 => app.pending = Some("new".into()),
                8 => app.open_settings_editor(),
                9 => app.open_feedback(),
                _ => {
                    let temp = tempfile::tempdir().unwrap();
                    app.project_io.request_project(
                        temp.path().join("fixture.lbrn"),
                        app.revision,
                        app.project_epoch,
                        project_io::OpenPurpose::User,
                    );
                    assert!(app.project_io.is_busy());
                }
            }
            app.scale_handle_event(
                &button(start + Vec2::splat(20.), false),
                rect,
                true,
                false,
                false,
            );
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert!(app.scale_handles.drag.is_none());
        }
    }
    #[test]
    fn mixed_group_scale_preserves_membership_sources_and_relative_positions() {
        let (mut app, rect) = setup();
        let ellipse = app
            .doc
            .add("Ellipse", Geometry::Ellipse, [110., 60.], [20., 10.]);
        let path = app.doc.add(
            "Path",
            Geometry::Path {
                ops: vec![
                    crate::document::Op::M([0., 0.]),
                    crate::document::Op::C([0.3, 0.3], [0.7, 1.], [1., 0.]),
                ],
            },
            [150., 60.],
            [30., 15.],
        );
        let image = app.doc.add(
            "Image",
            Geometry::Image {
                width: 1,
                height: 1,
                rgba: Arc::new(vec![255, 30, 70, 255]),
            },
            [100., 100.],
            [10., 10.],
        );
        let ids = vec![app.doc.objects[0].id, ellipse, path, image];
        app.doc
            .create_group(app.editing_location(), "Mixed", &ids)
            .unwrap();
        app.select_hit(Some(ellipse), false);
        let before = app.doc.clone();
        let context = app.rotation_context().unwrap();
        let start = corner(&mut app, rect);
        let end = start
            + Vec2::new(
                (context.bounds.width() * 2.) as f32,
                (context.bounds.height() * 2.) as f32,
            );
        app.scale_handle_event(&button(start, true), rect, true, true, false);
        app.scale_handle_event(&button(end, false), rect, true, true, false);
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.doc.groups, before.groups);
        for (old, new) in before.objects.iter().zip(&app.doc.objects) {
            assert_eq!(old.geometry, new.geometry);
            assert_eq!(old.content_source, new.content_source);
            assert_eq!(old.layer_id, new.layer_id);
            assert_eq!(old.location, new.location);
            assert!((new.bounds().width() - old.bounds().width() * 2.).abs() < 1e-6);
        }
        app.undo_action();
        assert_eq!(app.doc, before);
    }
    #[test]
    fn unplaced_scale_uses_document_frame_without_moving_page_or_other_artwork() {
        let (mut app, rect) = setup();
        app.doc.pages[0].origin = [-37.25, 215.125];
        let id = app.doc.objects[0].id;
        app.doc.move_objects_to_unplaced(&[id]).unwrap();
        app.activate_unplaced(app.doc.active_job).unwrap();
        app.select_single(Some(id));
        // Keep detached handles inside the synthetic viewport after the Page offset.
        let rect = Rect::from_min_size(rect.min, Vec2::new(1200., 1200.));
        let before = app.doc.clone();
        let start = corner(&mut app, rect);
        app.scale_handle_event(&button(start, true), rect, true, false, false);
        app.scale_handle_event(
            &button(start + Vec2::new(60., 30.), false),
            rect,
            true,
            false,
            false,
        );
        let bounds = app.doc.objects[0].bounds();
        let old = before.objects[0].bounds();
        assert!((bounds.x0 - old.x0).abs() < 1e-10);
        assert!((bounds.y0 - old.y0).abs() < 1e-10);
        assert!((bounds.width() - old.width() * 1.5).abs() < 1e-7);
        assert_eq!(app.doc.pages, before.pages);
        assert_eq!(app.doc.objects[0].location, before.objects[0].location);
        app.undo_action();
        assert_eq!(app.doc, before);
    }
    #[test]
    fn no_motion_and_escape_create_no_history() {
        for cancel in [false, true] {
            let (mut app, rect) = setup();
            let before = app.doc.clone();
            let start = corner(&mut app, rect);
            app.scale_handle_event(&button(start, true), rect, true, false, false);
            if cancel {
                app.scale_handle_event(
                    &egui::Event::Key {
                        key: Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                    rect,
                    false,
                    false,
                    false,
                );
            }
            app.scale_handle_event(&button(start, false), rect, true, false, false);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn scale_returns_to_the_press_position_with_snap_inverted() {
        for configured in [false, true] {
            let (mut app, rect) = setup();
            app.snap = configured;
            app.doc.snapping.grid = true;
            app.doc.snapping.grid_step_mm = 10.;
            let before = app.doc.clone();
            let start = corner(&mut app, rect);
            let configured_start = app.snap_point(app.world(start, rect));
            assert_ne!(
                configured_start,
                app.snap_point_with_control(app.world(start, rect), true)
            );
            assert!(app.scale_handle_event(
                &button_with_control(start, true, true),
                rect,
                true,
                false,
                true
            ));
            assert_eq!(
                app.scale_handles.drag.as_ref().unwrap().start,
                configured_start
            );
            for (point, unchanged) in [
                (start, true),
                (start + Vec2::splat(40.), false),
                (start, true),
            ] {
                assert!(app.scale_handle_event(
                    &egui::Event::PointerMoved(point),
                    rect,
                    true,
                    false,
                    true
                ));
                assert_eq!(
                    app.scale_handles.drag.as_ref().unwrap().factors == Some([1., 1.]),
                    unchanged
                );
            }
            assert!(app.snap_feedback.is_none());
            assert!(app.scale_handle_event(
                &button_with_control(start, false, true),
                rect,
                true,
                false,
                false
            ));
            assert_eq!(app.doc, before);
            assert_eq!(app.snap, configured);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn scale_control_inverts_configured_snap_on_move_and_release() {
        for (configured, control) in [(true, false), (true, true), (false, false), (false, true)] {
            let (mut app, rect) = setup();
            app.doc.snapping.grid = true;
            app.doc.snapping.grid_step_mm = 10.;
            let start = corner(&mut app, rect);
            assert!(app.scale_handle_event(&button(start, true), rect, true, false, false,));
            app.snap = configured;
            app.doc.snapping.enabled = configured;
            let raw = app.screen([137.4, 97.4], rect);
            let raw_point = app.world(raw, rect);
            assert!(app.scale_handle_event(
                &egui::Event::PointerMoved(raw),
                rect,
                true,
                false,
                control,
            ));
            let snapped = configured ^ control;
            let preview = app.scale_handles.drag.as_ref().unwrap().factors.unwrap();
            let expected_point = if snapped { [140., 100.] } else { raw_point };
            let drag = app.scale_handles.drag.as_ref().unwrap();
            let expected = scale_factors(drag.target, drag.start, expected_point, true).unwrap();
            let accepted = scale_accepted_point(drag.target, drag.start, expected);
            assert!((preview[0] - expected[0]).abs() < 1e-10);
            assert!((preview[1] - expected[1]).abs() < 1e-10);
            if snapped {
                assert_eq!(
                    app.snap_feedback.unwrap().point,
                    Point::new(accepted[0], accepted[1])
                );
            } else if let Some(feedback) = app.snap_feedback {
                // Proportional scaling can show the accepted constrained point,
                // even when snapping itself is disabled.
                assert_eq!(feedback.point, Point::new(accepted[0], accepted[1]));
            }
            assert!(app.scale_handle_event(
                &button_with_control(raw, false, control),
                rect,
                true,
                false,
                !control,
            ));
            let bounds = app.doc.objects[0].bounds();
            assert!((bounds.width() - 60. * expected[0]).abs() < 1e-8);
            assert!((bounds.height() - 30. * expected[1]).abs() < 1e-8);
            assert_eq!(app.snap, configured);
            assert_eq!(app.history.undo.len(), 1);
            assert!(app.snap_feedback.is_none());
        }
    }

    #[test]
    fn scale_control_cancel_preserves_source_history_and_snap_preference() {
        let (mut app, rect) = setup();
        app.snap = true;
        app.doc.snapping.grid = true;
        let before = app.doc.clone();
        let start = corner(&mut app, rect);
        assert!(app.scale_handle_event(&button(start, true), rect, true, false, false,));
        assert!(app.scale_handle_event(
            &egui::Event::PointerMoved(start + Vec2::new(37., 19.)),
            rect,
            true,
            false,
            true,
        ));
        assert!(app.scale_handle_event(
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
            false,
            true,
        ));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.snap);
        assert!(app.scale_handles.drag.is_none());
        assert!(app.snap_feedback.is_none());
    }

    #[test]
    fn canvas_scale_accepts_separate_hover_press_move_release_frames() {
        let (mut app, rect) = setup();
        let content =
            super::super::canvas_rulers::content_rect(rect, app.preferences.display.rulers_visible);
        let start = corner(&mut app, content);
        let end = start + Vec2::new(60., 30.);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        for (index, events) in [
            vec![egui::Event::PointerMoved(start + Vec2::splat(7.))],
            vec![egui::Event::PointerMoved(start)],
            vec![button(start, true)],
            vec![egui::Event::PointerMoved(end)],
            vec![button(end, false)],
        ]
        .into_iter()
        .enumerate()
        {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(rect),
                    time: Some(index as f64 + 1.),
                    events,
                    ..Default::default()
                },
                |ctx| app.canvas(ctx),
            );
            if index == 0 {
                assert_eq!(
                    output.platform_output.cursor_icon,
                    egui::CursorIcon::Default
                );
            } else if index == 1 {
                assert_eq!(
                    output.platform_output.cursor_icon,
                    egui::CursorIcon::ResizeNwSe
                );
            }
        }
        assert!(app.drag.is_none());
        assert!(app.scale_handles.drag.is_none());
        assert_eq!(app.history.undo.len(), 1);
        assert!((app.doc.objects[0].bounds().width() - 90.).abs() < 1e-6);
    }

    #[test]
    fn placing_text_owns_the_cursor_and_click_over_a_scale_handle() {
        let (mut app, screen) = setup();
        let rect = super::super::canvas_rulers::content_rect(
            screen,
            app.preferences.display.rulers_visible,
        );
        let point = corner(&mut app, rect);
        let before = app.doc.clone();
        app.begin_content_placement(super::super::content_placement::ContentPlacementKind::Text);
        let ctx = egui::Context::default();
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
        let _ = render(&mut app, vec![], 1.);
        let hovered = render(&mut app, vec![egui::Event::PointerMoved(point)], 2.);
        assert_eq!(
            hovered.platform_output.cursor_icon,
            egui::CursorIcon::Crosshair
        );
        let _ = render(
            &mut app,
            vec![button(point, true), button(point, false)],
            3.,
        );
        assert!(app.text_editor.is_some() && app.content_placement.is_none());
        assert!(app.scale_handles.drag.is_none() && app.history.undo.is_empty());
        assert_eq!(app.doc, before);
    }

    #[test]
    fn complete_ui_routes_mixed_selection_edge_drag_across_frames() {
        let (mut app, _) = setup();
        let id = app
            .doc
            .add("Ellipse", Geometry::Ellipse, [110., 60.], [20., 10.]);
        app.selection.insert(id);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.));
        let mut canvas = screen;
        let mut render = |app: &mut Studio, events, time| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.top(ctx);
                    app.tools(ctx);
                    app.inspector(ctx);
                    canvas = super::super::canvas_rulers::content_rect(
                        ctx.available_rect(),
                        app.preferences.display.rulers_visible,
                    );
                    app.canvas(ctx);
                },
            );
            canvas
        };
        let canvas = render(&mut app, vec![], 1.);
        let context = app.rotation_context().unwrap();
        let start = app.scale_target_screen(
            scale_targets(context.bounds)
                .into_iter()
                .find(|target| target.point == [context.bounds.x1, context.bounds.center().y])
                .unwrap(),
            canvas,
        );
        let end = start + Vec2::new(60., 0.);
        let before = app.doc.clone();
        for (index, events) in [
            vec![egui::Event::PointerMoved(start)],
            vec![],
            vec![button(start, true)],
            vec![],
            vec![egui::Event::PointerMoved(end)],
            vec![button(end, false)],
        ]
        .into_iter()
        .enumerate()
        {
            render(&mut app, events, index as f64 + 2.);
        }
        assert!(app.drag.is_none());
        assert!(app.scale_handles.drag.is_none());
        assert_eq!(app.history.undo.len(), 1);
        assert!(app.doc.objects[0].bounds().width() > before.objects[0].bounds().width());
        assert!(app.doc.objects[1].bounds().width() > before.objects[1].bounds().width());
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn selected_body_click_toggles_after_delay_but_double_click_does_not() {
        for double in [false, true] {
            let (mut app, rect) = setup();
            let before = app.doc.clone();
            let content = super::super::canvas_rulers::content_rect(
                rect,
                app.preferences.display.rulers_visible,
            );
            let start = app.screen([40., 60.], content);
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut frames = vec![
                (1., vec![egui::Event::PointerMoved(start)]),
                (1.1, vec![button(start, true)]),
                (1.15, vec![button(start, false)]),
            ];
            if double {
                frames.extend([
                    (1.2, vec![button(start, true)]),
                    (1.25, vec![button(start, false)]),
                ]);
            }
            frames.push((2., vec![]));
            for (time, events) in frames {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(rect),
                        time: Some(time),
                        events,
                        ..Default::default()
                    },
                    |ctx| app.canvas(ctx),
                );
            }
            assert_eq!(app.rotation_handles.enabled, !double);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn rotate_mode_body_drag_moves_selection_without_creating_artwork() {
        let (mut app, rect) = setup();
        app.rotation_handles.enabled = true;
        let before = app.doc.clone();
        let content =
            super::super::canvas_rulers::content_rect(rect, app.preferences.display.rulers_visible);
        let start = app.screen([40., 60.], content);
        let end = start + Vec2::new(20., 10.);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        for (index, events) in [
            vec![egui::Event::PointerMoved(start)],
            vec![button(start, true)],
            vec![egui::Event::PointerMoved(end)],
            vec![button(end, false)],
        ]
        .into_iter()
        .enumerate()
        {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(rect),
                    time: Some(index as f64 + 1.),
                    events,
                    ..Default::default()
                },
                |ctx| app.canvas(ctx),
            );
        }
        assert_eq!(app.doc.objects.len(), before.objects.len());
        assert_eq!(app.doc.objects[0].geometry, before.objects[0].geometry);
        assert_eq!(app.history.undo.len(), 1);
        let bounds = app.doc.objects[0].bounds();
        assert!((bounds.x0 - 50.).abs() < 1e-6);
        assert!((bounds.y0 - 55.).abs() < 1e-6);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn canvas_coalesced_scale_does_not_start_object_move() {
        let (mut app, rect) = setup();
        let content =
            super::super::canvas_rulers::content_rect(rect, app.preferences.display.rulers_visible);
        let start = corner(&mut app, content);
        let end = start + Vec2::new(60., 30.);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(rect),
                events: vec![egui::Event::PointerMoved(start)],
                time: Some(1.),
                ..Default::default()
            },
            |ctx| app.canvas(ctx),
        );
        let input = egui::RawInput {
            time: Some(2.),
            screen_rect: Some(rect),
            events: vec![
                egui::Event::PointerMoved(start),
                button(start, true),
                egui::Event::PointerMoved(end),
                button(end, false),
            ],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.canvas(ctx));
        assert!(app.drag.is_none());
        assert!(app.scale_handles.drag.is_none());
        assert_eq!(app.history.undo.len(), 1);
        assert!((app.doc.objects[0].bounds().width() - 90.).abs() < 1e-6);
    }
}

#[cfg(test)]
mod corner_proportions_tests {
    use super::*;
    #[test]
    fn corner_policy_preserves_ratio_by_default_and_shift_allows_free_scale() {
        for numeric_lock in [false, true] {
            for shift in [false, true] {
                let ctx = egui::Context::default();
                let mut app = Studio::initialize(&ctx, false, None);
                let id = app
                    .doc
                    .add("Rectangle", Geometry::Rectangle, [40., 50.], [60., 30.]);
                app.select_single(Some(id));
                app.doc.snapping.enabled = false;
                app.zoom = 1.;
                app.offset = Vec2::ZERO;
                let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200., 800.));
                let target = scale_targets(app.doc.objects.last().unwrap().bounds())[3];
                let start = app.scale_target_screen(target, rect);
                let end = start + Vec2::new(30., 3.);
                let before = app.doc.clone();
                let event = |pos, pressed| egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers {
                        shift,
                        ..Default::default()
                    },
                };
                assert!(app.scale_handle_event(
                    &event(start, true),
                    rect,
                    true,
                    numeric_lock,
                    false
                ));
                app.scale_handle_event(
                    &egui::Event::PointerMoved(end),
                    rect,
                    true,
                    numeric_lock,
                    false,
                );
                assert_eq!(app.doc, before);
                app.scale_handle_event(&event(end, false), rect, true, numeric_lock, false);
                let bounds = app.doc.objects.last().unwrap().bounds();
                assert!((bounds.width() - 90.).abs() < 1e-8);
                assert!((bounds.height() - if shift { 33. } else { 45. }).abs() < 1e-8);
                assert_eq!(app.history.undo.len(), 1);
                app.history.undo(&mut app.doc);
                assert_eq!(app.doc, before);
            }
        }
    }
}
