//! Bounded host capture helpers; never alter source artwork or infer waste.
use crate::{dto::*, geom, service::NestError};

const MAX_COMPARISONS: usize = 8_000_000;

pub struct CaptureWork<'a> {
    comparisons: usize,
    checkpoint: &'a dyn Fn() -> Result<(), NestError>,
}

impl<'a> CaptureWork<'a> {
    pub fn new(checkpoint: &'a dyn Fn() -> Result<(), NestError>) -> Self {
        Self {
            comparisons: 0,
            checkpoint,
        }
    }
    fn step(&mut self) -> Result<(), NestError> {
        self.comparisons += 1;
        if self.comparisons > MAX_COMPARISONS {
            return Err(NestError::InvalidInput(
                "Rigid containment exceeds its comparison budget; disable Keep internal objects together for this selection".into(),
            ));
        }
        if self.comparisons % 128 == 0 {
            (self.checkpoint)()?;
        }
        Ok(())
    }
}

/// A source boundary with a proved chord error, rather than a display tessellation.
pub struct OuterEnvelope {
    ring: Ring,
    error: f64,
    bounds: [f64; 4],
}
impl OuterEnvelope {
    pub fn from_region(
        region: &Region,
        checkpoint: &dyn Fn() -> Result<(), NestError>,
    ) -> Result<Self, NestError> {
        checkpoint()?;
        let (ring, error) = match &region.authority {
            GeometryAuthority::ExactPolygon => (region.outer.clone(), 0.),
            GeometryAuthority::AnalyticProxy {
                shape: AnalyticShape::BezierRegion { outer, .. },
                max_error_mm,
                ..
            } => {
                let error = max_error_mm * 0.25;
                (
                    crate::analytic::flatten_contour(outer, error, checkpoint)?,
                    error,
                )
            }
            GeometryAuthority::AnalyticProxy { max_error_mm, .. } => {
                (region.outer.clone(), *max_error_mm)
            }
        };
        let bounds = ring_bounds(&ring);
        Ok(Self {
            ring,
            error,
            bounds,
        })
    }
    /// The whole child proxy must be inside the native outer contour with clearance
    /// greater than the proved source/chord error. Parent holes do not imply waste.
    pub fn encloses(&self, child: &Region, work: &mut CaptureWork<'_>) -> Result<bool, NestError> {
        work.step()?;
        if !strict_bounds(self.bounds, ring_bounds(&child.outer), self.error) {
            return Ok(false);
        }
        ring_inside(&self.ring, &child.outer, self.error, work)
    }
}

fn ring_bounds(ring: &[Point]) -> [f64; 4] {
    ring.iter().fold(
        [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ],
        |b, p| [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)],
    )
}
fn strict_bounds(a: [f64; 4], b: [f64; 4], error: f64) -> bool {
    b[0] > a[0] + error && b[1] > a[1] + error && b[2] < a[2] - error && b[3] < a[3] - error
}
fn ring_inside(
    parent: &[Point],
    child: &[Point],
    error: f64,
    work: &mut CaptureWork<'_>,
) -> Result<bool, NestError> {
    if parent.is_empty() || child.is_empty() || !geom::point_in_ring(child[0], parent) {
        return Ok(false);
    }
    for (a, b) in parent
        .iter()
        .zip(parent.iter().cycle().skip(1))
        .take(parent.len())
    {
        for (c, d) in child
            .iter()
            .zip(child.iter().cycle().skip(1))
            .take(child.len())
        {
            work.step()?;
            let distance = geom::segment_distance(*a, *b, *c)
                .min(geom::segment_distance(*a, *b, *d))
                .min(geom::segment_distance(*c, *d, *a))
                .min(geom::segment_distance(*c, *d, *b));
            if geom::proper_intersection(*a, *b, *c, *d) || distance <= error + geom::EPS {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Whether `outer` supplies all of `region`'s collision coverage: the region
/// lies strictly inside the outer ring and no hole of `outer` meets it.
fn covers(outer: &Region, region: &Region, work: &mut CaptureWork<'_>) -> Result<bool, NestError> {
    if !ring_inside(&outer.outer, &region.outer, 0., work)? {
        return Ok(false);
    }
    for hole in &outer.holes {
        if geom::ring_boundaries_touch_or_cross_with(hole, &region.outer, &mut || work.step())?
            || geom::point_in_material(hole[0], region, true)
            || geom::point_in_ring(region.outer[0], hole)
        {
            return Ok(false);
        }
        for child_hole in &region.holes {
            if geom::ring_boundaries_touch_or_cross_with(hole, child_hole, &mut || work.step())? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Keep the clearance that no single material region of the same rigid unit
/// already covers. Material is never changed or removed.
pub fn uncovered_clearance(
    material: &[Region],
    clearance: Vec<Region>,
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<Vec<Region>, NestError> {
    crate::service::validate_rigid_regions(&clearance, checkpoint)?;
    let mut work = CaptureWork::new(checkpoint);
    let mut kept = Vec::new();
    for region in clearance {
        let mut covered = false;
        for outer in material {
            work.step()?;
            if strict_bounds(ring_bounds(&outer.outer), ring_bounds(&region.outer), 0.)
                && covers(outer, &region, &mut work)?
            {
                covered = true;
                break;
            }
        }
        if !covered {
            kept.push(region);
        }
    }
    Ok(kept)
}

/// Remove only collision coverage already entirely supplied by another region of
/// this same rigid unit. Every region is validated first; all source members survive.
pub fn remove_covered_regions(
    regions: &mut Vec<Region>,
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<(), NestError> {
    crate::service::validate_rigid_regions(regions, checkpoint)?;
    let mut work = CaptureWork::new(checkpoint);
    let mut covered = vec![false; regions.len()];
    for (child, region) in regions.iter().enumerate() {
        for (parent, outer) in regions.iter().enumerate() {
            work.step()?;
            if child == parent
                || !strict_bounds(ring_bounds(&outer.outer), ring_bounds(&region.outer), 0.)
            {
                continue;
            }
            let contains = covers(outer, region, &mut work)?;
            if contains {
                covered[child] = true;
                break;
            }
        }
    }
    let mut index = 0;
    regions.retain(|_| {
        let keep = !covered[index];
        index += 1;
        keep
    });
    Ok(())
}

/// Decide before inferring ownership whether the unchanged material union is
/// representable by the existing non-overlapping rigid-region contract.
pub fn compatible_regions(
    parent: &[Region],
    child: &[Region],
    checkpoint: &dyn Fn() -> Result<(), NestError>,
) -> Result<bool, NestError> {
    let mut regions = parent.to_vec();
    regions.extend_from_slice(child);
    remove_covered_regions(&mut regions, checkpoint)?;
    let mut work = CaptureWork::new(checkpoint);
    for (index, region) in regions.iter().enumerate() {
        for other in &regions[..index] {
            if geom::regions_collide_with_checkpoint(region, other, 0., true, &mut || work.step())?
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(x: f64, y: f64, w: f64, h: f64) -> Region {
        Region {
            outer: vec![
                Point { x, y },
                Point { x: x + w, y },
                Point { x: x + w, y: y + h },
                Point { x, y: y + h },
            ],
            holes: vec![],
            authority: GeometryAuthority::ExactPolygon,
        }
    }
    #[test]
    fn covered_material_is_removed_but_holes_and_islands_are_not() {
        let outer = rect(0., 0., 20., 20.);
        let inner = rect(4., 4., 5., 5.);
        let mut regions = vec![inner.clone(), outer.clone()];
        remove_covered_regions(&mut regions, &|| Ok(())).unwrap();
        assert_eq!(regions, vec![outer.clone()]);
        let mut ring = outer;
        ring.holes.push(rect(3., 3., 12., 12.).outer);
        let mut regions = vec![ring.clone(), inner.clone()];
        remove_covered_regions(&mut regions, &|| Ok(())).unwrap();
        assert_eq!(regions, vec![ring, inner]);
    }
    #[test]
    fn invalid_covered_source_and_partial_overlap_are_never_hidden() {
        let mut invalid = rect(2., 2., 5., 5.);
        invalid.outer.swap(1, 2);
        assert!(
            remove_covered_regions(&mut vec![rect(0., 0., 20., 20.), invalid], &|| Ok(())).is_err()
        );
        let mut partial = vec![rect(0., 0., 10., 10.), rect(5., 5., 10., 10.)];
        let before = partial.clone();
        remove_covered_regions(&mut partial, &|| Ok(())).unwrap();
        assert_eq!(partial, before);
        assert!(remove_covered_regions(&mut partial, &|| Err(NestError::Cancelled)).is_err());
    }
    #[test]
    fn source_enclosure_rejects_touching_concave_bounds_and_chord_uncertainty() {
        let parent = OuterEnvelope::from_region(&rect(0., 0., 20., 20.), &|| Ok(())).unwrap();
        let check = || Ok(());
        let mut work = CaptureWork::new(&check);
        assert!(parent.encloses(&rect(2., 2., 4., 4.), &mut work).unwrap());
        assert!(!parent.encloses(&rect(0., 2., 4., 4.), &mut work).unwrap());
        let concave = Region {
            outer: vec![
                Point { x: 0., y: 0. },
                Point { x: 20., y: 0. },
                Point { x: 20., y: 5. },
                Point { x: 5., y: 5. },
                Point { x: 5., y: 20. },
                Point { x: 0., y: 20. },
            ],
            holes: vec![],
            authority: GeometryAuthority::ExactPolygon,
        };
        assert!(!OuterEnvelope::from_region(&concave, &check)
            .unwrap()
            .encloses(&rect(8., 8., 4., 4.), &mut work)
            .unwrap());
        let circle = crate::analytic::certified_proxy(
            AnalyticShape::Circle {
                center: Point { x: 0., y: 0. },
                radius_mm: 10.,
            },
            0.1,
            "circle",
        )
        .unwrap();
        let envelope = OuterEnvelope::from_region(&circle, &check).unwrap();
        assert!(envelope
            .encloses(&rect(-1., -1., 2., 2.), &mut work)
            .unwrap());
        assert!(!envelope
            .encloses(&rect(9.95, -0.01, 0.01, 0.02), &mut work)
            .unwrap());
    }
}
