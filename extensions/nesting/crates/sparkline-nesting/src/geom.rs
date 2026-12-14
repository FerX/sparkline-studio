use crate::dto::{Point, Region, RigidTransform, Ring};
use geo::{Area, BooleanOps, LineString, Polygon};

pub const EPS: f64 = 1e-8;
pub(crate) const OVERLAP_AREA_EPS: f64 = 1e-9;

pub(crate) fn material_polygon(region: &Region, respect_holes: bool) -> Polygon<f64> {
    let line = |ring: &Ring| LineString::from(ring.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>());
    Polygon::new(
        line(&region.outer),
        if respect_holes {
            region.holes.iter().map(line).collect()
        } else {
            Vec::new()
        },
    )
}

pub fn cross(a: Point, b: Point, c: Point) -> f64 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

pub fn signed_area(ring: &[Point]) -> f64 {
    ring.iter()
        .zip(ring.iter().cycle().skip(1))
        .take(ring.len())
        .map(|(a, b)| a.x * b.y - b.x * a.y)
        .sum::<f64>()
        * 0.5
}

pub fn region_area(region: &Region) -> f64 {
    signed_area(&region.outer).abs()
        - region
            .holes
            .iter()
            .map(|ring| signed_area(ring).abs())
            .sum::<f64>()
}

pub fn bounds(regions: &[Region]) -> [f64; 4] {
    let mut result = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for p in regions.iter().flat_map(|r| r.outer.iter()) {
        result[0] = result[0].min(p.x);
        result[1] = result[1].min(p.y);
        result[2] = result[2].max(p.x);
        result[3] = result[3].max(p.y);
    }
    result
}

pub fn transform_point(point: Point, pivot: Point, transform: RigidTransform) -> Point {
    let radians = transform.rotation_deg.to_radians();
    let (sin, cos) = radians.sin_cos();
    let x = point.x - pivot.x;
    let y = point.y - pivot.y;
    Point {
        x: pivot.x + x * cos - y * sin + transform.translation_mm.x,
        y: pivot.y + x * sin + y * cos + transform.translation_mm.y,
    }
}

pub fn transform_region(region: &Region, pivot: Point, transform: RigidTransform) -> Region {
    let map = |ring: &Ring| {
        ring.iter()
            .copied()
            .map(|p| transform_point(p, pivot, transform))
            .collect()
    };
    Region {
        outer: map(&region.outer),
        holes: region.holes.iter().map(map).collect(),
        authority: region.authority.clone(),
    }
}

pub fn point_in_ring(point: Point, ring: &[Point]) -> bool {
    let mut inside = false;
    for (a, b) in ring
        .iter()
        .zip(ring.iter().cycle().skip(1))
        .take(ring.len())
    {
        if ((a.y > point.y) != (b.y > point.y))
            && point.x < (b.x - a.x) * (point.y - a.y) / (b.y - a.y) + a.x
        {
            inside = !inside;
        }
    }
    inside
}

pub fn point_in_material(point: Point, region: &Region, respect_holes: bool) -> bool {
    point_in_ring(point, &region.outer)
        && (!respect_holes || !region.holes.iter().any(|h| point_in_ring(point, h)))
}

fn orientations(a: Point, b: Point, c: Point) -> i8 {
    let v = cross(a, b, c);
    if v > EPS {
        1
    } else if v < -EPS {
        -1
    } else {
        0
    }
}

fn point_on_segment(point: Point, a: Point, b: Point) -> bool {
    cross(a, b, point).abs() <= EPS
        && point.x >= a.x.min(b.x) - EPS
        && point.x <= a.x.max(b.x) + EPS
        && point.y >= a.y.min(b.y) - EPS
        && point.y <= a.y.max(b.y) + EPS
}

fn segments_intersect_or_touch(a: Point, b: Point, c: Point, d: Point) -> bool {
    proper_intersection(a, b, c, d)
        || point_on_segment(c, a, b)
        || point_on_segment(d, a, b)
        || point_on_segment(a, c, d)
        || point_on_segment(b, c, d)
}

pub(crate) fn ring_boundaries_touch_or_cross_with<E>(
    a: &[Point],
    b: &[Point],
    checkpoint: &mut impl FnMut() -> Result<(), E>,
) -> Result<bool, E> {
    for (a0, a1) in a.iter().zip(a.iter().cycle().skip(1)).take(a.len()) {
        for (b0, b1) in b.iter().zip(b.iter().cycle().skip(1)).take(b.len()) {
            checkpoint()?;
            if segments_intersect_or_touch(*a0, *a1, *b0, *b1) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// True when two independent closed rings cross, touch, overlap by containment,
/// or nest. Region validation uses this stricter predicate for sibling holes;
/// ordinary piece placement retains its separate spacing/hole policy.
pub(crate) fn rings_overlap_or_touch_with<E>(
    a: &[Point],
    b: &[Point],
    checkpoint: &mut impl FnMut() -> Result<(), E>,
) -> Result<bool, E> {
    Ok(ring_boundaries_touch_or_cross_with(a, b, checkpoint)?
        || point_in_ring(a[0], b)
        || point_in_ring(b[0], a))
}

pub fn proper_intersection(a: Point, b: Point, c: Point, d: Point) -> bool {
    orientations(a, b, c) * orientations(a, b, d) < 0
        && orientations(c, d, a) * orientations(c, d, b) < 0
}

pub fn segment_distance(a: Point, b: Point, p: Point) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let denom = dx * dx + dy * dy;
    if denom <= EPS {
        return ((p.x - a.x).powi(2) + (p.y - a.y).powi(2)).sqrt();
    }
    let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / denom).clamp(0.0, 1.0);
    ((p.x - (a.x + t * dx)).powi(2) + (p.y - (a.y + t * dy)).powi(2)).sqrt()
}

fn rings(region: &Region, respect_holes: bool) -> Vec<&Ring> {
    let mut rings = vec![&region.outer];
    if respect_holes {
        rings.extend(region.holes.iter());
    }
    rings
}

pub(crate) fn regions_collide_with_checkpoint<E>(
    a: &Region,
    b: &Region,
    spacing: f64,
    respect_holes: bool,
    checkpoint: &mut impl FnMut() -> Result<(), E>,
) -> Result<bool, E> {
    let ar = rings(a, respect_holes);
    let br = rings(b, respect_holes);
    let mut boundaries_touch = false;
    let reach = spacing.max(EPS);
    for ra in &ar {
        for rb in &br {
            for (a0, a1) in ra.iter().zip(ra.iter().cycle().skip(1)).take(ra.len()) {
                for (b0, b1) in rb.iter().zip(rb.iter().cycle().skip(1)).take(rb.len()) {
                    checkpoint()?;
                    if a0.x.min(a1.x) > b0.x.max(b1.x) + reach
                        || b0.x.min(b1.x) > a0.x.max(a1.x) + reach
                        || a0.y.min(a1.y) > b0.y.max(b1.y) + reach
                        || b0.y.min(b1.y) > a0.y.max(a1.y) + reach
                    {
                        continue;
                    }
                    if proper_intersection(*a0, *a1, *b0, *b1) {
                        return Ok(true);
                    }
                    if !boundaries_touch {
                        boundaries_touch = point_on_segment(*a0, *b0, *b1)
                            || point_on_segment(*a1, *b0, *b1)
                            || point_on_segment(*b0, *a0, *a1)
                            || point_on_segment(*b1, *a0, *a1);
                    }
                    if spacing > EPS {
                        let d = segment_distance(*a0, *a1, *b0)
                            .min(segment_distance(*a0, *a1, *b1))
                            .min(segment_distance(*b0, *b1, *a0))
                            .min(segment_distance(*b0, *b1, *a1));
                        if d < spacing - EPS {
                            return Ok(true);
                        }
                    }
                }
            }
        }
    }
    // Coincident contours can have no proper crossings or interior vertices.
    // Boundary contact alone is legal, so check for shared material area.
    if boundaries_touch {
        checkpoint()?;
        let overlap = material_polygon(a, respect_holes)
            .intersection(&material_polygon(b, respect_holes))
            .unsigned_area();
        checkpoint()?;
        return Ok(overlap > OVERLAP_AREA_EPS);
    }
    Ok(a.outer
        .iter()
        .any(|p| point_in_material(*p, b, respect_holes))
        || b.outer
            .iter()
            .any(|p| point_in_material(*p, a, respect_holes)))
}

pub fn self_intersects(ring: &[Point]) -> bool {
    self_intersects_with_checkpoint(ring, &mut || Ok::<_, std::convert::Infallible>(()))
        .expect("infallible topology scan")
}

pub(crate) fn self_intersects_with_checkpoint<E>(
    ring: &[Point],
    checkpoint: &mut impl FnMut() -> Result<(), E>,
) -> Result<bool, E> {
    let n = ring.len();
    for i in 0..n {
        for j in i + 1..n {
            if j == i || j == (i + 1) % n || i == (j + 1) % n {
                continue;
            }
            checkpoint()?;
            if proper_intersection(ring[i], ring[(i + 1) % n], ring[j], ring[(j + 1) % n]) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod collision_tests {
    use super::*;
    use crate::dto::GeometryAuthority;

    #[test]
    fn coincident_triangles_overlap_but_shared_edge_alone_requires_positive_spacing() {
        let triangle = |points: [(f64, f64); 3]| Region {
            outer: points.into_iter().map(|(x, y)| Point { x, y }).collect(),
            holes: vec![],
            authority: GeometryAuthority::ExactPolygon,
        };
        let a = triangle([(0., 0.), (9., 16.), (-9., 16.)]);
        let mut same = a.clone();
        same.outer.rotate_left(1);
        let adjacent = triangle([(-9., 16.), (9., 16.), (0., 32.)]);
        let collides = |b, spacing| {
            regions_collide_with_checkpoint(&a, b, spacing, true, &mut || Ok::<_, ()>(())).unwrap()
        };
        assert!(collides(&same, 0.));
        assert!(!collides(&adjacent, 0.));
        assert!(collides(&adjacent, 1.));
    }
}
