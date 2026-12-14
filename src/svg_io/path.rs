//! Shared f64 SVG path conversion. Extracted from the native single-line font parser.
use kurbo::{Arc, BezPath, Point, SvgArc, Vec2};
use std::sync::atomic::{AtomicBool, Ordering};
use svgtypes::{PathParser, PathSegment};
fn checkpoint(cancel: Option<&AtomicBool>) -> Result<(), String> {
    if cancel.is_some_and(|c| c.load(Ordering::Acquire)) {
        Err("SVG preparation cancelled".into())
    } else {
        Ok(())
    }
}
pub(crate) fn parse(
    data: &str,
    tolerance: f64,
    cancel: Option<&AtomicBool>,
) -> Result<BezPath, String> {
    if !tolerance.is_finite() || tolerance <= 0. {
        return Err("Invalid SVG curve tolerance".into());
    }
    let mut path = BezPath::new();
    if data.trim().is_empty() {
        return Ok(path);
    }
    let mut current = Point::ORIGIN;
    let mut start = Point::ORIGIN;
    let mut cubic_control = None;
    let mut quadratic_control = None;
    for segment in PathParser::from(data) {
        checkpoint(cancel)?;
        if path.elements().len() > 100_000 {
            return Err("SVG path exceeds segment resources".into());
        }
        let segment = segment.map_err(|error| error.to_string())?;
        match segment {
            PathSegment::MoveTo { abs, x, y } => {
                current = point(abs, current, x, y);
                start = current;
                path.move_to(current);
                cubic_control = None;
                quadratic_control = None;
            }
            PathSegment::LineTo { abs, x, y } => {
                current = point(abs, current, x, y);
                path.line_to(current);
                cubic_control = None;
                quadratic_control = None;
            }
            PathSegment::HorizontalLineTo { abs, x } => {
                current = Point::new(if abs { x } else { current.x + x }, current.y);
                path.line_to(current);
                cubic_control = None;
                quadratic_control = None;
            }
            PathSegment::VerticalLineTo { abs, y } => {
                current = Point::new(current.x, if abs { y } else { current.y + y });
                path.line_to(current);
                cubic_control = None;
                quadratic_control = None;
            }
            PathSegment::CurveTo {
                abs,
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                let control_1 = point(abs, current, x1, y1);
                let control_2 = point(abs, current, x2, y2);
                current = point(abs, current, x, y);
                path.curve_to(control_1, control_2, current);
                cubic_control = Some(control_2);
                quadratic_control = None;
            }
            PathSegment::SmoothCurveTo { abs, x2, y2, x, y } => {
                let control_1 = cubic_control
                    .map(|control| {
                        Point::new(2.0 * current.x - control.x, 2.0 * current.y - control.y)
                    })
                    .unwrap_or(current);
                let control_2 = point(abs, current, x2, y2);
                current = point(abs, current, x, y);
                path.curve_to(control_1, control_2, current);
                cubic_control = Some(control_2);
                quadratic_control = None;
            }
            PathSegment::Quadratic { abs, x1, y1, x, y } => {
                let control = point(abs, current, x1, y1);
                current = point(abs, current, x, y);
                path.quad_to(control, current);
                quadratic_control = Some(control);
                cubic_control = None;
            }
            PathSegment::SmoothQuadratic { abs, x, y } => {
                let control = quadratic_control
                    .map(|control| {
                        Point::new(2.0 * current.x - control.x, 2.0 * current.y - control.y)
                    })
                    .unwrap_or(current);
                current = point(abs, current, x, y);
                path.quad_to(control, current);
                quadratic_control = Some(control);
                cubic_control = None;
            }
            PathSegment::EllipticalArc {
                abs,
                rx,
                ry,
                x_axis_rotation,
                large_arc,
                sweep,
                x,
                y,
            } => {
                let end = point(abs, current, x, y);
                let svg_arc = SvgArc {
                    from: current,
                    to: end,
                    radii: Vec2::new(rx, ry),
                    x_rotation: x_axis_rotation.to_radians(),
                    large_arc,
                    sweep,
                };
                if let Some(arc) = Arc::from_svg_arc(&svg_arc) {
                    for element in arc.append_iter(tolerance) {
                        checkpoint(cancel)?;
                        if path.elements().len() >= 100_000 {
                            return Err("SVG arc exceeds segment resources".into());
                        }
                        path.extend(std::iter::once(element));
                    }
                } else {
                    path.line_to(end);
                }
                current = end;
                cubic_control = None;
                quadratic_control = None;
            }
            PathSegment::ClosePath { .. } => {
                path.close_path();
                current = start;
                cubic_control = None;
                quadratic_control = None;
            }
        }
    }
    if !path.is_finite() {
        return Err("path contains non-finite coordinates".to_owned());
    }
    Ok(path)
}

fn point(absolute: bool, current: Point, x: f64, y: f64) -> Point {
    if absolute {
        Point::new(x, y)
    } else {
        Point::new(current.x + x, current.y + y)
    }
}
