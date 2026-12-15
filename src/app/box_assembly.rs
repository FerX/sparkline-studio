//! Cached, display-only assembly projection for reviewed box cutting paths.
//!
//! Manufacturing geometry remains owned by `box_host`.  This module consumes
//! immutable normalized boundary loops, preserves their Y-down cut-local
//! coordinates, extrudes only their boundaries for display, and applies one
//! explicitly audited Rx -> Ry -> Rz rigid transform.

mod solid_view;
pub(super) use solid_view::DepthView;

use eframe::egui::{self, Color32, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2};
use sparkline_box_design::{AssemblyFrameV1, PanelRole};

use crate::box_material_mesh::PreparedMaterialMesh;
use std::sync::Arc;

const FIT_MARGIN: f32 = 0.18;
const MIN_ZOOM: f32 = 0.05;
const MAX_ZOOM: f32 = 80.0;

fn tr(ctx: &egui::Context, key: &str) -> String {
    super::localization::text(ctx, key)
}

#[derive(Clone)]
pub(super) struct SourcePart {
    pub id: String,
    pub source_id: String,
    pub role: PanelRole,
    pub split_child: bool,
    pub frame: Option<AssemblyFrameV1>,
    pub thickness: f64,
    pub loops: Vec<Vec<[f64; 2]>>,
    pub material_mesh: PreparedMaterialMesh,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Vec3 {
    x: f64,
    y: f64,
    z: f64,
}

/// One width for the part selector, so the toolbar does not shift with the
/// selected part's name.
const PART_SELECTOR_WIDTH: f32 = 170.;

impl Vec3 {
    fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }

    fn mul(self, factor: f64) -> Self {
        Self::new(self.x * factor, self.y * factor, self.z * factor)
    }

    fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    fn cross(self, other: Self) -> Self {
        Self::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }

    fn length(self) -> f64 {
        self.dot(self).sqrt()
    }
}

#[derive(Clone, Copy)]
struct RigidFrame {
    origin: Vec3,
    u: Vec3,
    v: Vec3,
    n: Vec3,
}

impl RigidFrame {
    fn from_explicit(frame: &AssemblyFrameV1) -> Result<Self, String> {
        if frame.version != AssemblyFrameV1::VERSION
            || !frame
                .origin
                .iter()
                .chain(frame.u.iter())
                .chain(frame.v.iter())
                .chain(frame.n.iter())
                .all(|value| value.is_finite())
        {
            return Err("Assembly frame is unsupported or contains a non-finite value".into());
        }
        let frame = Self {
            origin: Vec3::new(frame.origin[0], frame.origin[1], frame.origin[2]),
            u: Vec3::new(frame.u[0], frame.u[1], frame.u[2]),
            v: Vec3::new(frame.v[0], frame.v[1], frame.v[2]),
            n: Vec3::new(frame.n[0], frame.n[1], frame.n[2]),
        };
        let orthogonal = frame.u.dot(frame.v).abs() < 1e-9
            && frame.u.dot(frame.n).abs() < 1e-9
            && frame.v.dot(frame.n).abs() < 1e-9;
        let unit = [frame.u, frame.v, frame.n]
            .iter()
            .all(|axis| (axis.length() - 1.0).abs() < 1e-9);
        let right_handed = frame.u.cross(frame.v).dot(frame.n) > 1.0 - 1e-9;
        if !(orthogonal && unit && right_handed) {
            return Err("Assembly transform is not a rigid right-handed frame".into());
        }
        Ok(frame)
    }

    fn map(self, local: Vec3) -> Vec3 {
        self.origin
            .add(self.u.mul(local.x))
            .add(self.v.mul(local.y))
            .add(self.n.mul(local.z))
    }
}

#[derive(Clone)]
struct Edge3 {
    start: Vec3,
    end: Vec3,
    boundary: bool,
}

#[derive(Clone)]
struct Face3 {
    points: Vec<Vec3>,
}

#[derive(Clone)]
struct DisplayPart {
    id: String,
    role: PanelRole,
    lid: bool,
    edges: Vec<Edge3>,
    side_faces: Vec<Face3>,
    material_faces: Vec<Face3>,
    center: Vec3,
    extent: f64,
}

#[derive(Clone)]
struct DisplayScene {
    generation: u64,
    parts: Vec<DisplayPart>,
    center: Vec3,
    extent: f64,
}

impl DisplayScene {
    fn build(generation: u64, parts: Vec<SourcePart>) -> Result<Self, String> {
        if parts.is_empty() {
            return Err("The reviewed box has no cutting parts".into());
        }
        let mut display = Vec::with_capacity(parts.len());
        let mut min = Vec3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
        let mut max = Vec3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for part in parts {
            let lid = is_lid_role(part.role.clone());
            ensure_qualified_role(part.role.clone())?;
            if !(part.thickness.is_finite() && part.thickness > 0.0) {
                return Err(format!("Part '{}' has invalid thickness", part.id));
            }
            if part.split_child && part.source_id.is_empty() {
                return Err(format!(
                    "Split part '{}' has no stable parent/source identity",
                    part.id
                ));
            }
            let explicit = part
                .frame
                .as_ref()
                .ok_or_else(|| format!("Part '{}' has no explicit assembly frame", part.id))?;
            let frame = RigidFrame::from_explicit(explicit)
                .map_err(|error| format!("Part '{}': {error}", part.id))?;
            let mut edges = Vec::new();
            let mut side_faces = Vec::new();
            let mut material_faces = Vec::new();
            let mut part_min = Vec3::new(f64::INFINITY, f64::INFINITY, f64::INFINITY);
            let mut part_max = Vec3::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
            for path in &part.loops {
                let points = normalized_loop(path)
                    .map_err(|error| format!("Part '{}': {error}", part.id))?;
                for index in 0..points.len() {
                    let next = (index + 1) % points.len();
                    let a = Vec3::new(points[index][0], points[index][1], 0.0);
                    let b = Vec3::new(points[next][0], points[next][1], 0.0);
                    let a_front = frame.map(a);
                    let b_front = frame.map(b);
                    let a_back = frame.map(Vec3::new(a.x, a.y, part.thickness));
                    let b_back = frame.map(Vec3::new(b.x, b.y, part.thickness));
                    edges.push(Edge3 {
                        start: a_front,
                        end: b_front,
                        boundary: true,
                    });
                    edges.push(Edge3 {
                        start: a_back,
                        end: b_back,
                        boundary: true,
                    });
                    edges.push(Edge3 {
                        start: a_front,
                        end: a_back,
                        boundary: false,
                    });
                    side_faces.push(Face3 {
                        points: vec![a_front, b_front, b_back, a_back],
                    });
                    for point in [a_front, b_front, a_back, b_back] {
                        min.x = min.x.min(point.x);
                        min.y = min.y.min(point.y);
                        min.z = min.z.min(point.z);
                        max.x = max.x.max(point.x);
                        max.y = max.y.max(point.y);
                        max.z = max.z.max(point.z);
                        part_min.x = part_min.x.min(point.x);
                        part_min.y = part_min.y.min(point.y);
                        part_min.z = part_min.z.min(point.z);
                        part_max.x = part_max.x.max(point.x);
                        part_max.y = part_max.y.max(point.y);
                        part_max.z = part_max.z.max(point.z);
                    }
                }
            }
            if edges.is_empty() {
                return Err(format!("Part '{}' has no display boundary", part.id));
            }
            for triangle in part.material_mesh.triangles() {
                let front = triangle
                    .iter()
                    .map(|point| frame.map(Vec3::new(point[0], point[1], 0.0)))
                    .collect::<Vec<_>>();
                let back = triangle
                    .iter()
                    .map(|point| frame.map(Vec3::new(point[0], point[1], part.thickness)))
                    .collect::<Vec<_>>();
                material_faces.push(Face3 { points: front });
                material_faces.push(Face3 { points: back });
            }
            display.push(DisplayPart {
                id: part.id,
                role: part.role,
                lid,
                edges,
                side_faces,
                material_faces,
                center: Vec3::new(
                    (part_min.x + part_max.x) / 2.0,
                    (part_min.y + part_max.y) / 2.0,
                    (part_min.z + part_max.z) / 2.0,
                ),
                extent: (part_max.x - part_min.x)
                    .max(part_max.y - part_min.y)
                    .max(part_max.z - part_min.z)
                    .max(1.0),
            });
        }
        let center = Vec3::new(
            (min.x + max.x) / 2.0,
            (min.y + max.y) / 2.0,
            (min.z + max.z) / 2.0,
        );
        let extent = (max.x - min.x)
            .max(max.y - min.y)
            .max(max.z - min.z)
            .max(1.0);
        Ok(Self {
            generation,
            parts: display,
            center,
            extent,
        })
    }
}

fn normalized_loop(path: &[[f64; 2]]) -> Result<Vec<[f64; 2]>, String> {
    let mut points = path.to_vec();
    if points.len() > 1 && points.first() == points.last() {
        points.pop();
    }
    if points.len() < 3 {
        return Err("A display contour has fewer than three points".into());
    }
    if !points.iter().flatten().all(|value| value.is_finite()) {
        return Err("A display contour contains a non-finite point".into());
    }
    Ok(points)
}

fn is_lid_role(role: PanelRole) -> bool {
    matches!(
        role,
        PanelRole::LidTop
            | PanelRole::LidBottom
            | PanelRole::LidSide
            | PanelRole::LidBrim
            | PanelRole::LidFang
            | PanelRole::LidSupport
            | PanelRole::Handle
    )
}

fn ensure_qualified_role(role: PanelRole) -> Result<(), String> {
    match role {
        PanelRole::Floor
        | PanelRole::FrontWall
        | PanelRole::BackWall
        | PanelRole::LeftWall
        | PanelRole::RightWall
        | PanelRole::VerticalDivider
        | PanelRole::HorizontalDivider
        | PanelRole::LidTop
        | PanelRole::LidBottom
        | PanelRole::LidSide
        | PanelRole::LidBrim
        | PanelRole::LidFang
        | PanelRole::LidSupport
        | PanelRole::Handle
        | PanelRole::BackingStrip => Ok(()),
        PanelRole::JointCoupon => Err("Joint coupons are not assembly parts".into()),
    }
}

#[derive(Clone)]
struct ReviewPart {
    code: String,
    id: String,
    source_id: String,
    role: PanelRole,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct PartLookupEvent {
    pub fit_selected: bool,
    pub show_all: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Camera {
    yaw: f32,
    elevation: f32,
    zoom: f32,
    pan: Vec2,
}

impl Camera {
    fn isometric() -> Self {
        Self {
            yaw: -45.0_f32.to_radians(),
            elevation: 35.264_f32.to_radians(),
            zoom: 1.0,
            pan: Vec2::ZERO,
        }
    }

    fn top() -> Self {
        Self {
            yaw: 0.0,
            elevation: 90.0_f32.to_radians(),
            zoom: 1.0,
            pan: Vec2::ZERO,
        }
    }

    fn basis(self) -> (Vec3, Vec3, Vec3) {
        let (sin_yaw, cos_yaw) = f64::from(self.yaw).sin_cos();
        let (sin_elevation, cos_elevation) = f64::from(self.elevation).sin_cos();
        let right = Vec3::new(cos_yaw, sin_yaw, 0.0);
        let up = Vec3::new(
            -sin_yaw * sin_elevation,
            cos_yaw * sin_elevation,
            cos_elevation,
        );
        let forward = right.cross(up);
        (right, up, forward)
    }
}

#[derive(Clone, PartialEq)]
struct ProjectionKey {
    generation: u64,
    viewport: [u32; 4],
    camera: Camera,
    show_lid: bool,
    lift_bits: u32,
    transparency_bits: u32,
    selected: Option<String>,
    fit_selected: bool,
}

#[derive(Clone)]
struct ProjectedEdge {
    start: Pos2,
    end: Pos2,
    depth: f64,
    selected: bool,
    boundary: bool,
}

struct ProjectedFace {
    points: Vec<Pos2>,
    depth: f64,
    depths: Vec<f64>,
    selected: bool,
    material: Color32,
}

struct Projection {
    key: ProjectionKey,
    material_mesh: Arc<egui::Mesh>,
    opaque_mesh: Arc<egui::Mesh>,
    gpu_batch: Arc<super::box_surface_gpu::Batch>,
    edges: Vec<ProjectedEdge>,
    visible_edges: Vec<ProjectedEdge>,
}

struct CameraDrag {
    camera: Camera,
    origin: Pos2,
    button: egui::PointerButton,
    pan: bool,
}

pub(super) struct AssemblyReviewState {
    review_parts: Vec<ReviewPart>,
    scene: Option<DisplayScene>,
    error: Option<String>,
    camera: Camera,
    drag: Option<CameraDrag>,
    show_lid: bool,
    lid_lift: f32,
    transparency: f32,
    selected_id: Option<String>,
    fit_selected: bool,
    projection: Option<Projection>,
}

impl Default for AssemblyReviewState {
    fn default() -> Self {
        Self {
            review_parts: Vec::new(),
            scene: None,
            error: None,
            camera: Camera::isometric(),
            drag: None,
            show_lid: true,
            lid_lift: 0.0,
            transparency: 0.0,
            selected_id: None,
            fit_selected: false,
            projection: None,
        }
    }
}

impl AssemblyReviewState {
    pub(super) fn adopt(&mut self, generation: u64, parts: Vec<SourcePart>) {
        self.drag = None;
        self.review_parts = parts
            .iter()
            .enumerate()
            .map(|(index, part)| ReviewPart {
                code: format!("{:02}", index + 1),
                id: part.id.clone(),
                source_id: part.source_id.clone(),
                role: part.role.clone(),
            })
            .collect();
        match DisplayScene::build(generation, parts) {
            Ok(scene) => {
                if self
                    .selected_id
                    .as_ref()
                    .is_some_and(|selected| !scene.parts.iter().any(|part| &part.id == selected))
                {
                    self.selected_id = None;
                    self.fit_selected = false;
                }
                self.scene = Some(scene);
                self.error = None;
                self.projection = None;
            }
            Err(error) => {
                self.selected_id = None;
                self.fit_selected = false;
                self.scene = None;
                self.error = Some(error);
                self.projection = None;
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.drag = None;
        self.selected_id = None;
        self.fit_selected = false;
        self.review_parts.clear();
        self.scene = None;
        self.error = None;
        self.projection = None;
    }

    pub(super) fn selected_id(&self) -> Option<&str> {
        self.selected_id.as_deref()
    }

    pub(super) fn select(&mut self, id: Option<String>) {
        if self.selected_id != id {
            self.selected_id = id;
            if self.selected_id.is_none() {
                self.fit_selected = false;
            }
            self.projection = None;
        }
    }

    pub(super) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(super) fn set_isometric(&mut self) {
        self.drag = None;
        self.camera = Camera::isometric();
        self.fit_selected = false;
        self.projection = None;
    }

    pub(super) fn set_top(&mut self) {
        self.drag = None;
        self.camera = Camera::top();
        self.fit_selected = false;
        self.projection = None;
    }

    pub(super) fn fit(&mut self) {
        self.drag = None;
        self.camera.zoom = 1.0;
        self.camera.pan = Vec2::ZERO;
        self.fit_selected = false;
        self.projection = None;
    }

    /// The 3D view's toolbar line.
    pub(super) fn controls(&mut self, ui: &mut Ui) {
        let has_lid = self
            .scene
            .as_ref()
            .is_some_and(|scene| scene.parts.iter().any(|part| part.lid));
        // First line: which part and which view.
        super::form_controls::toolbar_row(ui, |ui| {
            let _ = self.part_lookup_controls(ui, false);
            ui.separator();
            ui.label(tr(ui.ctx(), "box.assembly.view"))
                .on_hover_text(tr(ui.ctx(), "box.assembly.navigation"));
            if ui.button(tr(ui.ctx(), "box.assembly.isometric")).clicked() {
                self.set_isometric();
            }
            if ui.button(tr(ui.ctx(), "box.assembly.top")).clicked() {
                self.set_top();
            }
            if ui.button(tr(ui.ctx(), "box.assembly.fit")).clicked() {
                self.fit();
            }
        });
        // Second line: how the parts are shown; the lid only when there is one.
        super::form_controls::toolbar_row(ui, |ui| {
            ui.label(tr(ui.ctx(), "box.assembly.transparency"));
            super::form_controls::toolbar_percent(ui, &mut self.transparency, true);
            if !has_lid {
                return;
            }
            ui.separator();
            if ui
                .checkbox(&mut self.show_lid, tr(ui.ctx(), "box.assembly.show_lid"))
                .changed()
            {
                if !self.show_lid
                    && self.selected_id.as_ref().is_some_and(|id| {
                        self.scene.as_ref().is_some_and(|scene| {
                            scene.parts.iter().any(|part| &part.id == id && part.lid)
                        })
                    })
                {
                    self.selected_id = None;
                    self.fit_selected = false;
                }
                self.projection = None;
            }
            ui.label(tr(ui.ctx(), "box.assembly.lid_lift"));
            if super::form_controls::toolbar_percent(ui, &mut self.lid_lift, self.show_lid)
                .changed()
            {
                self.projection = None;
            }
        });
    }

    pub(super) fn part_lookup(&mut self, ui: &mut Ui) -> PartLookupEvent {
        self.part_lookup_controls(ui, true)
    }

    fn part_lookup_controls(&mut self, ui: &mut Ui, include_hidden_lids: bool) -> PartLookupEvent {
        if self.review_parts.is_empty() {
            return PartLookupEvent::default();
        }
        let mut event = PartLookupEvent::default();
        let selected_text = self
            .selected_id
            .as_deref()
            .and_then(|id| self.review_parts.iter().find(|part| part.id == id))
            .map(|part| part_label(ui.ctx(), part))
            .unwrap_or_else(|| tr(ui.ctx(), "box.review.all_parts"));
        let mut next = self.selected_id.clone();
        let caption = ui.label(tr(ui.ctx(), "box.review.part"));
        egui::ComboBox::from_id_salt("box-reviewed-part")
            .width(PART_SELECTOR_WIDTH)
            .truncate()
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut next, None, tr(ui.ctx(), "box.review.all_parts"));
                for part in &self.review_parts {
                    if !include_hidden_lids && !self.show_lid && is_lid_role(part.role.clone()) {
                        continue;
                    }
                    let label = part_label(ui.ctx(), part);
                    ui.selectable_value(&mut next, Some(part.id.clone()), label);
                }
            })
            .response
            .labelled_by(caption.id);
        self.select(next);
        if self.selected_id.is_some() && ui.button(tr(ui.ctx(), "box.review.fit_part")).clicked() {
            self.camera.zoom = 1.0;
            self.fit_selected = true;
            self.projection = None;
            event.fit_selected = true;
        }
        if ui.button(tr(ui.ctx(), "box.review.show_all")).clicked() {
            self.select(None);
            self.fit();
            event.show_all = true;
        }
        event
    }

    pub(super) fn cancel_gesture_on_escape(&mut self, ctx: &egui::Context) {
        if self.drag.is_some()
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.cancel_gesture();
        }
    }

    pub(super) fn cancel_gesture(&mut self) {
        if let Some(drag) = self.drag.take() {
            self.camera = drag.camera;
            self.projection = None;
        }
    }

    fn camera_events(
        &mut self,
        events: &[egui::Event],
        rect: Rect,
        admitted: impl Fn(Pos2) -> bool,
    ) {
        for event in events {
            match event {
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers,
                } if self.drag.is_none() && rect.contains(*pos) && admitted(*pos) => {
                    self.drag = Some(CameraDrag {
                        camera: self.camera,
                        origin: *pos,
                        button: *button,
                        pan: modifiers.shift || *button != egui::PointerButton::Primary,
                    });
                }
                egui::Event::PointerMoved(pos) => self.move_camera_gesture(*pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    ..
                } if self
                    .drag
                    .as_ref()
                    .is_some_and(|drag| drag.button == *button) =>
                {
                    self.move_camera_gesture(*pos);
                    self.drag = None;
                }
                egui::Event::PointerGone => self.cancel_gesture(),
                _ => {}
            }
        }
    }

    fn move_camera_gesture(&mut self, pos: Pos2) {
        let Some(drag) = &self.drag else {
            return;
        };
        if !pos.is_finite() {
            return;
        }
        let delta = pos - drag.origin;
        self.camera = drag.camera;
        if drag.pan {
            self.camera.pan += delta;
        } else {
            self.camera.yaw += delta.x * 0.006;
            self.camera.elevation = (self.camera.elevation - delta.y * 0.006).clamp(-1.45, 1.45);
        }
        self.projection = None;
    }

    pub(super) fn paint(&mut self, ui: &mut Ui, available: Vec2) -> Response {
        let (response, painter) = ui.allocate_painter(available, Sense::click_and_drag());
        painter.rect_filled(
            response.rect,
            0.0,
            painter.ctx().style().visuals.extreme_bg_color,
        );
        if self.scene.is_none() {
            return response;
        }
        if ui.is_enabled() {
            self.cancel_gesture_on_escape(ui.ctx());
            let events = ui.input(|input| input.events.clone());
            self.camera_events(&events, response.rect, |point| {
                ui.ctx().layer_id_at(point) == Some(ui.layer_id())
            });
        } else {
            self.cancel_gesture();
        }
        let mut camera = (self.camera.zoom, self.camera.pan);
        if super::navigation::navigate_centered(ui, &response, &mut camera, [MIN_ZOOM, MAX_ZOOM]) {
            (self.camera.zoom, self.camera.pan) = camera;
            self.projection = None;
        }
        let scene = self.scene.as_ref().expect("scene checked above");
        let key = ProjectionKey {
            generation: scene.generation,
            viewport: viewport_key(response.rect),
            camera: self.camera,
            show_lid: self.show_lid,
            lift_bits: self.lid_lift.to_bits(),
            transparency_bits: self.transparency.to_bits(),
            selected: self.selected_id.clone(),
            fit_selected: self.fit_selected,
        };
        if self.projection.as_ref().is_none_or(|cache| {
            let mut geometric_key = key.clone();
            geometric_key.transparency_bits = cache.key.transparency_bits;
            cache.key != geometric_key
        }) {
            let mut projection = project_scene_for_backend(
                scene,
                response.rect,
                self.camera,
                self.show_lid,
                self.lid_lift,
                self.selected_id.as_deref(),
                self.fit_selected,
                super::box_surface_gpu::shared(ui.ctx()).is_none(),
            );
            apply_transparency(&mut projection, self.transparency);
            self.projection = Some(projection);
        }
        if let Some(projection) = &mut self.projection {
            if projection.key.transparency_bits != self.transparency.to_bits() {
                apply_transparency(projection, self.transparency);
            }
        }
        if let Some(projection) = &self.projection {
            if let Some(shared) = super::box_surface_gpu::shared(ui.ctx()) {
                let error = shared
                    .lock()
                    .ok()
                    .and_then(|state| state.error().map(str::to_owned));
                if let Some(error) = error {
                    painter.text(
                        response.rect.center(),
                        egui::Align2::CENTER_CENTER,
                        error,
                        egui::FontId::proportional(14.),
                        ui.visuals().error_fg_color,
                    );
                    return response;
                }
                painter.add(super::box_surface_gpu::callback(
                    response.rect,
                    shared,
                    Arc::clone(&projection.gpu_batch),
                    1. - self.transparency / 100.,
                    ui.visuals().extreme_bg_color,
                    ui.ctx().clone(),
                ));
            } else {
                painter.add(egui::Shape::mesh(Arc::clone(&projection.material_mesh)));
            }
            if super::box_surface_gpu::shared(ui.ctx()).is_some() {
                return response;
            }
            let hidden_alpha = self.transparency / 100.0;
            let edge_layers = [
                (&projection.edges, hidden_alpha),
                (&projection.visible_edges, 1.0),
            ];
            for (edges, alpha) in edge_layers {
                if alpha <= 0.0 {
                    continue;
                }
                for edge in edges {
                    let color = if edge.selected {
                        Color32::from_rgb(227, 120, 65)
                    } else {
                        Color32::from_rgb(46, 56, 61)
                    };
                    painter.line_segment(
                        [edge.start, edge.end],
                        Stroke::new(
                            if edge.selected {
                                2.0
                            } else if edge.boundary {
                                1.15
                            } else {
                                0.8
                            },
                            color.gamma_multiply(alpha),
                        ),
                    );
                }
            }
        }
        response
    }
}

fn viewport_key(rect: Rect) -> [u32; 4] {
    [
        rect.min.x.to_bits(),
        rect.min.y.to_bits(),
        rect.max.x.to_bits(),
        rect.max.y.to_bits(),
    ]
}

fn gpu_surface_batch(faces: &[ProjectedFace], rect: Rect) -> super::box_surface_gpu::Batch {
    let min = faces
        .iter()
        .flat_map(|face| &face.depths)
        .copied()
        .fold(f64::INFINITY, f64::min);
    let max = faces
        .iter()
        .flat_map(|face| &face.depths)
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let span = (max - min).max(1e-9);
    let mut vertices = Vec::new();
    for face in faces {
        let color = if face.selected {
            Color32::from_rgb(242, 117, 31)
        } else {
            face.material
        };
        let [r, g, b, _] = color.to_srgba_unmultiplied();
        for index in 1..face.points.len().saturating_sub(1) {
            for i in [0, index, index + 1] {
                let point = face.points[i];
                vertices.extend_from_slice(&[
                    (point.x - rect.min.x) / rect.width().max(1.) * 2. - 1.,
                    1. - (point.y - rect.min.y) / rect.height().max(1.) * 2.,
                    (0.999 - (face.depths[i] - min) / span * 1.998) as f32,
                    f32::from(r) / 255.,
                    f32::from(g) / 255.,
                    f32::from(b) / 255.,
                ]);
            }
        }
    }
    let surface_vertices = (vertices.len() / 6) as i32;
    super::box_surface_gpu::Batch {
        vertices,
        surface_vertices,
    }
}

fn append_gpu_edges(
    batch: &mut super::box_surface_gpu::Batch,
    edges: &[ProjectedEdge],
    depths: &[[f64; 2]],
    faces: &[ProjectedFace],
    rect: Rect,
) {
    let min = faces
        .iter()
        .flat_map(|face| &face.depths)
        .copied()
        .fold(f64::INFINITY, f64::min);
    let max = faces
        .iter()
        .flat_map(|face| &face.depths)
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let span = (max - min).max(1e-9);
    for (edge, depth) in edges.iter().zip(depths) {
        let delta = edge.end - edge.start;
        let length = delta.length();
        if length < 0.0001 {
            continue;
        }
        let width = if edge.selected {
            2.
        } else if edge.boundary {
            1.15
        } else {
            0.8
        };
        let offset = Vec2::new(-delta.y, delta.x) * (width * 0.5 / length);
        let corners = [
            edge.start - offset,
            edge.end - offset,
            edge.end + offset,
            edge.start + offset,
        ];
        let color = if edge.selected {
            Color32::from_rgb(227, 120, 65)
        } else {
            Color32::from_rgb(46, 56, 61)
        };
        let [r, g, b, _] = color.to_srgba_unmultiplied();
        for i in [0, 1, 2, 0, 2, 3] {
            let point = corners[i];
            let depth = depth[usize::from(i == 1 || i == 2)];
            batch.vertices.extend_from_slice(&[
                (point.x - rect.min.x) / rect.width().max(1.) * 2. - 1.,
                1. - (point.y - rect.min.y) / rect.height().max(1.) * 2.,
                (0.999 - (depth - min) / span * 1.998 - 0.00002) as f32,
                f32::from(r) / 255.,
                f32::from(g) / 255.,
                f32::from(b) / 255.,
            ]);
        }
    }
}

// The source triangles are already validated. Submit their projected vertices
// directly: path anti-alias tessellation can expand skinny edge-on triangles.
fn projected_material_mesh(faces: &[ProjectedFace]) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    for face in faces {
        let color = if face.selected {
            Color32::from_rgb(242, 117, 31)
        } else {
            face.material
        };
        let first = mesh.vertices.len() as u32;
        for point in &face.points {
            mesh.colored_vertex(*point, color);
        }
        for index in 1..face.points.len().saturating_sub(1) {
            mesh.add_triangle(first, first + index as u32, first + index as u32 + 1);
        }
    }
    mesh
}

// Applied once to a fresh projected cache, never cumulatively on repaints.
fn apply_transparency(projection: &mut Projection, transparency: f32) {
    let transparency = transparency.clamp(0.0, 100.0);
    projection.key.transparency_bits = transparency.to_bits();
    let opacity = 1.0 - transparency / 100.0;
    projection.material_mesh = Arc::clone(&projection.opaque_mesh);
    if opacity < 1.0 {
        for vertex in &mut Arc::make_mut(&mut projection.material_mesh).vertices {
            vertex.color = vertex.color.gamma_multiply(opacity);
        }
    }
}

fn material_color(role: &PanelRole) -> Color32 {
    // Match the approved legacy assembly roles, independent of processing layers.
    match role {
        PanelRole::Floor => Color32::from_rgb(133, 99, 64),
        PanelRole::FrontWall | PanelRole::BackWall | PanelRole::LeftWall | PanelRole::RightWall => {
            Color32::from_rgb(199, 161, 112)
        }
        PanelRole::VerticalDivider | PanelRole::HorizontalDivider => {
            Color32::from_rgb(153, 191, 204)
        }
        PanelRole::LidSupport | PanelRole::BackingStrip => Color32::from_rgb(186, 133, 77),
        PanelRole::Handle => Color32::from_rgb(235, 122, 46),
        _ => Color32::from_rgb(219, 168, 99),
    }
}

pub(super) fn role_key(role: &PanelRole) -> &'static str {
    match role {
        PanelRole::Floor => "box.role.floor",
        PanelRole::FrontWall => "box.role.front_wall",
        PanelRole::BackWall => "box.role.back_wall",
        PanelRole::LeftWall => "box.role.left_wall",
        PanelRole::RightWall => "box.role.right_wall",
        PanelRole::VerticalDivider => "box.role.vertical_divider",
        PanelRole::HorizontalDivider => "box.role.horizontal_divider",
        PanelRole::LidTop => "box.role.lid_top",
        PanelRole::LidBottom => "box.role.lid_bottom",
        PanelRole::LidSide => "box.role.lid_side",
        PanelRole::LidBrim => "box.role.lid_brim",
        PanelRole::LidFang => "box.role.lid_fang",
        PanelRole::LidSupport => "box.role.lid_support",
        PanelRole::Handle => "box.role.handle",
        PanelRole::BackingStrip => "box.role.backing_strip",
        PanelRole::JointCoupon => "box.role.joint_coupon",
    }
}

fn part_label(ctx: &egui::Context, part: &ReviewPart) -> String {
    let role = tr(ctx, role_key(&part.role));
    let identity = if part.id == part.source_id {
        part.id.clone()
    } else {
        format!("{} · {}", part.id, part.source_id)
    };
    format!("{} · {} · {identity}", part.code, role)
}

#[cfg(test)]
fn project_scene(
    scene: &DisplayScene,
    rect: Rect,
    camera: Camera,
    show_lid: bool,
    lid_lift: f32,
    selected: Option<&str>,
    fit_selected: bool,
) -> Projection {
    project_scene_for_backend(
        scene,
        rect,
        camera,
        show_lid,
        lid_lift,
        selected,
        fit_selected,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn project_scene_for_backend(
    scene: &DisplayScene,
    rect: Rect,
    camera: Camera,
    show_lid: bool,
    lid_lift: f32,
    selected: Option<&str>,
    fit_selected: bool,
    cpu_edge_visibility: bool,
) -> Projection {
    let (right, up, forward) = camera.basis();
    let focus = selected.filter(|_| fit_selected).and_then(|id| {
        scene
            .parts
            .iter()
            .find(|part| part.id == id && (show_lid || !part.lid))
    });
    let center = focus.map_or(scene.center, |part| part.center);
    let extent = focus.map_or(scene.extent, |part| part.extent);
    let fit = (rect.width().min(rect.height()) * (1.0 - 2.0 * FIT_MARGIN)) / extent.max(1.0) as f32;
    let scale = fit * camera.zoom;
    let lift = scene.extent * f64::from(lid_lift / 100.0) * 0.75;
    let map = |mut point: Vec3, lid: bool| {
        if lid {
            point.z += lift;
        }
        let relative = Vec3::new(point.x - center.x, point.y - center.y, point.z - center.z);
        (
            Pos2::new(
                rect.center().x + camera.pan.x + relative.dot(right) as f32 * scale,
                rect.center().y + camera.pan.y - relative.dot(up) as f32 * scale,
            ),
            relative.dot(forward),
        )
    };
    let mut edges = Vec::new();
    let mut edge_depths = Vec::new();
    let mut faces = Vec::new();
    for part in &scene.parts {
        if part.lid && !show_lid {
            continue;
        }
        let is_selected = selected.is_some_and(|id| id == part.id);
        for face in &part.side_faces {
            let projected = face
                .points
                .iter()
                .map(|point| map(*point, part.lid))
                .collect::<Vec<_>>();
            faces.push(ProjectedFace {
                points: projected.iter().map(|(point, _)| *point).collect(),
                depths: projected.iter().map(|(_, depth)| *depth).collect(),
                depth: projected.iter().map(|(_, depth)| depth).sum::<f64>()
                    / projected.len() as f64,
                selected: is_selected,
                material: material_color(&part.role),
            });
        }
        for face in &part.material_faces {
            let projected = face
                .points
                .iter()
                .map(|point| map(*point, part.lid))
                .collect::<Vec<_>>();
            faces.push(ProjectedFace {
                points: projected.iter().map(|(point, _)| *point).collect(),
                depths: projected.iter().map(|(_, depth)| *depth).collect(),
                depth: projected.iter().map(|(_, depth)| depth).sum::<f64>()
                    / projected.len() as f64,
                selected: is_selected,
                material: material_color(&part.role),
            });
        }
        for edge in &part.edges {
            let (start, start_depth) = map(edge.start, part.lid);
            let (end, end_depth) = map(edge.end, part.lid);
            edge_depths.push([start_depth, end_depth]);
            edges.push(ProjectedEdge {
                start,
                end,
                depth: (start_depth + end_depth) / 2.0,
                selected: is_selected,
                boundary: edge.boundary,
            });
        }
    }
    let mut visible_edges = Vec::new();
    if cpu_edge_visibility {
        let triangles = faces
            .iter()
            .flat_map(|face| {
                (1..face.points.len().saturating_sub(1)).map(move |i| {
                    super::box_occlusion::Triangle {
                        points: [face.points[0], face.points[i], face.points[i + 1]],
                        depths: [face.depths[0], face.depths[i], face.depths[i + 1]],
                    }
                })
            })
            .collect();
        let occluders = super::box_occlusion::Occluders::new(triangles);
        for (edge, depths) in edges.iter().zip(&edge_depths) {
            for [lo, hi] in
                occluders.visible([edge.start, edge.end], *depths, scene.extent.max(1.) * 1e-7)
            {
                let mut visible = edge.clone();
                visible.start = edge.start.lerp(edge.end, lo as f32);
                visible.end = edge.start.lerp(edge.end, hi as f32);
                visible_edges.push(visible);
            }
        }
    }
    faces.sort_by(|left, right| left.depth.total_cmp(&right.depth));
    let mut gpu_batch = gpu_surface_batch(&faces, rect);
    append_gpu_edges(&mut gpu_batch, &edges, &edge_depths, &faces, rect);
    let gpu_batch = Arc::new(gpu_batch);
    edges.sort_by(|left, right| left.depth.total_cmp(&right.depth));
    let material_mesh = Arc::new(projected_material_mesh(&faces));
    Projection {
        key: ProjectionKey {
            generation: scene.generation,
            viewport: viewport_key(rect),
            camera,
            show_lid,
            lift_bits: lid_lift.to_bits(),
            transparency_bits: 0.0_f32.to_bits(),
            selected: selected.map(str::to_owned),
            fit_selected,
        },
        gpu_batch,
        opaque_mesh: Arc::clone(&material_mesh),
        material_mesh,
        edges,
        visible_edges,
    }
}

#[cfg(test)]
pub(super) fn profile_review_projection(parts: Vec<SourcePart>) -> serde_json::Value {
    use std::time::Instant;
    let part_count = parts.len();
    let start = Instant::now();
    let scene = DisplayScene::build(210, parts).unwrap();
    let scene_ms = start.elapsed().as_secs_f64() * 1000.;
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(710., 370.));
    let mut samples = Vec::new();
    let mut projection = None;
    for index in 0..16 {
        let mut camera = Camera::isometric();
        camera.yaw += index as f32 * 0.06;
        let start = Instant::now();
        projection = Some(project_scene_for_backend(
            &scene, rect, camera, true, 0., None, false, false,
        ));
        samples.push(start.elapsed().as_secs_f64() * 1000.);
    }
    let mut projection = projection.unwrap();
    let vertices = projection.gpu_batch.surface_vertices;
    let edge_vertices = projection.gpu_batch.vertices.len() / 6 - vertices as usize;
    let visible_edges = projection.visible_edges.len();
    let original_batch = Arc::clone(&projection.gpu_batch);
    let opacity_start = Instant::now();
    for value in (0..=100).step_by(5) {
        apply_transparency(&mut projection, value as f32);
    }
    let opacity_ms = opacity_start.elapsed().as_secs_f64() * 1000.;
    assert!(Arc::ptr_eq(&original_batch, &projection.gpu_batch));
    let first = samples[0];
    samples.sort_by(f64::total_cmp);
    serde_json::json!({"parts":part_count,"display_vertices":vertices,"edge_ribbon_vertices":edge_vertices,"cpu_edge_visibility":false,"visible_edge_fragments":visible_edges,
        "scene_build_ms":scene_ms,"first_projection_ms":first,"projection_median_ms":samples[8],
        "projection_max_ms":samples[15],"projection_samples_ms":samples,"opacity21_updates_ms":opacity_ms,
        "gpu_upload_identity_preserved":true,"includes_gpu_draw":false,"viewport_points":[710,370]})
}

#[cfg(test)]
mod tests {
    use super::{DisplayScene, RigidFrame, SourcePart, Vec3};
    use crate::box_material_mesh::PreparedMaterialMesh;
    use sparkline_box_design::{AssemblyFrameV1, CancellationToken, PanelRole};

    fn square(role: PanelRole) -> SourcePart {
        let loops = vec![vec![
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 5.0],
            [0.0, 5.0],
            [0.0, 0.0],
        ]];
        let material_mesh = PreparedMaterialMesh::build(&loops, &CancellationToken::new()).unwrap();
        SourcePart {
            id: "part".into(),
            source_id: "part".into(),
            role,
            split_child: false,
            frame: Some(AssemblyFrameV1 {
                version: AssemblyFrameV1::VERSION,
                origin: [0.0, 0.0, 0.0],
                u: [1.0, 0.0, 0.0],
                v: [0.0, 1.0, 0.0],
                n: [0.0, 0.0, 1.0],
            }),
            thickness: 3.0,
            loops,
            material_mesh,
        }
    }

    #[test]
    fn boundary_extrusion_keeps_front_back_and_vertical_edges() {
        let scene = DisplayScene::build(7, vec![square(PanelRole::Floor)]).unwrap();
        assert_eq!(scene.parts[0].edges.len(), 12);
        assert_eq!(scene.generation, 7);
    }

    #[test]
    fn holes_are_retained_as_independent_extruded_loops() {
        let mut part = square(PanelRole::Floor);
        part.loops.push(vec![
            [2.0, 1.0],
            [4.0, 1.0],
            [4.0, 3.0],
            [2.0, 3.0],
            [2.0, 1.0],
        ]);
        part.material_mesh =
            PreparedMaterialMesh::build(&part.loops, &CancellationToken::new()).unwrap();
        let scene = DisplayScene::build(7, vec![part]).unwrap();
        assert_eq!(scene.parts[0].edges.len(), 24);
        assert_eq!(scene.parts[0].material_faces.len(), 16);
    }

    #[test]
    fn material_faces_are_cached_on_scene_build_and_do_not_fill_a_hole() {
        let mut part = square(PanelRole::Floor);
        part.loops.push(vec![
            [2.0, 1.0],
            [4.0, 1.0],
            [4.0, 3.0],
            [2.0, 3.0],
            [2.0, 1.0],
        ]);
        part.material_mesh =
            PreparedMaterialMesh::build(&part.loops, &CancellationToken::new()).unwrap();
        let scene = DisplayScene::build(12, vec![part]).unwrap();
        let front_area = scene.parts[0]
            .material_faces
            .iter()
            .step_by(2)
            .map(|face| {
                let a = face.points[0];
                let b = face.points[1];
                let c = face.points[2];
                ((b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)).abs() / 2.0
            })
            .sum::<f64>();
        assert!((front_area - 46.0).abs() < 1e-9);
        assert_eq!(scene.generation, 12);
    }

    #[test]
    fn missing_explicit_frame_refuses_the_scene_without_euler_fallback() {
        let mut part = square(PanelRole::BackingStrip);
        part.frame = None;
        let error = match DisplayScene::build(7, vec![part]) {
            Ok(_) => panic!("missing explicit frames must not receive a guessed placement"),
            Err(error) => error,
        };
        assert!(error.contains("no explicit assembly frame"));
    }

    #[test]
    fn wall_frame_maps_cut_local_height_to_world_z_without_guessing_euler_order() {
        let frame = RigidFrame::from_explicit(&AssemblyFrameV1 {
            version: AssemblyFrameV1::VERSION,
            origin: [0.0, 0.0, 12.0],
            u: [1.0, 0.0, 0.0],
            v: [0.0, 0.0, -1.0],
            n: [0.0, 1.0, 0.0],
        })
        .unwrap();
        let low = frame.map(Vec3::new(7.0, 0.0, 0.0));
        let high = frame.map(Vec3::new(7.0, 12.0, 0.0));
        assert!((low.x - high.x).abs() < 1e-9);
        assert!((low.z - high.z - 12.0).abs() < 1e-9);
    }

    #[test]
    fn split_child_keeps_absolute_parent_local_coordinates() {
        let mut part = square(PanelRole::Floor);
        part.id = "floor/split/2".into();
        part.source_id = "floor".into();
        part.split_child = true;
        part.loops[0] = vec![
            [40.0, 0.0],
            [50.0, 0.0],
            [50.0, 5.0],
            [40.0, 5.0],
            [40.0, 0.0],
        ];
        part.material_mesh =
            PreparedMaterialMesh::build(&part.loops, &CancellationToken::new()).unwrap();
        let scene = DisplayScene::build(9, vec![part]).unwrap();
        assert!((scene.parts[0].center.x - 45.0).abs() < 1e-9);
    }

    #[test]
    fn indexed_faces_never_expand_skinny_projected_vertices() {
        use super::*;
        let points = vec![
            Pos2::new(10., 10.),
            Pos2::new(200., 10.),
            Pos2::new(200., 10.000001),
        ];
        let mesh = projected_material_mesh(&[ProjectedFace {
            points: points.clone(),
            depths: vec![0.; points.len()],
            depth: 0.,
            selected: false,
            material: material_color(&PanelRole::Floor),
        }]);
        assert!(mesh.is_valid());
        assert_eq!(mesh.indices.len(), 3);
        assert_eq!(
            mesh.vertices.iter().map(|v| v.pos).collect::<Vec<_>>(),
            points
        );
        assert!(mesh.vertices.iter().all(|v| v.color.a() == 255));
    }

    #[test]
    fn pan_translates_only_projection_and_fit_restores_view() {
        use super::*;
        let scene = DisplayScene::build(14, vec![square(PanelRole::Floor)]).unwrap();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
        let camera = Camera::isometric();
        let before = project_scene(&scene, rect, camera, true, 0., None, false);
        let mut moved = camera;
        moved.pan = Vec2::new(41., -23.);
        let after = project_scene(&scene, rect, moved, true, 0., None, false);
        for (a, b) in before
            .material_mesh
            .vertices
            .iter()
            .zip(&after.material_mesh.vertices)
        {
            assert!(((b.pos - a.pos) - moved.pan).length() < 0.001);
        }
        let mut review = AssemblyReviewState {
            camera: moved,
            ..Default::default()
        };
        review.camera.zoom = 3.;
        review.fit();
        assert_eq!(review.camera.pan, Vec2::ZERO);
        assert_eq!(review.camera.zoom, 1.);
        assert_eq!(scene.generation, 14);
    }
    #[test]
    fn transparency_changes_only_face_colors_and_cache_identity() {
        use super::*;
        let scene = DisplayScene::build(15, vec![square(PanelRole::Floor)]).unwrap();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
        let opaque = project_scene(&scene, rect, Camera::isometric(), true, 0., None, false);
        for transparency in [0., 50., 100.] {
            let mut changed =
                project_scene(&scene, rect, Camera::isometric(), true, 0., None, false);
            apply_transparency(&mut changed, transparency);
            assert_eq!(changed.key.transparency_bits, transparency.to_bits());
            assert_eq!(changed.material_mesh.indices, opaque.material_mesh.indices);
            assert_eq!(changed.edges.len(), opaque.edges.len());
            for (a, b) in changed
                .material_mesh
                .vertices
                .iter()
                .zip(&opaque.material_mesh.vertices)
            {
                assert_eq!(a.pos, b.pos);
                assert_eq!(a.color, b.color.gamma_multiply(1. - transparency / 100.));
            }
        }
    }
    #[test]
    fn opacity_changes_are_reversible_without_reprojecting_edges() {
        use super::*;
        let scene = DisplayScene::build(16, vec![square(PanelRole::Floor)]).unwrap();
        let mut projection = project_scene(
            &scene,
            Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.)),
            Camera::isometric(),
            true,
            0.,
            None,
            false,
        );
        let original = projection.material_mesh.vertices.clone();
        let edge_ptr = projection.visible_edges.as_ptr();
        for value in [50., 100., 25., 0.] {
            apply_transparency(&mut projection, value);
            assert_eq!(projection.visible_edges.as_ptr(), edge_ptr);
            for (vertex, source) in projection.material_mesh.vertices.iter().zip(&original) {
                assert_eq!(vertex.color, source.color.gamma_multiply(1. - value / 100.));
            }
        }
    }

    #[test]
    fn viewport_identity_includes_origin_and_fractional_size() {
        use super::*;
        let a = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
        assert_ne!(
            viewport_key(a),
            viewport_key(a.translate(Vec2::new(10., 0.)))
        );
        assert_ne!(
            viewport_key(a),
            viewport_key(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.25, 600.)))
        );
    }

    #[test]
    fn clearing_or_replacing_scene_releases_removed_selection_focus() {
        use super::*;
        let mut review = AssemblyReviewState::default();
        review.adopt(1, vec![square(PanelRole::Floor)]);
        review.select(Some("part".into()));
        review.fit_selected = true;
        review.clear();
        assert!(review.selected_id.is_none());
        assert!(!review.fit_selected);
        review.adopt(2, vec![square(PanelRole::Floor)]);
        review.select(Some("part".into()));
        review.fit_selected = true;
        let mut replacement = square(PanelRole::Floor);
        replacement.id = "replacement".into();
        review.adopt(3, vec![replacement]);
        assert!(review.selected_id.is_none());
        assert!(!review.fit_selected);
    }
    #[test]
    fn gpu_depth_uses_each_vertex_and_is_translation_invariant() {
        use super::*;
        let rect = Rect::from_min_size(Pos2::new(10., 20.), Vec2::new(100., 80.));
        let face = ProjectedFace {
            points: vec![
                Pos2::new(10., 20.),
                Pos2::new(110., 20.),
                Pos2::new(10., 100.),
            ],
            depths: vec![0., 5., 10.],
            depth: 5.,
            selected: false,
            material: Color32::from_rgb(10, 20, 30),
        };
        let batch = gpu_surface_batch(&[face], rect);
        assert_eq!(batch.vertices.len(), 18);
        assert!(batch.vertices.iter().all(|value| value.is_finite()));
        assert_eq!(&batch.vertices[0..2], &[-1., 1.]);
        assert!(batch.vertices[2] > batch.vertices[8] && batch.vertices[8] > batch.vertices[14]);
        assert!(batch
            .vertices
            .iter()
            .skip(2)
            .step_by(6)
            .all(|value| value.abs() < 1.));
        let offset = Vec2::new(37., -11.);
        let translated = ProjectedFace {
            points: vec![
                Pos2::new(10., 20.) + offset,
                Pos2::new(110., 20.) + offset,
                Pos2::new(10., 100.) + offset,
            ],
            depths: vec![0., 5., 10.],
            depth: 5.,
            selected: false,
            material: Color32::from_rgb(10, 20, 30),
        };
        assert_eq!(
            batch.vertices,
            gpu_surface_batch(&[translated], rect.translate(offset)).vertices
        );
    }
    #[test]
    fn multiframe_orbit_pan_and_pinch_update_only_camera() {
        use super::*;
        let ctx = egui::Context::default();
        let mut review = AssemblyReviewState::default();
        review.adopt(210, vec![square(PanelRole::Floor)]);
        let mut time = 0.;
        let mut frame = |review: &mut AssemblyReviewState, events: Vec<egui::Event>| {
            time += 1. / 60.;
            let mut rect = Rect::NOTHING;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        rect = review.paint(ui, Vec2::new(700., 450.)).rect;
                    });
                },
            );
            rect
        };
        let rect = frame(&mut review, vec![]);
        let start = rect.center();
        let yaw = review.camera.yaw;
        frame(&mut review, vec![egui::Event::PointerMoved(start)]);
        frame(
            &mut review,
            vec![egui::Event::PointerButton {
                pos: start,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            }],
        );
        let end = start + Vec2::new(40., 10.);
        frame(&mut review, vec![egui::Event::PointerMoved(end)]);
        assert_ne!(review.camera.yaw, yaw);
        frame(
            &mut review,
            vec![egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        let pan = review.camera.pan;
        frame(
            &mut review,
            vec![egui::Event::PointerButton {
                pos: end,
                button: egui::PointerButton::Middle,
                pressed: true,
                modifiers: Default::default(),
            }],
        );
        let pan_end = end + Vec2::new(30., 20.);
        frame(&mut review, vec![egui::Event::PointerMoved(pan_end)]);
        assert_ne!(review.camera.pan, pan);
        frame(
            &mut review,
            vec![egui::Event::PointerButton {
                pos: pan_end,
                button: egui::PointerButton::Middle,
                pressed: false,
                modifiers: Default::default(),
            }],
        );
        let zoom = review.camera.zoom;
        frame(&mut review, vec![egui::Event::Zoom(1.2)]);
        assert!(review.camera.zoom > zoom);
        assert_eq!(review.scene.as_ref().unwrap().generation, 210);
        assert_eq!(review.scene.as_ref().unwrap().parts.len(), 1);
    }
    #[test]
    fn ordered_camera_gestures_handle_coalesced_motion_and_escape() {
        use super::*;
        let ctx = egui::Context::default();
        let mut review = AssemblyReviewState::default();
        review.adopt(221, vec![square(PanelRole::Floor)]);
        let frame = |review: &mut AssemblyReviewState, enabled: bool, events: Vec<egui::Event>| {
            let mut rect = Rect::NOTHING;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if !enabled {
                            ui.disable();
                        }
                        rect = review.paint(ui, Vec2::new(700., 450.)).rect;
                    });
                },
            );
            rect
        };
        let rect = frame(&mut review, true, vec![]);
        let start = rect.center();
        let end = start + Vec2::new(80., 20.);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Default::default(),
        };
        let before = review.camera;
        frame(&mut review, true, vec![egui::Event::PointerMoved(start)]);
        frame(
            &mut review,
            true,
            vec![
                button(start, true),
                egui::Event::PointerMoved(start + Vec2::new(40., 10.)),
                egui::Event::PointerMoved(end),
                button(end, false),
            ],
        );
        assert!((review.camera.yaw - before.yaw - 80. * 0.006).abs() < 1e-6);
        assert!((review.camera.elevation - before.elevation + 20. * 0.006).abs() < 1e-6);
        assert!(review.drag.is_none());
        let accepted = review.camera;
        frame(
            &mut review,
            true,
            vec![button(start, true), egui::Event::PointerMoved(end)],
        );
        assert_ne!(review.camera, accepted);
        frame(
            &mut review,
            true,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            }],
        );
        assert_eq!(review.camera, accepted);
        assert!(review.drag.is_none());

        frame(
            &mut review,
            true,
            vec![button(start, true), egui::Event::PointerMoved(end)],
        );
        assert_ne!(review.camera, accepted);
        frame(
            &mut review,
            false,
            vec![
                button(end, false),
                button(start, true),
                egui::Event::PointerMoved(end),
                button(end, false),
                egui::Event::Zoom(1.2),
            ],
        );
        assert_eq!(review.camera, accepted);
        assert!(review.drag.is_none());
        assert_eq!(review.scene.as_ref().unwrap().generation, 221);
    }

    #[test]
    fn camera_pan_mode_is_fixed_at_press_and_presets_discard_gesture() {
        use super::*;
        let mut review = AssemblyReviewState::default();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(500., 500.));
        let start = rect.center();
        let end = start + Vec2::new(30., 20.);
        let before = review.camera;
        review.camera_events(
            &[
                egui::Event::PointerButton {
                    pos: start,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::SHIFT,
                },
                egui::Event::PointerMoved(end),
            ],
            rect,
            |_| true,
        );
        assert_eq!(review.camera.pan, before.pan + Vec2::new(30., 20.));
        assert_eq!(review.camera.yaw, before.yaw);
        review.camera_events(
            &[egui::Event::PointerMoved(end + Vec2::new(30., 20.))],
            rect,
            |_| true,
        );
        assert_eq!(review.camera.pan, before.pan + Vec2::new(60., 40.));
        review.set_top();
        assert!(review.drag.is_none());
        assert_eq!(review.camera, Camera::top());
    }

    #[test]
    fn native_depth_path_retains_same_geometry_without_cpu_edge_clipping() {
        use super::*;
        let scene = DisplayScene::build(211, vec![square(PanelRole::Floor)]).unwrap();
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
        let reference = project_scene(&scene, rect, Camera::isometric(), true, 0., None, false);
        let native = project_scene_for_backend(
            &scene,
            rect,
            Camera::isometric(),
            true,
            0.,
            None,
            false,
            false,
        );
        assert_eq!(native.gpu_batch.vertices, reference.gpu_batch.vertices);
        assert_eq!(
            native.material_mesh.vertices,
            reference.material_mesh.vertices
        );
        assert_eq!(native.edges.len(), reference.edges.len());
        assert!(native.visible_edges.is_empty());
        assert!(!reference.visible_edges.is_empty());
        assert_eq!(
            native.gpu_batch.vertices.len() / 6 - native.gpu_batch.surface_vertices as usize,
            native.edges.len() * 6
        );
        assert!(native.gpu_batch.vertices.iter().all(|v| v.is_finite()));
    }
}
