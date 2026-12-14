// Test-only retained SparkLine algorithms before block292.
use super::super::*;
pub(super) fn clean_points(points: &[Point]) -> Result<Vec<Point>, String> {
    if points.len() < 2
        || points
            .iter()
            .any(|point| !point.x.is_finite() || !point.y.is_finite())
    {
        return Err("Line augmentation requires finite contour points".into());
    }
    let mut clean = Vec::with_capacity(points.len());
    for point in points {
        if clean
            .last()
            .is_none_or(|last: &Point| last.distance(*point) > 1e-12)
        {
            clean.push(*point);
        }
    }
    if clean.len() < 2
        || clean
            .windows(2)
            .any(|edge| edge[0].distance(edge[1]) <= 0.0)
    {
        return Err("Line contour contains no usable length".into());
    }
    Ok(clean)
}

pub fn project_manual_centers(
    points: &[Point],
    anchors: &[Point],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<Vec<f64>, String> {
    let points = clean_points(points)?;
    if points.first() != points.last() {
        return Err("Manual bridges require a closed Line contour".into());
    }
    if anchors.len() > MAX_BRIDGES as usize || !tolerance_mm.is_finite() || tolerance_mm < 0.0 {
        return Err("Invalid manual bridge projection limits".into());
    }
    let lengths: Vec<_> = points
        .windows(2)
        .map(|edge| edge[0].distance(edge[1]))
        .collect();
    let perimeter: f64 = lengths.iter().sum();
    let mut centers = Vec::with_capacity(anchors.len());
    for anchor in anchors {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        if !anchor.x.is_finite() || !anchor.y.is_finite() {
            return Err("Manual bridge anchors must be finite".into());
        }
        let mut offset = 0.0;
        let mut candidates = Vec::with_capacity(lengths.len());
        for (edge, length) in points.windows(2).zip(&lengths) {
            let delta = edge[1] - edge[0];
            let fraction = (((*anchor - edge[0]).dot(delta)) / length.powi(2)).clamp(0.0, 1.0);
            let projected = edge[0] + delta * fraction;
            candidates.push((
                anchor.distance(projected),
                (offset + fraction * length) % perimeter,
            ));
            offset += length;
        }
        let minimum = candidates
            .iter()
            .map(|candidate| candidate.0)
            .fold(f64::INFINITY, f64::min);
        if minimum > tolerance_mm {
            return Err("A manual bridge no longer lies on its contour".into());
        }
        let matching: Vec<_> = candidates
            .iter()
            .filter(|candidate| (candidate.0 - minimum).abs() <= 1e-9)
            .map(|candidate| candidate.1)
            .collect();
        let center = matching[0];
        if matching
            .iter()
            .any(|other| circular_distance(center, *other, perimeter) > 1e-8)
        {
            return Err("A manual bridge has an ambiguous contour position".into());
        }
        if !centers
            .iter()
            .any(|other| circular_distance(center, *other, perimeter) <= 1e-8)
        {
            centers.push(center);
        }
    }
    centers.sort_by(f64::total_cmp);
    Ok(centers)
}

pub fn classify_inner_contours(
    contours: &[Vec<Point>],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<Vec<bool>, String> {
    if !tolerance_mm.is_finite() || tolerance_mm <= 0.0 {
        return Err("Containment tolerance must be finite and positive".into());
    }
    let contours: Vec<Vec<Point>> = contours
        .iter()
        .map(|points| clean_points(points))
        .collect::<Result<_, _>>()?;
    if contours
        .iter()
        .any(|points| points.first() != points.last())
    {
        return Err("Inner-contour classification requires closed contours".into());
    }
    for left in 0..contours.len() {
        for right in left + 1..contours.len() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            for a in contours[left].windows(2) {
                for b in contours[right].windows(2) {
                    if segments_touch_or_cross(a[0], a[1], b[0], b[1], tolerance_mm) {
                        return Err(
                            "Touching or crossing contours make inner bridges ambiguous".into()
                        );
                    }
                }
            }
        }
    }
    Ok(contours
        .iter()
        .enumerate()
        .map(|(index, contour)| {
            contours
                .iter()
                .enumerate()
                .any(|(other, outer)| other != index && point_inside(contour[0], outer))
        })
        .collect())
}

fn point_inside(point: Point, polygon: &[Point]) -> bool {
    let mut inside = false;
    for edge in polygon.windows(2) {
        if (edge[0].y > point.y) != (edge[1].y > point.y)
            && point.x
                < (edge[1].x - edge[0].x) * (point.y - edge[0].y) / (edge[1].y - edge[0].y)
                    + edge[0].x
        {
            inside = !inside;
        }
    }
    inside
}
