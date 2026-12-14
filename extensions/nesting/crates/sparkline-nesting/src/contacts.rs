//! Bounded straight-edge contact estimates for search; never machining authority.
use crate::dto::*;
use crate::geom::{bounds, cross, transform_region, EPS};
use crate::service::NestError;
use std::collections::BTreeMap;

fn edges(regions: &[Region]) -> Vec<(Point, Point)> {
    regions
        .iter()
        .filter(|r| matches!(r.authority, GeometryAuthority::ExactPolygon))
        .flat_map(|r| std::iter::once(&r.outer).chain(r.holes.iter()))
        .flat_map(|ring| {
            ring.iter()
                .copied()
                .zip(ring.iter().copied().cycle().skip(1))
                .take(ring.len())
        })
        .collect()
}

/// Positive-length collinear union against existing exact polygon edges.
/// Analytic conservative proxies deliberately contribute no artificial edges.
pub(crate) fn gain(
    candidate: &[Region],
    occupied: &[Region],
    check: &dyn Fn() -> Result<(), NestError>,
) -> Result<f64, NestError> {
    let a = bounds(candidate);
    let prior: Vec<_> = occupied
        .iter()
        .flat_map(|region| {
            let region = std::slice::from_ref(region);
            let b = bounds(region);
            if a[2] + EPS < b[0] || b[2] + EPS < a[0] || a[3] + EPS < b[1] || b[3] + EPS < a[1] {
                Vec::new()
            } else {
                edges(region)
            }
        })
        .collect();
    let mut comparisons = 0usize;
    let mut total = 0.0;
    for (a, b) in edges(candidate) {
        check()?;
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let length = dx.hypot(dy);
        if length <= EPS {
            continue;
        }
        let mut intervals = Vec::new();
        for &(c, d) in &prior {
            comparisons += 1;
            if comparisons > 2_000_000 {
                return Err(NestError::InvalidInput(
                    "Common-line contact comparison limit exceeded".into(),
                ));
            }
            if comparisons % 128 == 0 {
                check()?;
            }
            if cross(a, b, c).abs() > EPS * length || cross(a, b, d).abs() > EPS * length {
                continue;
            }
            let t = |p: Point| ((p.x - a.x) * dx + (p.y - a.y) * dy) / length;
            let (u, v) = (t(c), t(d));
            let lo = u.min(v).max(0.0);
            let hi = u.max(v).min(length);
            if hi > lo + EPS {
                intervals.push((lo, hi));
            }
        }
        intervals.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut end = 0.0_f64;
        for (lo, hi) in intervals {
            total += (hi - lo.max(end)).max(0.0);
            end = end.max(hi);
        }
    }
    Ok(total)
}

pub(crate) fn outcome_length(
    request: &NestRequest,
    placements: &[Placement],
    check: &dyn Fn() -> Result<(), NestError>,
) -> Result<f64, NestError> {
    let mut sheets: BTreeMap<&str, Vec<Region>> = BTreeMap::new();
    let mut total = 0.0;
    for placement in placements {
        check()?;
        let piece = request
            .pieces
            .iter()
            .find(|piece| piece.piece_id == placement.piece_id)
            .ok_or_else(|| NestError::InvalidInput("Common-line piece is missing".into()))?;
        let pivot = piece.pivot_mm.unwrap_or(Point { x: 0.0, y: 0.0 });
        let regions: Vec<_> = piece
            .regions
            .iter()
            .map(|r| transform_region(r, pivot, placement.transform))
            .collect();
        let prior = sheets.entry(&placement.sheet_instance_id).or_default();
        total += gain(&regions, prior, check)?;
        prior.extend(regions);
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rect(x: f64) -> Region {
        Region {
            outer: vec![
                Point { x, y: 0.0 },
                Point {
                    x: x + 10.0,
                    y: 0.0,
                },
                Point {
                    x: x + 10.0,
                    y: 10.0,
                },
                Point { x, y: 10.0 },
            ],
            holes: vec![],
            authority: GeometryAuthority::ExactPolygon,
        }
    }
    #[test]
    fn adjacent_contact_is_ten_and_duplicate_prior_edges_do_not_double_it() {
        assert_eq!(gain(&[rect(10.0)], &[rect(0.0)], &|| Ok(())).unwrap(), 10.0);
        assert_eq!(
            gain(&[rect(10.0)], &[rect(0.0), rect(0.0)], &|| Ok(())).unwrap(),
            10.0
        );
        assert_eq!(gain(&[rect(10.01)], &[rect(0.0)], &|| Ok(())).unwrap(), 0.0);
    }
    #[test]
    fn cancellation_is_not_a_partial_estimate() {
        assert!(gain(&[rect(10.0)], &[rect(0.0)], &|| Err(NestError::Cancelled)).is_err());
    }
}
