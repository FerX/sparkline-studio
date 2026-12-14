//! Bounded display-only hatching; this tessellation never defines collision material.
use eframe::egui::{Color32, Painter, Pos2, Rect, Stroke};

pub(super) fn paint(painter: &Painter, contour: &[Pos2], color: Color32) {
    if contour.len() < 3 {
        return;
    }
    let bounds = Rect::from_points(contour);
    // Extremely detailed display paths retain their outline and exclusion symbol.
    if contour.len() <= 4096 {
        let low = bounds.top() - bounds.right();
        let high = bounds.bottom() - bounds.left();
        let step = ((high - low) / 128.0).max(9.0);
        for i in 0..=((high - low) / step).ceil().min(128.0) as usize {
            let k = low + i as f32 * step;
            let mut xs = Vec::new();
            for (a, b) in contour
                .iter()
                .zip(contour.iter().cycle().skip(1))
                .take(contour.len())
            {
                let va = a.y - a.x;
                let vb = b.y - b.x;
                if (va <= k && vb > k) || (vb <= k && va > k) {
                    let t = (k - va) / (vb - va);
                    xs.push(a.x + t * (b.x - a.x));
                }
            }
            xs.sort_by(f32::total_cmp);
            for pair in xs.chunks_exact(2) {
                painter.line_segment(
                    [
                        Pos2::new(pair[0], pair[0] + k),
                        Pos2::new(pair[1], pair[1] + k),
                    ],
                    Stroke::new(1.0, color.gamma_multiply(0.65)),
                );
            }
        }
    }
    let center = bounds.center();
    let radius = (bounds.width().min(bounds.height()) * 0.18).clamp(3.0, 10.0);
    painter.circle_stroke(center, radius, Stroke::new(1.5, color));
    let d = radius * 0.707;
    painter.line_segment(
        [
            center + eframe::egui::vec2(-d, d),
            center + eframe::egui::vec2(d, -d),
        ],
        Stroke::new(1.5, color),
    );
}
