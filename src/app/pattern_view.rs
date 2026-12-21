//! Page-local artwork, in millimetres. Neither view creates document objects or machine moves.
use super::fill_source::{Vector, MAX_ELEMENTS};
use crate::{
    document::{LayerMode, StageRecipe},
    fill::{self, FillError, FillMethod, FillOrder, FillSettings},
};
use eframe::egui;
use kurbo::{BezPath, PathEl, Point, Rect, Shape};
use std::sync::atomic::{AtomicBool, Ordering};

mod sheet;

// Preserve recognizable layer hues on light and dark paper. This adjustment
// affects display ink only, never the palette or the embedded artwork.
pub(super) fn ink([r, g, b]: [u8; 3], paper: egui::Color32) -> egui::Color32 {
    let source = egui::Color32::from_rgb(r, g, b);
    let brightness = |c| {
        let c = egui::Rgba::from(c);
        0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b() + 0.05
    };
    let bg = brightness(paper);
    let target = if bg < 0.23 {
        egui::Color32::WHITE
    } else {
        egui::Color32::BLACK
    };
    for step in 0..10 {
        let color = source.lerp_to_gamma(target, step as f32 * 0.1);
        let fg = brightness(color);
        if fg.max(bg) >= fg.min(bg) * 4.5 {
            return color;
        }
    }
    target
}

pub(super) use sheet::SheetCache;
#[cfg(test)]
mod tests;

pub(super) fn patterned(recipe: &StageRecipe) -> bool {
    matches!(recipe.mode, LayerMode::Fill | LayerMode::FillLine)
        && recipe.fill.method == FillMethod::Pattern
}

pub(super) const LIMIT: &str = "motif.view_limit";
pub(super) type Result<T> = std::result::Result<T, &'static str>;

pub(super) fn paths(objects: Vec<Vector>, cancel: &AtomicBool) -> Result<Vec<BezPath>> {
    let mut budget = MAX_ELEMENTS;
    objects
        .into_iter()
        .map(|object| {
            if cancel.load(Ordering::Relaxed) {
                return Err(LIMIT);
            }
            if object.code {
                return Err("motif.view_code");
            }
            let path = object.path();
            budget = budget.checked_sub(path.elements().len()).ok_or(LIMIT)?;
            Ok(path)
        })
        .collect()
}

// Join only consecutive spans that share an exact endpoint. Never draw the
// unpowered gap between rows, holes, objects or disconnected SVG strokes.
#[derive(Default)]
pub(super) struct Lines(Vec<(Rect, Vec<Point>)>);

impl Lines {
    fn push(&mut self, a: Point, b: Point) {
        if let Some((bounds, points)) = self.0.last_mut() {
            if points.len() < 128 && points.last() == Some(&a) {
                *bounds = bounds.union_pt(b);
                points.push(b);
                return;
            }
        }
        self.0.push((Rect::from_points(a, b), vec![a, b]));
    }

    pub(super) fn generate(
        paths: &[BezPath],
        spec: &FillSettings,
        budget: &mut usize,
        cancel: &AtomicBool,
    ) -> Result<Self> {
        let mut settings = spec.clone();
        settings.order = FillOrder::Individual;
        let proposal =
            fill::generate(paths, &settings, 0.01, cancel).map_err(|error| match error {
                FillError::OpenPath { .. } => "motif.view_open",
                FillError::TopologyContact { .. } => "motif.view_cross",
                FillError::InvalidGeometry(ref cause) if cause == fill::pattern::MISSED_REGION => {
                    "motif.view_miss"
                }
                FillError::WorkLimit(_) => LIMIT,
                _ => "motif.view_invalid",
            })?;
        let mut lines = Self::default();
        for row in proposal
            .regions
            .iter()
            .flat_map(|r| &r.sweeps)
            .flat_map(|s| &s.rows)
        {
            if cancel.load(Ordering::Relaxed) {
                return Err(LIMIT);
            }
            *budget = budget.checked_sub(row.spans.len()).ok_or(LIMIT)?;
            for span in &row.spans {
                lines.push(span.start, span.end);
            }
        }
        Ok(lines)
    }

    pub(super) fn outlines(paths: &[BezPath], cancel: &AtomicBool) -> Result<(Rect, Self)> {
        let mut bounds = paths.first().ok_or("motif.view_invalid")?.bounding_box();
        let mut lines = Self::default();
        let mut left = MAX_ELEMENTS;
        for path in paths {
            if cancel.load(Ordering::Relaxed) {
                return Err(LIMIT);
            }
            bounds = bounds.union(path.bounding_box());
            let (mut first, mut prev) = (Point::ZERO, Point::ZERO);
            kurbo::flatten(path.elements().iter().copied(), 0.01, |el| {
                if left == 0 {
                    return;
                }
                left -= 1;
                match el {
                    PathEl::MoveTo(p) => {
                        first = p;
                        prev = p;
                    }
                    PathEl::LineTo(p) => {
                        lines.push(prev, p);
                        prev = p;
                    }
                    PathEl::ClosePath if prev != first => {
                        lines.push(prev, first);
                        prev = first;
                    }
                    _ => {}
                }
            });
            if left == 0 {
                return Err(LIMIT);
            }
        }
        Ok((bounds, lines))
    }

    pub(super) fn paint(
        &self,
        painter: &egui::Painter,
        project: impl Fn(Point) -> egui::Pos2,
        stroke: egui::Stroke,
    ) {
        let clip = painter.clip_rect().expand(stroke.width);
        painter.extend(self.0.iter().filter_map(|(bounds, points)| {
            let rect = egui::Rect::from_two_pos(
                project(bounds.origin()),
                project(Point::new(bounds.x1, bounds.y1)),
            );
            if !clip.intersects(rect) {
                return None;
            }
            Some(if let [a, b] = points.as_slice() {
                egui::Shape::line_segment([project(*a), project(*b)], stroke)
            } else {
                egui::Shape::line(points.iter().copied().map(&project).collect(), stroke)
            })
        }));
    }
}
