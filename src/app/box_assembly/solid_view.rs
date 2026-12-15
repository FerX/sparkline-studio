//! Adapter for arbitrary triangulated display polygons in the same depth renderer.
use super::{append_gpu_edges, gpu_surface_batch, ProjectedEdge, ProjectedFace};
use crate::app::box_surface_gpu;
use eframe::egui::{Color32, Painter, Pos2, Rect, Ui};
use std::sync::Arc;

#[derive(Default)]
pub(in crate::app) struct DepthView {
    faces: Vec<ProjectedFace>,
    edges: Vec<ProjectedEdge>,
    depths: Vec<[f64; 2]>,
}
impl DepthView {
    pub(in crate::app) fn polygon(
        &mut self,
        points: &[Pos2],
        depth: &[f64],
        indices: &[usize],
        material: Color32,
    ) {
        for tri in indices.chunks_exact(3) {
            self.faces.push(ProjectedFace {
                points: tri.iter().map(|&i| points[i]).collect(),
                depths: tri.iter().map(|&i| depth[i]).collect(),
                depth: tri.iter().map(|&i| depth[i]).sum::<f64>() / 3.,
                selected: false,
                material,
            });
        }
        for (i, &start) in points.iter().enumerate() {
            let j = (i + 1) % points.len();
            self.edges.push(ProjectedEdge {
                start,
                end: points[j],
                depth: (depth[i] + depth[j]) / 2.,
                selected: false,
                boundary: true,
            });
            self.depths.push([depth[i], depth[j]]);
        }
    }
    pub(in crate::app) fn paint(self, ui: &Ui, painter: &Painter, rect: Rect) {
        if self.faces.is_empty() {
            return;
        }
        let Some(shared) = box_surface_gpu::shared(ui.ctx()) else {
            return;
        };
        let mut batch = gpu_surface_batch(&self.faces, rect);
        append_gpu_edges(&mut batch, &self.edges, &self.depths, &self.faces, rect);
        painter.add(box_surface_gpu::callback(
            rect,
            shared,
            Arc::new(batch),
            1.,
            ui.visuals().extreme_bg_color,
            ui.ctx().clone(),
        ));
    }
}
