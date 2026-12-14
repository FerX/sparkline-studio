//! Validated, display-only triangulation for reviewed Box material regions.
//!
//! This module never changes manufacturing contours. It refuses malformed or
//! over-budget topology before asking the pinned triangulator for indices, then
//! independently verifies the returned material mesh.

use sparkline_box_design::CancellationToken;

const GEOMETRY_EPS: f64 = 1e-9;
const AREA_RELATIVE_TOLERANCE: f64 = 1e-9;

struct MaterialRegion<'a> {
    outer: &'a [[f64; 2]],
    holes: &'a [Vec<[f64; 2]>],
    area: f64,
}

struct ValidationBudget<'a> {
    used: usize,
    max: usize,
    cancel: &'a CancellationToken,
}

impl ValidationBudget<'_> {
    fn spend(&mut self) -> Result<(), String> {
        self.used = self
            .used
            .checked_add(1)
            .ok_or("Material membership comparison overflow")?;
        if self.used > self.max {
            return Err("Material membership validation exceeds its resource limit".into());
        }
        if self.used.is_multiple_of(256) {
            check_cancel(self.cancel)?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct MaterialMeshLimits {
    pub max_rings: usize,
    pub max_vertices: usize,
    pub max_triangles: usize,
    pub max_boundary_candidates: usize,
    pub max_membership_candidates: usize,
    pub max_overlap_candidates: usize,
}

impl Default for MaterialMeshLimits {
    fn default() -> Self {
        Self {
            max_rings: 256,
            max_vertices: 8_192,
            max_triangles: 16_384,
            max_boundary_candidates: 2_000_000,
            max_membership_candidates: 2_000_000,
            max_overlap_candidates: 2_000_000,
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct PreparedMaterialMesh {
    vertices: Vec<[f64; 2]>,
    triangles: Vec<[usize; 3]>,
}

impl PreparedMaterialMesh {
    pub(crate) fn build(
        loops: &[Vec<[f64; 2]>],
        cancel: &CancellationToken,
    ) -> Result<Self, String> {
        Self::build_with_limits(loops, cancel, MaterialMeshLimits::default())
    }

    fn build_with_limits(
        loops: &[Vec<[f64; 2]>],
        cancel: &CancellationToken,
        limits: MaterialMeshLimits,
    ) -> Result<Self, String> {
        check_cancel(cancel)?;
        if loops.is_empty() || loops.len() > limits.max_rings {
            return Err(format!(
                "Material surface requires 1..={} contour rings",
                limits.max_rings
            ));
        }
        let mut rings = loops
            .iter()
            .map(|ring| normalize_ring(ring))
            .collect::<Result<Vec<_>, _>>()?;
        let vertex_count = rings.iter().map(Vec::len).sum::<usize>();
        if vertex_count > limits.max_vertices {
            return Err(format!(
                "Material surface exceeds the {}-vertex display limit",
                limits.max_vertices
            ));
        }
        validate_boundaries(&rings, cancel, limits.max_boundary_candidates)?;

        let outer_index = rings
            .iter()
            .enumerate()
            .max_by(|(_, left), (_, right)| {
                signed_area(left).abs().total_cmp(&signed_area(right).abs())
            })
            .map(|(index, _)| index)
            .ok_or("Material surface has no outer contour")?;
        let outer = rings.remove(outer_index);
        let holes = order_and_validate_holes(&outer, rings, cancel)?;
        let material_area = signed_area(&outer).abs()
            - holes
                .iter()
                .map(|hole| signed_area(hole).abs())
                .sum::<f64>();
        if !(material_area.is_finite() && material_area > GEOMETRY_EPS) {
            return Err("Material surface has no positive area".into());
        }

        let mut vertices = Vec::with_capacity(vertex_count);
        vertices.extend_from_slice(&outer);
        let mut hole_indices = Vec::with_capacity(holes.len());
        for hole in &holes {
            hole_indices.push(vertices.len());
            vertices.extend_from_slice(hole);
        }
        let flat = vertices
            .iter()
            .flat_map(|point| point.iter().copied())
            .collect::<Vec<_>>();
        check_cancel(cancel)?;
        let indices = earcutr::earcut(&flat, &hole_indices, 2)
            .map_err(|error| format!("Material surface triangulation failed: {error}"))?;
        if indices.len() % 3 != 0 || indices.len() / 3 > limits.max_triangles {
            return Err(format!(
                "Material surface exceeds the {}-triangle display limit",
                limits.max_triangles
            ));
        }
        // Ear clipping emits a face without area when three boundary corners
        // lie on one line, as the corners of a row of openings turned with a
        // tilted floor do. Such a face covers nothing: leave it out, and the
        // area, membership and overlap checks below still judge the rest.
        let extent = bounding_extent(&vertices);
        let area_epsilon = (extent * extent * 1e-14).max(1e-12);
        let triangles = indices
            .chunks_exact(3)
            .map(|triangle| [triangle[0], triangle[1], triangle[2]])
            .filter(|triangle| {
                triangle.iter().any(|index| *index >= vertices.len())
                    || triangle[0] == triangle[1]
                    || triangle[1] == triangle[2]
                    || triangle[2] == triangle[0]
                    || orient(
                        vertices[triangle[0]],
                        vertices[triangle[1]],
                        vertices[triangle[2]],
                    )
                    .abs()
                        / 2.0
                        > area_epsilon
            })
            .collect::<Vec<_>>();
        validate_mesh(
            &vertices,
            &triangles,
            MaterialRegion {
                outer: &outer,
                holes: &holes,
                area: material_area,
            },
            cancel,
            limits.max_membership_candidates,
            limits.max_overlap_candidates,
        )?;
        Ok(Self {
            vertices,
            triangles,
        })
    }

    pub(crate) fn triangles(&self) -> impl Iterator<Item = [[f64; 2]; 3]> + '_ {
        self.triangles.iter().map(|triangle| {
            [
                self.vertices[triangle[0]],
                self.vertices[triangle[1]],
                self.vertices[triangle[2]],
            ]
        })
    }
}

fn check_cancel(cancel: &CancellationToken) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err("Material surface generation cancelled".into())
    } else {
        Ok(())
    }
}

fn normalize_ring(source: &[[f64; 2]]) -> Result<Vec<[f64; 2]>, String> {
    let mut ring = source.to_vec();
    if ring.len() > 1 && points_equal(ring[0], *ring.last().unwrap()) {
        ring.pop();
    }
    if ring.len() < 3 || !ring.iter().flatten().all(|value| value.is_finite()) {
        return Err("Material contour is finite and requires at least three vertices".into());
    }
    for index in 0..ring.len() {
        let next = (index + 1) % ring.len();
        if points_equal(ring[index], ring[next]) {
            return Err("Material contour contains a zero-length edge".into());
        }
        if ring[index + 1..]
            .iter()
            .enumerate()
            .any(|(offset, point)| offset + index + 1 != next && points_equal(ring[index], *point))
        {
            return Err("Material contour repeats a non-adjacent vertex".into());
        }
    }
    if signed_area(&ring).abs() <= GEOMETRY_EPS {
        return Err("Material contour has zero area".into());
    }
    Ok(ring)
}

#[derive(Clone, Copy)]
struct Segment {
    ring: usize,
    edge: usize,
    ring_len: usize,
    a: [f64; 2],
    b: [f64; 2],
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

fn validate_boundaries(
    rings: &[Vec<[f64; 2]>],
    cancel: &CancellationToken,
    max_candidates: usize,
) -> Result<(), String> {
    let mut segments = rings
        .iter()
        .enumerate()
        .flat_map(|(ring, points)| {
            (0..points.len()).map(move |edge| {
                let a = points[edge];
                let b = points[(edge + 1) % points.len()];
                Segment {
                    ring,
                    edge,
                    ring_len: points.len(),
                    a,
                    b,
                    min_x: a[0].min(b[0]),
                    max_x: a[0].max(b[0]),
                    min_y: a[1].min(b[1]),
                    max_y: a[1].max(b[1]),
                }
            })
        })
        .collect::<Vec<_>>();
    segments.sort_by(|left, right| left.min_x.total_cmp(&right.min_x));
    let mut candidates = 0usize;
    for left_index in 0..segments.len() {
        check_cancel(cancel)?;
        let left = segments[left_index];
        for right in &segments[left_index + 1..] {
            if right.min_x > left.max_x + GEOMETRY_EPS {
                break;
            }
            if right.max_y + GEOMETRY_EPS < left.min_y || right.min_y > left.max_y + GEOMETRY_EPS {
                continue;
            }
            if adjacent_edges(left, *right) {
                if adjacent_edges_overlap(left, *right) {
                    return Err("A material contour folds back over an adjacent edge".into());
                }
                continue;
            }
            candidates = candidates
                .checked_add(1)
                .ok_or("Material boundary comparison overflow")?;
            if candidates > max_candidates {
                return Err("Material boundary validation exceeds its resource limit".into());
            }
            if segments_intersect(left.a, left.b, right.a, right.b) {
                return Err("Material contours touch or intersect".into());
            }
        }
    }
    Ok(())
}

fn adjacent_edges(left: Segment, right: Segment) -> bool {
    left.ring == right.ring
        && (left.edge == right.edge
            || (left.edge + 1) % left.ring_len == right.edge
            || (right.edge + 1) % right.ring_len == left.edge)
}

fn adjacent_edges_overlap(left: Segment, right: Segment) -> bool {
    let shared = [left.a, left.b].into_iter().find(|left_point| {
        [right.a, right.b]
            .into_iter()
            .any(|right_point| points_equal(*left_point, right_point))
    });
    let Some(shared) = shared else {
        return true;
    };
    let left_other = if points_equal(left.a, shared) {
        left.b
    } else {
        left.a
    };
    let right_other = if points_equal(right.a, shared) {
        right.b
    } else {
        right.a
    };
    point_on_segment(left_other, shared, right_other)
        || point_on_segment(right_other, shared, left_other)
}

fn order_and_validate_holes(
    outer: &[[f64; 2]],
    mut holes: Vec<Vec<[f64; 2]>>,
    cancel: &CancellationToken,
) -> Result<Vec<Vec<[f64; 2]>>, String> {
    for (index, hole) in holes.iter().enumerate() {
        check_cancel(cancel)?;
        if point_location(hole[0], outer) != PointLocation::Inside {
            return Err("A material hole is not strictly inside its outer contour".into());
        }
        for other in holes.iter().skip(index + 1) {
            let a_in_b = point_location(hole[0], other);
            let b_in_a = point_location(other[0], hole);
            if a_in_b != PointLocation::Outside || b_in_a != PointLocation::Outside {
                return Err("Nested or overlapping material holes are unsupported".into());
            }
        }
    }
    // Stable ordering makes the cached mesh deterministic for an unchanged generation.
    holes.sort_by(|left, right| {
        left[0][0]
            .total_cmp(&right[0][0])
            .then_with(|| left[0][1].total_cmp(&right[0][1]))
    });
    Ok(holes)
}

fn validate_mesh(
    vertices: &[[f64; 2]],
    triangles: &[[usize; 3]],
    region: MaterialRegion<'_>,
    cancel: &CancellationToken,
    max_membership_candidates: usize,
    max_overlap_candidates: usize,
) -> Result<(), String> {
    if triangles.is_empty() {
        return Err("Material triangulation returned no faces".into());
    }
    let extent = bounding_extent(vertices);
    let area_epsilon = (extent * extent * 1e-14).max(1e-12);
    let mut triangle_area = 0.0;
    let mut membership_budget = ValidationBudget {
        used: 0,
        max: max_membership_candidates,
        cancel,
    };
    for triangle in triangles {
        check_cancel(cancel)?;
        if triangle.iter().any(|index| *index >= vertices.len())
            || triangle[0] == triangle[1]
            || triangle[1] == triangle[2]
            || triangle[2] == triangle[0]
        {
            return Err("Material triangulation returned invalid indices".into());
        }
        let points = [
            vertices[triangle[0]],
            vertices[triangle[1]],
            vertices[triangle[2]],
        ];
        let area = orient(points[0], points[1], points[2]).abs() / 2.0;
        if area <= area_epsilon {
            return Err("Material triangulation returned a degenerate face".into());
        }
        triangle_area += area;
        if !inside_material_checked(
            average3(points),
            region.outer,
            region.holes,
            &mut membership_budget,
        )? {
            return Err("Material triangulation crossed a contour boundary".into());
        }
    }
    validate_triangle_membership(
        vertices,
        triangles,
        region.outer,
        region.holes,
        &mut membership_budget,
    )?;
    let tolerance = (region.area * AREA_RELATIVE_TOLERANCE).max(area_epsilon * 8.0);
    if (triangle_area - region.area).abs() > tolerance {
        return Err(format!(
            "Material triangulation area differs by {:.9} mm²",
            (triangle_area - region.area).abs()
        ));
    }
    validate_triangle_nonoverlap(vertices, triangles, cancel, max_overlap_candidates)
}

fn validate_triangle_membership(
    vertices: &[[f64; 2]],
    triangles: &[[usize; 3]],
    outer: &[[f64; 2]],
    holes: &[Vec<[f64; 2]>],
    budget: &mut ValidationBudget<'_>,
) -> Result<(), String> {
    let rings = std::iter::once(outer)
        .chain(holes.iter().map(Vec::as_slice))
        .collect::<Vec<_>>();
    for triangle in triangles {
        check_cancel(budget.cancel)?;
        for triangle_edge in 0..3 {
            let a = vertices[triangle[triangle_edge]];
            let b = vertices[triangle[(triangle_edge + 1) % 3]];
            let edge_min_x = a[0].min(b[0]);
            let edge_max_x = a[0].max(b[0]);
            let edge_min_y = a[1].min(b[1]);
            let edge_max_y = a[1].max(b[1]);
            for ring in &rings {
                for boundary_edge in 0..ring.len() {
                    let c = ring[boundary_edge];
                    let d = ring[(boundary_edge + 1) % ring.len()];
                    if c[0].max(d[0]) + GEOMETRY_EPS < edge_min_x
                        || c[0].min(d[0]) > edge_max_x + GEOMETRY_EPS
                        || c[1].max(d[1]) + GEOMETRY_EPS < edge_min_y
                        || c[1].min(d[1]) > edge_max_y + GEOMETRY_EPS
                    {
                        continue;
                    }
                    budget.spend()?;
                    if proper_segment_intersection(a, b, c, d) {
                        return Err("Material triangulation crosses a contour boundary".into());
                    }
                }
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct TriangleBounds {
    index: usize,
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

fn validate_triangle_nonoverlap(
    vertices: &[[f64; 2]],
    triangles: &[[usize; 3]],
    cancel: &CancellationToken,
    max_candidates: usize,
) -> Result<(), String> {
    let mut bounds = triangles
        .iter()
        .enumerate()
        .map(|(index, triangle)| {
            let points = [
                vertices[triangle[0]],
                vertices[triangle[1]],
                vertices[triangle[2]],
            ];
            TriangleBounds {
                index,
                min_x: points
                    .iter()
                    .map(|point| point[0])
                    .fold(f64::INFINITY, f64::min),
                max_x: points
                    .iter()
                    .map(|point| point[0])
                    .fold(f64::NEG_INFINITY, f64::max),
                min_y: points
                    .iter()
                    .map(|point| point[1])
                    .fold(f64::INFINITY, f64::min),
                max_y: points
                    .iter()
                    .map(|point| point[1])
                    .fold(f64::NEG_INFINITY, f64::max),
            }
        })
        .collect::<Vec<_>>();
    bounds.sort_by(|left, right| left.min_x.total_cmp(&right.min_x));
    let mut candidates = 0usize;
    for left_index in 0..bounds.len() {
        check_cancel(cancel)?;
        let left = bounds[left_index];
        for right in &bounds[left_index + 1..] {
            if right.min_x >= left.max_x - GEOMETRY_EPS {
                break;
            }
            if right.max_y <= left.min_y + GEOMETRY_EPS || right.min_y >= left.max_y - GEOMETRY_EPS
            {
                continue;
            }
            candidates += 1;
            if candidates > max_candidates {
                return Err(
                    "Material triangle overlap validation exceeds its resource limit".into(),
                );
            }
            if triangles_overlap(triangles[left.index], triangles[right.index], vertices) {
                return Err("Material triangulation contains overlapping faces".into());
            }
        }
    }
    Ok(())
}

fn triangles_overlap(left: [usize; 3], right: [usize; 3], vertices: &[[f64; 2]]) -> bool {
    let a = [vertices[left[0]], vertices[left[1]], vertices[left[2]]];
    let b = [vertices[right[0]], vertices[right[1]], vertices[right[2]]];
    for left_edge in 0..3 {
        for right_edge in 0..3 {
            if proper_segment_intersection(
                a[left_edge],
                a[(left_edge + 1) % 3],
                b[right_edge],
                b[(right_edge + 1) % 3],
            ) {
                return true;
            }
        }
    }
    a.iter().any(|point| strict_point_in_triangle(*point, b))
        || b.iter().any(|point| strict_point_in_triangle(*point, a))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PointLocation {
    Outside,
    Boundary,
    Inside,
}

fn point_location(point: [f64; 2], ring: &[[f64; 2]]) -> PointLocation {
    let mut inside = false;
    for index in 0..ring.len() {
        let a = ring[index];
        let b = ring[(index + 1) % ring.len()];
        if point_on_segment(point, a, b) {
            return PointLocation::Boundary;
        }
        if (a[1] > point[1]) != (b[1] > point[1]) {
            let cross_x = (b[0] - a[0]) * (point[1] - a[1]) / (b[1] - a[1]) + a[0];
            if point[0] < cross_x {
                inside = !inside;
            }
        }
    }
    if inside {
        PointLocation::Inside
    } else {
        PointLocation::Outside
    }
}

fn inside_material_checked(
    point: [f64; 2],
    outer: &[[f64; 2]],
    holes: &[Vec<[f64; 2]>],
    budget: &mut ValidationBudget<'_>,
) -> Result<bool, String> {
    if point_location_checked(point, outer, budget)? == PointLocation::Outside {
        return Ok(false);
    }
    for hole in holes {
        if point_location_checked(point, hole, budget)? == PointLocation::Inside {
            return Ok(false);
        }
    }
    Ok(true)
}

fn point_location_checked(
    point: [f64; 2],
    ring: &[[f64; 2]],
    budget: &mut ValidationBudget<'_>,
) -> Result<PointLocation, String> {
    let mut inside = false;
    for index in 0..ring.len() {
        let a = ring[index];
        let b = ring[(index + 1) % ring.len()];
        // Neither boundary membership nor ray crossing can involve an edge
        // outside this conservative Y slab. Preserve the exact predicates below.
        if point[1] < a[1].min(b[1]) - GEOMETRY_EPS || point[1] > a[1].max(b[1]) + GEOMETRY_EPS {
            continue;
        }
        budget.spend()?;
        if point_on_segment(point, a, b) {
            return Ok(PointLocation::Boundary);
        }
        if (a[1] > point[1]) != (b[1] > point[1]) {
            let cross_x = (b[0] - a[0]) * (point[1] - a[1]) / (b[1] - a[1]) + a[0];
            if point[0] < cross_x {
                inside = !inside;
            }
        }
    }
    Ok(if inside {
        PointLocation::Inside
    } else {
        PointLocation::Outside
    })
}

fn segments_intersect(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    proper_segment_intersection(a, b, c, d)
        || point_on_segment(a, c, d)
        || point_on_segment(b, c, d)
        || point_on_segment(c, a, b)
        || point_on_segment(d, a, b)
}

fn proper_segment_intersection(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let ab_c = orient(a, b, c);
    let ab_d = orient(a, b, d);
    let cd_a = orient(c, d, a);
    let cd_b = orient(c, d, b);
    ab_c * ab_d < -GEOMETRY_EPS && cd_a * cd_b < -GEOMETRY_EPS
}

fn point_on_segment(point: [f64; 2], a: [f64; 2], b: [f64; 2]) -> bool {
    orient(a, b, point).abs() <= GEOMETRY_EPS
        && point[0] >= a[0].min(b[0]) - GEOMETRY_EPS
        && point[0] <= a[0].max(b[0]) + GEOMETRY_EPS
        && point[1] >= a[1].min(b[1]) - GEOMETRY_EPS
        && point[1] <= a[1].max(b[1]) + GEOMETRY_EPS
}

fn strict_point_in_triangle(point: [f64; 2], triangle: [[f64; 2]; 3]) -> bool {
    let signs = [
        orient(triangle[0], triangle[1], point),
        orient(triangle[1], triangle[2], point),
        orient(triangle[2], triangle[0], point),
    ];
    signs.iter().all(|value| *value > GEOMETRY_EPS)
        || signs.iter().all(|value| *value < -GEOMETRY_EPS)
}

fn orient(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

fn signed_area(ring: &[[f64; 2]]) -> f64 {
    ring.iter()
        .zip(ring.iter().cycle().skip(1))
        .map(|(a, b)| a[0] * b[1] - b[0] * a[1])
        .sum::<f64>()
        / 2.0
}

fn points_equal(a: [f64; 2], b: [f64; 2]) -> bool {
    (a[0] - b[0]).abs() <= GEOMETRY_EPS && (a[1] - b[1]).abs() <= GEOMETRY_EPS
}

fn average3(points: [[f64; 2]; 3]) -> [f64; 2] {
    [
        (points[0][0] + points[1][0] + points[2][0]) / 3.0,
        (points[0][1] + points[1][1] + points[2][1]) / 3.0,
    ]
}

fn bounding_extent(vertices: &[[f64; 2]]) -> f64 {
    let min_x = vertices
        .iter()
        .map(|point| point[0])
        .fold(f64::INFINITY, f64::min);
    let max_x = vertices
        .iter()
        .map(|point| point[0])
        .fold(f64::NEG_INFINITY, f64::max);
    let min_y = vertices
        .iter()
        .map(|point| point[1])
        .fold(f64::INFINITY, f64::min);
    let max_y = vertices
        .iter()
        .map(|point| point[1])
        .fold(f64::NEG_INFINITY, f64::max);
    (max_x - min_x).max(max_y - min_y).max(1.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn membership_slab_matches_scalar_classifier_and_preserves_budget() {
        let ring = (0..1024)
            .map(|i| {
                let angle = i as f64 * std::f64::consts::TAU / 1024.0;
                [angle.cos() * 10.0, angle.sin() * 10.0]
            })
            .collect::<Vec<_>>();
        let cancel = CancellationToken::default();
        let mut budget = ValidationBudget {
            used: 0,
            max: 100_000,
            cancel: &cancel,
        };
        for x in -12..=12 {
            for y in -12..=12 {
                let point = [x as f64, y as f64];
                assert!(
                    point_location_checked(point, &ring, &mut budget).unwrap()
                        == point_location(point, &ring)
                );
            }
        }
        for point in &ring {
            assert!(
                point_location_checked(*point, &ring, &mut budget).unwrap()
                    == point_location(*point, &ring)
            );
        }
        assert!(budget.used < 20_000);
        let mut exhausted = ValidationBudget {
            used: 0,
            max: 0,
            cancel: &cancel,
        };
        assert!(point_location_checked([0.0, 0.0], &ring, &mut exhausted).is_err());
    }

    use super::*;

    fn open_square(size: f64) -> Vec<[f64; 2]> {
        vec![[0.0, 0.0], [size, 0.0], [size, size], [0.0, size]]
    }

    #[test]
    fn concave_material_is_triangulated_without_a_convex_fan() {
        let cancel = CancellationToken::new();
        let mesh = PreparedMaterialMesh::build(
            &[vec![
                [0.0, 0.0],
                [8.0, 0.0],
                [8.0, 3.0],
                [3.0, 3.0],
                [3.0, 8.0],
                [0.0, 8.0],
            ]],
            &cancel,
        )
        .unwrap();
        let area = mesh
            .triangles()
            .map(|triangle| orient(triangle[0], triangle[1], triangle[2]).abs() / 2.0)
            .sum::<f64>();
        assert!((area - 39.0).abs() < 1e-9);
        assert_eq!(mesh.triangles().count(), 4);
    }

    #[test]
    fn hole_remains_empty_and_area_is_verified() {
        let cancel = CancellationToken::new();
        let mesh = PreparedMaterialMesh::build(
            &[
                open_square(10.0),
                vec![[3.0, 3.0], [7.0, 3.0], [7.0, 7.0], [3.0, 7.0]],
            ],
            &cancel,
        )
        .unwrap();
        let area = mesh
            .triangles()
            .map(|triangle| orient(triangle[0], triangle[1], triangle[2]).abs() / 2.0)
            .sum::<f64>();
        assert!((area - 84.0).abs() < 1e-9);
        assert!(mesh
            .triangles()
            .all(|triangle| !strict_point_in_triangle([5.0, 5.0], triangle)));
    }

    #[test]
    fn touching_hole_is_refused_instead_of_repaired() {
        let cancel = CancellationToken::new();
        let error = PreparedMaterialMesh::build(
            &[
                open_square(10.0),
                vec![[0.0, 3.0], [4.0, 3.0], [4.0, 7.0], [0.0, 7.0]],
            ],
            &cancel,
        )
        .unwrap_err();
        assert!(error.contains("touch or intersect"));
    }

    #[test]
    fn cancellation_and_resource_limits_are_explicit() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(PreparedMaterialMesh::build(&[open_square(10.0)], &cancel)
            .unwrap_err()
            .contains("cancelled"));
        let cancel = CancellationToken::new();
        let limits = MaterialMeshLimits {
            max_vertices: 3,
            ..MaterialMeshLimits::default()
        };
        assert!(
            PreparedMaterialMesh::build_with_limits(&[open_square(10.0)], &cancel, limits)
                .unwrap_err()
                .contains("vertex display limit")
        );
    }

    #[test]
    fn self_intersection_and_overlapping_output_are_independently_rejected() {
        let cancel = CancellationToken::new();
        // The symmetric bow tie has zero signed area: admission must reject it
        // before attempting boundary intersection classification.
        let zero_area = PreparedMaterialMesh::build(
            &[vec![[0.0, 0.0], [6.0, 6.0], [0.0, 6.0], [6.0, 0.0]]],
            &cancel,
        )
        .unwrap_err();
        assert!(zero_area.contains("zero area"));
        // This asymmetric bow tie has nonzero signed area and therefore reaches
        // the independent self-intersection check.
        let error = PreparedMaterialMesh::build(
            &[vec![[0.0, 0.0], [6.0, 6.0], [0.0, 6.0], [8.0, 0.0]]],
            &cancel,
        )
        .unwrap_err();
        assert!(error.contains("touch or intersect"));

        let vertices = vec![
            [0.0, 0.0],
            [6.0, 0.0],
            [3.0, 6.0],
            [1.0, 1.0],
            [5.0, 1.0],
            [3.0, 5.0],
        ];
        let triangles = vec![[0, 1, 2], [3, 4, 5]];
        let error = validate_triangle_nonoverlap(
            &vertices,
            &triangles,
            &cancel,
            MaterialMeshLimits::default().max_overlap_candidates,
        )
        .unwrap_err();
        assert!(error.contains("overlapping faces"));
    }
}
