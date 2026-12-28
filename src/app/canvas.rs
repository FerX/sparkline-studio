use super::menu_commands::editor_actions::EditorAction;
use super::*;
use crate::document::{ContentSource, Object};
use crate::drawing::{DrawingEvent, DrawingKind, DrawingModifiers};
use crate::generators::CodeKind;
use crate::native_menu::Action as MenuAction;
use kurbo::Shape;

mod display_paths;
mod engraving_areas;
pub(super) use engraving_areas::EngravingAreas;
pub(super) mod grid;
mod observation;
mod page_pick;
mod textures;

pub(super) use observation::ArtworkLoopObservation;

use display_paths::{display_path, DISPLAY_WARNING};
use grid::adaptive_grid_step;
use textures::{object_texture, paint_textured_quad, texture_page_quad};

pub(super) const PAGE_FIT_PADDING: f64 = 48.;

pub(super) const WORKSPACE_BACKGROUND: Color32 = Color32::from_rgb(226, 231, 235);
const WORKSPACE_ESCAPE_PASS: &str = "workspace-escape-pass";

pub(super) fn is_escape_press(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::Key {
            key: Key::Escape,
            pressed: true,
            repeat: false,
            ..
        }
    )
}

pub(super) fn ends_escape_press(event: &egui::Event) -> bool {
    matches!(
        event,
        egui::Event::WindowFocused(false)
            | egui::Event::Key {
                key: Key::Escape,
                pressed: false,
                ..
            }
    )
}

pub(super) fn defer_workspace_escape(ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(WORKSPACE_ESCAPE_PASS), pass));
}

fn take_deferred_workspace_escape(ctx: &egui::Context) -> bool {
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|data| data.remove_temp::<u64>(egui::Id::new(WORKSPACE_ESCAPE_PASS))) == Some(pass)
}

fn page_header_band(page: Rect, frames: &[(u64, Rect)], zoom: f32) -> Option<Rect> {
    if frames.iter().any(|(_, rect)| {
        rect.left() < page.right()
            && rect.right() > page.left()
            && rect.top() < page.top()
            && rect.bottom() > page.top()
    }) {
        return None;
    }
    let ceiling = frames
        .iter()
        .map(|(_, rect)| rect)
        .filter(|rect| {
            rect.left() < page.right() && rect.right() > page.left() && rect.bottom() <= page.top()
        })
        .map(|rect| rect.bottom())
        .fold(f32::NEG_INFINITY, f32::max);
    let height = (zoom * 20.).clamp(18., 30.).min(page.top() - ceiling - 2.);
    (height >= 16. && page.width() >= 48.).then(|| {
        Rect::from_min_max(
            Pos2::new(page.left(), page.top() - 1. - height),
            Pos2::new(page.right(), page.top() - 1.),
        )
    })
}

// Reject tiny and off-screen headers before checking overlaps with every page.
// Keep all frames as obstacles, including pages just outside the viewport.
fn visible_page_header(page: Rect, frames: &[(u64, Rect)], zoom: f32, clip: Rect) -> Option<Rect> {
    let area = Rect::from_min_max(
        Pos2::new(page.left(), page.top() - 1. - 30.),
        Pos2::new(page.right(), page.top() - 1.),
    );
    if page.width() < 48. || !area.intersects(clip) {
        return None;
    }
    page_header_band(page, frames, zoom).filter(|band| band.intersects(clip))
}

fn page_header_action_rects(band: Rect) -> [Rect; 2] {
    let size = band.height();
    let settings = Rect::from_min_size(
        Pos2::new(band.right() - size, band.top()),
        Vec2::splat(size),
    );
    [settings.translate(Vec2::new(-size - 2., 0.)), settings]
}

fn page_header_has_actions(band: Rect) -> bool {
    band.width() >= 2. * (band.height() + 2.) + 40.
}

fn page_header_button(
    ui: &mut egui::Ui,
    page_id: u64,
    clip: Rect,
    rect: Rect,
    (icon, label): (&str, &str),
    enabled: bool,
    ink: Color32,
) -> egui::Response {
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("page-header-action", page_id, icon))
            .max_rect(rect),
    );
    child.set_clip_rect(child.clip_rect().intersect(clip));
    super::icons::canvas_button(&mut child, icon, label, enabled, false, ink, rect.size())
}

pub(super) fn workspace_color(
    visuals: &egui::Visuals,
    choice: crate::preferences::WorkspaceBackground,
) -> Color32 {
    use crate::preferences::WorkspaceBackground::*;
    match choice {
        Theme if visuals.dark_mode => visuals.extreme_bg_color,
        Theme | Light => WORKSPACE_BACKGROUND,
        Graphite => Color32::from_rgb(40, 45, 52),
    }
}

pub(super) fn page_ink(background: Color32, active: bool) -> Color32 {
    match (background.g() < 128, active) {
        (true, true) => super::ui::TOOL_BLUE,
        (true, false) => Color32::from_gray(224),
        (false, true) => Color32::from_rgb(0, 86, 125),
        (false, false) => Color32::from_gray(76),
    }
}

fn page_background(white_page: bool, visible: bool, workspace: Color32) -> Color32 {
    if !white_page {
        workspace
    } else if visible {
        Color32::WHITE
    } else {
        Color32::from_gray(224)
    }
}

const REFERENCE_MARKER_RADIUS_PX: f32 = 5.0;
fn screen_rect(bounds: kurbo::Rect, canvas: Rect, offset: Vec2, zoom: f32) -> Rect {
    let point = |x: f64, y: f64| canvas.min + offset + Vec2::new(x as f32, y as f32) * zoom;
    Rect::from_two_pos(point(bounds.x0, bounds.y0), point(bounds.x1, bounds.y1))
}

fn world_hit_tolerance(zoom: f32) -> f64 {
    6.0 / zoom as f64
}

fn reference_marker_bounds(center: Pos2) -> Rect {
    Rect::from_center_size(center, Vec2::splat(REFERENCE_MARKER_RADIUS_PX * 2.0))
}

fn reference_point_hit(object: &Object, point: Point, zoom: f32) -> bool {
    crate::reference_points::reference_point(object).is_some_and(|reference| {
        reference.distance(point) <= f64::from(REFERENCE_MARKER_RADIUS_PX) / f64::from(zoom)
    })
}

fn paint_reference_marker(painter: &egui::Painter, center: Pos2, color: Color32) {
    painter.circle_stroke(center, 4.0, Stroke::new(1.2, color));
    painter.line_segment(
        [center - Vec2::splat(2.5), center + Vec2::splat(2.5)],
        Stroke::new(1.0, color),
    );
}

#[cfg(test)]
fn zoom_about_pointer(
    zoom: f32,
    offset: Vec2,
    pointer: Pos2,
    canvas: Rect,
    scroll_y: f32,
) -> (f32, Vec2) {
    let before = (pointer - canvas.min - offset) / zoom;
    let next_zoom = (zoom * (scroll_y * 0.003).exp()).clamp(0.05, 50.);
    let next_offset = pointer - canvas.min - before * next_zoom;
    (next_zoom, next_offset)
}

fn painted_margin(display_width: f32) -> f32 {
    (display_width * 0.5 + 1.).max(8.)
}

fn drag_target_after_selection(hit: Option<u64>, still_selected: bool) -> Option<u64> {
    hit.filter(|_| still_selected)
}

const MARQUEE_STATE_ID: &str = "sparkline-marquee-selection";
const MARQUEE_DRAG_THRESHOLD: f32 = 4.0;

#[derive(Clone, Default)]
struct MarqueeState {
    start: Pos2,
    current: Pos2,
    // egui clones temporary state on each read, including every pointer move.
    base: Arc<BTreeSet<u64>>,
    primary: Option<u64>,
    scope: Option<crate::document::GroupId>,
    additive: bool,
    revision: u64,
    page_id: crate::document::PageId,
}

#[derive(Clone, Copy)]
struct MarqueeCandidate {
    id: u64,
    group_id: Option<u64>,
    bounds: Rect,
}

fn marquee_state(ctx: &egui::Context) -> Option<MarqueeState> {
    ctx.data_mut(|data| data.get_temp(egui::Id::new(MARQUEE_STATE_ID)))
}

fn set_marquee_state(ctx: &egui::Context, state: MarqueeState) {
    ctx.data_mut(|data| data.insert_temp(egui::Id::new(MARQUEE_STATE_ID), state));
}

fn take_marquee_state(ctx: &egui::Context) -> Option<MarqueeState> {
    ctx.data_mut(|data| data.remove_temp(egui::Id::new(MARQUEE_STATE_ID)))
}

fn marquee_context_is_current(
    marquee: &MarqueeState,
    revision: u64,
    page_id: crate::document::PageId,
    select_tool: bool,
    app_focused: bool,
) -> bool {
    marquee.revision == revision && marquee.page_id == page_id && select_tool && app_focused
}

fn rect_contains_rect(outer: Rect, inner: Rect) -> bool {
    outer.contains(inner.min) && outer.contains(inner.max)
}

fn resolve_marquee_selection(
    base: &BTreeSet<u64>,
    candidates: &[MarqueeCandidate],
    band: Rect,
    crossing: bool,
    additive: bool,
) -> BTreeSet<u64> {
    let mut units = std::collections::BTreeMap::<(bool, u64), Vec<&MarqueeCandidate>>::new();
    for candidate in candidates {
        units
            .entry(
                candidate
                    .group_id
                    .map_or((false, candidate.id), |id| (true, id)),
            )
            .or_default()
            .push(candidate);
    }
    let matched = units
        .values()
        .filter(|unit| {
            if crossing {
                unit.iter()
                    .any(|candidate| band.intersects(candidate.bounds))
            } else {
                unit.iter()
                    .all(|candidate| rect_contains_rect(band, candidate.bounds))
            }
        })
        .map(|unit| {
            unit.iter()
                .map(|candidate| candidate.id)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    if !additive {
        return matched.into_iter().flatten().collect();
    }
    let valid_ids = candidates
        .iter()
        .map(|candidate| candidate.id)
        .collect::<BTreeSet<_>>();
    let mut selection = base
        .intersection(&valid_ids)
        .copied()
        .collect::<BTreeSet<_>>();
    for unit in matched {
        if unit.iter().all(|id| selection.contains(id)) {
            for id in unit {
                selection.remove(&id);
            }
        } else {
            selection.extend(unit);
        }
    }
    selection
}

/// The one rule for a visible file fill: painting and inside clicks both use it.
fn shows_file_fill(object: &Object, file_fills: bool) -> bool {
    file_fills && object.fill.is_some()
}

fn local_hit(object: &Object, page_point: Point, page_tolerance: f64) -> bool {
    let Ok(inverse) = object.placement.inverse() else {
        return false;
    };
    let point = inverse.map_point(page_point);
    let local_dx = inverse.map_point(Point::new(page_point.x + page_tolerance, page_point.y));
    let local_dy = inverse.map_point(Point::new(page_point.x, page_point.y + page_tolerance));
    let local_tolerance = point.distance(local_dx).max(point.distance(local_dy));
    let bounds = object.local_bounds();
    match object.geometry {
        Geometry::Ellipse => {
            let center = bounds.center();
            let rx = bounds.width() * 0.5 + local_tolerance;
            let ry = bounds.height() * 0.5 + local_tolerance;
            rx > 0.
                && ry > 0.
                && ((point.x - center.x) / rx).powi(2) + ((point.y - center.y) / ry).powi(2) <= 1.
        }
        Geometry::Rectangle | Geometry::Image { .. } => bounds
            .inflate(local_tolerance, local_tolerance)
            .contains(point),
        _ => true,
    }
}

fn curve_control_page_points(object: &Object, points: &[[f64; 2]; 4]) -> [Point; 4] {
    points.map(|point| {
        object.placement.map_point(Point::new(
            object.origin[0] + point[0] * object.size[0],
            object.origin[1] + point[1] * object.size[1],
        ))
    })
}

fn nearest_effect_handle(
    overlay: &crate::effect_handles::EffectHandleOverlay,
    pointer: Pos2,
    mut to_screen: impl FnMut(Point) -> Pos2,
) -> Option<crate::effect_handles::EffectHandleId> {
    overlay
        .handles
        .iter()
        .rev()
        .find(|handle| to_screen(handle.position).distance(pointer) <= 9.0)
        .map(|handle| handle.id)
}

impl Studio {
    pub(super) fn workspace_screen(&self, point: Point, rect: Rect) -> Pos2 {
        rect.min + self.offset + Vec2::new(point.x as f32, point.y as f32) * self.zoom
    }

    fn workspace_point(&self, point: Pos2, rect: Rect) -> Point {
        let point = (point - rect.min - self.offset) / self.zoom;
        Point::new(point.x as f64, point.y as f64)
    }

    pub(super) fn screen(&self, p: [f64; 2], rect: Rect) -> Pos2 {
        let origin = self
            .doc
            .location_origin(self.editing_location())
            .unwrap_or([0.0, 0.0]);
        self.workspace_screen(Point::new(p[0] + origin[0], p[1] + origin[1]), rect)
    }
    pub(super) fn world(&self, p: Pos2, rect: Rect) -> [f64; 2] {
        let point = self.workspace_point(p, rect);
        let origin = self
            .doc
            .location_origin(self.editing_location())
            .unwrap_or([0.0, 0.0]);
        [point.x - origin[0], point.y - origin[1]]
    }
    pub(super) fn snap_result(&self, p: [f64; 2]) -> Option<crate::measurement::SnapResult> {
        self.snap_result_with_control(p, false)
    }

    pub(super) fn clear_point_snap_metadata(&self) {
        self.layout_snap_guides.set([None, None]);
        self.snap_alignment_references.set([None, None]);
        self.move_snap_contact.set(None);
        self.move_snap_limited.set(false);
    }

    pub(super) fn snap_result_with_control(
        &self,
        p: [f64; 2],
        control: bool,
    ) -> Option<crate::measurement::SnapResult> {
        self.clear_point_snap_metadata();
        if !(self.snap ^ control) {
            return None;
        }
        if self.tool == Tool::Select && self.drag.as_ref().is_some_and(|drag| drag.handle.is_none())
        {
            return self.snap_moving_objects(p);
        }
        use crate::measurement::{snap_with_centers, SnapKind};
        let tolerance = 6. / self.zoom as f64;
        let cursor = Point::new(p[0], p[1]);
        let prefs = &self.doc.snapping;
        let mut paths = Vec::new();
        let mut centers = Vec::new();
        let mut layout_targets = Vec::new();
        for object in self.editable_objects().filter(|object| {
            self.doc.artwork_visible(object)
                && !self.node_workbench_hides_artwork(object.id)
                && self
                    .drag
                    .as_ref()
                    .is_none_or(|drag| !drag.includes(object.id))
        }) {
            let bounds = self.object_metrics(object).world;
            if let Some(guide) = self.doc.construction_guide(object) {
                if guide.admits(cursor) && bounds.inflate(tolerance, tolerance).contains(cursor) {
                    paths.push(object.path());
                }
                continue;
            }
            if prefs.bbox_corners
                || prefs.bbox_edges
                || prefs.bbox_midpoints
                || prefs.bbox_center
                || prefs.alignment
                || prefs.equal_spacing
            {
                layout_targets.push(bounds);
            }
            if prefs.center {
                if let Some(center) = crate::snap_centers::near_center(object, cursor, tolerance) {
                    centers.push(center);
                }
            }
            if bounds.inflate(tolerance, tolerance).contains(cursor) {
                paths.push(object.path());
            }
        }
        let mut kinds = vec![];
        for (enabled, kind) in [
            (prefs.endpoint, SnapKind::Endpoint),
            (prefs.midpoint, SnapKind::Midpoint),
            (prefs.center, SnapKind::Center),
            (prefs.intersections, SnapKind::Intersection),
            (prefs.perpendicular, SnapKind::Perpendicular),
            (prefs.tangent, SnapKind::Tangent),
            (prefs.nearest, SnapKind::Nearest),
        ] {
            if enabled {
                kinds.push(kind);
            }
        }
        if prefs.grid {
            kinds.push(SnapKind::Grid);
        }
        let reference = self
            .move_snap_reference()
            .or_else(|| self.measure_reference())
            .or_else(|| {
                if self.tool == Tool::Cad {
                    self.cad.reference()
                } else {
                    None
                }
            })
            .or_else(|| {
                self.drawing_session
                    .as_ref()
                    .and_then(|s| s.reference_point())
            })
            .or_else(|| {
                self.drag
                    .as_ref()
                    .map(|d| Point::new(d.start[0], d.start[1]))
            });
        let geometry = snap_with_centers(
            &paths,
            cursor,
            reference,
            &kinds,
            tolerance,
            Some(prefs.base_grid_step_mm()),
            Some(&centers),
        )
        .ok()
        .flatten();
        let geometry = geometry
            .into_iter()
            .chain(self.stationary_node_snap(cursor, tolerance))
            .min_by(|a, b| {
                a.distance_mm.total_cmp(&b.distance_mm).then_with(|| {
                    crate::measurement::snap_priority(a.kind)
                        .cmp(&crate::measurement::snap_priority(b.kind))
                })
            });
        let page = if self.editing_pool.is_none() {
            self.doc
                .active_page_record()
                .ok()
                .map(|p| kurbo::Rect::new(0., 0., p.size[0], p.size[1]))
        } else {
            None
        };
        let moving = self
            .drag
            .as_ref()
            .filter(|d| self.tool == Tool::Select && d.handle.is_none())
            .and_then(|d| {
                d.snap_bounds
                    .map(|bounds| (bounds, Point::new(d.start[0], d.start[1])))
            });
        let layout =
            crate::layout_snapping::snap(cursor, &layout_targets, page, moving, prefs, tolerance)
                .into_iter()
                .chain(self.node_alignment_snap(cursor, tolerance))
                .min_by(|a, b| a.result.distance_mm.total_cmp(&b.result.distance_mm));
        let winner = match (geometry, layout) {
            (Some(geometry), Some(layout)) if geometry.distance_mm <= layout.result.distance_mm => {
                Some(geometry)
            }
            (_, Some(layout)) => {
                self.layout_snap_guides.set(layout.guides);
                self.snap_alignment_references.set(layout.references);
                Some(layout.result)
            }
            (geometry, None) => geometry,
        };
        winner.or_else(|| {
            if prefs.grid {
                let base = prefs.base_grid_step_mm();
                let point = Point::new((p[0] / base).round() * base, (p[1] / base).round() * base);
                Some(crate::measurement::SnapResult {
                    point,
                    kind: SnapKind::Grid,
                    distance_mm: cursor.distance(point),
                })
            } else {
                None
            }
        })
    }

    pub(super) fn snap_point(&self, p: [f64; 2]) -> [f64; 2] {
        self.snap_result(p)
            .map(|result| [result.point.x, result.point.y])
            .unwrap_or(p)
    }

    pub(super) fn snap_point_with_control(&self, p: [f64; 2], control: bool) -> [f64; 2] {
        self.snap_result_with_control(p, control)
            .map(|result| [result.point.x, result.point.y])
            .unwrap_or(p)
    }

    pub(super) fn drawing_snap_point(
        &mut self,
        ctx: &egui::Context,
        p: [f64; 2],
        shift: bool,
        control: bool,
    ) -> Point {
        if self.drawing_edit_pose.is_some() {
            self.snap_feedback = None;
            self.layout_snap_guides.set([None, None]);
            self.snap_alignment_references.set([None, None]);
            return Point::new(p[0], p[1]);
        }
        let established = self
            .drawing_session
            .as_ref()
            .and_then(|session| session.reference_point())
            .is_some()
            // A CAD point can be the entire construction, e.g. a center or pivot.
            || self.tool == Tool::Cad
            || self.conic.as_ref().is_some_and(|s| s.established());
        let candidate = self.snap_result_with_control(
            p,
            control && (established || super::snap_modifier::allows_initial_override(ctx)),
        );
        let input = candidate
            .map(|result| result.point)
            .unwrap_or_else(|| Point::new(p[0], p[1]));
        let accepted = self
            .drawing_session
            .as_ref()
            .and_then(|session| {
                session
                    .resolved_point(input, DrawingModifiers { shift })
                    .ok()
            })
            .unwrap_or(input);
        self.snap_feedback = if accepted.distance(input) > 1e-9 {
            Some(crate::measurement::SnapResult {
                point: accepted,
                kind: crate::measurement::SnapKind::AngularConstraint,
                distance_mm: Point::new(p[0], p[1]).distance(accepted),
            })
        } else {
            candidate.map(|mut result| {
                result.point = accepted;
                result
            })
        };
        accepted
    }
    fn update_canvas_drag(&mut self, pos: Pos2, rect: Rect, control: bool, shift: bool) {
        if self.primitive_drag.is_some() {
            self.update_primitive_drag(pos, rect, control, shift);
        } else {
            self.update_artwork_drag(pos, rect, control);
        }
    }

    pub(super) fn hit(&self, p: [f64; 2]) -> Option<u64> {
        self.hit_at_location(self.editing_location(), p)
    }

    pub(super) fn hit_at_location(
        &self,
        location: crate::document::ArtworkLocation,
        p: [f64; 2],
    ) -> Option<u64> {
        self.doc
            .objects_at(location)
            .rev()
            .find(|o| {
                if !self.doc.artwork_visible(o) {
                    return false;
                }
                let point = Point::new(p[0], p[1]);
                if self
                    .doc
                    .construction_guide(o)
                    .is_some_and(|guide| !guide.admits(point))
                {
                    return false;
                }
                let tolerance = world_hit_tolerance(self.zoom).max(
                    f64::from(self.preferences.display.minimum_path_stroke_px)
                        / (2. * f64::from(self.zoom)),
                );
                if !o.bounds().inflate(tolerance, tolerance).contains(point) {
                    return false;
                }
                if crate::reference_points::reference_point(o).is_some() {
                    return reference_point_hit(o, point, self.zoom);
                }
                if matches!(
                    o.geometry,
                    Geometry::Rectangle | Geometry::Ellipse | Geometry::Image { .. }
                ) && !local_hit(o, point, tolerance)
                {
                    return false;
                }
                if matches!(o.geometry, Geometry::Curve { .. } | Geometry::Path { .. }) {
                    let path = o.path();
                    (shows_file_fill(o, self.preferences.display.file_fills)
                        && if o.uses_even_odd_fill() {
                            path.winding(point) % 2 != 0
                        } else {
                            path.winding(point) != 0
                        })
                        || path.segments().any(|segment| {
                            segment.nearest(point, 0.001).distance_sq < tolerance * tolerance
                        })
                } else {
                    true
                }
            })
            .map(|o| o.id)
    }

    fn finish_marquee(
        &mut self,
        ctx: &egui::Context,
        canvas: Rect,
        release: Pos2,
        canvas_owns_pointer: bool,
    ) -> bool {
        let Some(mut marquee) = take_marquee_state(ctx) else {
            return false;
        };
        // Selection changes and group navigation need not change the document
        // revision. A stale release must not replace the new selection.
        if !canvas_owns_pointer
            || marquee.primary != self.selected
            || marquee.scope != self.current_group_scope()
            || marquee.base.as_ref() != &self.selection
            || !marquee_context_is_current(
                &marquee,
                self.revision,
                self.doc.active_page,
                self.tool == Tool::Select,
                ctx.input(|input| input.focused),
            )
        {
            return true;
        }
        marquee.current = release;
        if marquee.start.distance(release) < MARQUEE_DRAG_THRESHOLD {
            if !marquee.additive {
                self.select_single(None);
            }
            return true;
        }
        let band = Rect::from_two_pos(marquee.start, release);
        let crossing = release.x < marquee.start.x;
        // Resolve membership once per marquee, preserving group_unit_in's first match.
        let scope = self.current_group_scope();
        let members = scope
            .and_then(|id| self.doc.groups.iter().find(|g| g.id == id))
            .map(|group| group.member_ids.iter().copied().collect::<BTreeSet<_>>());
        let mut units = std::collections::BTreeMap::new();
        for group in self
            .doc
            .groups
            .iter()
            .filter(|g| g.parent_id == scope && g.location == self.editing_location())
        {
            for id in &group.member_ids {
                units.entry(*id).or_insert(group.id);
            }
        }
        let candidates = self
            .editable_objects()
            .filter(|object| self.doc.artwork_visible(object))
            .filter(|object| members.as_ref().is_none_or(|ids| ids.contains(&object.id)))
            .filter_map(|object| {
                let bounds = match self.doc.construction_guide(object) {
                    Some(guide) => {
                        let line = guide.visible?;
                        kurbo::Rect::from_points(line.p0, line.p1)
                    }
                    None => self.object_metrics(object).world,
                };
                let screen_bounds =
                    if let Some(point) = crate::reference_points::reference_point(object) {
                        reference_marker_bounds(self.screen([point.x, point.y], canvas))
                    } else {
                        Rect::from_two_pos(
                            self.screen([bounds.x0, bounds.y0], canvas),
                            self.screen([bounds.x1, bounds.y1], canvas),
                        )
                    };
                let group_id = units.get(&object.id).copied();
                Some(MarqueeCandidate {
                    id: object.id,
                    group_id,
                    bounds: screen_bounds,
                })
            })
            .collect::<Vec<_>>();
        self.selection =
            resolve_marquee_selection(&marquee.base, &candidates, band, crossing, marquee.additive);
        self.selected = self.selection.iter().next_back().copied();
        true
    }

    fn paint_marquee(&self, ctx: &egui::Context, painter: &egui::Painter) {
        let Some(marquee) = marquee_state(ctx) else {
            return;
        };
        if !marquee_context_is_current(
            &marquee,
            self.revision,
            self.doc.active_page,
            self.tool == Tool::Select,
            ctx.input(|input| input.focused),
        ) || !ctx.input(|input| input.pointer.primary_down())
        {
            take_marquee_state(ctx);
            return;
        }
        if marquee.start.distance(marquee.current) < MARQUEE_DRAG_THRESHOLD {
            return;
        }
        let crossing = marquee.current.x < marquee.start.x;
        let color = if crossing { ORANGE } else { BLUE };
        let band = Rect::from_two_pos(marquee.start, marquee.current);
        painter.rect_filled(
            band,
            0.,
            Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 22),
        );
        painter.rect_stroke(band, 0., Stroke::new(1., color), StrokeKind::Inside);
    }
    pub(super) fn paint_overlay_path(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        path: &kurbo::BezPath,
    ) {
        self.paint_overlay_path_color(painter, rect, path, ORANGE);
    }

    pub(super) fn paint_overlay_path_color(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        path: &kurbo::BezPath,
        color: Color32,
    ) {
        self.paint_overlay_path_styled(painter, rect, path, color, false);
    }

    pub(super) fn paint_overlay_path_styled(
        &self,
        painter: &egui::Painter,
        rect: Rect,
        path: &kurbo::BezPath,
        color: Color32,
        dashed: bool,
    ) {
        let display = display_path(
            painter.ctx(),
            path,
            self.zoom,
            crate::placement::AffinePlacement::identity(),
        );
        for subpath in display.subpaths.iter() {
            let points: Vec<_> = subpath.iter().map(|p| self.screen(*p, rect)).collect();
            if dashed {
                painter.extend(egui::Shape::dashed_line(
                    &points,
                    Stroke::new(1.5, color),
                    5.,
                    4.,
                ));
            } else {
                painter.add(egui::Shape::line(points, Stroke::new(1.5, color)));
            }
        }
    }

    fn effect_handle_at(
        &self,
        pointer: Pos2,
        rect: Rect,
    ) -> Option<crate::effect_handles::EffectHandleId> {
        let overlay = self.effect_handle_overlay()?;
        nearest_effect_handle(&overlay, pointer, |point| {
            self.screen([point.x, point.y], rect)
        })
    }

    fn paint_effect_handles(&self, painter: &egui::Painter, rect: Rect) {
        let Some(overlay) = self.effect_handle_overlay() else {
            return;
        };
        for guide in overlay.guides {
            painter.line_segment(
                [
                    self.screen([guide.from.x, guide.from.y], rect),
                    self.screen([guide.to.x, guide.to.y], rect),
                ],
                Stroke::new(1.0, Color32::from_rgb(72, 151, 191)),
            );
        }
        for handle in overlay.handles {
            let center = self.screen([handle.position.x, handle.position.y], rect);
            let color = match handle.role {
                crate::effect_handles::EffectHandleRole::Frame => BLUE,
                crate::effect_handles::EffectHandleRole::Tangent => ORANGE,
                crate::effect_handles::EffectHandleRole::Center => Color32::from_rgb(120, 86, 190),
                crate::effect_handles::EffectHandleRole::Arc
                | crate::effect_handles::EffectHandleRole::Baseline
                | crate::effect_handles::EffectHandleRole::Offset
                | crate::effect_handles::EffectHandleRole::Corner => {
                    Color32::from_rgb(25, 145, 182)
                }
            };
            let handle_rect = Rect::from_center_size(center, Vec2::splat(8.0));
            painter.rect_filled(handle_rect, 1.5, Color32::WHITE);
            painter.rect_stroke(
                handle_rect,
                1.5,
                Stroke::new(1.8, color),
                StrokeKind::Outside,
            );
        }
    }

    fn paint_snap_feedback(&self, painter: &egui::Painter, rect: Rect) {
        let Some(result) = self.snap_feedback else {
            return;
        };
        let contact = self
            .drag
            .as_ref()
            .filter(|drag| self.tool == Tool::Select && drag.handle.is_none())
            .and_then(|_| self.move_snap_contact.get());
        let target = contact.map(|(_, target)| target).unwrap_or(result.point);
        let center = self.screen([target.x, target.y], rect);
        if let Some((source, _)) = contact {
            let source = self.screen([source.x, source.y], rect);
            painter.line_segment([source, center], Stroke::new(1., ORANGE));
            painter.rect_stroke(
                Rect::from_center_size(source, Vec2::splat(12.)),
                0.,
                Stroke::new(1.5, ORANGE),
                egui::epaint::StrokeKind::Inside,
            );
        }
        let color = if result.kind == crate::measurement::SnapKind::AngularConstraint {
            ORANGE
        } else {
            BLUE
        };
        if matches!(
            result.kind,
            crate::measurement::SnapKind::Alignment | crate::measurement::SnapKind::EqualSpacing
        ) {
            let [x, y] = self.layout_snap_guides.get();
            let guide = Stroke::new(1., Color32::from_rgba_unmultiplied(0, 170, 210, 120));
            let references = self.snap_alignment_references.get();
            for (axis, coordinate) in [x, y].into_iter().enumerate() {
                if let Some(coordinate) = coordinate {
                    if let Some(reference) = references[axis] {
                        let source = self.screen([reference.x, reference.y], rect);
                        painter.extend(egui::Shape::dashed_line(&[source, center], guide, 5., 4.));
                        painter.circle_stroke(source, 3.5, guide);
                    } else if axis == 0 {
                        let x = self.screen([coordinate, 0.], rect).x;
                        painter.line_segment(
                            [Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())],
                            guide,
                        );
                    } else {
                        let y = self.screen([0., coordinate], rect).y;
                        painter.line_segment(
                            [Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)],
                            guide,
                        );
                    }
                }
            }
        }
        painter.circle_filled(center, 5.0, Color32::WHITE);
        painter.circle_stroke(center, 5.0, Stroke::new(1.5, color));
        let label = match result.kind {
            crate::measurement::SnapKind::Endpoint => "E",
            crate::measurement::SnapKind::Midpoint => "M",
            crate::measurement::SnapKind::Center => "C",
            crate::measurement::SnapKind::Intersection => "I",
            crate::measurement::SnapKind::Perpendicular => "P",
            crate::measurement::SnapKind::Tangent => "T",
            crate::measurement::SnapKind::Nearest => "N",
            crate::measurement::SnapKind::AngularConstraint => "∠",
            crate::measurement::SnapKind::Grid => "G",
            crate::measurement::SnapKind::BoundingBox => "B",
            crate::measurement::SnapKind::Page => "Pg",
            crate::measurement::SnapKind::Alignment => "A",
            crate::measurement::SnapKind::EqualSpacing => "=",
        };
        painter.text(
            center + Vec2::new(8.0, -7.0),
            Align2::LEFT_BOTTOM,
            label,
            FontId::proportional(10.0),
            color,
        );
    }

    pub(super) fn canvas(&mut self, ctx: &egui::Context) {
        let workspace_background =
            workspace_color(&ctx.style().visuals, self.preferences.display.background);
        let page_accent = page_ink(workspace_background, true);
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(workspace_background))
            .show(ctx, |ui| {
                let input_owned = self.chat_owns_project_input();
                if input_owned { ui.disable(); }
                let changed_view = self.sync_page_focus();
                let outer = self.page_strip(ui, ui.available_rect_before_wrap());
                let rect = super::canvas_rulers::content_rect(outer, self.preferences.display.rulers_visible);
                if self.view_zoom_rect.map(|previous| previous.size()) != Some(rect.size()) {
                    ctx.request_repaint();
                }
                // The canvas origin follows the left rail. Share the width lost or
                // recovered by both sides of the view, without changing its scale.
                let interface_zoom = ctx.zoom_factor();
                if let Some(previous) = self.view_zoom_rect {
                    if self.canvas_interface_zoom != interface_zoom {
                        // Preserve the model point at the centre and pixels per mm.
                        let ratio = self.canvas_interface_zoom / interface_zoom;
                        self.offset = rect.size() * 0.5 + (self.offset - previous.size() * 0.5) * ratio;
                        self.zoom *= ratio;
                    } else {
                        self.offset.x -= (rect.left() - previous.left()) * 0.5;
                    }
                }
                self.canvas_interface_zoom = interface_zoom;
                self.view_zoom_rect = Some(rect);
                if changed_view || self.page_focus.restore { self.page_focus.restore = false; self.recall_page_view(); }
                // Keep the last Fit reference stable when only the secondary rail changes.
                // Genuine window/panel resizing still updates it; an explicit Fit uses the
                // actual available canvas, so Fit continues to mean 100%.
                let primary_right = egui::containers::panel::PanelState::load(ctx,
                    egui::Id::new("sparkline-drawing-tools")).map_or(outer.left(), |panel| panel.rect.right());
                let full_outer = Rect::from_min_max(Pos2::new(primary_right, outer.top()), outer.max);
                let full_size = super::canvas_rulers::content_rect(full_outer, self.preferences.display.rulers_visible).size();
                let reference = if self.fit { rect.size() } else {
                    self.view_zoom_reference.map_or(rect.size(), |(previous, reference)| reference + full_size - previous)
                };
                self.view_zoom_reference = Some((full_size, reference));
                ui.allocate_rect(outer, Sense::hover());
                let response = ui.interact(rect, ui.id().with("artwork-canvas"), Sense::click_and_drag());
                ctx.data_mut(|data| data.insert_temp(egui::Id::new("artwork-canvas-focus"), response.id));
                let painter = ui.painter_at(rect);
                ctx.data_mut(|data| data.insert_temp(egui::Id::new(DISPLAY_WARNING), 0_u8));
                let mut workspace = self.visible_workspace();
                // Discarded layout passes receive no new events even though response
                // click state can still describe the preceding pass. Mutations are
                // therefore tied to events delivered to this exact pass.
                let raw_events = ctx.input(|input| input.events.clone());
                self.paste_center = (self.editing_pool.is_none()).then(|| {
                    let at = ctx
                        .pointer_hover_pos()
                        .filter(|p| rect.contains(*p) && ctx.layer_id_at(*p) == Some(ui.layer_id()))
                        .unwrap_or(rect.center());
                    self.world(at, rect)
                });
                if input_owned {
                    self.cancel_primitive_drag();
                    self.cancel_artwork_drag();
                    self.cancel_selector_click();
                    let pointer = ctx.pointer_hover_pos().filter(|p| rect.contains(*p)
                        && ctx.layer_id_at(*p) == Some(ui.layer_id()));
                    let mut camera = (self.zoom, self.offset);
                    if let Some(pointer) = pointer {
                        super::navigation::navigate(&raw_events,
                            self.preferences.display.scroll_navigation, pointer, rect,
                            &mut camera, [0.05, 50.]);
                    }
                    super::navigation::owned_pan(&raw_events, pointer.is_some(),
                        self.tool == Tool::Pan || ctx.input(|i| i.key_down(Key::Space)),
                        &mut self.pan_last, &mut camera.1);
                    if (self.zoom, self.offset) != camera {
                        (self.zoom, self.offset) = camera;
                        self.constrain_page(workspace.active(), rect);
                        ctx.request_repaint();
                    }
                }
                let mut input_events = if input_owned { Vec::new() } else { raw_events };
                if self.drawing_field_or_popup_active(ctx)
                    || (self.drawing_session.is_some() && (self.menu_modal_open() || self.cad.quick_open()))
                {
                    input_events.retain(|event| !matches!(event, egui::Event::Key { key: Key::Enter | Key::C | Key::Escape, .. }));
                }
                let order_workspace_escape = input_events.iter().any(is_escape_press)
                    && take_deferred_workspace_escape(ctx);
                let modifiers = ctx.input(|input| input.modifiers);
                let held = (super::snap_modifier::held(modifiers), modifiers.shift);
                let modifier_transition = self.snap_modifiers_were_held != held;
                self.snap_modifiers_were_held = held;
                let has_pointer_event = input_events.iter().any(|event| matches!(event,
                    egui::Event::PointerMoved(_) | egui::Event::PointerButton { .. }
                    | egui::Event::PointerGone | egui::Event::WindowFocused(false)));
                let record_transform_motion = has_pointer_event && self.automation.is_some()
                    && ctx.input(|input| input.raw.viewports.len() == 1);
                // Only a genuinely modifier-only frame needs an extra move. Never
                // append a synthetic movement after a real release or focus loss.
                if !input_owned && modifier_transition && !has_pointer_event && ctx.input(|input| input.focused) {
                    if let Some(pos) = ctx.pointer_hover_pos() {
                        input_events.push(egui::Event::PointerMoved(pos));
                    }
                }
                let primary_release = input_events.iter().rev().find_map(|event| match event {
                    egui::Event::PointerButton { pos, button: PointerButton::Primary,
                        pressed: false, modifiers } => Some((*pos, *modifiers)),
                    _ => None,
                });
                let mut primary_released = primary_release.is_some();
                if self.fit {
                    let area = self.fit_area.take();
                    let bounds = if let Some(area) = area {
                        if self.editing_pool.is_some() { Some(area) }
                        else { workspace.active().map(|frame| frame.map_bounds(area)) }
                    } else if self.editing_pool.is_some() {
                        self.editable_objects().filter(|o| self.doc.artwork_visible(o)).map(|o| o.bounds())
                            .reduce(|a,b| a.union(b))
                    } else {
                        let artwork = std::mem::take(&mut self.fit_artwork);
                        workspace.active().map(|frame| {
                            self.doc.active_objects()
                                .filter(|o| artwork && self.doc.artwork_visible(o) && self.doc.construction_guide(o).is_none())
                                .map(|o| frame.map_bounds(o.bounds()))
                                .fold(frame.rect(), |all, next| all.union(next))
                        })
                    };
                    if let Some(bounds) = bounds {
                        if let Some(fit) = crate::workspace_canvas::fit_rect(
                            bounds,
                            [rect.width() as f64, rect.height() as f64],
                            PAGE_FIT_PADDING,
                        ) {
                            ctx.request_repaint();
                            self.zoom = fit.zoom as f32;
                            self.offset = Vec2::new(fit.offset[0] as f32, fit.offset[1] as f32);
                        }
                    }
                    self.fit = false;
                }
                self.constrain_page(workspace.active(), rect);
                if let Some(frame)=workspace.active(){self.remember_page_view(frame);}
                let workspace_frames: Vec<_> = workspace.frames().iter().map(|f| (f.id, screen_rect(f.rect(), rect, self.offset, self.zoom))).collect();
                let mut page_control_rects = if self.page_focus.active { Vec::new() } else { self.canvas_job_controls(ui, ctx, rect, &workspace_frames) };
                let page_actions_available = !self.menu_modal_open();
                let mut page_action = None;
                for frame in workspace.frames() {
                    if self.page_focus.active { break; }
                    let page_rect = screen_rect(frame.rect(), rect, self.offset, self.zoom);
                    let Some(band) = visible_page_header(page_rect, &workspace_frames, self.zoom, rect)
                        .filter(|band| page_header_has_actions(*band)) else { continue; };
                    let [fit, settings] = page_header_action_rects(band);
                    let page_name = self.doc.pages.iter().find(|page| page.id == frame.id)
                        .map_or("Page", |page| page.name.as_str());
                    page_control_rects.extend([fit, settings]);
                    let fit_label = super::localization::text_with(ctx, "canvas.fit_page",
                        &[("name", page_name.to_owned())]);
                    let settings_label = super::localization::text_with(ctx, "canvas.page_settings",
                        &[("name", page_name.to_owned())]);
                    let fit = page_header_button(
                        ui, frame.id, rect, fit, ("fit-page", &fit_label), page_actions_available, page_accent,
                    );
                    if fit.clicked() {
                        page_action = Some((frame.id, true));
                    }
                    let gear = page_header_button(
                        ui, frame.id, rect, settings, ("settings", &settings_label), page_actions_available, page_accent,
                    );
                    if gear.clicked() { let _ = self.activate_page_from_canvas(frame.id); }
                    self.workspace_access_popup(ui, ctx, &gear, ("page-menu", frame.id), Some("workspace.active_page"));
                }
                if let Some((page_id, fit_page)) = page_action {
                    if fit_page {
                        if self.activate_page_from_canvas(page_id).is_ok() {
                            self.fit = true;
                        }
                    } else {
                        self.open_page_settings_from_canvas(page_id);
                    }
                    workspace = self.visible_workspace();
                }
                if response.hovered() {
                    if let Some(pointer) = ctx.pointer_hover_pos().filter(|p|
                        ctx.layer_id_at(*p) == Some(ui.layer_id())
                        && !page_control_rects.iter().any(|control| control.contains(*p))) {
                        let mut camera = (self.zoom, self.offset);
                        if super::navigation::navigate(&input_events,
                            self.preferences.display.scroll_navigation, pointer, rect,
                            &mut camera, [0.05, 50.]) {
                            (self.zoom, self.offset) = camera;
                            self.constrain_page(workspace.active(), rect);
                            ctx.request_repaint();
                            self.snap_feedback = None;
                        }
                    }
                }
                let pan = !input_owned && (self.tool == Tool::Pan || ctx.input(|i| i.key_down(Key::Space)));
                let canvas_layer = ui.layer_id();
                let handle_point_in_canvas = |position| {
                    rect.contains(position)
                        && ctx.layer_id_at(position) == Some(canvas_layer)
                        && !page_control_rects.iter().any(|control| control.contains(position))
                };
                if self.tool == Tool::Cad {
                    let pointer=ctx.pointer_hover_pos().filter(|pos| !input_owned && !pan && handle_point_in_canvas(*pos));
                    self.cad_pointer(ctx, rect, pointer, false,ctx.input(|i|i.modifiers));
                }
                if input_owned || pan || (!matches!(self.tool, Tool::Cad | Tool::Drawing(_) | Tool::Rectangle | Tool::Circle | Tool::Ellipse) && self.drag.is_none()
                    && !self.transform_snap_override_active() && !self.move_snap_override_active()
                    && !self.measure_snap_active() && !self.node_drag_active()) {
                    self.snap_feedback = None;
                }
                let mut rotation_consumed = false;
                if !input_events.is_empty() {
                    // Process ordered pointer events, including press/move/release delivered in
                    // one frame. Tool transactions must not depend on display refresh rate.
                    // key_down reports the end of the frame. Replay Space transitions
                    // in order so a fast press and release still belongs to the pan.
                    let mut space = input_events.iter().find_map(|e| match e {
                        egui::Event::Key { key: Key::Space, pressed, repeat: false, .. } => Some(!pressed),
                        _ => None,
                    }).unwrap_or(pan);
                    for event in input_events {
                        match &event {
                            egui::Event::Key { key: Key::Space, pressed, .. } => space = *pressed,
                            egui::Event::WindowFocused(false) => {
                                space = false;
                                self.discard_primary_release = true;
                            }
                            egui::Event::PointerButton { button: PointerButton::Primary, pressed: true, .. } => {
                                self.discard_primary_release = false;
                            }
                            _ => {}
                        }
                        let pan = self.tool == Tool::Pan || space;
                        let escape = is_escape_press(&event);
                        if ends_escape_press(&event) {
                            self.transform_escape_held = false;
                        }
                        if matches!(&event, egui::Event::WindowFocused(false) | egui::Event::PointerGone) {
                            if let Some(conic)=&mut self.conic {conic.clear_pointer();}
                        }
                        if matches!(&event, egui::Event::WindowFocused(false)) {
                            primary_released = false;
                            if let Some(session) = &mut self.drawing_session {
                                session.cancel_pending_press();
                            }
                        }
                        if escape || matches!(&event, egui::Event::WindowFocused(false)) {
                            self.cancel_drag();
                            self.cancel_node_drag();
                            take_marquee_state(ctx);
                            self.snap_feedback = None;
                        }
                        if escape || matches!(&event,
                            egui::Event::PointerGone | egui::Event::WindowFocused(false)
                            | egui::Event::PointerButton { button: PointerButton::Secondary, pressed: true, .. }) {
                            self.snap_feedback = None;
                            self.cancel_selector_click();
                            self.scissors_hover(None);
                        }
                        let transform_pointer = match &event {
                            egui::Event::PointerButton { pos, .. } | egui::Event::PointerMoved(pos) => Some(*pos),
                            _ => ctx.pointer_hover_pos(),
                        };
                        let allow_rotation = !pan
                            && transform_pointer.is_some_and(handle_point_in_canvas)
                            && (self.editing_pool.is_some() || workspace.active().is_some_and(|frame| frame.visible));
                        if !allow_rotation && matches!(&event, egui::Event::PointerButton {
                            button: PointerButton::Primary, pressed: true, ..
                        }) {
                            self.cancel_selector_click();
                        }
                        if self.content_placement.is_some() && !pan {
                            match &event {
                                egui::Event::PointerButton { button: PointerButton::Secondary, pressed: true, .. } => {
                                    self.content_placement = None;
                                    continue;
                                }
                                egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers, .. }
                                    if rect.contains(*pos) && response.contains_pointer()
                                        && !page_control_rects.iter().any(|control| control.contains(*pos)) => {
                                    let point = self.workspace_point(*pos, rect);
                                    if let Some(frame) = workspace.page_at(point).filter(|frame| frame.visible) {
                                        let kind = self.content_placement;
                                        if let Err(error) = self.activate_page_from_canvas(frame.id) {
                                            self.notice = error;
                                            continue;
                                        }
                                        self.content_placement = kind;
                                        workspace = self.visible_workspace();
                                        let local = self.world(*pos, rect);
                                        let anchor = self.snap_result_with_control(local, super::snap_modifier::held(*modifiers))
                                            .map_or(local, |snap| [snap.point.x, snap.point.y]);
                                        self.confirm_content_placement(anchor);
                                    }
                                    continue;
                                }
                                egui::Event::PointerButton { button: PointerButton::Primary, .. }
                                | egui::Event::PointerMoved(_) => continue,
                                _ => {}
                            }
                        }
                        if self.text_editor.is_some() && !pan {
                            let admitted = transform_pointer.is_some_and(handle_point_in_canvas)
                                && response.contains_pointer();
                            if self.text_pointer_event(ctx, &event, rect, admitted) {
                                rotation_consumed = true;
                                continue;
                            }
                        }
                        if self.move_pointer_event(&event, rect, allow_rotation, ctx) {rotation_consumed = true; continue;}
                        let control = ctx.input(|i| super::snap_modifier::held(i.modifiers));
                        let transform_handled = self.rotation_handle_event(&event, rect, allow_rotation, control) || {
                            let locked = ctx.data_mut(|data| data.get_temp::<bool>(egui::Id::new("sparkline-aspect-lock"))).unwrap_or(true);
                            self.scale_handle_event(&event, rect, allow_rotation, locked, control)
                        };
                        if transform_handled {
                            if escape {
                                self.transform_escape_held = true;
                            }
                            if record_transform_motion && matches!(event, egui::Event::PointerMoved(_)) {
                                self.transform_motion_frames.mark_movement();
                            }
                            rotation_consumed = true;
                            continue;
                        }
                        if order_workspace_escape && escape {
                            if !self.menu_modal_open() {
                                self.escape_workspace();
                            }
                            continue;
                        }
                        match event {
                            egui::Event::PointerButton {
                                pos,
                                button,
                                pressed: true,
                                modifiers,
                                ..
                            } if rect.contains(pos) && response.contains_pointer() => {
                                let started_cad = (self.tool == Tool::Cad && self.cad.reference().is_some()).then_some(self.doc.active_page);
                                if page_control_rects.iter().any(|control| control.contains(pos)) {
                                    continue;
                                }
                                if button == PointerButton::Primary && !pan && self.live_shape_blocks_output() {
                                    continue;
                                }
                                if button == PointerButton::Secondary {
                                    self.capture_artwork_context(ctx, self.world(pos, rect));
                                }
                                if button == PointerButton::Primary
                                    && !pan
                                    && !self.canvas_drag_active()
                                    && self.drawing_session.is_none()
                                    && self.modifier.is_none()
                                    && self.text_editor.is_none()
                                    && self.effect_editor.is_none()
                                    && self.image_editor.is_none()
                                    && self.code_editor.is_none()
                                    && self.node_editor.is_none()
                                    && self.path_editing_editor.is_none()
                                    && self.scissors_editor.is_none()
                                    && self.measure_editor.is_none()
                                    && self.move_editor.is_none()
                                    && !self.laser_targeting_active()
                                {
                                    let workspace_point = self.workspace_point(pos, rect);
                                    let pool_hit = if !self.page_focus.active && self.tool == Tool::Select
                                        && (self.editing_pool.is_some_and(|job|
                                            self.hit_at_location(crate::document::ArtworkLocation::Unplaced { unplaced_job: job },
                                                [workspace_point.x, workspace_point.y]).is_some())
                                            || workspace.page_at(workspace_point).is_none()) {
                                        self.doc.jobs.iter().filter(|job| Some(job.id) == self.editing_pool)
                                            .chain(self.doc.jobs.iter().rev().filter(|job| Some(job.id) != self.editing_pool)).find_map(|job| {
                                            let location = crate::document::ArtworkLocation::Unplaced { unplaced_job: job.id };
                                            self.hit_at_location(location, [workspace_point.x, workspace_point.y]).map(|_| job.id)
                                        })
                                    } else { None };
                                    if let Some(job) = pool_hit {
                                        if let Err(error) = self.activate_unplaced(job) {
                                            self.notice = error;
                                            continue;
                                        }
                                    } else if let Some(target) = self.press_page(&workspace, workspace_point) {
                                        if target != self.doc.active_page || self.editing_pool.is_some() {
                                            let drawing_tool = self.tool;
                                            if let Err(error) =
                                                self.activate_page_from_canvas(target)
                                            {
                                                self.notice = error;
                                                continue;
                                            }
                                            if matches!(drawing_tool, Tool::Cad | Tool::Rectangle | Tool::Circle | Tool::Ellipse) {
                                                self.tool = drawing_tool;
                                            }
                                            workspace = self.visible_workspace();
                                        }
                                    }
                                }
                                if button == PointerButton::Primary
                                    && !pan
                                    && self.editing_pool.is_none()
                                    && workspace.active().is_some_and(|frame| !frame.visible)
                                {
                                    continue;
                                }
                                if button == PointerButton::Secondary
                                    && self.effect_handle_drag_active()
                                {
                                    self.cancel_effect_handle_drag();
                                    continue;
                                }
                                if button == PointerButton::Middle
                                    || (button == PointerButton::Primary && pan)
                                {
                                    if button == PointerButton::Primary {
                                        self.discard_primary_release = true;
                                    }
                                    self.pan_last = Some(pos);
                                } else if button == PointerButton::Primary && self.tool == Tool::Cad {
                                    if handle_point_in_canvas(pos) {
                                        self.cad_pointer(ctx,rect,Some(pos),true,modifiers);
                                        if started_cad.is_some_and(|page| page != self.doc.active_page) && self.cad.reference().is_some() {
                                            self.notice = self.notice_text("cad.restarted_page");
                                        }
                                    }
                                } else if button == PointerButton::Primary && self.conic.is_some() {
                                    self.conic_press(ctx,pos);
                                } else if button == PointerButton::Primary
                                    && self.laser_targeting_active()
                                {
                                    let point = self.world(pos, rect);
                                    self.accept_laser_target(point);
                                } else if button == PointerButton::Primary
                                    && self.effect_editor.is_some()
                                {
                                    if let Some(handle) = self.effect_handle_at(pos, rect) {
                                        if let Err(error) = self.begin_effect_handle_drag(handle) {
                                            self.fail_effect_canvas_action(error);
                                        }
                                    }
                                } else if button == PointerButton::Primary
                                    && self.symbol_placement.is_some()
                                {
                                    let point = self.snap_point(self.world(pos, rect));
                                    if let Err(error) = self.place_symbol_at(point) {
                                        self.fail_symbol_canvas_action(error);
                                    }
                                } else if button == PointerButton::Primary && self.scissors_editor.is_some() {
                                    let point = self.world(pos, rect);
                                    self.scissors_click(Point::new(point[0], point[1]), modifiers.ctrl || modifiers.command, modifiers.shift);
                                } else if button == PointerButton::Primary
                                    && self.path_editing_editor.is_some()
                                {
                                    let point = self.world(pos, rect);
                                    self.path_editor_pointer(Point::new(point[0], point[1]));
                                } else if button == PointerButton::Primary
                                    && self.node_editor.is_some()
                                {
                                    let point = self.world(pos, rect);
                                    self.node_pointer(
                                        Point::new(point[0], point[1]),
                                        super::node_editor::NodePointerPhase::Down,
                                        modifiers.shift,
                                        modifiers.ctrl || modifiers.command,
                                        8. / self.zoom as f64,
                                    );
                                } else if button == PointerButton::Primary
                                    && self.measure_editor.is_some()
                                {
                                    self.measure_side_pointer(self.world(pos, rect), world_hit_tolerance(self.zoom), true);
                                    self.measure_snap_pointer(self.world(pos, rect), super::snap_modifier::held(modifiers), true);
                                } else if button == PointerButton::Primary
                                    && (matches!(self.tool, Tool::Drawing(DrawingKind::BezierPath)) || self.radial_shape_tool())
                                    && self.modifier.is_none()
                                    && self.text_editor.is_none()
                                    && self.effect_editor.is_none()
                                    && self.image_editor.is_none()
                                    && self.code_editor.is_none()
                                    && self.node_editor.is_none()
                                {
                                    let raw = self.world(pos, rect);
                                    let world = self.drawing_snap_point(ctx, raw, modifiers.shift, super::snap_modifier::held(modifiers));
                                    self.drawing_event(DrawingEvent::PointerDown {
                                        world,
                                        modifiers: DrawingModifiers {
                                            shift: modifiers.shift,
                                        },
                                    });
                                } else if button == PointerButton::Primary
                                    && self.modifier.is_none()
                                    && self.text_editor.is_none()
                                    && self.effect_editor.is_none()
                                    && self.image_editor.is_none()
                                    && self.code_editor.is_none()
                                    && self.node_editor.is_none()
                                    && self.move_editor.is_none()
                                    && !matches!(self.tool, Tool::Drawing(_))
                                    && !self.canvas_drag_active()
                                {
                                    self.finish_edit();
                                    let raw = self.world(pos, rect);
                                    let control = self.tool != Tool::Select
                                        && super::snap_modifier::allows_initial_override(ctx)
                                        && super::snap_modifier::held(modifiers);
                                    let candidate = self.snap_result_with_control(raw, control);
                                    let start = candidate.map_or(raw, |result| [result.point.x, result.point.y]);
                                    if self.tool != Tool::Select {
                                        self.snap_feedback = candidate;
                                        self.start_primitive_drag(pos, start);
                                        continue;
                                    }
                                    let (mut id, handle) = self.selection_pointer_target(pos, rect);
                                    if id.is_none() {
                                        set_marquee_state(
                                            ctx,
                                            MarqueeState {
                                                start: pos,
                                                current: pos,
                                                base: Arc::new(self.selection.clone()),
                                                primary: self.selected,
                                                scope: self.current_group_scope(),
                                                additive: modifiers.shift,
                                                revision: self.revision,
                                                page_id: self.doc.active_page,
                                            },
                                        );
                                        self.drag = None;
                                        continue;
                                    }
                                    self.rotation_handles.body_click = handle.is_none()
                                        && modifiers == egui::Modifiers::NONE
                                        && id.is_some_and(|id| self.is_selected(id));
                                    if !self.rotation_handles.body_click {
                                        self.cancel_selector_click();
                                        self.rotation_handles.enabled = false;
                                    }
                                    self.select_hit(id, modifiers.shift);
                                    // Shift-click can toggle an object or its complete group out
                                    // of the selection. A deselected hit must not begin a drag.
                                    id = drag_target_after_selection(
                                        id,
                                        id.is_some_and(|id| self.is_selected(id)),
                                    );
                                    if let Some(id) = id {
                                        self.begin_artwork_drag(pos, start, id, handle);
                                    }
                                }
                            }
                            egui::Event::PointerMoved(pos) => {
                                if self.conic.is_some() && !pan && self.pan_last.is_none() {
                                    if allow_rotation {
                                        self.conic_hover(ctx,self.world(pos,rect),ctx.input(|i|i.modifiers));
                                    } else if let Some(conic)=&mut self.conic {
                                        conic.clear_pointer();
                                    }
                                } else if self.effect_handle_drag_active() {
                                    let point = self.world(pos, rect);
                                    if let Err(error) = self.update_effect_handle_drag(
                                        Point::new(point[0], point[1]),
                                        ctx.input(|input| input.modifiers.shift),
                                    ) {
                                        self.fail_effect_canvas_action(error);
                                    }
                                } else if self.symbol_placement.is_some() {
                                    let point = self.snap_point(self.world(pos, rect));
                                    self.move_symbol_preview(point);
                                } else if let Some(last) = self.pan_last {
                                    self.offset += pos - last;
                                    self.constrain_page(workspace.active(), rect);
                                    self.pan_last = Some(pos);
                                } else if let Some(mut marquee) = marquee_state(ctx) {
                                    if !marquee_context_is_current(
                                        &marquee,
                                        self.revision,
                                        self.doc.active_page,
                                        self.tool == Tool::Select,
                                        ctx.input(|input| input.focused),
                                    ) {
                                        take_marquee_state(ctx);
                                    } else {
                                        marquee.current = pos;
                                        set_marquee_state(ctx, marquee);
                                    }
                                } else if self.scissors_editor.is_some() {
                                    let point = self.world(pos, rect);
                                    self.scissors_hover(Some(Point::new(point[0], point[1])));
                                } else if self.path_editing_editor.as_ref().is_some_and(|editor|editor.kind==super::path_editing_editor::PathEditorKind::Trim) {
                                    let point=self.world(pos,rect);
                                    self.path_editor_hover(Some(Point::new(point[0],point[1])));
                                } else if self.node_editor.is_some() {
                                    let point = self.world(pos, rect);
                                    let mods = ctx.input(|i| i.modifiers);
                                    self.node_pointer(
                                        Point::new(point[0], point[1]),
                                        super::node_editor::NodePointerPhase::Move,
                                        mods.shift,
                                        super::snap_modifier::held(mods),
                                        8. / self.zoom as f64,
                                    );
                                } else if self.measure_editor.is_some() {
                                    self.measure_side_pointer(self.world(pos, rect), world_hit_tolerance(self.zoom), false);
                                    self.measure_snap_pointer(self.world(pos, rect), ctx.input(|i| super::snap_modifier::held(i.modifiers)), false);
                                } else if matches!(self.tool, Tool::Drawing(_)) {
                                    let shift = ctx.input(|i| i.modifiers.shift);
                                    let raw = self.world(pos, rect);
                                    let world = self.drawing_snap_point(ctx, raw, shift, ctx.input(|i| super::snap_modifier::held(i.modifiers)));
                                    let event = if matches!(
                                        self.tool,
                                        Tool::Drawing(DrawingKind::BezierPath)
                                    ) && self.drawing_handle_drag_active()
                                    {
                                        DrawingEvent::PointerDrag {
                                            world,
                                            modifiers: DrawingModifiers { shift },
                                        }
                                    } else {
                                        DrawingEvent::PointerMove {
                                            world,
                                            modifiers: DrawingModifiers { shift },
                                        }
                                    };
                                    self.drawing_event(event);
                                } else if self.canvas_drag_active() {
                                    self.update_canvas_drag(pos, rect, ctx.input(|i| super::snap_modifier::held(i.modifiers)), ctx.input(|i| i.modifiers.shift));
                                    ctx.request_repaint();
                                } else if matches!(self.tool, Tool::Rectangle | Tool::Circle | Tool::Ellipse) {
                                    self.snap_feedback = if allow_rotation {
                                        self.snap_result_with_control(self.world(pos, rect), super::snap_modifier::allows_initial_override(ctx) && super::snap_modifier::held(modifiers))
                                    } else {
                                        None
                                    };
                                }
                            }
                            egui::Event::PointerButton {
                                pos,
                                button,
                                pressed: false,
                                modifiers,
                                ..
                            } => {
                                if button == PointerButton::Primary {
                                    // The press owns its release even if Space was released first.
                                    if std::mem::take(&mut self.discard_primary_release) {
                                        self.pan_last = None;
                                        primary_released = false;
                                        continue;
                                    }
                                    if self.finish_marquee(ctx, rect, pos, response.hovered()) {
                                        self.pan_last = None;
                                        continue;
                                    } else if self.conic.is_some() {
                                        self.conic_release(ctx,rect,pos,modifiers);
                                    } else if self.effect_handle_drag_active() {
                                        self.finish_effect_handle_drag();
                                    } else if self.node_editor.is_some() {
                                        {
                                            // The release event owns its position even outside hover.
                                            let point = self.world(pos, rect);
                                            self.node_pointer(
                                                Point::new(point[0], point[1]),
                                                super::node_editor::NodePointerPhase::Up,
                                                modifiers.shift,
                                                super::snap_modifier::held(modifiers),
                                                8. / self.zoom as f64,
                                            );
                                        }
                                    } else if (self.radial_shape_tool() && self.drawing_session.as_ref().is_some_and(|s| s.is_dragging_radial())) || (matches!(
                                        self.tool,
                                        Tool::Drawing(DrawingKind::BezierPath)
                                    ) && self.drawing_handle_drag_active())
                                    {
                                        let raw = self.world(pos, rect);
                                        let world = self.drawing_snap_point(ctx, raw, modifiers.shift, super::snap_modifier::held(modifiers));
                                        self.drawing_event(DrawingEvent::PointerUp {
                                            world,
                                            modifiers: DrawingModifiers {
                                                shift: modifiers.shift,
                                            },
                                        });
                                    } else if self.canvas_drag_active() {
                                        self.update_canvas_drag(pos, rect, super::snap_modifier::held(modifiers), modifiers.shift);
                                        let drop_page = handle_point_in_canvas(pos)
                                            .then(|| workspace.page_at(self.workspace_point(pos, rect)))
                                            .flatten().filter(|frame| frame.visible).map(|frame| frame.id);
                                        self.finish_artwork_drag(ctx, drop_page);
                                        if !self.page_focus.active && workspace.active().map(|frame| frame.id) != Some(self.doc.active_page) {
                                            workspace = crate::workspace_canvas::WorkspaceLayout::from_document(&self.doc);
                                        }
                                        self.finish_primitive_drag();
                                        ctx.request_repaint();
                                    }
                                }
                                self.pan_last = None;
                            }
                            egui::Event::Key {
                                key: Key::Escape,
                                pressed: true,
                                repeat: false,
                                ..
                            } if marquee_state(ctx).is_some() => {
                                take_marquee_state(ctx);
                            }
                            egui::Event::PointerGone if marquee_state(ctx).is_some() => {
                                take_marquee_state(ctx);
                            }
                            egui::Event::Key {
                                key: Key::Escape,
                                pressed: true,
                                repeat: false,
                                ..
                            } if self.effect_handle_drag_active() => {
                                self.cancel_effect_handle_drag();
                            }
                            egui::Event::Key {
                                key: Key::Escape,
                                pressed: true,
                                repeat: false,
                                ..
                            } if self.laser_targeting_active() => {
                                self.cancel_laser_targeting();
                            }
                            egui::Event::Key {
                                key: Key::Escape,
                                pressed: true,
                                repeat: false,
                                ..
                            } if matches!(self.tool, Tool::Drawing(_)) => {
                                self.drawing_event(DrawingEvent::Escape);
                            }
                            egui::Event::Key {
                                key: Key::Enter,
                                pressed: true,
                                repeat: false,
                                modifiers,
                                ..
                            } if modifiers == egui::Modifiers::NONE && matches!(self.tool, Tool::Drawing(_))
                                && self.drawing_session.as_ref().is_some_and(|s|s.can_finish()) => {
                                self.drawing_event(DrawingEvent::Finish);
                            }
                            egui::Event::Key {
                                key: Key::C,
                                pressed: true,
                                repeat: false,
                                modifiers,
                                ..
                            } if modifiers == egui::Modifiers::NONE && matches!(
                                self.tool,
                                Tool::Drawing(
                                    DrawingKind::Polyline
                                        | DrawingKind::BezierPath
                                        | DrawingKind::BSpline { .. }
                                )
                            ) =>
                            {
                                self.drawing_event(DrawingEvent::Close);
                            }
                            _ => {}
                        }
                    }
                    if let Tool::Drawing(kind) = self.tool {
                        let is_bezier = kind == DrawingKind::BezierPath;
                        let double_click = response.double_clicked_by(PointerButton::Primary);
                        let click = response.clicked_by(PointerButton::Primary);
                        if primary_released && !pan && !self.radial_shape_tool() && (double_click || (click && !is_bezier)) {
                            if let Some((pos, release_modifiers)) = primary_release {
                                let modifiers = DrawingModifiers { shift: release_modifiers.shift };
                                let raw = self.world(pos, rect);
                                let world = self.drawing_snap_point(ctx, raw, modifiers.shift, super::snap_modifier::held(release_modifiers));
                                let event = if double_click
                                    && matches!(
                                        kind,
                                        DrawingKind::Polyline
                                            | DrawingKind::BezierPath
                                            | DrawingKind::BSpline { .. }
                                    ) {
                                    DrawingEvent::DoubleClick {
                                        world,
                                        modifiers,
                                    }
                                } else {
                                    DrawingEvent::Click {
                                        world,
                                        modifiers,
                                    }
                                };
                                self.drawing_event(event);
                            }
                        }
                    }
                    if primary_released && !pan && response.clicked_by(PointerButton::Primary) {
                        if let Some(pos) = response.interact_pointer_pos().filter(|pos| {
                            rect.contains(*pos) && ctx.layer_id_at(*pos) == Some(ui.layer_id())
                        }) {
                            let marker = self.corner_rounding_markers().into_iter()
                                .map(|marker| {
                                    let screen = self.screen([marker.point.x, marker.point.y], rect);
                                    (marker, screen.distance(pos))
                                })
                                .filter(|(_, distance)| *distance <= 7.)
                                .min_by(|left, right| left.1.total_cmp(&right.1));
                            if let Some((marker, _)) = marker {
                                self.toggle_corner_rounding_marker(marker.id);
                                rotation_consumed = true;
                            }
                        }
                    }
                    if primary_released
                        && !rotation_consumed
                        && response.double_clicked()
                        && self.text_editor.is_none()
                        && self.tool == Tool::Select
                        && self.drag.is_none()
                        && self.editor_input(ctx).admits(EditorAction::Open)
                    {
                        self.cancel_selector_click();
                        if let Some(pos) = response.interact_pointer_pos() {
                            if let Some(id) = self.hit(self.world(pos, rect)) {
                                self.select_single(Some(id));
                                let object = self.doc.objects.iter().find(|o| o.id == id).unwrap();
                                let action = if self.doc.box_families.iter().any(|family| {
                                    family.members.iter().any(|member| member.object_id == id)
                                }) {
                                    Some(MenuAction::BoxDesigner)
                                } else if self
                                    .doc
                                    .linked_artwork
                                    .iter()
                                    .any(|link| link.output_id == id)
                                {
                                    Some(MenuAction::EditLink)
                                } else if matches!(
                                    object.content_source,
                                    Some(ContentSource::Drawing(_))
                                ) {
                                    Some(MenuAction::EditGeometry)
                                } else if matches!(object.geometry, Geometry::Image { .. }) {
                                    Some(MenuAction::EditImage)
                                } else if matches!(
                                    object.content_source,
                                    Some(ContentSource::Text(_) | ContentSource::TextOnPath(_))
                                ) {
                                    Some(MenuAction::EditText)
                                } else if let Some(ContentSource::Code(source)) =
                                    &object.content_source
                                {
                                    Some(match source.kind {
                                        CodeKind::Qr => MenuAction::CodeGenerator,
                                        CodeKind::Code128 => MenuAction::CodeGeneratorBarcode,
                                    })
                                } else if matches!(
                                    object.content_source,
                                    Some(ContentSource::Effects(_))
                                ) {
                                    Some(MenuAction::Effects)
                                } else {
                                    None
                                };
                                if let Some(action) = action {
                                    self.dispatch_menu(ctx, action);
                                    // Retyping starts where the text was pressed.
                                    let point = self.world(pos, rect);
                                    if let Some(editor) = self.text_editor.as_mut() {
                                        editor.point_caret_at(point);
                                    }
                                }
                            }
                        }
                    }
                }
                if !input_owned {
                    self.artwork_context_menu(&response);
                    self.advance_selector_click(ctx);
                }
                let active_frame = workspace.active();
                self.constrain_page(active_frame, rect);
                let page = active_frame.map_or(rect, |frame| {
                    screen_rect(frame.rect(), rect, self.offset, self.zoom)
                });
                let painted_frames: Vec<_> = workspace.frames().iter().map(|f|
                    (f.id, screen_rect(f.rect(), rect, self.offset, self.zoom))).collect();
                for frame in workspace.frames() {
                    let page_rect = screen_rect(frame.rect(), rect, self.offset, self.zoom);
                    if !page_rect.expand(30.0).intersects(rect) {
                        continue;
                    }
                    painter.rect_filled(
                        page_rect.translate(Vec2::new(3., 4.)),
                        1.,
                        Color32::from_black_alpha(18),
                    );
                    painter.rect_filled(
                        page_rect,
                        0.,
                        page_background(self.preferences.display.white_page, frame.visible, workspace_background),
                    );
                    if frame.active && frame.visible {
                        self.paint_page_photo(&painter, page_rect);
                    }
                    let border = if frame.active {
                        Stroke::new(1.6, page_accent)
                    } else if frame.visible {
                        Stroke::new(1.0, Color32::from_gray(168))
                    } else {
                        Stroke::new(1.0, Color32::from_gray(145))
                    };
                    painter.rect_stroke(page_rect, 0., border, StrokeKind::Outside);
                    if self.page_focus.active { continue; }
                    let page_name = self
                        .doc
                        .pages
                        .iter()
                        .find(|page| page.id == frame.id)
                        .map_or("Page", |page| page.name.as_str());
                    let title_color = page_ink(workspace_background,frame.active);
                    if let Some(band) = page_header_band(page_rect, &painted_frames, self.zoom) {
                        let reserved = if page_header_has_actions(band) { 2. * (band.height() + 2.) } else { 0. };
                        let mut title = egui::text::LayoutJob::simple_singleline(
                            page_name.to_owned(), FontId::proportional(if band.height() < 24. { 12. } else { 14. }), title_color);
                        title.wrap.max_width = (band.width() - reserved).max(1.0);
                        title.wrap.max_rows = 1;
                        title.wrap.break_anywhere = true;
                        let title = painter.layout_job(title);
                        let title_pos = Pos2::new(band.left(), band.center().y - title.size().y * 0.5);
                        let title_rect = Rect::from_min_size(title_pos, title.size()).intersect(band);
                        painter.with_clip_rect(band.intersect(rect)).galley(title_pos, title, title_color);
                        ui.interact(title_rect, ui.id().with(("page-title", frame.id)), Sense::hover())
                            .on_hover_text(page_name);
                    }
                }
                let clipped = painter.with_clip_rect(page.intersect(rect));
                if self.grid && active_frame.is_some_and(|frame| frame.visible) {
                    let page_size = self.doc.page_size();
                    if let Some(step) = adaptive_grid_step(
                        self.doc.snapping.base_grid_step_mm(),
                        self.zoom as f64,
                        ctx.pixels_per_point() as f64,
                        page_size,
                    ) {
                        let lines = grid::GridLines::new(
                            page_background(self.preferences.display.white_page, true, workspace_background),
                            self.display_preview(), ctx.pixels_per_point());
                        for axis in 0..2 {
                            let count = (page_size[axis] / step).floor() as usize;
                            for n in 0..=count {
                            let a = if axis == 0 {
                                    [n as f64 * step, 0.]
                            } else {
                                    [0., n as f64 * step]
                            };
                            let b = if axis == 0 {
                                    [a[0], page_size[1]]
                            } else {
                                    [page_size[0], a[1]]
                            };
                            clipped.line_segment(
                                [self.screen(a, rect), self.screen(b, rect)],
                                lines.at(n),
                            );
                            }
                        }
                    }
                }
                if self.laser_targeting_active() {
                    if let Some(pointer) = ctx
                        .pointer_hover_pos()
                        .filter(|pointer| page.contains(*pointer))
                    {
                        let stroke = Stroke::new(1.5, Color32::from_rgb(190, 45, 45));
                        painter.line_segment(
                            [pointer - Vec2::new(10.0, 0.0), pointer + Vec2::new(10.0, 0.0)],
                            stroke,
                        );
                        painter.line_segment(
                            [pointer - Vec2::new(0.0, 10.0), pointer + Vec2::new(0.0, 10.0)],
                            stroke,
                        );
                        painter.circle_stroke(pointer, 5.0, stroke);
                    }
                }
                let highlighted = self.paint_engraving_areas(
                    ctx, &painter, rect, active_frame.is_some_and(|frame| frame.visible),
                );
                self.paint_canvas_rulers(ui, outer, rect);
                for path in [self.text_preview_path(), self.text_path_preview_path()]
                    .into_iter()
                    .flatten()
                {
                    self.paint_overlay_path(&painter, rect, path);
                }
                if !input_owned {
                    self.text_canvas(ctx, &painter, rect);
                }
                if let Some(paths) = self.copy_editor_preview_paths() {
                    for path in paths {
                        self.paint_overlay_path(&painter, rect, path);
                    }
                }
                if !ctx.input(|input|input.focused) || ctx.pointer_hover_pos().is_none() {
                    self.path_editor_hover(None);
                }
                if let Some(paths) = self.path_editor_preview_paths() {
                    for path in paths {
                        self.paint_overlay_path(&painter, rect, path);
                    }
                }
                if let Some(anchors) = self.path_editor_bridge_anchors() {
                    for point in anchors {
                        let center = self.screen([point.x, point.y], rect);
                        painter.circle_filled(center, 4.0, ORANGE);
                        painter.circle_stroke(center, 6.0, Stroke::new(1.0, Color32::WHITE));
                    }
                }
                if let Some(objects) = self.variable_preview_objects() {
                    for object in objects {
                        self.paint_overlay_path(&painter, rect, &object.path());
                    }
                }
                if let Some(paths) = self.symbol_preview_paths() {
                    for path in paths {
                        self.paint_overlay_path(&painter, rect, &path);
                    }
                }
                self.paint_drawing_preview(&painter, rect);
                self.paint_conic(&painter, rect);
                self.node_workbench_frame(ctx, rect, &response);
                self.paint_node_overlay(&painter, rect);
                self.paint_node_trim(&painter, rect);
                self.paint_node_extend_target(&painter, rect);
                self.paint_node_workbench_hover(&painter, rect);
                if let Some((origin, paths)) = self.code_preview() {
                    for path in paths {
                        let placed = kurbo::Affine::translate((origin[0], origin[1])) * path.clone();
                        self.paint_overlay_path(&painter, rect, &placed);
                    }
                }
                self.paint_measure_overlay(&painter, rect);
                if let Some(path) = self.effect_original_preview_path() {
                    self.paint_overlay_path_color(
                        &painter,
                        rect,
                        &path,
                        Color32::from_gray(135),
                    );
                }
                for path in self.effect_preview_paths() {
                    self.paint_overlay_path(&painter, rect, path);
                }
                self.effect_preview_submitted();
                self.paint_effect_handles(&painter, rect);
                if let Some(result) = self.modifier.as_ref().and_then(|e| e.result.as_ref()) {
                    for path in &result.paths { self.paint_overlay_path(&painter, rect, path); }
                }
                // Artwork may intentionally sit outside the page while it is being arranged,
                // so cull against the canvas viewport rather than the page rectangle.
                let visible_canvas = rect.expand(16.);
                let move_preview = self.move_preview();
                let drag = self.drag.as_ref().filter(|drag| self.artwork_drag_current(drag));
                let cubic_preview = drag.and_then(|drag| drag.cubic_preview(&self.doc));
                let numeric = self.numeric_edit.as_ref().filter(|draft| self.numeric_draft_current(draft));
                let live_shape = if self.live_shape_current() { self.live_shapes.displayed_shape() } else { None };
                let observation = self.automation.is_some().then(|| {
                    observation::ArtworkLoopSample::begin(self.geometry_reads.borrow().stats())
                });
                for source in self.doc.objects.iter().filter(|o| self.doc.artwork_visible(o) || o.is_no_go()) {
                    if self.page_focus.active && !source.location.is_page(self.doc.active_page) { continue; }
                    let draft = cubic_preview.as_ref().or(live_shape).filter(|object| object.id == source.id);
                    let o = draft.unwrap_or(source);
                    if self.node_workbench_hides_artwork(o.id) || self.text_editor_hides(o.id) { continue; }
                    let Some(origin) = self.doc.location_origin(o.location) else {
                        continue;
                    };
                    if workspace.frame(o.location).is_some_and(|frame| !frame.visible) {
                        continue;
                    }
                    let active = o.location == self.editing_location();
                    let to_workspace = |point: Point| Point::new(point.x + origin[0], point.y + origin[1]);
                    let projection = numeric.filter(|draft| active && draft.includes(o.id));
                    let project = |point: Point| projection.map_or(point, |draft| draft.projection.map_point(point));
                    let bounds = draft.map_or_else(|| self.object_metrics(source).world, Object::bounds);
                    let bounds = projection.map_or(bounds, |draft| draft.projection.map_bounds(bounds));
                    let delta = drag.filter(|drag| active && drag.includes(o.id))
                        .and_then(|drag| drag.translation()).unwrap_or([0.; 2]);
                    let bounds = bounds + kurbo::Vec2::new(delta[0], delta[1]);
                    let workspace_bounds = kurbo::Rect::from_points(
                        to_workspace(bounds.origin()), to_workspace(Point::new(bounds.x1, bounds.y1)),
                    );
                    let moving = move_preview.as_ref().filter(|preview| active && preview.selected.contains(&o.id));
                    let painted_bounds = moving.map_or(workspace_bounds, |preview| workspace_bounds.union(kurbo::Rect::new(
                        workspace_bounds.x0 + preview.delta[0], workspace_bounds.y0 + preview.delta[1],
                        workspace_bounds.x1 + preview.delta[0], workspace_bounds.y1 + preview.delta[1])));
                    // Keep a small screen-space margin for strokes and selection handles.
                    if !screen_rect(painted_bounds, rect, self.offset, self.zoom)
                        .expand(painted_margin(self.preferences.display.minimum_path_stroke_px))
                        .intersects(visible_canvas)
                    {
                        continue;
                    }
                    let layer_color = self
                        .doc
                        .layers
                        .iter()
                        .find(|layer| layer.id == o.layer_id)
                        .map(|layer| layer.color)
                        .unwrap_or(o.color);
                    let layer_color = if !o.processing_assigned
                        && o.imported_source.as_ref().is_some_and(|source| {
                            source.format == crate::document::ImportedFormat::Svg
                        })
                    {
                        o.color
                    } else {
                        layer_color
                    };
                    let color = if o.is_no_go() { ORANGE } else if active {
                        Color32::from_rgb(layer_color[0], layer_color[1], layer_color[2])
                    } else {
                        Color32::from_rgba_premultiplied(
                            layer_color[0],
                            layer_color[1],
                            layer_color[2],
                            145,
                        )
                    };
                    let graphic_fill = shows_file_fill(o, self.preferences.display.file_fills)
                        && !highlighted.as_ref().is_some_and(|ids| ids.contains(&o.id));
                    let texture = if !o.is_no_go() && (matches!(o.geometry, Geometry::Image { .. }) || graphic_fill) {
                        object_texture(&mut self.textures,ctx,o,self.preferences.display.image_colors)
                    } else { None };
                    let subpaths = if !matches!(o.geometry, Geometry::Image { .. }) {
                        let pose = projection.and_then(|draft| o.placement.then(draft.projection).ok()).unwrap_or(o.placement);
                        Some(display_path(ctx, &o.local_path(), self.zoom, pose))
                    } else {None};
                    let guide_painter = self.doc.construction_guide(o).map(|guide| {
                        painter.with_clip_rect(screen_rect(guide.page + kurbo::Vec2::new(origin[0], origin[1]), rect, self.offset, self.zoom))
                    });
                    let poses = std::iter::once((delta,false)).chain(moving.map(|preview|(preview.delta,true)));
                    for (delta,is_preview) in poses {
                        let faded = !is_preview && moving.is_some_and(|preview|!preview.copy);
                        let line_color = if is_preview {ORANGE} else if faded {Color32::from_gray(135)} else {color};
                        if let Some(texture) = texture {
                            let quad=texture_page_quad(o).map(|point| {
                                let point = project(point);
                                self.workspace_screen(to_workspace(Point::new(point.x+delta[0],point.y+delta[1])),rect)
                            });
                            paint_textured_quad(&painter,texture,quad,if faded {Color32::from_white_alpha(75)} else if active {Color32::WHITE} else {Color32::from_white_alpha(145)});
                        }
                        if let Some(point) = crate::reference_points::reference_point(o) {
                            let point = project(point);
                            let page = Point::new(point.x + delta[0], point.y + delta[1]);
                            let marker = self.workspace_screen(to_workspace(page), rect);
                            paint_reference_marker(
                                &painter,
                                marker,
                                if active && self.is_selected(o.id) && !faded {
                                    ORANGE
                                } else {
                                    line_color
                                },
                            );
                        }
                        if let Some(subpaths)=&subpaths {
                            for subpath in subpaths.subpaths.iter() {
                                let points: Vec<_>=subpath.iter().map(|p| {
                                    let page=project(o.placement.map_point(Point::new(p[0],p[1])));
                                    self.workspace_screen(to_workspace(Point::new(page.x+delta[0],page.y+delta[1])),rect)
                                }).collect();
                                if o.is_no_go() && !subpaths.placeholder {
                                    no_go_overlay::paint(&painter, &points, line_color);
                                }
                                guide_painter.as_ref().unwrap_or(&painter).add(egui::Shape::line(points,Stroke::new(self.preferences.display.minimum_path_stroke_px,if subpaths.placeholder { ORANGE } else { line_color })));
                            }
                        }
                    }
                    if projection.is_none() && delta == [0.; 2] && moving.is_none() {
                        self.paint_object_dimensions(&painter, rect, o, bounds, origin);
                    }
                    if active && self.is_selected(o.id) && self.scale_handles.drag.is_none() && self.move_editor.is_none() {
                        if let Geometry::Curve { points } = &o.geometry {
                            if self.rotation_handles.enabled || self.rotation_handles.drag.is_some() || self.selection.len() > 1 { continue; }
                            let ps: Vec<_> = curve_control_page_points(o, points)
                                .iter()
                                .map(|page| {
                                    let page = project(*page);
                                    self.screen([page.x + delta[0], page.y + delta[1]], rect)
                                })
                                .collect();
                            for (a, b) in [(0, 1), (2, 3)] {
                                painter.line_segment([ps[a], ps[b]], Stroke::new(1., ORANGE));
                            }
                            for (i, p) in ps.iter().enumerate() {
                                painter.circle_filled(
                                    *p,
                                    if i == 0 || i == 3 { 5. } else { 4. },
                                    Color32::WHITE,
                                );
                                painter.circle_stroke(
                                    *p,
                                    if i == 0 || i == 3 { 5. } else { 4. },
                                    Stroke::new(1.8, ORANGE),
                                );
                            }
                        }
                    }
                }
                self.paint_sheet_patterns(ctx, &painter, rect, &workspace, page_background(self.preferences.display.white_page, true, workspace_background));
                self.paint_cad(&painter, rect);
                if let Some(observation) = observation {
                    self.canvas_artwork_observation = Some(observation.finish(
                        self.frames, self.geometry_reads.borrow().stats(),
                    ));
                }
                if self.editing_pool.is_none() {
                    if let Some([x,y]) = self.daily_fixed_position() {
                        let point = self.screen([x,self.doc.page_size()[1]-y],rect);
                        if rect.contains(point) {
                            let shape = [Vec2::new(0.,-6.),Vec2::new(6.,0.),Vec2::new(0.,6.),Vec2::new(-6.,0.)];
                            painter.add(egui::Shape::convex_polygon(shape.map(|v|point+v).to_vec(),Color32::from_rgb(0,139,203),Stroke::new(1.5,Color32::WHITE)));
                        }
                    }
                    if let Some([x, y]) = self.daily_head_position() {
                        let point = self.screen([x, self.doc.page_size()[1] - y], rect);
                        if rect.contains(point) {
                            for (color, width) in [(Color32::from_rgb(255, 244, 232), 3.4), (Color32::from_rgb(228, 79, 72), 1.5)] {
                                painter.circle_stroke(point, 7., Stroke::new(width, color));
                                painter.line_segment([point - Vec2::new(10., 0.), point + Vec2::new(10., 0.)], Stroke::new(width, color));
                                painter.line_segment([point - Vec2::new(0., 10.), point + Vec2::new(0., 10.)], Stroke::new(width, color));
                            }
                        }
                    }
                }
                // The reviewed raster/trace must remain above source artwork.
                self.paint_image_preview(&painter, rect);
                if let Some(paths)=self.path_editor_removed_paths() {
                    for path in paths {self.paint_overlay_path_color(&painter,rect,path,Color32::from_rgb(220,65,65));}
                }
                if let Some(paths) = self.scissors_removed_paths() {
                    for path in paths {
                        let display = display_path(ctx, path, self.zoom, crate::placement::AffinePlacement::identity());
                        for subpath in display.subpaths.iter() {
                            let points: Vec<_> = subpath.iter().map(|p| self.screen(*p, rect)).collect();
                            let halo = if ui.visuals().dark_mode { Color32::BLACK } else { Color32::WHITE };
                            painter.add(egui::Shape::line(points.clone(), Stroke::new(6., halo)));
                            painter.add(egui::Shape::line(points, Stroke::new(3.5, ORANGE)));
                        }
                    }
                }
                for marker in self.corner_rounding_markers() {
                    let point = self.screen([marker.point.x, marker.point.y], rect);
                    if !rect.expand(7.).contains(point) { continue; }
                    let supported = marker.support == crate::corner_rounding::CornerSupport::Supported;
                    let color = if !supported { Color32::from_gray(140) }
                        else if marker.selected { BLUE } else { ORANGE };
                    painter.circle_filled(point, 4., if marker.selected && supported { color } else { Color32::WHITE });
                    painter.circle_stroke(point, 4., Stroke::new(1.5, color));
                }
                let mut placement_hovered = false;
                if let Some(kind) = self.content_placement.filter(|_| !pan && response.hovered()) {
                    if let Some(pos) = ctx.pointer_hover_pos().filter(|&pos| handle_point_in_canvas(pos)) {
                        if let Some(frame) = workspace.page_at(self.workspace_point(pos, rect)).filter(|frame| frame.visible) {
                            let local = self.world(pos, rect);
                            let snapped = if frame.id == self.doc.active_page {
                                self.snap_result_with_control(local, ctx.input(|i| super::snap_modifier::held(i.modifiers)))
                            } else { None };
                            let origin = snapped.as_ref().map_or(pos, |snap| self.screen([snap.point.x, snap.point.y], rect));
                            self.snap_feedback = snapped;
                            let size = match kind {
                                super::content_placement::ContentPlacementKind::Text => [24., 10.],
                                super::content_placement::ContentPlacementKind::Image => [80., 60.],
                                super::content_placement::ContentPlacementKind::Code(crate::generators::CodeKind::Qr) => [30., 30.],
                                _ => [50., 15.],
                            };
                            let ghost = Rect::from_min_size(origin, Vec2::new(size[0], size[1]) * self.zoom);
                            painter.rect_filled(ghost, 0., ORANGE.gamma_multiply(0.12));
                            painter.rect_stroke(ghost, 0., Stroke::new(1.5, ORANGE), egui::StrokeKind::Inside);
                            painter.line_segment([origin - Vec2::new(7., 0.), origin + Vec2::new(7., 0.)], Stroke::new(1.5, ORANGE));
                            painter.line_segment([origin - Vec2::new(0., 7.), origin + Vec2::new(0., 7.)], Stroke::new(1.5, ORANGE));
                            placement_hovered = true;
                        }
                    }
                }
                self.paint_primitive_drag(&painter, rect);
                self.paint_move_overlay(&painter, rect);
                let handle_pointer = ctx.pointer_hover_pos().filter(|&pos| {
                    !input_owned && !pan && handle_point_in_canvas(pos)
                        && (self.editing_pool.is_some() || workspace.active().is_some_and(|frame| frame.visible))
                });
                let handle_cursor = if self.content_placement.is_none() {
                    let scale = self.paint_scale_handles(ui, &painter, rect, handle_pointer);
                    let rotation = self.paint_rotation_handles(ui, &painter, rect, handle_pointer);
                    scale.or(rotation)
                } else {
                    None
                };
                self.paint_marquee(ctx, &painter);
                self.paint_snap_feedback(&painter, rect);
                self.paint_finding(&painter,rect);
                if self.editing_pool.is_some() {
                    painter.text(rect.min + Vec2::new(14., 34.), Align2::LEFT_TOP,
                        super::localization::text(ctx, "unplaced.context"), FontId::proportional(12.), BLUE);
                }
                let display_level = ctx.data_mut(|data| data.get_temp::<u8>(egui::Id::new(DISPLAY_WARNING)).unwrap_or(0));
                if display_level > 0 {
                    let key = if display_level > 1 { "canvas.display_bounds" } else { "canvas.display_reduced" };
                    let warning = egui::Rect::from_min_size(rect.left_bottom() + Vec2::new(12., -56.), Vec2::new((rect.width()-24.).min(500.), 52.));
                    ui.put(warning, egui::Label::new(egui::RichText::new(localization::text(ctx,key)).color(ORANGE)).wrap());
                }
                let scissors_pointer = self.scissors_editor.is_some()
                    && !self.scissors_confirmation_open() && !pan && response.hovered()
                    && ctx.pointer_hover_pos().is_some_and(|pos| !page_control_rects.iter().any(|r| r.contains(pos)));
                if scissors_pointer {
                    if let Some(pos) = ctx.pointer_hover_pos() {
                        // Tip is the cut hotspot; draw on the canvas layer, never over dialogs.
                        let icon_rect = Rect::from_min_size(pos - Vec2::new(5.25, 3.), Vec2::splat(24.));
                        super::icons::paint(ui, "trim", icon_rect, ORANGE);
                    }
                }
                let node_cursor = self.node_cursor(ui, rect, &response, pan,
                    ctx.pointer_hover_pos().is_some_and(|pos| page_control_rects.iter().any(|r| r.contains(pos))));
                if response.hovered() {
                    ctx.set_cursor_icon(if let Some(cursor) = node_cursor {
                        cursor
                    } else if scissors_pointer {
                        egui::CursorIcon::None
                    } else if pan {
                        egui::CursorIcon::Grab
                    } else if let Some(cursor) = handle_cursor {
                        cursor
                    } else if placement_hovered || self.move_editor.is_some() {
                        egui::CursorIcon::Crosshair
                    } else if self.tool == Tool::Select {
                        self.selection_pointer_cursor(handle_pointer, rect)
                    } else {
                        egui::CursorIcon::Crosshair
                    });
                }
            });
    }
}

impl Studio {
    fn selection_pointer_target(&self, pos: Pos2, rect: Rect) -> (Option<u64>, Option<usize>) {
        if !self.rotation_handles.enabled && self.selection.len() <= 1 {
            if let Some(object) = self.editable_objects().find(|object| {
                Some(object.id) == self.selected
                    && self.doc.artwork_visible(object)
                    && !self
                        .doc
                        .linked_artwork
                        .iter()
                        .any(|link| link.output_id == object.id)
            }) {
                if let Geometry::Curve { points } = &object.geometry {
                    let control =
                        curve_control_page_points(object, points)
                            .iter()
                            .rposition(|point| {
                                self.screen([point.x, point.y], rect).distance(pos) < 9.
                            });
                    if control.is_some() {
                        return (Some(object.id), control);
                    }
                }
            }
        }
        (self.hit(self.world(pos, rect)), None)
    }

    fn selection_pointer_cursor(&self, pointer: Option<Pos2>, rect: Rect) -> egui::CursorIcon {
        use egui::CursorIcon;
        if let Some(drag) = self
            .drag
            .as_ref()
            .filter(|drag| self.artwork_drag_current(drag) && drag.started())
        {
            return if drag.handle.is_some() {
                CursorIcon::Crosshair
            } else {
                CursorIcon::Grabbing
            };
        }
        if self.content_placement.is_none()
            && self.selected.is_some()
            && self.selection_controls_idle()
        {
            if let Some(pos) = pointer {
                let (id, handle) = self.selection_pointer_target(pos, rect);
                if handle.is_some() {
                    return CursorIcon::Crosshair;
                }
                if id.is_some_and(|id| self.is_selected(id)) {
                    return CursorIcon::Grab;
                }
            }
        }
        CursorIcon::Default
    }

    fn fail_effect_canvas_action(&mut self, error: impl Into<String>) {
        self.fail_notice("effect_editor.notice.handle_failed", error);
    }

    fn fail_symbol_canvas_action(&mut self, error: impl Into<String>) {
        self.fail_notice("symbol_browser.placement_failed", error);
    }
}

pub(super) fn canvas_accepts_arrow_keys(ctx: &egui::Context) -> bool {
    let canvas = ctx.data(|data| data.get_temp::<egui::Id>(egui::Id::new("artwork-canvas-focus")));
    ctx.input(|input| input.focused)
        && ctx.memory(|memory| {
            !memory.any_popup_open()
                && memory
                    .focused()
                    .is_none_or(|focused| Some(focused) == canvas)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::preferences::LanguagePreference;

    #[test]
    fn canvas_effect_and_symbol_failures_are_bilingual_and_non_mutating() {
        for language in [LanguagePreference::English, LanguagePreference::Italian] {
            let context = egui::Context::default();
            let mut studio = Studio::initialize(&context, false, None);
            studio.preferences.display.language = language;
            let before = studio.doc.clone();
            let revision = studio.revision;

            studio.fail_effect_canvas_action("effect draft contains a non-finite control point");
            assert_eq!(
                studio.notice,
                studio.notice_text("effect_editor.notice.handle_failed")
            );
            assert!(studio.has_notice_details());
            assert_eq!(studio.doc, before);
            assert_eq!(studio.revision, revision);
            assert!(studio.history.undo.is_empty());

            studio.fail_symbol_canvas_action("symbol path is outside the active Page");
            assert_eq!(
                studio.notice,
                studio.notice_text("symbol_browser.placement_failed")
            );
            assert!(studio.has_notice_details());
            assert_eq!(studio.doc, before);
            assert_eq!(studio.revision, revision);
            assert!(studio.history.undo.is_empty());
        }
    }

    fn candidate(id: u64, group_id: Option<u64>, min: [f32; 2], max: [f32; 2]) -> MarqueeCandidate {
        MarqueeCandidate {
            id,
            group_id,
            bounds: Rect::from_min_max(Pos2::new(min[0], min[1]), Pos2::new(max[0], max[1])),
        }
    }

    #[test]
    fn marquee_containment_and_crossing_have_distinct_bounds_semantics() {
        let candidates = vec![
            candidate(1, None, [10., 10.], [20., 20.]),
            candidate(2, None, [25., 25.], [45., 45.]),
        ];
        let band = Rect::from_min_max(Pos2::new(5., 5.), Pos2::new(30., 30.));
        assert_eq!(
            resolve_marquee_selection(&BTreeSet::new(), &candidates, band, false, false),
            BTreeSet::from([1])
        );
        assert_eq!(
            resolve_marquee_selection(&BTreeSet::new(), &candidates, band, true, false),
            BTreeSet::from([1, 2])
        );
    }

    #[test]
    fn marquee_treats_visible_group_candidates_atomically() {
        let candidates = vec![
            candidate(1, Some(7), [10., 10.], [20., 20.]),
            candidate(2, Some(7), [40., 40.], [50., 50.]),
            candidate(3, None, [12., 12.], [18., 18.]),
        ];
        let partial = Rect::from_min_max(Pos2::new(5., 5.), Pos2::new(30., 30.));
        assert_eq!(
            resolve_marquee_selection(&BTreeSet::new(), &candidates, partial, false, false),
            BTreeSet::from([3])
        );
        assert_eq!(
            resolve_marquee_selection(&BTreeSet::new(), &candidates, partial, true, false),
            BTreeSet::from([1, 2, 3])
        );
    }

    #[test]
    fn additive_marquee_uses_existing_group_toggle_rule() {
        let candidates = vec![
            candidate(1, Some(7), [10., 10.], [20., 20.]),
            candidate(2, Some(7), [22., 10.], [30., 20.]),
            candidate(3, None, [35., 10.], [40., 20.]),
        ];
        let band = Rect::from_min_max(Pos2::new(5., 5.), Pos2::new(45., 25.));
        assert_eq!(
            resolve_marquee_selection(&BTreeSet::from([1, 2, 9]), &candidates, band, false, true,),
            BTreeSet::from([3])
        );
    }

    #[test]
    fn marquee_context_fails_closed_when_input_owner_changes() {
        let state = MarqueeState {
            revision: 7,
            page_id: 3,
            ..MarqueeState::default()
        };
        assert!(marquee_context_is_current(&state, 7, 3, true, true));
        assert!(!marquee_context_is_current(&state, 7, 3, false, true));
        assert!(!marquee_context_is_current(&state, 7, 3, true, false));
        assert!(!marquee_context_is_current(&state, 8, 3, true, true));
        assert!(!marquee_context_is_current(&state, 7, 4, true, true));
    }

    fn canvas_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0))),
            events,
            ..Default::default()
        }
    }

    fn canvas_input_at(events: Vec<egui::Event>, time: f64) -> egui::RawInput {
        egui::RawInput {
            time: Some(time),
            ..canvas_input(events)
        }
    }

    fn key_press(key: Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn primary_click(position: Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(position),
            egui::Event::PointerButton {
                pos: position,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: position,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    pub(super) fn rectangle(id: u64, x: f64) -> Object {
        Object {
            node_coupling: None,
            processing_policy: crate::document::ArtworkProcessingPolicy::Any,
            nesting_role: crate::document::ArtworkNestingRole::Material,
            processing_assigned: true,
            imported_source: None,
            snap_centers: None,
            contributor_provenance: Vec::new(),
            drafting: Default::default(),
            placement: crate::placement::AffinePlacement::identity(),
            manual_bridge_anchors: Vec::new(),
            id,
            location: crate::document::DEFAULT_PAGE_ID.into(),
            content_source: None,
            name: format!("Rectangle {id}"),
            origin: [x, 20.0],
            size: [40.0, 30.0],
            color: [0, 0, 0],
            fill: None,
            source_fill_rule: None,
            visible: true,
            stroke_width_mm: 0.35,
            geometry: Geometry::Rectangle,
            layer_id: crate::document::DEFAULT_LAYER_ID,
        }
    }

    fn reference(id: u64, point: [f64; 2]) -> Object {
        let mut object = rectangle(id, point[0]);
        object.name = format!("Reference {id}");
        object.origin = point;
        object.size = [crate::reference_points::REFERENCE_POINT_SIZE_MM; 2];
        object.stroke_width_mm = 0.0;
        object.processing_assigned = false;
        object.processing_policy = crate::document::ArtworkProcessingPolicy::ReferenceOnly;
        object.geometry = Geometry::Path {
            ops: vec![crate::document::Op::M([0.0, 0.0])],
        };
        object
    }

    #[test]
    fn world_drag_composes_pose_without_mutating_canonical_geometry() {
        let mut object = rectangle(1, 10.0);
        object.placement =
            crate::placement::AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 180.0, 15.0]).unwrap();
        let local = object.local_path();
        let placement = object.placement.translate_world([12.5, -3.0]).unwrap();
        assert_eq!(object.local_path(), local);
        let before = object.placement.map_point(Point::new(10.0, 20.0));
        let after = placement.map_point(Point::new(10.0, 20.0));
        assert_eq!(after, Point::new(before.x + 12.5, before.y - 3.0));
    }

    #[test]
    fn curve_handles_follow_the_same_pose_as_the_curve() {
        let mut object = rectangle(1, 10.0);
        let points = [[0.0, 0.8], [0.2, 0.0], [0.8, 1.0], [1.0, 0.2]];
        object.geometry = Geometry::Curve { points };
        object.placement =
            crate::placement::AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 180.0, 15.0]).unwrap();
        let handles = curve_control_page_points(&object, &points);
        let local = Point::new(
            object.origin[0] + points[1][0] * object.size[0],
            object.origin[1] + points[1][1] * object.size[1],
        );
        assert_eq!(handles[1], object.placement.map_point(local));
        assert_eq!(
            object.placement.inverse().unwrap().map_point(handles[1]),
            local
        );
    }

    #[test]
    fn rotated_rectangle_hit_rejects_empty_aabb_corners() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.zoom = 50.0;
        let id = app
            .doc
            .add("Rotated", Geometry::Rectangle, [20.0, 20.0], [40.0, 20.0]);
        let object = app
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap();
        object.placement = crate::placement::AffinePlacement::identity()
            .rotate_about_world(std::f64::consts::FRAC_PI_4, Point::new(40.0, 30.0))
            .unwrap();
        let bounds = object.bounds();
        assert_eq!(app.hit([40.0, 30.0]), Some(id));
        assert_eq!(app.hit([bounds.x0, bounds.y0]), None);
    }

    #[test]
    fn canvas_pan_and_pinch_change_only_camera() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let pointer = Pos2::new(400., 300.);
        let _ = ctx.run(
            canvas_input(vec![egui::Event::PointerMoved(pointer)]),
            |ctx| app.canvas(ctx),
        );
        let document = app.doc.clone();
        let undo = app.history.undo.len();
        let before = (app.zoom, app.offset);
        let _ = ctx.run(
            canvas_input(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(16., -12.),
                modifiers: egui::Modifiers::NONE,
            }]),
            |ctx| app.canvas(ctx),
        );
        assert_eq!(app.zoom, before.0);
        assert!((app.offset - before.1 - Vec2::new(16., -12.)).length() < 0.001);
        let _ = ctx.run(canvas_input(vec![egui::Event::Zoom(1.5)]), |ctx| {
            app.canvas(ctx)
        });
        assert!((app.zoom - before.0 * 1.5).abs() < 0.001);
        let camera = (app.zoom, app.offset);
        let _ = ctx.run(canvas_input(vec![]), |ctx| app.canvas(ctx));
        assert_eq!((app.zoom, app.offset), camera);
        assert_eq!(app.doc, document);
        assert_eq!(app.history.undo.len(), undo);
    }

    #[test]
    fn pointer_zoom_preserves_world_point_under_cursor() {
        let canvas = Rect::from_min_size(Pos2::new(30.0, 40.0), Vec2::new(800.0, 600.0));
        let pointer = Pos2::new(260.0, 190.0);
        let zoom = 2.5;
        let offset = Vec2::new(15.0, -8.0);
        let before = (pointer - canvas.min - offset) / zoom;
        let (next_zoom, next_offset) = zoom_about_pointer(zoom, offset, pointer, canvas, 120.0);
        let after = (pointer - canvas.min - next_offset) / next_zoom;
        assert!((before.x - after.x).abs() < 1e-4);
        assert!((before.y - after.y).abs() < 1e-4);
    }

    #[test]
    fn visible_headers_879_match_full_search_at_viewport_and_overlap_edges() {
        let clip = Rect::from_min_size(Pos2::ZERO, Vec2::splat(100.));
        for x in [-51., -48., 0., 100., 101.] {
            for y in [-1., 1., 16., 21., 101., 131., 132.] {
                for w in [47., 48., 91.] {
                    let page = Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, 70.));
                    for gap in [-2., 0., 17., 18., 20., 23., 58.] {
                        let other = page.translate(Vec2::new(-4., -70. - gap));
                        let frames = [(1, page), (2, other)];
                        for zoom in [0.2, 1., 3.] {
                            assert_eq!(
                                visible_page_header(page, &frames, zoom, clip),
                                page_header_band(page, &frames, zoom)
                                    .filter(|b| b.intersects(clip))
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn active_page_screen_mapping_adds_origin_exactly_once() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.doc.pages[0].origin = [-35.5, 210.25];
        app.zoom = 2.0;
        app.offset = Vec2::new(12.0, -8.0);
        let canvas = Rect::from_min_size(Pos2::new(30.0, 40.0), Vec2::new(800.0, 600.0));
        let local = [10.125, -2.75];
        let screen = app.screen(local, canvas);
        assert_eq!(screen, Pos2::new(-8.75, 447.0));
        let roundtrip = app.world(screen, canvas);
        assert!((roundtrip[0] - local[0]).abs() < 1e-6);
        assert!((roundtrip[1] - local[1]).abs() < 1e-6);
    }

    #[test]
    fn overview_headers_fit_between_pages_and_hide_when_no_readable_band_fits() {
        let upper = Rect::from_min_size(Pos2::new(300., 100.), Vec2::new(300., 220.));
        for (gap, visible) in [
            (40., true),
            (20., true),
            (18., true),
            (15., false),
            (0., false),
            (-5., false),
        ] {
            let lower =
                Rect::from_min_size(Pos2::new(300., upper.bottom() + gap), Vec2::new(120., 80.));
            let band = page_header_band(lower, &[(0, upper), (1, lower)], 0.97);
            assert_eq!(band.is_some(), visible, "gap={gap}");
            if let Some(band) = band {
                assert!(band.top() >= upper.bottom() + 1.);
                assert!(band.bottom() <= lower.top() - 1.);
                for action in page_header_action_rects(band) {
                    assert!(band.contains_rect(action));
                    assert!(!action.intersects(upper));
                    assert!(!action.intersects(lower));
                }
            }
        }
    }

    #[test]
    fn page_header_actions_use_shared_targets_without_artwork_gestures() {
        use super::super::localization::{set_locale, UiLocale};
        for (dark, locale) in [(true, UiLocale::Italian), (false, UiLocale::English)] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut app = Studio::initialize(&ctx, false, None);
            set_locale(&ctx, locale);
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            app.tool = Tool::Rectangle;
            app.fit = false;
            app.zoom = 1.;
            app.offset = Vec2::new(80., 90.);
            app.doc.pages[0].name = "A long Page name with unbroken letters ".repeat(20);
            let before = app.doc.clone();
            let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600., 900.));
            let page = crate::workspace_canvas::WorkspaceLayout::from_document(&app.doc)
                .active()
                .unwrap()
                .rect();
            let screen_page = screen_rect(
                page,
                super::super::canvas_rulers::content_rect(
                    canvas,
                    app.preferences.display.rulers_visible,
                ),
                app.offset,
                app.zoom,
            );
            let band = page_header_band(screen_page, &[], app.zoom).unwrap();
            let [fit, settings] = page_header_action_rects(band);
            assert_eq!(fit.size(), Vec2::splat(20.));
            assert!(!fit.intersects(settings));
            let input = |events| egui::RawInput {
                screen_rect: Some(canvas),
                events,
                ..Default::default()
            };
            let _ = ctx.run(input(Vec::new()), |ctx| app.canvas(ctx));
            let _ = ctx.run(input(primary_click(fit.center())), |ctx| app.canvas(ctx));
            assert!(app.fit, "{locale:?}: Fit action did not activate");
            assert_eq!(app.doc, before);
            assert!(app.drag.is_none());
            assert!(app.history.undo.is_empty());
            app.fit = false;
            app.zoom = 1.;
            app.offset = Vec2::new(80., 90.);
            let _ = ctx.run(input(Vec::new()), |ctx| app.canvas(ctx));
            let _ = ctx.run(input(primary_click(settings.center())), |ctx| {
                app.canvas(ctx)
            });
            assert!(
                ctx.memory(|m| m.is_popup_open(
                    egui::Id::new("sparkline-canvas").with(("page-menu", app.doc.active_page))
                )) || ctx.memory(|m| m.any_popup_open()),
                "{locale:?}: Page menu did not open"
            );
            assert_eq!(app.doc, before);
            assert!(app.drag.is_none());
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn page_accessibility_actions_wait_for_layer_modal_to_close() {
        use egui::accesskit::{Action, ActionRequest};
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        super::super::localization::set_locale(&ctx, super::super::localization::UiLocale::English);
        let initial_page = app.doc.active_page;
        app.doc.pages[0].name = "First".into();
        let second = app
            .doc
            .add_page(app.doc.active_job, "Second", [120., 80.], [300., 0.])
            .unwrap();
        app.saved = app.doc.clone();
        app.fit = false;
        app.zoom = 1.;
        app.offset = Vec2::new(80., 90.);
        let layer = app.doc.active_job_layers().next().unwrap().id;
        let frame = |app: &mut Studio, events| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1600., 900.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.canvas(ctx);
                    app.layer_editor_modal(ctx);
                },
            )
            .platform_output
            .accesskit_update
            .unwrap()
        };
        let baseline = frame(&mut app, vec![]);
        let [first_gear, fit, gear] = [
            "Page settings · First",
            "Fit page · Second",
            "Page settings · Second",
        ]
        .map(|label| {
            baseline
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some(label))
                .unwrap_or_else(|| panic!("missing {label}"))
                .0
        });
        let click = |target| {
            egui::Event::AccessKitActionRequest(ActionRequest {
                target,
                action: Action::Click,
                data: None,
            })
        };
        frame(&mut app, vec![click(first_gear)]);
        assert!(ctx.memory(|m| m.any_popup_open()));
        app.open_layer_editor(layer);
        let before = app.doc.clone();
        let blocked = frame(&mut app, vec![click(gear)]);
        for target in [fit, gear] {
            assert!(blocked
                .nodes
                .iter()
                .any(|(id, node)| *id == target && node.is_disabled()));
        }
        assert!(!ctx.memory(|m| m.any_popup_open()));
        frame(&mut app, vec![click(fit)]);
        assert_eq!(app.doc, before);
        assert_eq!(app.doc.active_page, initial_page);
        assert!(!app.fit);

        frame(
            &mut app,
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(app.layer_editor.is_none());
        let restored = frame(&mut app, vec![]);
        for target in [fit, gear] {
            assert!(restored
                .nodes
                .iter()
                .any(|(id, node)| *id == target && !node.is_disabled()));
        }
        frame(&mut app, vec![click(gear)]);
        assert_eq!(app.doc.active_page, second);
        assert!(ctx.memory(|m| m.any_popup_open()));
        ctx.memory_mut(|m| m.close_popup());
        frame(&mut app, vec![click(fit)]);
        assert!(app.fit);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn canvas_page_activation_preserves_camera_and_saved_state() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        let second = app
            .doc
            .add_page(app.doc.active_job, "Second", [120.0, 80.0], [430.0, 0.0])
            .unwrap();
        app.saved = app.doc.clone();
        app.zoom = 1.75;
        app.offset = Vec2::new(-17.0, 23.0);

        app.activate_page_from_canvas(second).unwrap();

        assert_eq!(app.doc.active_page, second);
        assert_eq!(app.saved.active_page, second);
        assert_eq!(app.zoom, 1.75);
        assert_eq!(app.offset, Vec2::new(-17.0, 23.0));
        assert!(!app.fit);
        assert!(!app.dirty());
    }

    #[test]
    fn one_click_activates_inactive_page_and_hits_its_local_artwork() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        let first = app.doc.active_page;
        let second = app
            .doc
            .add_page(app.doc.active_job, "Second", [120.0, 80.0], [430.0, 0.0])
            .unwrap();
        app.doc.set_active_page(second).unwrap();
        let object = app.doc.add(
            "Second Page",
            Geometry::Rectangle,
            [10.0, 10.0],
            [25.0, 20.0],
        );
        app.doc.set_active_page(first).unwrap();
        app.saved = app.doc.clone();
        app.fit = false;
        app.zoom = 1.0;
        app.offset = Vec2::ZERO;
        let _ = context.run(canvas_input(Vec::new()), |ctx| app.canvas(ctx));

        let _ = context.run(canvas_input(primary_click(Pos2::new(489.0, 44.0))), |ctx| {
            app.canvas(ctx);
        });

        assert_eq!(app.doc.active_page, second);
        assert!(app.is_selected(object));
        assert_eq!(
            app.doc
                .objects
                .iter()
                .find(|item| item.id == object)
                .unwrap()
                .origin,
            [10.0, 10.0]
        );
        assert!(!app.dirty());
    }

    #[test]
    fn selection_cursor_uses_the_topmost_drag_target() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let selected = app
            .doc
            .add("Selected", Geometry::Rectangle, [30., 20.], [20., 20.]);
        app.select_single(Some(selected));
        app.zoom = 1.;
        app.offset = Vec2::ZERO;
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(300., 240.));
        let point = app.screen([35., 30.], rect);
        assert_eq!(
            app.selection_pointer_cursor(Some(point), rect),
            egui::CursorIcon::Grab
        );
        assert_eq!(
            app.selection_pointer_cursor(None, rect),
            egui::CursorIcon::Default
        );
        app.doc
            .add("Above", Geometry::Rectangle, [35., 25.], [20., 20.]);
        let overlap = app.screen([43., 34.], rect);
        assert_eq!(
            app.selection_pointer_cursor(Some(overlap), rect),
            egui::CursorIcon::Default
        );
        app.begin_artwork_drag(point, [35., 30.], selected, None);
        app.update_artwork_drag(point + Vec2::new(12., 0.), rect, false);
        assert_eq!(
            app.selection_pointer_cursor(Some(overlap), rect),
            egui::CursorIcon::Grabbing
        );
    }

    #[test]
    fn hit_target_stays_six_screen_pixels_at_any_zoom() {
        for zoom in [0.05, 0.5, 1.0, 8.0, 50.0] {
            let screen_pixels = world_hit_tolerance(zoom) * zoom as f64;
            assert!((screen_pixels - 6.0).abs() < f64::EPSILON);
        }
    }

    #[test]
    fn reference_marker_hit_and_marquee_use_fixed_screen_bounds() {
        let object = reference(41, [20.0, 30.0]);
        for zoom in [0.05_f32, 0.5, 1.0, 8.0, 50.0] {
            let center = crate::reference_points::reference_point(&object).unwrap();
            let inside = Point::new(center.x + 4.9 / f64::from(zoom), center.y);
            let outside = Point::new(center.x + 5.1 / f64::from(zoom), center.y);
            assert!(reference_point_hit(&object, inside, zoom));
            assert!(!reference_point_hit(&object, outside, zoom));
        }

        let bounds = reference_marker_bounds(Pos2::new(100.0, 80.0));
        let candidate = MarqueeCandidate {
            id: object.id,
            group_id: None,
            bounds,
        };
        let enclosing = Rect::from_min_max(Pos2::new(94.0, 74.0), Pos2::new(106.0, 86.0));
        assert_eq!(
            resolve_marquee_selection(
                &BTreeSet::new(),
                std::slice::from_ref(&candidate),
                enclosing,
                false,
                false,
            ),
            BTreeSet::from([object.id])
        );
        let crossing = Rect::from_min_max(Pos2::new(104.0, 79.0), Pos2::new(110.0, 81.0));
        assert_eq!(
            resolve_marquee_selection(&BTreeSet::new(), &[candidate], crossing, true, false,),
            BTreeSet::from([object.id])
        );
    }

    #[test]
    fn only_canonical_reference_objects_produce_canvas_markers() {
        let valid = reference(51, [1.0, 2.0]);
        let mut assigned = reference(52, [3.0, 4.0]);
        assigned.processing_assigned = true;
        let ordinary = rectangle(53, 5.0);
        let objects = [valid, assigned, ordinary];
        assert_eq!(
            objects
                .iter()
                .filter(|object| crate::reference_points::reference_point(object).is_some())
                .count(),
            1
        );
    }

    #[test]
    fn effect_handle_hit_target_stays_nine_screen_pixels() {
        let overlay = crate::effect_handles::EffectHandleOverlay {
            handles: vec![crate::effect_handles::EffectHandle {
                id: crate::effect_handles::EffectHandleId::FrameCorner(0),
                position: Point::new(12.0, -4.0),
                role: crate::effect_handles::EffectHandleRole::Frame,
            }],
            guides: Vec::new(),
        };
        for zoom in [0.05_f32, 0.5, 1.0, 8.0, 50.0] {
            let to_screen = |point: Point| Pos2::new(point.x as f32 * zoom, point.y as f32 * zoom);
            let center = to_screen(overlay.handles[0].position);
            assert_eq!(
                nearest_effect_handle(&overlay, center + Vec2::new(8.9, 0.0), to_screen),
                Some(crate::effect_handles::EffectHandleId::FrameCorner(0))
            );
            assert_eq!(
                nearest_effect_handle(&overlay, center + Vec2::new(9.1, 0.0), to_screen),
                None
            );
        }
    }

    #[test]
    fn effect_handle_canvas_gesture_is_page_local_and_draft_only() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.doc.pages[0].origin = [180.0, -65.0];
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [10.0, 20.0], [40.0, 25.0]);
        app.saved = app.doc.clone();
        app.select_single(Some(id));
        app.open_effect_editor();
        let before_document = app.doc.clone();
        let before_history = app.history.undo.len();
        app.fit = false;
        app.zoom = 2.0;
        app.offset = Vec2::new(-150.0, 160.0);
        let handle = app.effect_handle_overlay().unwrap().handles[0];
        let start = app.screen(
            [handle.position.x, handle.position.y],
            Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0)),
        );
        let end = start + Vec2::new(18.0, 10.0);
        app.begin_effect_handle_drag(handle.id).unwrap();
        let _ = context.run(canvas_input(Vec::new()), |ctx| app.canvas(ctx));
        let _ = context.run(
            canvas_input(vec![
                egui::Event::PointerMoved(end),
                egui::Event::PointerButton {
                    pos: end,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| app.canvas(ctx),
        );

        let moved = app
            .effect_handle_overlay()
            .unwrap()
            .handles
            .into_iter()
            .find(|candidate| candidate.id == handle.id)
            .unwrap();
        assert_ne!(moved.position, handle.position);
        assert!(!app.effect_handle_drag_active());
        assert_eq!(app.doc, before_document);
        assert_eq!(app.history.undo.len(), before_history);
        assert!(!app.dirty());
    }

    #[test]
    fn invalid_effect_handle_update_preserves_last_valid_draft_and_preview() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [10.0, 20.0], [40.0, 25.0]);
        app.saved = app.doc.clone();
        app.select_single(Some(id));
        app.open_effect_editor();
        let handle = app.effect_handle_overlay().unwrap().handles[0];
        let before_overlay = app.effect_handle_overlay().unwrap();
        let before_preview = app.effect_preview_paths().to_vec();
        app.begin_effect_handle_drag(handle.id).unwrap();

        let error = app
            .update_effect_handle_drag(Point::new(f64::NAN, handle.position.y), false)
            .unwrap_err();

        assert!(error.contains("finite"));
        assert_eq!(app.effect_handle_overlay().unwrap(), before_overlay);
        assert_eq!(app.effect_preview_paths(), before_preview);
        app.cancel_effect_handle_drag();
        assert!(!app.effect_handle_drag_active());
    }

    #[test]
    fn screen_bounds_support_viewport_culling() {
        let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 400.0));
        let visible = canvas;
        assert!(screen_rect(
            kurbo::Rect::new(10.0, 10.0, 20.0, 20.0),
            canvas,
            Vec2::ZERO,
            2.0
        )
        .intersects(visible));
        assert!(!screen_rect(
            kurbo::Rect::new(1_000.0, 1_000.0, 1_020.0, 1_020.0),
            canvas,
            Vec2::ZERO,
            2.0,
        )
        .intersects(visible));
    }

    #[test]
    fn shift_toggling_selected_group_member_does_not_leave_a_drag_target() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let first = app
            .doc
            .add("A", Geometry::Rectangle, [10.0, 10.0], [20.0, 20.0]);
        let second = app
            .doc
            .add("B", Geometry::Rectangle, [40.0, 10.0], [20.0, 20.0]);
        app.doc
            .create_group(crate::document::DEFAULT_PAGE_ID, "Group", &[first, second])
            .unwrap();

        app.select_hit(Some(first), false);
        assert!(app.is_selected(first));
        assert!(app.is_selected(second));
        app.select_hit(Some(first), true);
        assert!(!app.is_selected(first));
        assert!(!app.is_selected(second));
        assert_eq!(
            drag_target_after_selection(Some(first), app.is_selected(first)),
            None
        );
    }

    #[test]
    fn snap_tolerance_remains_six_screen_pixels_across_zoom_levels() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.snap = true;
        app.doc.snapping.enabled = true;
        app.doc.snapping = crate::preferences::SnapPreferences {
            enabled: true,
            endpoint: true,
            midpoint: false,
            center: false,
            intersections: false,
            perpendicular: false,
            tangent: false,
            nearest: false,
            grid: false,
            grid_step_mm: 1.0,
            ..Default::default()
        };
        app.doc
            .add("Target", Geometry::Rectangle, [20., 20.], [10., 10.]);

        app.zoom = 1.0;
        assert!(app.snap_result([14.1, 20.0]).is_some());
        assert!(app.snap_result([13.9, 20.0]).is_none());
        app.zoom = 2.0;
        assert!(app.snap_result([17.1, 20.0]).is_some());
        assert!(app.snap_result([16.9, 20.0]).is_none());
    }

    #[test]
    fn rectangle_contact_uses_moving_corner_not_interior_mouse_grab_339() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.zoom = 10.;
        app.fit = false;
        app.snap = true;
        app.doc.snapping.enabled = true;
        app.doc.snapping = crate::preferences::SnapPreferences {
            enabled: true,
            intersections: false,
            perpendicular: false,
            ..Default::default()
        };
        let id = app
            .doc
            .add("Moving", Geometry::Rectangle, [10., 10.], [20., 10.]);
        app.doc
            .add("Target", Geometry::Rectangle, [60., 10.], [20., 10.]);
        app.select_single(Some(id));
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 800.));
        app.begin_artwork_drag(app.screen([17., 15.], rect), [17., 15.], id, None);
        let pos = app.screen([46.8, 15.], rect);
        app.update_canvas_drag(pos, rect, false, false);
        let bounds = app.artwork_drag_display_bounds(app.doc.objects[0].bounds());
        assert!((bounds.x1 - 60.).abs() < 1e-8, "{bounds:?}");
        assert_eq!(app.doc.objects[0].size, [20., 10.]);
    }

    fn translation_fixture_339(grab: [f64; 2]) -> (Studio, egui::Context, Rect) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.tool = Tool::Select;
        app.fit = false;
        app.zoom = 5.;
        app.offset = Vec2::new(60., 60.);
        app.snap = true;
        app.doc.snapping.enabled = true;
        app.doc.snapping = crate::preferences::SnapPreferences {
            enabled: true,
            intersections: false,
            perpendicular: false,
            ..Default::default()
        };
        let id = app
            .doc
            .add("Moving", Geometry::Rectangle, [10., 10.], [20., 10.]);
        app.doc
            .add("Target", Geometry::Rectangle, [60., 10.], [20., 10.]);
        app.select_single(Some(id));
        let _ = ctx.run(canvas_input(vec![]), |ctx| app.canvas(ctx));
        let rect = app.view_zoom_rect.unwrap();
        app.begin_artwork_drag(app.screen(grab, rect), grab, id, None);
        (app, ctx, rect)
    }
    #[test]
    fn arbitrary_grabs_touch_and_overlap_rectangles_without_changing_shape_339() {
        for grab in [[11., 11.], [17., 15.], [29., 19.]] {
            for (dx, expected_left) in [(29.8, 40.), (49.8, 60.)] {
                let (mut app, _, rect) = translation_fixture_339(grab);
                let before = app.doc.clone();
                let pos = app.screen([grab[0] + dx, grab[1]], rect);
                app.update_canvas_drag(pos, rect, false, false);
                assert_eq!(app.doc, before);
                let bounds = app.artwork_drag_display_bounds(app.doc.objects[0].bounds());
                assert!(
                    (bounds.x0 - expected_left).abs() < 1e-8,
                    "{grab:?} {bounds:?}"
                );
                assert_eq!(app.doc.objects[0].geometry, before.objects[0].geometry);
                assert_eq!(app.doc.objects[0].size, before.objects[0].size);
                assert_eq!(app.doc.objects[1], before.objects[1]);
                let (probe, target) = app.move_snap_contact.get().unwrap();
                assert!(probe.distance(target) < 6. / app.zoom as f64);
                app.cancel_drag();
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
            }
        }
    }
    #[test]
    fn real_release_commits_one_snapped_move_and_undo_redo_restore_exactly_339() {
        let grab = [17., 15.];
        let (mut app, ctx, rect) = translation_fixture_339(grab);
        let before = app.doc.clone();
        let pos = app.screen([46.8, 15.], rect);
        let _ = ctx.run(
            canvas_input(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| app.canvas(ctx),
        );
        assert!(app.drag.is_none());
        assert_eq!(app.history.undo.len(), 1);
        assert!((app.doc.objects[0].bounds().x1 - 60.).abs() < 1e-8);
        let after = app.doc.clone();
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, after);
    }
    #[test]
    fn true_path_node_not_a_bbox_anchor_is_a_source_339() {
        let (mut app, _, rect) = translation_fixture_339([17., 15.]);
        app.doc.snapping.midpoint = false;
        app.doc.snapping.center = false;
        app.doc.objects[0].geometry = Geometry::Path {
            ops: vec![
                crate::geometry::Op::M([0., 0.]),
                crate::geometry::Op::L([1., 1. / 6.]),
                crate::geometry::Op::L([0.5, 1.]),
                crate::geometry::Op::Z,
            ],
        };
        app.doc.objects[0].size = [20., 30.];
        app.doc.objects[1].geometry = Geometry::Path {
            ops: vec![
                crate::geometry::Op::M([0., 0.]),
                crate::geometry::Op::L([1., 0.]),
            ],
        };
        app.doc.objects[1].origin = [60., 15.];
        let pos = app.screen([46.8, 15.], rect);
        app.update_canvas_drag(pos, rect, false, false);
        let bounds = app.artwork_drag_display_bounds(app.doc.objects[0].bounds());
        assert!((bounds.x1 - 60.).abs() < 1e-8);
        assert_eq!(app.move_snap_contact.get().unwrap().1, Point::new(60., 15.));
    }
    #[test]
    fn hidden_targets_self_exclusion_ctrl_and_changed_options_are_respected_339() {
        let (mut app, _, rect) = translation_fixture_339([17., 15.]);
        let pos = app.screen([46.8, 15.], rect);
        app.doc.objects[1].visible = false;
        app.update_canvas_drag(pos, rect, false, false);
        assert!(app.snap_feedback.is_none());
        app.doc.objects[1].visible = true;
        app.update_canvas_drag(pos, rect, false, false);
        assert!(app.snap_feedback.is_some());
        let preferences = app.doc.snapping.clone();
        app.update_canvas_drag(pos, rect, true, false);
        assert!(app.snap_feedback.is_none());
        assert!(app.move_snap_contact.get().is_none());
        assert_eq!(app.doc.snapping, preferences);
        assert!(app.snap);
        app.doc.snapping.endpoint = false;
        app.doc.snapping.midpoint = false;
        app.doc.snapping.center = false;
        app.update_canvas_drag(pos, rect, false, false);
        assert!(app.snap_feedback.is_none());
        app.doc.snapping.endpoint = true;
        app.update_canvas_drag(pos, rect, false, false);
        assert!(app.snap_feedback.is_some());
    }
    #[test]
    fn translated_rotated_geometry_keeps_affine_shape_339() {
        use kurbo::ParamCurve;
        let (mut app, ctx, rect) = translation_fixture_339([20., 15.]);
        app.doc.objects[0].placement = app.doc.objects[0]
            .placement
            .rotate_about_world(std::f64::consts::FRAC_PI_4, Point::new(20., 15.))
            .unwrap();
        let point = app.doc.objects[0].path().segments().next().unwrap().start();
        app.doc.objects[1].geometry = Geometry::Path {
            ops: vec![
                crate::geometry::Op::M([0., 0.]),
                crate::geometry::Op::L([1., 0.]),
            ],
        };
        app.doc.objects[1].origin = [point.x + 30., point.y];
        app.doc.snapping.midpoint = false;
        app.doc.snapping.center = false;
        let before = app.doc.objects[0].clone();
        let pos = app.screen([49.8, 15.], rect);
        app.update_canvas_drag(pos, rect, false, false);
        assert_eq!(app.doc.objects[0], before);
        app.finish_artwork_drag(&ctx, None);
        for p in [
            Point::new(10., 10.),
            Point::new(30., 20.),
            Point::new(20., 15.),
        ] {
            let expected = before.placement.map_point(p) + kurbo::Vec2::new(30., 0.);
            assert!(app.doc.objects[0].placement.map_point(p).distance(expected) < 1e-8);
        }
    }
    #[test]
    fn group_member_points_snap_as_one_rigid_undo_transaction_339() {
        let (mut app, ctx, rect) = translation_fixture_339([17., 15.]);
        app.drag = None;
        app.doc.objects[1].origin[1] = 40.;
        let second = app
            .doc
            .add("Second source", Geometry::Rectangle, [10., 40.], [10., 10.]);
        app.selection.insert(second);
        app.apply_artwork(crate::commands::ArtworkCommand::Group);
        let before = app.doc.clone();
        let undo_count = app.history.undo.len();
        let id = app.doc.objects[0].id;
        app.begin_artwork_drag(app.screen([17., 15.], rect), [17., 15.], id, None);
        let pos = app.screen([66.8, 15.], rect);
        let _ = ctx.run(
            canvas_input(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| app.canvas(ctx),
        );
        assert_eq!(app.history.undo.len(), undo_count + 1);
        assert!((app.doc.objects[0].bounds().x0 - 60.).abs() < 1e-8);
        let second = app
            .doc
            .objects
            .iter()
            .find(|object| object.id == second)
            .unwrap();
        assert!((second.bounds().x0 - 60.).abs() < 1e-8);
        assert_eq!(second.bounds().y0, 40.);
        app.undo_action();
        assert_eq!(app.doc, before);
    }
    #[test]
    fn snap_tolerance_is_screen_relative_and_ctrl_preserves_grid_settings_339() {
        for zoom in [1., 5., 20.] {
            for (distance_pixels, snaps) in [(5.5, true), (6.5, false)] {
                let (mut app, _, rect) = translation_fixture_339([17., 15.]);
                app.zoom = zoom;
                let dx = 30. - distance_pixels / zoom as f64;
                let pos = app.screen([17. + dx, 15.], rect);
                app.update_canvas_drag(pos, rect, false, false);
                assert_eq!(
                    app.snap_feedback.is_some(),
                    snaps,
                    "zoom={zoom}, distance={distance_pixels}"
                );
            }
        }
        let (mut app, _, rect) = translation_fixture_339([17., 15.]);
        app.doc.objects.truncate(1);
        app.doc.snapping.endpoint = false;
        app.doc.snapping.midpoint = false;
        app.doc.snapping.center = false;
        app.doc.snapping.grid = true;
        app.doc.snapping.grid_step_mm = 10.;
        let pos = app.screen([46.8, 15.], rect);
        app.update_canvas_drag(pos, rect, false, false);
        assert_eq!(
            app.snap_feedback.unwrap().kind,
            crate::measurement::SnapKind::Grid
        );
        let bounds = app.artwork_drag_display_bounds(app.doc.objects[0].bounds());
        assert!((bounds.x0 - 40.).abs() < 1e-8);
        let preferences = app.doc.snapping.clone();
        app.update_canvas_drag(pos, rect, true, false);
        assert!(app.snap_feedback.is_none());
        assert_eq!(app.doc.snapping, preferences);
    }
    #[test]
    fn semantic_arc_center_outside_its_path_bounds_is_a_move_target_339() {
        let (mut app, _, rect) = translation_fixture_339([17., 15.]);
        let mut arc = crate::snap_centers::tests::short_arc();
        arc.id = app.doc.objects[1].id;
        arc.location = app.doc.objects[1].location;
        app.doc.objects[1] = arc;
        app.doc.snapping.endpoint = false;
        app.doc.snapping.midpoint = false;
        let pos = app.screen([96.8, 75.], rect); // Moving rectangle center goes to99.8,75; not a center match.
        app.update_canvas_drag(pos, rect, false, false);
        assert!(app.snap_feedback.is_none());
        let pos = app.screen([96.8, 100.], rect); // Grab Y15 equals source center Y15.
        app.update_canvas_drag(pos, rect, false, false);
        assert_eq!(
            app.snap_feedback.unwrap().kind,
            crate::measurement::SnapKind::Center
        );
        assert!(
            app.move_snap_contact
                .get()
                .unwrap()
                .1
                .distance(Point::new(100., 100.))
                < 1e-8
        );
    }
    #[test]
    fn dense_target_budget_refuses_geometry_without_a_partial_snap_339() {
        let (mut app, _, rect) = translation_fixture_339([17., 15.]);
        app.doc.objects[1].geometry = Geometry::Path {
            ops: std::iter::once(crate::geometry::Op::M([0., 0.]))
                .chain((0..1100).map(|i| crate::geometry::Op::L([i as f64 / 1100., 0.])))
                .collect(),
        };
        let pos = app.screen([46.8, 15.], rect);
        app.update_canvas_drag(pos, rect, false, false);
        assert!(app.move_snap_limited.get());
        assert!(app.snap_feedback.is_none());
    }

    #[test]
    fn source_cloud_limit_is_explicit_and_never_samples_or_uses_the_mouse_339() {
        let (mut app, _, rect) = translation_fixture_339([17., 15.]);
        app.doc.objects[0].geometry = Geometry::Path {
            ops: (0..300)
                .map(|i| crate::geometry::Op::M([i as f64 / 300., 0.]))
                .collect(),
        };
        let pos = app.screen([46.8, 15.], rect);
        app.update_canvas_drag(pos, rect, false, false);
        assert!(app.move_snap_limited.get());
        assert!(app.snap_feedback.is_none());
        assert!(app
            .drag
            .as_ref()
            .unwrap()
            .snap_sources
            .as_ref()
            .unwrap()
            .points
            .is_err());
        assert_eq!(app.notice, app.notice_text("snap.move_too_complex"));
    }

    #[test]
    fn semantic_arc_center_bypasses_path_bounds_but_not_visibility_or_active_drag() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.snap = true;
        app.doc.snapping.enabled = true;
        app.zoom = 10.;
        app.doc.snapping = crate::preferences::SnapPreferences {
            enabled: true,
            endpoint: false,
            midpoint: false,
            center: true,
            intersections: false,
            perpendicular: false,
            tangent: false,
            nearest: false,
            grid: false,
            grid_step_mm: 1.,
            ..Default::default()
        };
        let arc = crate::snap_centers::tests::short_arc();
        app.doc.objects = vec![arc.clone()];
        let before = app.doc.clone();
        let result = app.snap_result([100.01, 100.01]).unwrap();
        assert_eq!(result.kind, crate::measurement::SnapKind::Center);
        assert!(result.point.distance(Point::new(100., 100.)) < 1e-10);
        assert!(app.snap_result([100.61, 100.]).is_none());
        assert!(app.snap_result_with_control([100., 100.], true).is_none());
        app.doc.objects[0].visible = false;
        assert!(app.snap_result([100., 100.]).is_none());
        app.doc.objects[0].visible = true;
        app.select_single(Some(arc.id));
        app.begin_artwork_drag(Pos2::ZERO, [0., 0.], arc.id, None);
        assert!(app.snap_result([100., 100.]).is_none());
        app.drag = None;
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn control_snap_policy_preserves_preference_and_first_drawing_pick() {
        let context = egui::Context::default();
        context.set_os(egui::os::OperatingSystem::Mac);
        let mut app = Studio::initialize(&context, false, None);
        app.doc.snapping.grid = true;
        app.doc.snapping.grid_step_mm = 10.0;
        app.doc.snapping.endpoint = false;
        app.doc.snapping.nearest = false;
        app.doc.objects.clear();
        for configured in [false, true] {
            app.snap = configured;
            let preferences = app.doc.snapping.clone();
            let raw = [13.0, 17.0];
            assert_eq!(
                app.snap_point_with_control(raw, false),
                if configured { [10.0, 20.0] } else { raw }
            );
            assert_eq!(
                app.snap_point_with_control(raw, true),
                if configured { raw } else { [10.0, 20.0] }
            );
            app.start_drawing(DrawingKind::Line);
            let first = app.drawing_snap_point(&context, raw, false, true);
            assert_eq!(
                [first.x, first.y],
                if configured { [10.0, 20.0] } else { raw }
            );
            app.drawing_event(DrawingEvent::Click {
                world: first,
                modifiers: DrawingModifiers::default(),
            });
            let second = app.drawing_snap_point(&context, [33.0, 37.0], false, true);
            assert_eq!(
                [second.x, second.y],
                if configured {
                    [33.0, 37.0]
                } else {
                    [30.0, 40.0]
                }
            );
            assert_eq!(app.snap, configured);
            assert_eq!(app.doc.snapping, preferences);
            assert!(app.history.undo.is_empty());
            app.drawing_session = None;
        }
    }

    #[test]
    fn modifier_only_refresh_restores_snap_and_shift_without_source_history() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.fit = false;
        app.snap = true;
        app.doc.snapping.enabled = true;
        app.doc.snapping.grid = true;
        app.doc.snapping.grid_step_mm = 10.;
        app.start_drawing(DrawingKind::Line);
        app.drawing_event(DrawingEvent::Click {
            world: Point::new(10., 10.),
            modifiers: DrawingModifiers::default(),
        });
        let before = app.doc.clone();
        let run = |app: &mut Studio, events, modifiers| {
            let mut input = canvas_input(events);
            input.focused = true;
            input.modifiers = modifiers;
            let _ = context.run(input, |ctx| app.canvas(ctx));
            app.drawing_session
                .as_ref()
                .unwrap()
                .preview()
                .unwrap()
                .unwrap()
                .source_points
        };
        let snapped = run(
            &mut app,
            vec![egui::Event::PointerMoved(Pos2::new(213.25, 177.5))],
            egui::Modifiers::NONE,
        );
        let raw = run(
            &mut app,
            vec![],
            super::super::snap_modifier::primary_test_modifiers(),
        );
        assert_ne!(snapped, raw);
        assert!(app.snap_feedback.is_none());
        let constrained = run(
            &mut app,
            vec![],
            super::super::snap_modifier::primary_test_modifiers() | egui::Modifiers::SHIFT,
        );
        assert_ne!(raw, constrained);
        assert_eq!(
            app.snap_feedback.unwrap().point,
            Point::new(
                constrained.last().unwrap()[0],
                constrained.last().unwrap()[1]
            )
        );
        let restored = run(&mut app, vec![], egui::Modifiers::NONE);
        assert_eq!(snapped, restored);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.snap);
    }

    #[test]
    fn measure_modifier_only_frames_keep_cue_at_hover_and_pointer_exit_clears_it() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.fit = false;
        app.snap = true;
        app.doc.snapping.enabled = true;
        app.doc.snapping.grid = true;
        app.doc.snapping.grid_step_mm = 10.;
        app.open_measure();
        app.measure_pointer(Point::new(10., 10.), true);
        let before = app.doc.clone();
        let run = |app: &mut Studio, events, modifiers| {
            let mut input = canvas_input(events);
            input.focused = true;
            input.modifiers = modifiers;
            let _ = context.run(input, |ctx| app.canvas(ctx));
        };
        run(
            &mut app,
            vec![egui::Event::PointerMoved(Pos2::new(213.25, 177.5))],
            egui::Modifiers::NONE,
        );
        let snapped = app.snap_feedback.unwrap();
        assert_eq!(snapped.kind, crate::measurement::SnapKind::Grid);
        run(
            &mut app,
            vec![],
            super::super::snap_modifier::primary_test_modifiers(),
        );
        assert!(app.snap_feedback.is_none());
        run(&mut app, vec![], egui::Modifiers::NONE);
        assert_eq!(app.snap_feedback.unwrap(), snapped);
        run(
            &mut app,
            vec![egui::Event::PointerGone],
            egui::Modifiers::NONE,
        );
        assert!(app.snap_feedback.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn drawing_click_uses_release_control_instead_of_frame_modifier() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.fit = false;
        app.snap = true;
        app.doc.snapping.enabled = true;
        app.doc.snapping.grid = true;
        app.doc.snapping.grid_step_mm = 10.;
        app.start_drawing(DrawingKind::Line);
        app.drawing_event(DrawingEvent::Click {
            world: Point::new(10., 10.),
            modifiers: DrawingModifiers::default(),
        });
        let _ = context.run(canvas_input(vec![]), |ctx| app.canvas(ctx));
        let pos = Pos2::new(213.25, 177.5);
        let mut events = primary_click(pos);
        for event in &mut events {
            if let egui::Event::PointerButton {
                pressed: false,
                modifiers,
                ..
            } = event
            {
                *modifiers = super::super::snap_modifier::primary_test_modifiers();
            }
        }
        let _ = context.run(canvas_input(events), |ctx| app.canvas(ctx));
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.history.undo.len(), 1);
        let path = app.doc.objects[0].path();
        let last = match path.elements().last().unwrap() {
            kurbo::PathEl::LineTo(point) => *point,
            other => panic!("Unexpected endpoint {other:?}"),
        };
        assert_ne!(last.x.fract(), 0.);
        assert_ne!(last.y.fract(), 0.);
        assert!(app.snap);
    }

    #[test]
    fn body_drag_escape_and_focus_loss_restore_document_without_history() {
        for event in [key_press(Key::Escape), egui::Event::WindowFocused(false)] {
            let context = egui::Context::default();
            let mut app = Studio::initialize(&context, false, None);
            let id = app
                .doc
                .add("Source", Geometry::Rectangle, [10., 10.], [20., 20.]);
            app.select_single(Some(id));
            let before = app.doc.clone();
            app.fit = false;
            app.snap = false;
            app.begin_artwork_drag(Pos2::new(10., 10.), [10., 10.], id, None);
            app.update_canvas_drag(
                Pos2::new(35., 45.),
                Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.)),
                true,
                false,
            );
            assert!(app.drag.as_ref().unwrap().translation().is_some());
            assert_eq!(app.doc, before);
            let _ = context.run(canvas_input(vec![event]), |ctx| app.canvas(ctx));
            assert_eq!(app.doc, before);
            assert!(app.drag.is_none());
            assert!(app.snap_feedback.is_none());
            assert!(app.history.undo.is_empty());
            assert!(!app.snap);
        }
    }

    #[test]
    fn shift_feedback_is_the_exact_point_delivered_to_drawing() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.snap = false;
        app.start_drawing(DrawingKind::Line);
        app.drawing_event(DrawingEvent::Click {
            world: Point::new(10.0, 10.0),
            modifiers: DrawingModifiers::default(),
        });

        let accepted = app.drawing_snap_point(&context, [21.0, 14.0], true, false);
        let feedback = app.snap_feedback.unwrap();
        assert_eq!(
            feedback.kind,
            crate::measurement::SnapKind::AngularConstraint
        );
        assert_eq!(feedback.point, accepted);
        assert!((accepted.y - 10.0).abs() < 1e-12);
    }

    #[test]
    fn canvas_clicks_commit_drawing_line_only_after_second_point() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.start_drawing(DrawingKind::Line);
        let _ = context.run(canvas_input(Vec::new()), |context| app.canvas(context));

        let _ = context.run(
            canvas_input(primary_click(Pos2::new(180.0, 180.0))),
            |context| app.canvas(context),
        );
        assert!(app.doc.objects.is_empty());
        assert!(app.history.undo.is_empty());

        let _ = context.run(
            canvas_input(primary_click(Pos2::new(360.0, 260.0))),
            |context| app.canvas(context),
        );
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.history.undo.len(), 1);
        assert!(matches!(app.tool, Tool::Drawing(DrawingKind::Line)));
    }

    #[test]
    fn close_and_enter_are_consumed_once_across_discarded_layout_passes() {
        for (kind, key) in [
            (DrawingKind::Polyline, Key::C),
            (DrawingKind::Polyline, Key::Enter),
        ] {
            let context = egui::Context::default();
            let mut app = Studio::initialize(&context, false, None);
            app.start_drawing(kind);
            for point in [(10., 10.), (30., 10.), (30., 30.)] {
                app.drawing_event(DrawingEvent::Click {
                    world: Point::new(point.0, point.1),
                    modifiers: DrawingModifiers::default(),
                });
            }
            let mut passes = 0;
            let output = context.run(canvas_input_at(vec![key_press(key)], 1.0), |context| {
                passes += 1;
                app.canvas(context);
                if passes == 1 {
                    context.request_discard("drawing event regression");
                }
            });
            assert_eq!(output.platform_output.num_completed_passes, 2);
            assert_eq!(app.doc.objects.len(), 1);
            assert_eq!(app.history.undo.len(), 1);
            assert_eq!(
                app.notice,
                localization::text_with_for(
                    localization::locale_for_preference(app.preferences.display.language),
                    "journey.drawing.created",
                    &[(
                        "shape",
                        super::drawing_tools::drawing_kind_text(
                            localization::locale_for_preference(app.preferences.display.language),
                            DrawingKind::Polyline
                        )
                    )]
                )
            );
        }
    }

    #[test]
    fn repeated_close_key_does_not_hit_the_fresh_continuation_session() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.start_drawing(DrawingKind::Polyline);
        for point in [(10., 10.), (30., 10.), (30., 30.)] {
            app.drawing_event(DrawingEvent::Click {
                world: Point::new(point.0, point.1),
                modifiers: DrawingModifiers::default(),
            });
        }
        let _ = context.run(
            canvas_input_at(vec![key_press(Key::C), key_press(Key::C)], 1.0),
            |context| app.canvas(context),
        );
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(
            app.notice,
            localization::text_with_for(
                localization::locale_for_preference(app.preferences.display.language),
                "journey.drawing.created",
                &[(
                    "shape",
                    super::drawing_tools::drawing_kind_text(
                        localization::locale_for_preference(app.preferences.display.language),
                        DrawingKind::Polyline
                    )
                )]
            )
        );
    }

    #[test]
    fn double_click_finish_is_not_replayed_during_a_discarded_pass() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.start_drawing(DrawingKind::Polyline);
        for point in [(10., 10.), (30., 10.), (30., 30.)] {
            app.drawing_event(DrawingEvent::Click {
                world: Point::new(point.0, point.1),
                modifiers: DrawingModifiers::default(),
            });
        }
        let position = Pos2::new(200., 200.);
        let _ = context.run(canvas_input_at(primary_click(position), 1.0), |context| {
            app.canvas(context)
        });
        let mut passes = 0;
        let output = context.run(canvas_input_at(primary_click(position), 1.1), |context| {
            passes += 1;
            app.canvas(context);
            if passes == 1 {
                context.request_discard("double click regression");
            }
        });
        assert_eq!(output.platform_output.num_completed_passes, 2);
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(
            app.notice,
            localization::text_with_for(
                localization::locale_for_preference(app.preferences.display.language),
                "journey.drawing.created",
                &[(
                    "shape",
                    super::drawing_tools::drawing_kind_text(
                        localization::locale_for_preference(app.preferences.display.language),
                        DrawingKind::Polyline
                    )
                )]
            )
        );
    }
    #[test]
    fn content_placement_click_activates_target_page_without_selection_or_history() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        let second = app
            .doc
            .add_page(app.doc.active_job, "Second", [120., 80.], [430., 0.])
            .unwrap();
        app.saved = app.doc.clone();
        app.fit = false;
        app.zoom = 1.;
        app.offset = Vec2::ZERO;
        app.open_text_editor(false);
        let _ = ctx.run(canvas_input(vec![]), |ctx| app.canvas(ctx));
        let _ = ctx.run(
            canvas_input(vec![egui::Event::PointerMoved(Pos2::new(489., 64.))]),
            |ctx| app.canvas(ctx),
        );
        assert!(app.text_editor.is_none());
        assert!(app.doc.objects.is_empty());
        let _ = ctx.run(canvas_input(primary_click(Pos2::new(489., 64.))), |ctx| {
            app.canvas(ctx)
        });
        assert_eq!(app.doc.active_page, second);
        assert!(app.text_editor.is_some());
        assert!(app.content_placement.is_none());
        assert!(app.doc.objects.is_empty());
        assert!(app.history.undo.is_empty());
        assert!(app.drag.is_none());
    }

    #[test]
    fn right_click_cancels_content_placement_without_editor() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.open_text_editor(false);
        let _ = ctx.run(canvas_input(vec![]), |ctx| app.canvas(ctx));
        let pos = Pos2::new(350., 250.);
        let _ = ctx.run(
            canvas_input(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: PointerButton::Secondary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| app.canvas(ctx),
        );
        assert!(app.content_placement.is_none());
        assert!(app.text_editor.is_none());
        assert!(app.doc.objects.is_empty());
        assert!(app.history.undo.is_empty());
    }
}

#[cfg(test)]
mod stroke_visibility_tests {
    use super::*;
    #[test]
    fn display_stroke_margin_retains_nearby_centerlines() {
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::splat(100.));
        let centerline = screen_rect(kurbo::Rect::new(105., 10., 120., 50.), view, Vec2::ZERO, 1.);
        assert!(!centerline.intersects(view));
        assert!(centerline.expand(painted_margin(0.5)).intersects(view));
    }
    #[test]
    fn picking_ignores_invisible_source_width_and_keeps_screen_hit_slop() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.zoom = 1.;
        let id = app
            .doc
            .add("Wide outline", Geometry::Rectangle, [20., 20.], [10., 10.]);
        app.doc.objects[0].stroke_width_mm = 30.;
        assert_eq!(app.hit([19., 25.]), Some(id));
        assert_eq!(app.hit([10., 25.]), None);
        assert_eq!(app.hit([0., 25.]), None);
    }
    #[test]
    fn selecting_with_pointer_jitter_does_not_move_artwork_or_create_history() {
        let canvas_input_at = |events, time| egui::RawInput {
            events,
            time: Some(time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
            ..Default::default()
        };
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        let id = app.doc.add(
            "Click target",
            Geometry::Rectangle,
            [100., 100.],
            [100., 100.],
        );
        app.saved = app.doc.clone();
        app.fit = false;
        app.zoom = 1.;
        app.offset = Vec2::ZERO;
        let before = app.doc.clone();
        let _ = context.run(canvas_input_at(Vec::new(), 1.), |ctx| app.canvas(ctx));
        let start = Pos2::new(150., 150.);
        let end = Pos2::new(151., 151.);
        let _ = context.run(
            canvas_input_at(
                vec![
                    egui::Event::PointerMoved(start),
                    egui::Event::PointerButton {
                        pos: start,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                2.,
            ),
            |ctx| app.canvas(ctx),
        );
        let _ = context.run(
            canvas_input_at(vec![egui::Event::PointerMoved(end)], 2.1),
            |ctx| app.canvas(ctx),
        );
        let _ = context.run(
            canvas_input_at(
                vec![egui::Event::PointerButton {
                    pos: end,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                2.2,
            ),
            |ctx| app.canvas(ctx),
        );
        assert_eq!(app.selected, Some(id));
        assert_eq!(app.doc, before);
        assert!(!app.dirty());
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn zoom_changes_display_decimation_but_never_grid_snap_precision() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.snap = true;
        app.doc.snapping.enabled = true;
        app.doc.snapping.enabled = true;
        app.doc.snapping.grid = true;
        app.doc.snapping.endpoint = false;
        app.doc.snapping.midpoint = false;
        app.doc.snapping.center = false;
        app.doc.snapping.intersections = false;
        app.doc.snapping.perpendicular = false;
        app.doc.snapping.tangent = false;
        app.doc.snapping.nearest = false;
        app.doc.snapping.grid_step_mm = 1.0;
        app.zoom = 0.5;
        let low = app.snap_result([21.4, 14.6]).unwrap();
        app.zoom = 20.0;
        let high = app.snap_result([21.4, 14.6]).unwrap();
        assert_eq!(low.point, Point::new(21.0, 15.0));
        assert_eq!(high.point, low.point);
        assert_eq!(low.kind, crate::measurement::SnapKind::Grid);
        assert_eq!(high.kind, crate::measurement::SnapKind::Grid);
    }
}

#[cfg(test)]
mod minimum_stroke_preference_tests {
    use super::*;

    #[test]
    fn existing_and_new_paths_share_screen_width_at_every_zoom_without_source_edits() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            app.fit = false;
            app.preferences.display.rulers_visible = false;
            let color = Color32::from_rgb(13, 97, 131);
            app.doc.layers[0].palette_key = None;
            app.doc.layers[0].color = [13, 97, 131];
            app.doc.add(
                "Existing rectangle",
                Geometry::Rectangle,
                [5., 5.],
                [20., 10.],
            );
            app.doc.objects[0].stroke_width_mm = 0.01;
            for (index, width) in [0.35, 8., 0.].into_iter().enumerate() {
                app.doc.add(
                    "Line",
                    Geometry::Path {
                        ops: vec![
                            crate::document::Op::M([0., 0.]),
                            crate::document::Op::L([1., 1.]),
                        ],
                    },
                    [5., 20. + index as f64 * 15.],
                    [20., 10.],
                );
                app.doc.objects.last_mut().unwrap().stroke_width_mm = width;
            }
            let before = app.doc.clone();
            let svg = crate::svg_io::export(&before).unwrap();
            for width in [0.5, 1.5] {
                app.preferences.display.minimum_path_stroke_px = width;
                for zoom in [0.5, 3., 10.] {
                    app.zoom = zoom;
                    let output = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(1600., 1000.),
                            )),
                            ..Default::default()
                        },
                        |ctx| app.canvas(ctx),
                    );
                    let widths: Vec<_> = output.shapes.iter().filter_map(|shape| {
                        if let egui::Shape::Path(path) = &shape.shape {
                            if matches!(path.stroke.color, egui::epaint::ColorMode::Solid(c) if c == color) {
                                return Some(path.stroke.width);
                            }
                        }
                        None
                    }).collect();
                    assert_eq!(
                        widths.len(),
                        4,
                        "Every vector, including zero-width source, is visible: {widths:?}"
                    );
                    assert!(widths.iter().all(|actual| *actual == width));
                    assert_eq!(app.doc, before);
                    assert_eq!(crate::svg_io::export(&app.doc).unwrap(), svg);
                    assert!(app.history.undo.is_empty());
                }
            }
        }
    }

    #[test]
    fn changing_visual_minimum_does_not_modify_artwork_or_source_svg() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        let before = app.doc.clone();
        let svg = crate::svg_io::export(&app.doc).unwrap();
        for minimum in [0.5, 2.5, 6.] {
            app.preferences.display.minimum_path_stroke_px = minimum;
            let _ = ctx.run(egui::RawInput::default(), |ctx| app.canvas(ctx));
            assert_eq!(app.doc, before);
            assert_eq!(crate::svg_io::export(&app.doc).unwrap(), svg);
            assert!(app.history.undo.is_empty());
        }
    }
}

#[cfg(test)]
mod empty_selection_marquee_input_tests {
    use super::*;

    #[test]
    fn fluid842_marquee_respects_nested_scope_and_first_matching_unit() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let _ = ctx.run(
            egui::RawInput {
                focused: true,
                ..Default::default()
            },
            |_| {},
        );
        assert!(ctx.input(|input| input.focused));
        let ids: Vec<_> = (0..4)
            .map(|i| {
                app.doc.add(
                    "Tile",
                    Geometry::Rectangle,
                    [20. + 10. * i as f64, 20.],
                    [4., 4.],
                )
            })
            .collect();
        let loc = app.editing_location();
        let root = app.doc.create_group(loc, "Outer", &ids[..3]).unwrap();
        app.doc
            .create_subgroup(loc, "Inner", &ids[..2], Some(root))
            .unwrap();
        let original = app.doc.clone();
        let canvas = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
        app.zoom = 2.;
        let start = app.screen([18., 18.], canvas);
        let end = app.screen([35., 26.], canvas);
        for (scope, expected) in [(None, 0), (Some(root), 2)] {
            app.group_scope = scope;
            set_marquee_state(
                &ctx,
                MarqueeState {
                    start,
                    current: start,
                    base: Arc::new(BTreeSet::new()),
                    primary: app.selected,
                    scope,
                    additive: false,
                    revision: app.revision,
                    page_id: app.doc.active_page,
                },
            );
            assert!(app.finish_marquee(&ctx, canvas, end, true));
            assert_eq!(app.selection, ids[..expected].iter().copied().collect());
        }
        assert_eq!(app.doc, original);
        assert!(app.history.undo.is_empty());
    }

    fn held_marquee_878() -> (Studio, egui::Context, Rect, Pos2) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc
            .add("Inside", Geometry::Rectangle, [20., 20.], [10., 10.]);
        let outside = app
            .doc
            .add("Outside", Geometry::Rectangle, [140., 80.], [10., 10.]);
        app.select_single(Some(outside));
        app.fit = false;
        app.snap = false;
        app.zoom = 1.;
        app.offset = Vec2::ZERO;
        let input = |events| egui::RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input(vec![]), |ctx| app.canvas(ctx));
        let rect = app.view_zoom_rect.unwrap();
        let start = app.screen([10., 10.], rect);
        let end = app.screen([60., 60.], rect);
        let _ = ctx.run(
            input(vec![
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton {
                    pos: start,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| app.canvas(ctx),
        );
        assert!(marquee_state(&ctx).is_some());
        (app, ctx, rect, end)
    }

    #[test]
    fn marquee_878_preserves_a_new_selection_before_release() {
        let (mut app, ctx, rect, end) = held_marquee_878();
        let before = app.doc.clone();
        let revision = app.revision;
        assert!(app.dispatch_menu(&ctx, crate::native_menu::Action::SelectAll));
        let selected = app.selected_ids();
        assert_eq!(selected.len(), 2);
        assert!(app.finish_marquee(&ctx, rect, end, true));
        assert!(marquee_state(&ctx).is_none());
        assert_eq!(app.selected_ids(), selected);
        assert_eq!(app.revision, revision);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
    }

    #[test]
    fn marquee_878_pointer_updates_share_the_original_selection() {
        let (mut app, ctx, rect, end) = held_marquee_878();
        let a = marquee_state(&ctx).unwrap();
        let b = marquee_state(&ctx).unwrap();
        assert!(std::ptr::eq(
            a.base.first().unwrap(),
            b.base.first().unwrap()
        ));
        assert!(app.finish_marquee(&ctx, rect, end, true));
        assert_eq!(app.selected_ids(), vec![app.doc.objects[0].id]);
    }

    #[test]
    fn first_containment_drag_from_empty_selection_selects_without_geometry_or_history_change() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let a = app
            .doc
            .add("Outer", Geometry::Rectangle, [20., 20.], [40., 30.]);
        let b = app
            .doc
            .add("Inner", Geometry::Rectangle, [30., 30.], [10., 10.]);
        let before = app.doc.clone();
        app.fit = false;
        app.zoom = 1.;
        app.offset = Vec2::ZERO;
        app.snap = false;
        let input = |events| egui::RawInput {
            focused: true,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input(vec![]), |ctx| app.canvas(ctx));
        let start = Pos2::new(54., 34.);
        let end = Pos2::new(124., 94.);
        let _ = ctx.run(
            input(vec![
                egui::Event::PointerMoved(start),
                egui::Event::PointerButton {
                    pos: start,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ]),
            |ctx| app.canvas(ctx),
        );
        let _ = ctx.run(input(vec![egui::Event::PointerMoved(end)]), |ctx| {
            app.canvas(ctx)
        });
        let _ = ctx.run(
            input(vec![egui::Event::PointerButton {
                pos: end,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }]),
            |ctx| app.canvas(ctx),
        );
        assert_eq!(
            app.selected_ids().into_iter().collect::<BTreeSet<_>>(),
            BTreeSet::from([a, b])
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}

#[cfg(test)]
mod white_page_preference_tests {
    use super::*;

    #[test]
    fn page_fill_uses_white_or_the_exact_workspace_background() {
        assert_eq!(
            page_background(true, true, WORKSPACE_BACKGROUND),
            Color32::WHITE
        );
        assert_eq!(
            page_background(true, false, WORKSPACE_BACKGROUND),
            Color32::from_gray(224)
        );
        for visible in [false, true] {
            assert_eq!(
                page_background(false, visible, WORKSPACE_BACKGROUND),
                WORKSPACE_BACKGROUND
            );
        }
    }

    #[test]
    fn changing_paper_display_never_changes_document_svg_or_history() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        let before = app.doc.clone();
        let svg = crate::svg_io::export(&before).unwrap();
        for white_page in [false, true, false] {
            app.preferences.display.white_page = white_page;
            let _ = ctx.run(egui::RawInput::default(), |ctx| app.canvas(ctx));
            assert_eq!(app.doc, before);
            assert_eq!(crate::svg_io::export(&app.doc).unwrap(), svg);
            assert!(app.history.undo.is_empty());
        }
    }
    #[test]
    fn off_grid_path_selection_uses_raw_pointer_for_both_snap_states() {
        for snapping in [false, true] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.fit = false;
            app.preferences.display.rulers_visible = false;
            app.zoom = 10.;
            app.offset = Vec2::ZERO;
            app.snap = snapping;
            app.doc.snapping.grid = true;
            app.doc.snapping.grid_step_mm = 10.;
            let id = app.doc.add(
                "Off-grid path",
                Geometry::Path {
                    ops: vec![
                        crate::geometry::Op::M([0., 0.]),
                        crate::geometry::Op::L([1., 0.]),
                        crate::geometry::Op::L([1., 1.]),
                        crate::geometry::Op::L([0., 1.]),
                        crate::geometry::Op::Z,
                    ],
                },
                [15., 5.],
                [12., 8.],
            );
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                focused: true,
                ..Default::default()
            };
            let _ = ctx.run(raw.clone(), |ctx| app.canvas(ctx));
            let mut click = raw;
            let pos = Pos2::new(270., 90.);
            click.events = vec![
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
            ];
            let _ = ctx.run(click, |ctx| app.canvas(ctx));
            assert_eq!(app.selected, Some(id), "snap={snapping}");
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn filled_path_hit_respects_nonzero_holes_and_concavity() {
        use crate::geometry::Op::{L, M, Z};
        for (ops, inside, empty, edge) in [
            (
                vec![
                    M([0., 0.]),
                    L([1., 0.]),
                    L([1., 1.]),
                    L([0., 1.]),
                    Z,
                    M([0.25, 0.25]),
                    L([0.25, 0.75]),
                    L([0.75, 0.75]),
                    L([0.75, 0.25]),
                    Z,
                ],
                [2., 2.],
                [10., 10.],
                [5., 10.],
            ),
            (
                vec![
                    M([0., 0.]),
                    L([1., 0.]),
                    L([1., 0.4]),
                    L([0.4, 0.4]),
                    L([0.4, 1.]),
                    L([0., 1.]),
                    Z,
                ],
                [2., 2.],
                [16., 16.],
                [8., 16.],
            ),
        ] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.zoom = 10.;
            let id = app
                .doc
                .add("Filled path", Geometry::Path { ops }, [0., 0.], [20., 20.]);
            app.doc.objects[0].fill = Some([1, 2, 3]);
            assert_eq!(app.hit(inside), Some(id));
            assert_eq!(app.hit(empty), None);
            assert_eq!(app.hit(edge), Some(id));
        }
    }

    #[test]
    fn hidden_file_fills_select_on_the_outline_and_keep_the_document() {
        use crate::geometry::Op::{L, M, Z};
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.zoom = 10.;
        let ops = vec![M([0., 0.]), L([1., 0.]), L([1., 1.]), L([0., 1.]), Z];
        let id = app
            .doc
            .add("Filled path", Geometry::Path { ops }, [0., 0.], [20., 20.]);
        app.doc.objects[0].fill = Some([1, 2, 3]);
        let before = app.doc.clone();
        app.preferences.display.file_fills = false;
        assert!(!shows_file_fill(&app.doc.objects[0], false));
        assert_eq!(
            app.hit([10., 10.]),
            None,
            "inside is empty without the fill"
        );
        assert_eq!(app.hit([0., 10.]), Some(id), "the outline still selects");
        app.preferences.display.file_fills = true;
        assert_eq!(app.hit([10., 10.]), Some(id));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}

#[cfg(test)]
mod layout_snap_tests_329 {
    use super::*;
    #[test]
    fn layout_snap_respects_owner_visibility_control_and_source_grab_offset_329() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let moving = app
            .doc
            .add("Moving", Geometry::Rectangle, [10., 10.], [30., 20.]);
        app.doc
            .add("Target", Geometry::Rectangle, [60., 70.], [30., 20.]);
        app.snap = true;
        app.doc.snapping.enabled = true;
        app.doc.snapping = crate::preferences::SnapPreferences {
            enabled: true,
            endpoint: false,
            midpoint: false,
            center: false,
            intersections: false,
            perpendicular: false,
            tangent: false,
            nearest: false,
            grid: false,
            alignment: true,
            ..Default::default()
        };
        app.select_single(Some(moving));
        let before = app.doc.clone();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1600., 1000.));
        let start = [17., 18.];
        let raw = [36.8, 57.8];
        app.begin_artwork_drag(app.screen(start, rect), start, moving, None);
        let position = app.screen(raw, rect);
        app.update_canvas_drag(position, rect, false, false);
        let actual = app.artwork_drag_display_bounds(app.doc.objects[0].bounds());
        assert!(
            (actual.x1 - 60.).abs() < 1e-6 && (actual.y1 - 70.).abs() < 1e-6,
            "{actual:?}"
        );
        assert_eq!(actual.width(), 30.);
        assert_eq!(actual.height(), 20.);
        assert_eq!(
            app.snap_feedback.unwrap().kind,
            crate::measurement::SnapKind::Alignment
        );
        assert_eq!(app.layout_snap_guides.get(), [Some(60.), Some(70.)]);
        app.update_canvas_drag(position, rect, true, false);
        let actual = app.artwork_drag_display_bounds(app.doc.objects[0].bounds());
        assert!((actual.x1 - 59.8).abs() < 1e-4 && (actual.y1 - 69.8).abs() < 1e-4);
        assert!(app.snap_feedback.is_none());
        app.cancel_drag();
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        app.doc.snapping.page_center = true;
        let page = app.doc.active_page_record().unwrap();
        let center = [page.size[0] / 2., page.size[1] / 2.];
        assert_eq!(
            app.snap_result(center).unwrap().kind,
            crate::measurement::SnapKind::Page
        );
        app.editing_pool = Some(app.doc.active_job);
        assert!(app.snap_result(center).is_none());
    }
}
