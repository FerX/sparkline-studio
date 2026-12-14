//! Retain SVG conic semantics without replacing usvg's geometry conversion.
use kurbo::{Arc, Point, SvgArc, Vec2};

pub(crate) fn path_centers(data: &str) -> Result<Vec<Point>, String> {
    use svgtypes::PathSegment::*;
    let mut current = Point::ZERO;
    let mut start = current;
    let mut centers = Vec::new();
    for segment in svgtypes::PathParser::from(data) {
        let segment = segment.map_err(|e| format!("SVG path parse failed: {e}"))?;
        let point = |abs, x, y| {
            if abs {
                Point::new(x, y)
            } else {
                current + Vec2::new(x, y)
            }
        };
        match segment {
            MoveTo { abs, x, y } => {
                current = point(abs, x, y);
                start = current;
            }
            LineTo { abs, x, y }
            | CurveTo { abs, x, y, .. }
            | SmoothCurveTo { abs, x, y, .. }
            | Quadratic { abs, x, y, .. }
            | SmoothQuadratic { abs, x, y } => current = point(abs, x, y),
            HorizontalLineTo { abs, x } => current.x = if abs { x } else { current.x + x },
            VerticalLineTo { abs, y } => current.y = if abs { y } else { current.y + y },
            ClosePath { .. } => current = start,
            EllipticalArc {
                abs,
                rx,
                ry,
                x_axis_rotation,
                large_arc,
                sweep,
                x,
                y,
            } => {
                let to = point(abs, x, y);
                if let Some(arc) = Arc::from_svg_arc(&SvgArc {
                    from: current,
                    to,
                    radii: Vec2::new(rx, ry),
                    x_rotation: x_axis_rotation.to_radians(),
                    large_arc,
                    sweep,
                }) {
                    if arc.center.x.is_finite()
                        && arc.center.y.is_finite()
                        && !centers.contains(&arc.center)
                    {
                        centers.push(arc.center);
                    }
                }
                current = to;
            }
        }
        if centers.len() > 4096 {
            return Err("SVG arc center count exceeds supported limits".into());
        }
    }
    Ok(centers)
}
