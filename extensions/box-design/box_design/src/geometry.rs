use crate::{
    error::BoxError,
    types::{Bounds, BoxDefinition, Contour, LidHandle, Point},
};

pub const EPS: f64 = 1e-8;

pub fn bounds(contour: &Contour) -> Bounds {
    match contour {
        Contour::Polygon { points, .. } => Bounds {
            min_x: points.iter().map(|p| p.x).fold(f64::INFINITY, f64::min),
            min_y: points.iter().map(|p| p.y).fold(f64::INFINITY, f64::min),
            max_x: points.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max),
            max_y: points.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max),
        },
        Contour::Circle { center, radius } => Bounds {
            min_x: center.x - radius,
            min_y: center.y - radius,
            max_x: center.x + radius,
            max_y: center.y + radius,
        },
        Contour::Capsule { start, end, radius } => Bounds {
            min_x: start.x.min(end.x) - radius,
            min_y: start.y.min(end.y) - radius,
            max_x: start.x.max(end.x) + radius,
            max_y: start.y.max(end.y) + radius,
        },
    }
}

pub fn rectangle(width: f64, height: f64) -> Contour {
    Contour::Polygon {
        points: vec![
            Point { x: 0.0, y: 0.0 },
            Point { x: width, y: 0.0 },
            Point {
                x: width,
                y: height,
            },
            Point { x: 0.0, y: height },
        ],
        closed: true,
    }
}

pub fn rectangular_hole(x0: f64, y0: f64, x1: f64, y1: f64) -> Contour {
    Contour::Polygon {
        points: vec![
            Point { x: x0, y: y0 },
            Point { x: x1, y: y0 },
            Point { x: x1, y: y1 },
            Point { x: x0, y: y1 },
        ],
        closed: true,
    }
}

/// Rectangle with a U notch in the middle of the chosen edges, in the order
/// y = 0, x = width, y = height, x = 0. The inner corners are rounded with the
/// notch depth, limited to half the notch length.
pub fn notched_rectangle(
    width: f64,
    height: f64,
    length: f64,
    depth: f64,
    sides: [bool; 4],
) -> Contour {
    let samples = 96;
    let radius = depth.min(length / 2.0);
    let corners = [(0.0, 0.0), (width, 0.0), (width, height), (0.0, height)];
    let mut points: Vec<Point> = Vec::new();
    for side in 0..4 {
        let (x, y) = corners[side];
        let (next_x, next_y) = corners[(side + 1) % 4];
        points.push(Point { x, y });
        if !sides[side] {
            continue;
        }
        let span = (next_x - x).hypot(next_y - y);
        // Unit vectors along the edge and into the panel.
        let (ux, uy) = ((next_x - x) / span, (next_y - y) / span);
        let (vx, vy) = (-uy, ux);
        let start = (span - length) / 2.0;
        let mut push = |along: f64, inward: f64| {
            let point = Point {
                x: x + ux * along + vx * inward,
                y: y + uy * along + vy * inward,
            };
            if points.last().is_none_or(|last| {
                (last.x - point.x).abs() > 1e-9 || (last.y - point.y).abs() > 1e-9
            }) {
                points.push(point);
            }
        };
        push(start, 0.0);
        for (center, from) in [
            (start + radius, std::f64::consts::PI),
            (start + length - radius, std::f64::consts::FRAC_PI_2),
        ] {
            for index in 0..=samples {
                let angle = from - index as f64 / samples as f64 * std::f64::consts::FRAC_PI_2;
                push(
                    center + radius * angle.cos(),
                    depth - radius + radius * angle.sin(),
                );
            }
        }
        push(start + length, 0.0);
    }
    Contour::Polygon {
        points,
        closed: true,
    }
}

/// Rectangular support with a centred rounded tongue on its lower edge.
///
/// The 96 samples per quarter circle approximate the rounded support
/// profile closely while keeping the source geometry in millimetres.
pub fn rounded_support(width: f64, straight_height: f64, radius: f64) -> Contour {
    let mut points = vec![
        Point { x: 0.0, y: 0.0 },
        Point { x: width, y: 0.0 },
        Point {
            x: width,
            y: straight_height,
        },
    ];
    let samples = 96;
    let right_center = width - radius;
    for index in 1..=samples {
        let angle = index as f64 / samples as f64 * std::f64::consts::FRAC_PI_2;
        points.push(Point {
            x: right_center + radius * angle.cos(),
            y: straight_height + radius * angle.sin(),
        });
    }
    points.push(Point {
        x: radius,
        y: straight_height + radius,
    });
    for index in 1..=samples {
        let angle = std::f64::consts::FRAC_PI_2
            + index as f64 / samples as f64 * std::f64::consts::FRAC_PI_2;
        points.push(Point {
            x: radius + radius * angle.cos(),
            y: straight_height + radius * angle.sin(),
        });
    }
    Contour::Polygon {
        points,
        closed: true,
    }
}

/// Source outline and length of the mounting slot, in panel-local millimetres.
/// Local +Y points towards the lid in the assembly frame.
pub fn lid_handle_profile(d: &BoxDefinition, width: f64) -> Result<(Contour, f64), BoxError> {
    let shoulder = d.handle_height - d.thickness;
    if !width.is_finite() || width <= EPS || shoulder <= EPS {
        return Err(BoxError::input(
            "handle_height",
            "The grip must extend above its mounting tab",
        ));
    }
    let samples = 96;
    if d.lid_handle == LidHandle::Knob {
        let tab = width / 3.;
        let mut points = Vec::new();
        for index in 0..=samples {
            let angle = (135. + 270. * index as f64 / samples as f64).to_radians();
            points.push(Point {
                x: width * (1. + angle.cos()) / 2.,
                y: shoulder * 0.4 * (1. + angle.sin()),
            });
        }
        for (x, y) in [
            (width * 0.75, shoulder),
            ((width + tab) / 2., shoulder),
            ((width + tab) / 2., d.handle_height),
            ((width - tab) / 2., d.handle_height),
            ((width - tab) / 2., shoulder),
            (width * 0.25, shoulder),
        ] {
            points.push(Point { x, y });
        }
        return Ok((
            Contour::Polygon {
                points,
                closed: true,
            },
            tab,
        ));
    }

    let radius = (shoulder / 2.).min(width / 5.);
    let mut left = Vec::new();
    match d.lid_handle {
        LidHandle::LongTrapezoid => {
            let inset = shoulder.min(width / 3.);
            left.extend([Point { x: 0., y: shoulder }, Point { x: inset, y: 0. }]);
        }
        LidHandle::LongRounded => {
            for index in 0..=samples {
                let a = std::f64::consts::FRAC_PI_2 * index as f64 / samples as f64;
                left.push(Point {
                    x: radius * (1. - a.cos()),
                    y: radius * (1. - a.sin()),
                });
            }
        }
        LidHandle::LongDoubleRounded => {
            // Opposite quarter arcs meet at a common vertical tangent.
            for index in 0..=samples {
                let a = std::f64::consts::FRAC_PI_2 * index as f64 / samples as f64;
                left.push(Point {
                    x: radius * a.sin(),
                    y: radius * (1. + a.cos()),
                });
            }
            for index in 1..=samples {
                let a = std::f64::consts::FRAC_PI_2 * index as f64 / samples as f64;
                left.push(Point {
                    x: radius * (2. - a.cos()),
                    y: radius * (1. - a.sin()),
                });
            }
        }
        _ => {
            return Err(BoxError::input(
                "lid_handle",
                "Choose a long handle profile",
            ))
        }
    }
    let (base, _) = finger_rectangle(
        width,
        d.handle_height,
        d.thickness,
        d.finger_width.unwrap_or(2. * d.thickness),
        d.finger_space.unwrap_or(2. * d.thickness),
        d.handle_clearance,
        [false, false, true, false],
    );
    let Contour::Polygon { mut points, .. } = base else {
        unreachable!()
    };
    let right = left.iter().rev().map(|p| Point {
        x: width - p.x,
        y: p.y,
    });
    points.splice(..2, left.iter().copied().chain(right));
    Ok((
        Contour::Polygon {
            points,
            closed: true,
        },
        width,
    ))
}

pub fn polygon_area(points: &[Point]) -> f64 {
    if points.len() < 3 {
        return 0.0;
    }
    points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .take(points.len())
        .map(|(a, b)| a.x * b.y - b.x * a.y)
        .sum::<f64>()
        / 2.0
}

pub fn validate_contour(c: &Contour) -> Result<(), BoxError> {
    let b = bounds(c);
    if ![b.min_x, b.min_y, b.max_x, b.max_y]
        .iter()
        .all(|v| v.is_finite())
        || b.max_x - b.min_x <= EPS
        || b.max_y - b.min_y <= EPS
    {
        return Err(BoxError::InvalidGeometry {
            message: "non-finite or degenerate contour".into(),
        });
    }
    if let Contour::Polygon {
        points,
        closed: true,
    } = c
    {
        if points.len() < 4 || polygon_area(points).abs() <= EPS {
            return Err(BoxError::InvalidGeometry {
                message: "degenerate polygon".into(),
            });
        }
        if self_intersects(points) {
            return Err(BoxError::InvalidGeometry {
                message: "self-intersecting polygon".into(),
            });
        }
    }
    Ok(())
}

fn orientation(a: Point, b: Point, c: Point) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}
fn between(a: f64, b: f64, c: f64) -> bool {
    b >= a.min(c) - EPS && b <= a.max(c) + EPS
}
fn segments_intersect(a: Point, b: Point, c: Point, d: Point) -> bool {
    let o1 = orientation(a, b, c);
    let o2 = orientation(a, b, d);
    let o3 = orientation(c, d, a);
    let o4 = orientation(c, d, b);
    if o1 * o2 < -EPS && o3 * o4 < -EPS {
        return true;
    }
    (o1.abs() <= EPS && between(a.x, c.x, b.x) && between(a.y, c.y, b.y))
        || (o2.abs() <= EPS && between(a.x, d.x, b.x) && between(a.y, d.y, b.y))
        || (o3.abs() <= EPS && between(c.x, a.x, d.x) && between(c.y, a.y, d.y))
        || (o4.abs() <= EPS && between(c.x, b.x, d.x) && between(c.y, b.y, d.y))
}
fn self_intersects(p: &[Point]) -> bool {
    let n = p.len();
    for i in 0..n {
        let a = p[i];
        let b = p[(i + 1) % n];
        for j in i + 1..n {
            if j == i || (j + 1) % n == i || (i + 1) % n == j {
                continue;
            }
            let c = p[j];
            let d = p[(j + 1) % n];
            if segments_intersect(a, b, c, d) {
                return true;
            }
        }
    }
    false
}

#[allow(dead_code)]
pub fn point_inside(contour: &Contour, p: Point) -> bool {
    match contour {
        Contour::Circle { center, radius } => {
            (*radius).hypot(0.0) >= ((p.x - center.x).powi(2) + (p.y - center.y).powi(2)).sqrt()
        }
        Contour::Capsule { start, end, radius } => {
            distance_to_segment(p, *start, *end) <= *radius + EPS
        }
        Contour::Polygon { points, .. } => {
            let mut inside = false;
            let mut j = points.len() - 1;
            for i in 0..points.len() {
                let a = points[i];
                let b = points[j];
                if ((a.y > p.y) != (b.y > p.y))
                    && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x
                {
                    inside = !inside
                }
                j = i;
            }
            inside
        }
    }
}
#[allow(dead_code)]
fn distance_to_segment(p: Point, a: Point, b: Point) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let l = dx * dx + dy * dy;
    if l <= EPS {
        return ((p.x - a.x).powi(2) + (p.y - a.y).powi(2)).sqrt();
    }
    let t = ((p.x - a.x) * dx + (p.y - a.y) * dy) / l;
    let t = t.clamp(0.0, 1.0);
    ((p.x - a.x - t * dx).powi(2) + (p.y - a.y - t * dy).powi(2)).sqrt()
}

#[allow(dead_code)]
pub fn translate(c: &mut Contour, dx: f64, dy: f64) {
    match c {
        Contour::Polygon { points, .. } => {
            for p in points {
                p.x += dx;
                p.y += dy
            }
        }
        Contour::Circle { center, .. } => {
            center.x += dx;
            center.y += dy
        }
        Contour::Capsule { start, end, .. } => {
            start.x += dx;
            start.y += dy;
            end.x += dx;
            end.y += dy
        }
    }
}

pub fn clip_polygon_rect(
    contour: &Contour,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
) -> Result<Contour, BoxError> {
    let Contour::Polygon { points, .. } = contour else {
        return Err(BoxError::Unsupported {
            message: "only polygon panel outlines can be subdivided".into(),
        });
    };
    let mut out = points.clone();
    for (edge, value, keep_less) in [
        ('x', x0, false),
        ('x', x1, true),
        ('y', y0, false),
        ('y', y1, true),
    ] {
        let input = out;
        out = Vec::new();
        if input.is_empty() {
            break;
        }
        let mut a = *input.last().unwrap();
        for b in input {
            let va = if edge == 'x' { a.x } else { a.y };
            let vb = if edge == 'x' { b.x } else { b.y };
            let ina = if keep_less {
                va <= value + EPS
            } else {
                va >= value - EPS
            };
            let inb = if keep_less {
                vb <= value + EPS
            } else {
                vb >= value - EPS
            };
            if ina != inb {
                let t = (value - va) / (vb - va);
                let mut p = Point {
                    x: a.x + (b.x - a.x) * t,
                    y: a.y + (b.y - a.y) * t,
                };
                if edge == 'x' {
                    p.x = value
                } else {
                    p.y = value
                }
                out.push(p);
            }
            if inb {
                out.push(b);
            }
            a = b;
        }
    }
    dedup(&mut out);
    if out.len() < 3 {
        return Err(BoxError::InvalidGeometry {
            message: "subdivision produced empty material".into(),
        });
    }
    Ok(Contour::Polygon {
        points: out,
        closed: true,
    })
}

fn dedup(points: &mut Vec<Point>) {
    let mut out = Vec::new();
    for p in points.drain(..) {
        if out
            .last()
            .is_none_or(|q: &Point| (q.x - p.x).abs() > EPS || (q.y - p.y).abs() > EPS)
        {
            out.push(p);
        }
    }
    if out.len() > 1
        && (out[0].x - out.last().unwrap().x).abs() <= EPS
        && (out[0].y - out.last().unwrap().y).abs() <= EPS
    {
        out.pop();
    }
    *points = out;
}

pub fn replace_boundary_with_seam(
    contour: &mut Contour,
    axis: char,
    position: f64,
    seam: &[Point],
) -> Result<(), BoxError> {
    let Contour::Polygon { points, .. } = contour else {
        return Err(BoxError::Unsupported {
            message: "seams require polygon outlines".into(),
        });
    };
    let n = points.len();
    let mut edge = None;
    for i in 0..n {
        let a = points[i];
        let b = points[(i + 1) % n];
        let on = if axis == 'x' {
            (a.x - position).abs() <= EPS && (b.x - position).abs() <= EPS
        } else {
            (a.y - position).abs() <= EPS && (b.y - position).abs() <= EPS
        };
        if on {
            edge = Some((i, a, b));
            break;
        }
    }
    let Some((index, a, b)) = edge else {
        return Err(BoxError::InvalidGeometry {
            message: "seam boundary was not found on split child".into(),
        });
    };
    let forward = if axis == 'x' { a.y <= b.y } else { a.x <= b.x };
    let ordered: Vec<_> = if forward {
        seam.to_vec()
    } else {
        seam.iter().rev().copied().collect()
    };
    let mut result = Vec::with_capacity(n + ordered.len());
    for (i, p) in points.iter().copied().enumerate() {
        result.push(p);
        if i == index {
            result.extend(
                ordered
                    .iter()
                    .copied()
                    .skip(1)
                    .take(ordered.len().saturating_sub(2)),
            )
        }
    }
    dedup(&mut result);
    *points = result;
    Ok(())
}

pub fn finger_rectangle(
    width: f64,
    height: f64,
    depth: f64,
    finger: f64,
    space: f64,
    clearance: f64,
    edges: [bool; 4],
) -> (Contour, Vec<(u32, f64, f64, f64)>) {
    finger_rectangle_segmented_direction(FingerRectangleSpec {
        width,
        top: [0.0, 0.0],
        bottom: [height, height],
        depth: [depth; 4],
        finger,
        space,
        clearance,
        segments: full_edge_segments(width, height, edges),
        complement: [false; 4],
        outward: false,
    })
}

pub fn finger_rectangle_outward(
    width: f64,
    height: f64,
    depth: f64,
    finger: f64,
    space: f64,
    clearance: f64,
    edges: [bool; 4],
) -> (Contour, Vec<(u32, f64, f64, f64)>) {
    finger_rectangle_segmented_direction(FingerRectangleSpec {
        width,
        top: [0.0, 0.0],
        bottom: [height, height],
        depth: [depth; 4],
        finger,
        space,
        clearance,
        segments: full_edge_segments(width, height, edges),
        complement: [false; 4],
        outward: true,
    })
}

pub fn finger_rectangle_segmented(
    width: f64,
    height: f64,
    depth: f64,
    finger: f64,
    space: f64,
    clearance: f64,
    segments: [Vec<(f64, f64)>; 4],
) -> (Contour, Vec<(u32, f64, f64, f64)>) {
    finger_rectangle_segmented_direction(FingerRectangleSpec {
        width,
        top: [0.0, 0.0],
        bottom: [height, height],
        depth: [depth; 4],
        finger,
        space,
        clearance,
        segments,
        complement: [false; 4],
        outward: false,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn finger_rectangle_segmented_outward_with_complement(
    width: f64,
    height: f64,
    depth: f64,
    finger: f64,
    space: f64,
    clearance: f64,
    segments: [Vec<(f64, f64)>; 4],
    complement: [bool; 4],
) -> (Contour, Vec<(u32, f64, f64, f64)>) {
    finger_trapezoid_segmented_outward_with_complement(
        width,
        [height, height],
        depth,
        finger,
        space,
        clearance,
        segments,
        complement,
    )
}

/// A wall whose left and right edges differ in height, standing on a level
/// bottom edge: a right trapezoid with a straight, sloping top. Edge 0 is the
/// top, 1 the right edge from the top down, 2 the bottom from right to left,
/// 3 the left edge from the bottom up; segments run along their own edge.
/// Equal heights give exactly the rectangle of the functions above.
#[allow(clippy::too_many_arguments)]
pub fn finger_trapezoid_segmented_outward_with_complement(
    width: f64,
    heights: [f64; 2],
    depth: f64,
    finger: f64,
    space: f64,
    clearance: f64,
    segments: [Vec<(f64, f64)>; 4],
    complement: [bool; 4],
) -> (Contour, Vec<(u32, f64, f64, f64)>) {
    let height = heights[0].max(heights[1]);
    finger_quad_segmented_outward_with_complement(
        width,
        [height - heights[0], height - heights[1]],
        [height, height],
        [depth; 4],
        finger,
        space,
        clearance,
        segments,
        complement,
    )
}

/// A panel with upright left and right edges whose top and bottom may both
/// slope: `top` and `bottom` are the local y of the left and right corner of
/// each. Edges, segments and fingers follow the trapezoid above; fingers
/// stand square to their own edge and `depth` is given per edge.
#[allow(clippy::too_many_arguments)]
pub fn finger_quad_segmented_outward_with_complement(
    width: f64,
    top: [f64; 2],
    bottom: [f64; 2],
    depth: [f64; 4],
    finger: f64,
    space: f64,
    clearance: f64,
    segments: [Vec<(f64, f64)>; 4],
    complement: [bool; 4],
) -> (Contour, Vec<(u32, f64, f64, f64)>) {
    finger_rectangle_segmented_direction(FingerRectangleSpec {
        width,
        top,
        bottom,
        depth,
        finger,
        space,
        clearance,
        segments,
        complement,
        outward: true,
    })
}

fn full_edge_segments(width: f64, height: f64, edges: [bool; 4]) -> [Vec<(f64, f64)>; 4] {
    std::array::from_fn(|edge| {
        if edges[edge] {
            vec![(0.0, if edge % 2 == 0 { width } else { height })]
        } else {
            Vec::new()
        }
    })
}

struct FingerRectangleSpec {
    width: f64,
    /// Local y of the top-left and top-right corners; zero for a rectangle.
    top: [f64; 2],
    /// Local y of the bottom-left and bottom-right corners.
    bottom: [f64; 2],
    /// Finger depth of each edge.
    depth: [f64; 4],
    finger: f64,
    space: f64,
    clearance: f64,
    segments: [Vec<(f64, f64)>; 4],
    complement: [bool; 4],
    outward: bool,
}

fn finger_rectangle_segmented_direction(
    spec: FingerRectangleSpec,
) -> (Contour, Vec<(u32, f64, f64, f64)>) {
    let FingerRectangleSpec {
        width,
        top,
        bottom,
        depth: depths,
        finger,
        space,
        clearance,
        segments,
        complement,
        outward,
    } = spec;
    let mut points = Vec::new();
    let mut meta = Vec::new();
    let corners = [
        Point { x: 0.0, y: top[0] },
        Point {
            x: width,
            y: top[1],
        },
        Point {
            x: width,
            y: bottom[1],
        },
        Point {
            x: 0.0,
            y: bottom[0],
        },
    ];
    for edge in 0..4 {
        let depth = depths[edge];
        let a = corners[edge];
        let b = corners[(edge + 1) % 4];
        points.push(a);
        let length = ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt();
        // Positive depth points into the nominal panel envelope. This preserves
        // the declared panel dimensions while material alternates into slots.
        let direction = if outward { -1.0 } else { 1.0 };
        let nx = direction * -(b.y - a.y) / length;
        let ny = direction * (b.x - a.x) / length;
        for &(segment_start, segment_end) in &segments[edge] {
            let segment_length = segment_end - segment_start;
            if segment_length <= 0.0 {
                continue;
            }
            let count = ((segment_length - space).max(0.0) / (finger + space))
                .floor()
                .max(1.0) as u32;
            let leftover = segment_length - count as f64 * (finger + space) + space;
            let margin = leftover / 2.0;
            let clearance_shift = if complement[edge] || !outward {
                -clearance / 2.0
            } else {
                0.0
            };
            let fingers: Vec<_> = (0..count)
                .map(|k| {
                    let start =
                        segment_start + margin + k as f64 * (finger + space) + clearance_shift;
                    let end = segment_start + margin + k as f64 * (finger + space) + finger
                        - clearance_shift;
                    (start, end)
                })
                .collect();
            let runs = if complement[edge] {
                let mut runs = Vec::with_capacity(fingers.len() + 1);
                let mut cursor = segment_start;
                for &(start, end) in &fingers {
                    if start > cursor {
                        runs.push((cursor, start));
                    }
                    cursor = end;
                }
                if cursor < segment_end {
                    runs.push((cursor, segment_end));
                }
                runs
            } else {
                fingers
            };
            for (start, end) in runs {
                points.push(Point {
                    x: a.x + (b.x - a.x) * start / length,
                    y: a.y + (b.y - a.y) * start / length,
                });
                points.push(Point {
                    x: a.x + (b.x - a.x) * start / length + nx * depth,
                    y: a.y + (b.y - a.y) * start / length + ny * depth,
                });
                points.push(Point {
                    x: a.x + (b.x - a.x) * end / length + nx * depth,
                    y: a.y + (b.y - a.y) * end / length + ny * depth,
                });
                points.push(Point {
                    x: a.x + (b.x - a.x) * end / length,
                    y: a.y + (b.y - a.y) * end / length,
                });
            }
            meta.push((count, finger, space, leftover));
        }
    }
    dedup(&mut points);
    (
        Contour::Polygon {
            points,
            closed: true,
        },
        meta,
    )
}
