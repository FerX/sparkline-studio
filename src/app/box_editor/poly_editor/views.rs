//! Both projections use the same face and edge identities. No screen data is published.
use super::super::carton_editor::{BOARD_OUTSIDE, CUT_STROKE, PREVIEW_MARGIN};
use super::{host, tr, Model, PolyEditor};
use eframe::egui::{self, Color32, Pos2, Rect, Sense, Shape, Stroke, Vec2};
use sparkline_box_design::polyhedron::{bounds, V};

struct Surface {
    points: Vec<V>,
    face: Option<usize>,
    edge: Option<usize>,
    label: String,
    side: bool,
}
fn segment_distance(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let d = b - a;
    p.distance(a + d * ((p - a).dot(d) / d.length_sq().max(0.00001)).clamp(0., 1.))
}
fn inside(p: Pos2, polygon: &[Pos2]) -> bool {
    let mut yes = false;
    for (&a, &b) in polygon.iter().zip(polygon.iter().cycle().skip(1)) {
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            yes = !yes;
        }
    }
    yes
}
fn depth_at(v: V, polygon: &Surface) -> Option<f64> {
    let a = polygon.points[0];
    let n = (polygon.points[1] - a).cross(polygon.points[2] - a);
    if n.2.abs() < 1e-10 {
        return None;
    }
    let xy = |p: V| Pos2::new(p.0 as f32, p.1 as f32);
    let points: Vec<_> = polygon.points.iter().copied().map(xy).collect();
    inside(xy(v), &points).then(|| a.2 - ((v.0 - a.0) * n.0 + (v.1 - a.1) * n.1) / n.2)
}
pub(super) struct Rotation {
    origin: Pos2,
    camera: Vec2,
    button: egui::PointerButton,
    moved: bool,
}

impl PolyEditor {
    fn rotate_view(&mut self, ui: &egui::Ui, rect: Rect) {
        use egui::Event;
        if !ui.is_enabled() || !ui.input(|i| i.focused) {
            self.rotation = None;
            return;
        }
        let visible = rect.intersect(ui.clip_rect());
        let threshold = ui.ctx().options(|o| o.input_options.max_click_dist);
        // A fast drag can end before egui reports a dragged response.
        for event in ui.input(|i| i.events.clone()) {
            match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    ..
                } if self.rotation.is_none()
                    && visible.contains(pos)
                    && ui.ctx().layer_id_at(pos) == Some(ui.layer_id()) =>
                {
                    self.rotation = Some(Rotation {
                        origin: pos,
                        camera: self.camera,
                        button,
                        moved: false,
                    });
                }
                Event::PointerMoved(pos) => self.rotate_to(pos, threshold),
                Event::PointerButton {
                    pos,
                    button,
                    pressed: false,
                    ..
                } if self.rotation.as_ref().is_some_and(|r| r.button == button) => {
                    self.rotate_to(pos, threshold);
                    self.rotation = None;
                }
                Event::PointerGone | Event::WindowFocused(false) => self.rotation = None,
                _ => {}
            }
        }
    }

    fn rotate_to(&mut self, pos: Pos2, threshold: f32) {
        if let Some(rotation) = &mut self.rotation {
            let delta = pos - rotation.origin;
            if delta.is_finite() && (rotation.moved || delta.length() > threshold) {
                rotation.moved = true;
                self.camera = rotation.camera + delta * 0.01;
            }
        }
    }

    pub(super) fn views(&mut self, ui: &mut egui::Ui, m: &Model) {
        let available = ui.available_size();
        let stacked = available.x < 480.;
        // Reserve a second row only when the views cannot sit side by side.
        let min_height = if stacked { 300. } else { 150. };
        let size = Vec2::new(available.x, available.y.clamp(min_height, 650.));
        let (r, _) = ui.allocate_exact_size(size, Sense::hover());
        let gap = ui.spacing().item_spacing;
        let mut flat = r;
        let mut spatial = r;
        if stacked {
            flat.max.y = r.center().y - gap.y / 2.;
            spatial.min.y = r.center().y + gap.y / 2.;
        } else {
            flat.max.x = r.center().x - gap.x / 2.;
            spatial.min.x = r.center().x + gap.x / 2.;
        }
        for (rect, three) in [(flat, false), (spatial, true)] {
            let response = ui.interact(
                rect,
                ui.id().with(("poly-view", three)),
                Sense::click_and_drag(),
            );
            if three {
                self.rotate_view(ui, rect);
            }
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 0., ui.visuals().extreme_bg_color);
            let text = ui.visuals().text_color();
            let font = egui::TextStyle::Small.resolve(ui.style());
            let key = if three { "poly.3d" } else { "poly.2d" };
            let mut surfaces = self.surfaces(m, three);
            let mut room = rect.shrink(PREVIEW_MARGIN);
            room.min.y += font.size;
            let [lo, hi] = bounds(surfaces.iter().flat_map(|s| s.points.iter().copied()));
            let scale = (f64::from(room.width()) / (hi.0 - lo.0).max(0.001))
                .min(f64::from(room.height()) / (hi.1 - lo.1).max(0.001));
            let mid = (lo + hi) * 0.5;
            let map = |v: V| {
                room.center()
                    + Vec2::new(
                        ((v.0 - mid.0) * scale) as f32,
                        ((v.1 - mid.1) * scale) as f32,
                    )
            };
            if three {
                surfaces.sort_by(|a, b| V::mean(&a.points).2.total_cmp(&V::mean(&b.points).2));
            }
            let hit = response
                .interact_pointer_pos()
                .filter(|_| response.clicked());
            let mut highlight = vec![];
            let gpu = three && crate::app::box_surface_gpu::shared(ui.ctx()).is_some();
            let mut batch = crate::app::box_assembly::DepthView::default();
            let mut labels = vec![];
            let mut nearest = f64::NEG_INFINITY;
            for s in &surfaces {
                let p: Vec<_> = s.points.iter().map(|&v| map(v)).collect();
                let corners = if let Some(part) = m.panels.as_ref().and_then(|panels| {
                    panels
                        .parts
                        .iter()
                        .find(|piece| piece.face == s.face && s.face.is_some() && !s.side)
                }) {
                    part.corners
                        .iter()
                        .map(|&index| p[index])
                        .collect::<Vec<_>>()
                } else {
                    p.clone()
                };
                let active = |e: usize| {
                    m.panels
                        .as_ref()
                        .is_none_or(|panels| panels.joints.contains(&e))
                };
                let mut chosen =
                    s.face == Some(self.selected) || s.edge.is_some() && s.edge == self.edge;
                if let Some(id) = self.edge {
                    chosen = s.edge == Some(id)
                        || m.mesh.edges[id]
                            .sides
                            .iter()
                            .any(|side| Some(side.face) == s.face);
                }
                let color = if chosen {
                    ui.visuals().selection.bg_fill
                } else if m.design.wood {
                    let factor = if s.side {
                        0.65
                    } else if s.edge.is_some() {
                        0.8
                    } else {
                        1.
                    };
                    let [r, g, b] = BOARD_OUTSIDE.map(|c| (c * factor) as u8);
                    Color32::from_rgb(r, g, b)
                } else if three {
                    let n = (s.points[1] - s.points[0])
                        .cross(s.points[2] - s.points[0])
                        .unit();
                    ui.visuals()
                        .widgets
                        .inactive
                        .bg_fill
                        .lerp_to_gamma(CUT_STROKE, 0.12 + 0.38 * n.2.abs() as f32)
                } else {
                    ui.visuals().faint_bg_color
                };
                let coords: Vec<_> = p
                    .iter()
                    .flat_map(|q| [f64::from(q.x), f64::from(q.y)])
                    .collect();
                if let Ok(indices) = earcutr::earcut(&coords, &[], 2) {
                    if gpu {
                        let depths: Vec<_> = s.points.iter().map(|v| v.2).collect();
                        batch.polygon(&p, &depths, &indices, color);
                    } else {
                        let mut mesh = egui::Mesh::default();
                        for &v in &p {
                            mesh.colored_vertex(v, color);
                        }
                        mesh.indices = indices.into_iter().map(|i| i as u32).collect();
                        painter.add(Shape::mesh(mesh));
                        if three || m.design.wood {
                            for (&a, &b) in p.iter().zip(p.iter().cycle().skip(1)) {
                                painter.line_segment(
                                    [a, b],
                                    Stroke::new(1., text.gamma_multiply(0.7)),
                                );
                            }
                        }
                    }
                }
                if let Some(pt) = hit.filter(|pt| inside(*pt, &p)) {
                    let delta = pt - room.center();
                    let at = mid + V(f64::from(delta.x) / scale, f64::from(delta.y) / scale, 0.);
                    let z = depth_at(at, s).unwrap_or(0.);
                    if z >= nearest {
                        nearest = z;
                        self.edge = s.edge;
                        if let Some(f) = s.face {
                            self.selected = f;
                            if !s.side {
                                self.edge = m.mesh.by_face[f]
                                    .iter()
                                    .enumerate()
                                    .find(|(i, e)| {
                                        active(**e)
                                            && segment_distance(
                                                pt,
                                                corners[*i],
                                                corners[(*i + 1) % corners.len()],
                                            ) < 7.
                                    })
                                    .map(|(_, e)| *e);
                            }
                        }
                    }
                }
                if !s.side {
                    if let Some(f) = s.face {
                        for (i, &e) in m.mesh.by_face[f].iter().enumerate() {
                            if !active(e) {
                                continue;
                            }
                            let a = corners[i];
                            let b = corners[(i + 1) % corners.len()];
                            if self.edge == Some(e) {
                                highlight.push([a, b]);
                            }
                            if !three
                                && self.labels
                                && a.distance(b) > 34.
                                && m.net.as_ref().is_none_or(|n| !n.hinges.contains(&e))
                            {
                                let offset = if m.design.keyed && m.design.wood {
                                    0.28
                                } else {
                                    0.5
                                };
                                let at = a.lerp(b, offset).lerp(map(V::mean(&s.points)), 0.24);
                                painter.text(
                                    at,
                                    egui::Align2::CENTER_CENTER,
                                    format!("E{}", e + 1),
                                    font.clone(),
                                    if chosen {
                                        Color32::WHITE
                                    } else if m.design.wood {
                                        Color32::BLACK
                                    } else {
                                        text
                                    },
                                );
                            }
                        }
                    }
                    let center = V::mean(&s.points);
                    let size = Rect::from_points(&p).size();
                    if self.labels
                        && !s.label.is_empty()
                        && size.x > font.size * 1.6
                        && size.y > font.size
                        && (!three
                            || !surfaces.iter().any(|other| {
                                depth_at(center, other).is_some_and(|z| z > center.2 + 1e-6)
                            }))
                    {
                        let fg = if chosen {
                            Color32::WHITE
                        } else if m.design.wood {
                            Color32::BLACK
                        } else {
                            text
                        };
                        labels.push((map(center), &s.label, fg));
                    }
                }
            }
            if gpu {
                batch.paint(ui, &painter, rect);
            }
            painter.text(
                rect.left_top() + gap,
                egui::Align2::LEFT_TOP,
                tr(ui.ctx(), key),
                font.clone(),
                text,
            );
            for (at, label, fg) in labels {
                painter.text(at, egui::Align2::CENTER_CENTER, label, font.clone(), fg);
            }
            if !three {
                if let Some(net) = &m.net {
                    painter.add(Shape::closed_line(
                        net.cut.iter().copied().map(map).collect(),
                        Stroke::new(1.7, CUT_STROKE),
                    ));
                    for &[a, b] in &net.folds {
                        painter.extend(Shape::dashed_line(
                            &[map(a), map(b)],
                            Stroke::new(1.2, text),
                            4.,
                            3.,
                        ));
                    }
                }
            }
            for line in highlight {
                painter.line_segment(line, Stroke::new(3., ui.visuals().warn_fg_color));
            }
        }
    }
    fn surfaces(&self, m: &Model, three: bool) -> Vec<Surface> {
        let mut out = vec![];
        if let Some(n) = &m.net {
            let t = if three { self.progress } else { 0. };
            let faces = n.pose(&m.mesh, t);
            for (i, points) in faces.iter().enumerate() {
                out.push(Surface {
                    points: points.clone(),
                    face: Some(i),
                    edge: None,
                    label: format!("F{}", i + 1),
                    side: false,
                });
            }
            for tab in n.tabs.iter().filter(|_| t < 1.) {
                out.push(Surface {
                    points: n.posed_tab(&m.mesh, tab, &faces, t),
                    face: None,
                    edge: Some(tab.edge),
                    label: String::new(),
                    side: false,
                });
            }
        }
        if let Some(p) = &m.panels {
            let layout = host::layout(m, self.sheet).ok();
            let count = layout.as_ref().map_or(p.parts.len(), |l| l.pages);
            let cols = (count as f64).sqrt().ceil() as usize;
            for (i, part) in p.parts.iter().enumerate() {
                let label = host::piece_name(m, i);
                if three {
                    let phase =
                        (self.progress * p.order.len() as f64 - part.step as f64).clamp(0., 1.);
                    let top = part.pose(phase, m.mesh.edge * 0.72);
                    let bottom: Vec<_> = top.iter().map(|&p| p + part.depth).collect();
                    for j in 0..top.len() {
                        let k = (j + 1) % top.len();
                        out.push(Surface {
                            points: vec![top[j], top[k], bottom[k], bottom[j]],
                            face: part.face,
                            edge: part.brace,
                            label: String::new(),
                            side: true,
                        });
                    }
                    out.push(Surface {
                        points: bottom,
                        face: part.face,
                        edge: part.brace,
                        label: label.clone(),
                        side: false,
                    });
                    out.push(Surface {
                        points: top,
                        face: part.face,
                        edge: part.brace,
                        label,
                        side: false,
                    });
                } else {
                    let points = if let Some(l) = &layout {
                        let placement = &l.placed[i];
                        let pg = placement.page;
                        let shift = V(
                            (pg % cols) as f64 * l.size[0],
                            (pg / cols) as f64 * l.size[1],
                            0.,
                        );
                        part.cut.iter().map(|&v| placement.map(v) + shift).collect()
                    } else {
                        let shift = V((i % cols) as f64, (i / cols) as f64, 0.)
                            * (m.mesh.edge * 1.65)
                            - V::mean(&part.cut);
                        part.cut.iter().map(|&p| p + shift).collect()
                    };
                    out.push(Surface {
                        points,
                        face: part.face,
                        edge: part.brace,
                        label,
                        side: false,
                    });
                }
            }
        }
        if three {
            for s in &mut out {
                for v in &mut s.points {
                    *v = v
                        .rotated(V::Z, f64::from(self.camera.x))
                        .rotated(V::X, f64::from(self.camera.y));
                }
            }
        }
        out
    }
}
