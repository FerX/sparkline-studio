use crate::types::{BoxProposal, Contour, Point};

pub fn proposal_svg(proposal: &BoxProposal) -> String {
    let gap = 8.0;
    let mut x = gap;
    let mut y = gap;
    let mut row_h = 0.0;
    let page_w = 1000.0;
    let mut placed = Vec::new();
    for p in &proposal.panels {
        let w = p.bounds.max_x - p.bounds.min_x;
        let h = p.bounds.max_y - p.bounds.min_y;
        if x + w + gap > page_w {
            x = gap;
            y += row_h + gap;
            row_h = 0.0
        }
        placed.push((p, x - p.bounds.min_x, y - p.bounds.min_y));
        x += w + gap;
        row_h = row_h.max(h)
    }
    let height = y + row_h + gap;
    let mut out = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {page_w:.3} {height:.3}" width="{page_w:.3}mm" height="{height:.3}mm">"#
    );
    out.push_str("<g fill=\"none\" stroke=\"#111\" stroke-width=\"0.2\">");
    for (p, dx, dy) in placed {
        out.push_str(&contour_path(&p.outer, dx, dy));
        for h in &p.holes {
            out.push_str(&contour_path(h, dx, dy))
        }
    }
    out.push_str("</g></svg>");
    out
}

fn contour_path(c: &Contour, dx: f64, dy: f64) -> String {
    match c {
        Contour::Polygon { points, closed } => {
            if points.is_empty() {
                return String::new();
            }
            let mut d = format!("M {:.6} {:.6}", points[0].x + dx, points[0].y + dy);
            for p in &points[1..] {
                d.push_str(&format!(" L {:.6} {:.6}", p.x + dx, p.y + dy))
            }
            if *closed {
                d.push_str(" Z")
            }
            format!("<path d=\"{d}\"/>")
        }
        Contour::Circle { center, radius } => format!(
            "<circle cx=\"{:.6}\" cy=\"{:.6}\" r=\"{:.6}\"/>",
            center.x + dx,
            center.y + dy,
            radius
        ),
        Contour::Capsule { start, end, radius } => {
            let horizontal = (start.y - end.y).abs() < 1e-9;
            let (x, y, w, h) = if horizontal {
                (
                    start.x.min(end.x) - radius + dx,
                    start.y - radius + dy,
                    (start.x - end.x).abs() + 2.0 * radius,
                    2.0 * radius,
                )
            } else {
                (
                    start.x - radius + dx,
                    start.y.min(end.y) - radius + dy,
                    2.0 * radius,
                    (start.y - end.y).abs() + 2.0 * radius,
                )
            };
            format!("<rect x=\"{x:.6}\" y=\"{y:.6}\" width=\"{w:.6}\" height=\"{h:.6}\" rx=\"{radius:.6}\"/>")
        }
    }
}

#[allow(dead_code)]
fn _point(p: Point) -> String {
    format!("{:.6},{:.6}", p.x, p.y)
}
