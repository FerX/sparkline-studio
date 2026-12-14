//! Validated immutable assembly-reference geometry prepared off the UI thread.
use crate::document::Geometry;
use sparkline_box_design::CancellationToken;

const MAX_CANDIDATES: usize = 65_536;
const MAX_WORK: usize = 2_000_000;

#[derive(Clone, Debug)]
pub(crate) struct PreparedPanelMarking {
    pub item_id: String,
    pub geometry: Geometry,
    pub origin: [f64; 2],
    pub size: [f64; 2],
    pub relocated: bool,
    pub kind: PreparedMarkingKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PreparedMarkingKind {
    AssemblyReference,
    Auxiliary,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct MarkPlacementSpec {
    pub margin_mm: f64,
    pub material_error_mm: f64,
    pub reference_height_mm: f64,
}

pub(crate) fn place_assembly_reference(
    item_id: String,
    geometry: Geometry,
    requested: [f64; 2],
    size: [f64; 2],
    material: &[Vec<[f64; 2]>],
    spec: MarkPlacementSpec,
    cancel: &CancellationToken,
) -> Result<PreparedPanelMarking, String> {
    if material.is_empty()
        || !size.iter().all(|v| v.is_finite() && *v > 0.0)
        || !requested.iter().all(|v| v.is_finite())
        || !spec.reference_height_mm.is_finite()
        || spec.reference_height_mm <= 0.0
        || !spec.margin_mm.is_finite()
        || spec.margin_mm < 0.0
        || !spec.material_error_mm.is_finite()
        || spec.material_error_mm < 0.0
    {
        return Err("Assembly-reference material, size or margin is invalid".into());
    }
    if cancel.is_cancelled() {
        return Err("Box generation cancelled".into());
    }
    let b = material_bounds(material)?;
    let guard = spec.margin_mm + spec.material_error_mm;
    let (xmin, ymin, xmax, ymax) = (
        b[0] + guard,
        b[1] + guard,
        b[2] - guard - size[0],
        b[3] - guard - size[1],
    );
    if xmin > xmax || ymin > ymax {
        return Err("Assembly reference is larger than the available material".into());
    }
    let preferred = [
        requested,
        [xmin, ymin],
        [xmax, ymin],
        [xmin, ymax],
        [xmax, ymax],
        [(xmin + xmax) * 0.5, (ymin + ymax) * 0.5],
    ];
    let step = (spec.reference_height_mm * 0.5).clamp(0.1, 2.0);
    let nx = (((xmax - xmin) / step).ceil() as usize).max(1);
    let ny = (((ymax - ymin) / step).ceil() as usize).max(1);
    let grid = (0..=ny).flat_map(|iy| {
        (0..=nx).map(move |ix| {
            [
                xmin + (xmax - xmin) * ix as f64 / nx as f64,
                ymin + (ymax - ymin) * iy as f64 / ny as f64,
            ]
        })
    });
    let (mut tested, mut work) = (0usize, 0usize);
    for candidate in preferred.into_iter().chain(grid) {
        tested += 1;
        if tested > MAX_CANDIDATES || work > MAX_WORK {
            return Err("Assembly-reference placement exceeds the bounded search budget".into());
        }
        if tested.is_multiple_of(64) && cancel.is_cancelled() {
            return Err("Box generation cancelled".into());
        }
        if envelope_fits(candidate, size, material, guard, cancel, &mut work)? {
            return Ok(PreparedPanelMarking {
                item_id,
                geometry,
                origin: candidate,
                size,
                relocated: candidate != requested,
                kind: PreparedMarkingKind::AssemblyReference,
            });
        }
    }
    Err("No safe assembly-reference position clears holes, joints and edge margin".into())
}

fn envelope_fits(
    origin: [f64; 2],
    size: [f64; 2],
    material: &[Vec<[f64; 2]>],
    margin: f64,
    cancel: &CancellationToken,
    work: &mut usize,
) -> Result<bool, String> {
    let c = [
        origin,
        [origin[0] + size[0], origin[1]],
        [origin[0] + size[0], origin[1] + size[1]],
        [origin[0], origin[1] + size[1]],
    ];
    for point in c {
        if !point_in_material(point, material, cancel, work)? {
            return Ok(false);
        }
    }
    let sides = [[c[0], c[1]], [c[1], c[2]], [c[2], c[3]], [c[3], c[0]]];
    for edge in material.iter().flat_map(|r| r.windows(2)) {
        spend(work, 5, cancel)?;
        if sides
            .iter()
            .any(|s| segment_pair_distance(s[0], s[1], edge[0], edge[1]) + 1e-9 < margin)
        {
            return Ok(false);
        }
        if inside_rect(edge[0], origin, size) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn spend(work: &mut usize, count: usize, cancel: &CancellationToken) -> Result<(), String> {
    let previous = *work;
    *work = work
        .checked_add(count)
        .ok_or("Assembly-reference work budget overflow")?;
    if *work > MAX_WORK {
        return Err("Assembly-reference containment exceeds its resource limit".into());
    }
    if previous / 256 != *work / 256 && cancel.is_cancelled() {
        return Err("Box generation cancelled".into());
    }
    Ok(())
}

fn point_in_material(
    p: [f64; 2],
    rings: &[Vec<[f64; 2]>],
    cancel: &CancellationToken,
    work: &mut usize,
) -> Result<bool, String> {
    let mut material = false;
    for ring in rings {
        let mut inside = false;
        for edge in ring.windows(2) {
            spend(work, 1, cancel)?;
            let (a, b) = (edge[0], edge[1]);
            inside ^= (a[1] > p[1]) != (b[1] > p[1])
                && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0];
        }
        material ^= inside;
    }
    Ok(material)
}
fn inside_rect(p: [f64; 2], o: [f64; 2], s: [f64; 2]) -> bool {
    p[0] > o[0] && p[0] < o[0] + s[0] && p[1] > o[1] && p[1] < o[1] + s[1]
}
fn point_segment_distance(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let d = [b[0] - a[0], b[1] - a[1]];
    let l = d[0] * d[0] + d[1] * d[1];
    let t = if l <= 1e-18 {
        0.0
    } else {
        (((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / l).clamp(0.0, 1.0)
    };
    ((p[0] - a[0] - t * d[0]).powi(2) + (p[1] - a[1] - t * d[1]).powi(2)).sqrt()
}
fn segment_pair_distance(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> f64 {
    if intersects(a, b, c, d) {
        0.0
    } else {
        point_segment_distance(a, c, d)
            .min(point_segment_distance(b, c, d))
            .min(point_segment_distance(c, a, b))
            .min(point_segment_distance(d, a, b))
    }
}
fn intersects(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let cross = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let (x, y, z, w) = (
        cross(a, b, c),
        cross(a, b, d),
        cross(c, d, a),
        cross(c, d, b),
    );
    ((x > 0.0 && y < 0.0) || (x < 0.0 && y > 0.0)) && ((z > 0.0 && w < 0.0) || (z < 0.0 && w > 0.0))
}
fn material_bounds(rings: &[Vec<[f64; 2]>]) -> Result<[f64; 4], String> {
    let mut b = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for p in rings.iter().flatten() {
        b[0] = b[0].min(p[0]);
        b[1] = b[1].min(p[1]);
        b[2] = b[2].max(p[0]);
        b[3] = b[3].max(p[1]);
    }
    b.iter()
        .all(|v| v.is_finite())
        .then_some(b)
        .ok_or_else(|| "Assembly-reference material is empty".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::Op;
    fn glyph() -> Geometry {
        Geometry::Path {
            ops: vec![Op::M([0.0, 0.0]), Op::C([0.0, 1.0], [1.0, 1.0], [1.0, 0.0])],
        }
    }
    #[test]
    fn hole_inside_envelope_forces_relocation() {
        let m = vec![
            vec![[0., 0.], [40., 0.], [40., 20.], [0., 20.], [0., 0.]],
            vec![[4., 4.], [5., 4.], [5., 5.], [4., 5.], [4., 4.]],
        ];
        let p = place_assembly_reference(
            "m".into(),
            glyph(),
            [2., 2.],
            [8., 8.],
            &m,
            MarkPlacementSpec {
                margin_mm: 1.0,
                material_error_mm: 0.05,
                reference_height_mm: 3.0,
            },
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(p.relocated);
        assert_eq!(p.geometry, glyph());
    }
    #[test]
    fn curved_glyph_retains_complete_bounds() {
        let m = vec![vec![[0., 0.], [12., 0.], [12., 12.], [0., 12.], [0., 0.]]];
        let p = place_assembly_reference(
            "m".into(),
            glyph(),
            [1.1, 1.1],
            [8., 8.],
            &m,
            MarkPlacementSpec {
                margin_mm: 1.0,
                material_error_mm: 0.05,
                reference_height_mm: 3.0,
            },
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(p.size, [8., 8.]);
    }
    #[test]
    fn large_panel_accepts_early_candidate_without_grid_allocation() {
        let m = vec![vec![
            [0., 0.],
            [100000., 0.],
            [100000., 100000.],
            [0., 100000.],
            [0., 0.],
        ]];
        let p = place_assembly_reference(
            "m".into(),
            glyph(),
            [10., 10.],
            [8., 8.],
            &m,
            MarkPlacementSpec {
                margin_mm: 1.0,
                material_error_mm: 0.05,
                reference_height_mm: 3.0,
            },
            &CancellationToken::new(),
        )
        .unwrap();
        assert!(!p.relocated);
    }
}
