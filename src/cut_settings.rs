//! Pure, deterministic augmentation of finalized Line contours.
//!
//! Source Béziers are never mutated here. Kerf remains the geometry service's
//! responsibility; this module subdivides an already finalized f64 polyline.

use kurbo::Point;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_BRIDGES: u32 = 100;
pub const MAX_AUGMENTED_SPANS: usize = 4_000_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct PerforationSettings {
    pub enabled: bool,
    pub cut_mm: f64,
    pub skip_mm: f64,
}

impl Default for PerforationSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            cut_mm: 0.1,
            skip_mm: 0.1,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum BridgeMode {
    #[default]
    Disabled,
    Automatic {
        count: u32,
        skip_inner: bool,
    },
    Manual,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct BridgeSettings {
    pub mode: BridgeMode,
    pub width_mm: f64,
    /// Percentage of the owning layer's power. Zero is laser-off feed travel.
    pub power_percent: f64,
}

impl Default for BridgeSettings {
    fn default() -> Self {
        Self {
            mode: BridgeMode::Disabled,
            width_mm: 1.0,
            power_percent: 0.0,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CutSettings {
    /// Signed distance: positive grows each closed contour, negative insets it.
    pub kerf_offset_mm: f64,
    pub perforation: PerforationSettings,
    pub overcut_mm: f64,
    pub lead_in_mm: f64,
    pub lead_out_mm: f64,
    pub bridges: BridgeSettings,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum CutField {
    Kerf,
    Overcut,
    LeadIn,
    LeadOut,
    BridgeWidth,
    BridgePower,
    BridgeCount,
    PerforationCut,
    PerforationSkip,
    PerforationConflict,
}

impl CutSettings {
    pub fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub fn validate(&self) -> Result<(), String> {
        self.validate_fields().map_err(|(_, detail)| detail)
    }

    pub(crate) fn validate_fields(&self) -> Result<(), (CutField, String)> {
        let distances = [
            (CutField::Kerf, "Kerf offset", self.kerf_offset_mm.abs()),
            (CutField::Overcut, "Overcut", self.overcut_mm),
            (CutField::LeadIn, "Lead in", self.lead_in_mm),
            (CutField::LeadOut, "Lead out", self.lead_out_mm),
            (CutField::BridgeWidth, "Bridge width", self.bridges.width_mm),
        ];
        for (field, name, value) in distances {
            if !value.is_finite() || !(0.0..=10_000.0).contains(&value) {
                return Err((field, format!("{name} must be between 0 and 10,000 mm")));
            }
        }
        for (field, distance) in [
            (CutField::PerforationCut, self.perforation.cut_mm),
            (CutField::PerforationSkip, self.perforation.skip_mm),
        ] {
            if !(0.001..=1_000_000.0).contains(&distance) {
                return Err((
                    field,
                    "Perforation Cut and Skip must be between 0.001 and 1,000,000 mm".into(),
                ));
            }
        }
        if !self.bridges.power_percent.is_finite()
            || !(0.0..=100.0).contains(&self.bridges.power_percent)
        {
            return Err((
                CutField::BridgePower,
                "Bridge power must be between 0 and 100 percent".into(),
            ));
        }
        if matches!(self.bridges.mode, BridgeMode::Automatic { count, .. } if count > MAX_BRIDGES) {
            return Err((
                CutField::BridgeCount,
                format!("Use at most {MAX_BRIDGES} automatic bridges"),
            ));
        }
        let bridge_enabled = !matches!(self.bridges.mode, BridgeMode::Disabled);
        if bridge_enabled && self.bridges.width_mm < 0.001 {
            return Err((
                CutField::BridgeWidth,
                "Bridge width must survive 0.001 mm output precision".into(),
            ));
        }
        if self.perforation.enabled
            && (self.overcut_mm > 0.0
                || self.lead_in_mm > 0.0
                || self.lead_out_mm > 0.0
                || bridge_enabled)
        {
            return Err((
                CutField::PerforationConflict,
                "Use separate layers for Perforation and leads, overcut, or bridges".into(),
            ));
        }
        for (field, name, value) in &distances[..4] {
            if *value > 0.0 && *value < 0.001 {
                return Err((
                    *field,
                    format!("{name} must survive 0.001 mm output precision"),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpanPower {
    Layer,
    Bridge(f64),
    OffRapid,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CutSpan {
    pub start: Point,
    pub end: Point,
    pub power: SpanPower,
}

pub fn augment_contour(
    points: &[Point],
    settings: &CutSettings,
    manual_centers_mm: &[f64],
    cancel: &AtomicBool,
) -> Result<Vec<CutSpan>, String> {
    settings.validate()?;
    let points = clean_points(points, cancel)?;
    let closed = points.first() == points.last();
    let extensions = settings.overcut_mm > 0.0
        || settings.lead_in_mm > 0.0
        || settings.lead_out_mm > 0.0
        || !matches!(settings.bridges.mode, BridgeMode::Disabled);
    if extensions && !closed {
        return Err("Leads, overcut, and bridges require a closed Line contour".into());
    }
    if matches!(settings.bridges.mode, BridgeMode::Manual) && manual_centers_mm.is_empty() {
        return Err("Manual bridge mode requires at least one bridge anchor".into());
    }
    if manual_centers_mm.len() > MAX_BRIDGES as usize {
        return Err(format!("Use at most {MAX_BRIDGES} manual bridge anchors"));
    }
    if settings.perforation.enabled {
        return perforate(&points, &settings.perforation, cancel);
    }
    extend_and_bridge(&points, settings, manual_centers_mm, cancel)
}

pub fn project_manual_centers(
    points: &[Point],
    anchors: &[Point],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<Vec<f64>, String> {
    let points = clean_points(points, cancel)?;
    if points.first() != points.last() {
        return Err("Manual bridges require a closed Line contour".into());
    }
    if anchors.len() > MAX_BRIDGES as usize || !tolerance_mm.is_finite() || tolerance_mm < 0.0 {
        return Err("Invalid manual bridge projection limits".into());
    }
    let mut lengths = scratch(points.len() - 1)?;
    for (index, edge) in points.windows(2).enumerate() {
        if index.is_multiple_of(1024) {
            checkpoint(cancel)?;
        }
        lengths.push(edge[0].distance(edge[1]));
    }
    let perimeter: f64 = lengths.iter().sum();
    let mut centers = scratch(anchors.len())?;
    let mut candidates = scratch(lengths.len())?;
    for anchor in anchors {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        if !anchor.x.is_finite() || !anchor.y.is_finite() {
            return Err("Manual bridge anchors must be finite".into());
        }
        let mut offset = 0.0;
        candidates.clear();
        for (index, (edge, length)) in points.windows(2).zip(&lengths).enumerate() {
            if index.is_multiple_of(1024) {
                checkpoint(cancel)?;
            }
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
        let mut matching = candidates
            .iter()
            .filter(|candidate| (candidate.0 - minimum).abs() <= 1e-9)
            .map(|candidate| candidate.1);
        let center = matching
            .next()
            .ok_or("A manual bridge has no finite contour position")?;
        if matching.any(|other| circular_distance(center, other, perimeter) > 1e-8) {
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

/// Strict containment classification for closed contours. Touching or crossing
/// contours are rejected because `skip_inner` would otherwise be ambiguous.
pub fn classify_inner_contours(
    contours: &[impl AsRef<[Point]>],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<Vec<bool>, String> {
    if !tolerance_mm.is_finite() || tolerance_mm <= 0.0 {
        return Err("Containment tolerance must be finite and positive".into());
    }
    let mut cleaned = scratch(contours.len())?;
    for points in contours {
        cleaned.push(clean_points(points.as_ref(), cancel)?);
    }
    let contours = cleaned;
    if contours
        .iter()
        .any(|points| points.first() != points.last())
    {
        return Err("Inner-contour classification requires closed contours".into());
    }
    let mut bounds = scratch(contours.len())?;
    for contour in &contours {
        let mut b = [contour[0].x, contour[0].y, contour[0].x, contour[0].y];
        for (index, point) in contour.iter().enumerate() {
            if index.is_multiple_of(1024) {
                checkpoint(cancel)?;
            }
            b = [
                b[0].min(point.x),
                b[1].min(point.y),
                b[2].max(point.x),
                b[3].max(point.y),
            ];
        }
        bounds.push(b);
    }
    let mut comparisons = 0usize;
    for left in 0..contours.len() {
        for right in left + 1..contours.len() {
            checkpoint(cancel)?;
            let a = bounds[left];
            let b = bounds[right];
            if b[0] - a[2] > tolerance_mm
                || a[0] - b[2] > tolerance_mm
                || b[1] - a[3] > tolerance_mm
                || a[1] - b[3] > tolerance_mm
            {
                continue;
            }
            for a in contours[left].windows(2) {
                for b in contours[right].windows(2) {
                    if comparisons == 0 {
                        checkpoint(cancel)?;
                    }
                    comparisons = (comparisons + 1) % 1024;
                    if segments_touch_or_cross(a[0], a[1], b[0], b[1], tolerance_mm) {
                        return Err(
                            "Touching or crossing contours make inner bridges ambiguous".into()
                        );
                    }
                }
            }
        }
    }
    let mut inner = scratch(contours.len())?;
    for (index, contour) in contours.iter().enumerate() {
        checkpoint(cancel)?;
        let mut contained = false;
        for (other, outer) in contours.iter().enumerate() {
            let b = bounds[other];
            let point = contour[0];
            if other != index
                && point.x >= b[0]
                && point.x <= b[2]
                && point.y >= b[1]
                && point.y <= b[3]
                && point_inside(point, outer, cancel)?
            {
                contained = true;
                break;
            }
        }
        inner.push(contained);
    }
    Ok(inner)
}

fn perforate(
    points: &[Point],
    settings: &PerforationSettings,
    cancel: &AtomicBool,
) -> Result<Vec<CutSpan>, String> {
    let mut result = Vec::new();
    let mut powered = true;
    let mut remaining = settings.cut_mm;
    let mut phase_visible = false;
    for edge in points.windows(2) {
        let mut start = edge[0];
        let length = edge[0].distance(edge[1]);
        let mut traversed = 0.0;
        while traversed < length - 1e-12 {
            if result.len().is_multiple_of(4096) && cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let step = remaining.min(length - traversed);
            traversed += step;
            let end = if traversed >= length - 1e-12 {
                edge[1]
            } else {
                edge[0] + (edge[1] - edge[0]) * (traversed / length)
            };
            if start.distance(end) >= 0.0005 {
                push_span(
                    &mut result,
                    CutSpan {
                        start,
                        end,
                        power: if powered {
                            SpanPower::Layer
                        } else {
                            SpanPower::OffRapid
                        },
                    },
                )?;
                phase_visible = true;
            }
            start = end;
            remaining -= step;
            if remaining <= 1e-10 {
                if !phase_visible {
                    return Err("A perforation phase collapses at output precision".into());
                }
                powered = !powered;
                remaining = if powered {
                    settings.cut_mm
                } else {
                    settings.skip_mm
                };
                phase_visible = false;
            }
        }
    }
    if result.is_empty() || !result.iter().any(|span| span.power == SpanPower::Layer) {
        return Err("Perforation leaves no powered path".into());
    }
    Ok(result)
}

fn extend_and_bridge(
    points: &[Point],
    settings: &CutSettings,
    manual_centers_mm: &[f64],
    cancel: &AtomicBool,
) -> Result<Vec<CutSpan>, String> {
    let original_lengths: Vec<_> = points
        .windows(2)
        .map(|edge| edge[0].distance(edge[1]))
        .collect();
    let perimeter: f64 = original_lengths.iter().sum();
    let centers = match settings.bridges.mode {
        BridgeMode::Disabled => vec![],
        BridgeMode::Automatic { count, .. } => (0..count)
            .map(|index| (index as f64 + 0.5) * perimeter / count as f64)
            .collect(),
        BridgeMode::Manual => manual_centers_mm.to_vec(),
    };
    if settings.overcut_mm > perimeter + 1e-9 {
        return Err("Overcut must not exceed one contour perimeter".into());
    }
    validate_bridge_centers(&centers, perimeter, settings.bridges.width_mm)?;

    let mut route = Vec::with_capacity(points.len() * 2 + 2);
    if settings.lead_in_mm > 0.0 {
        let tangent = unit(points[0] - points[1])?;
        route.push(points[0] + tangent * settings.lead_in_mm);
    }
    route.extend_from_slice(points);
    if settings.overcut_mm > 0.0 {
        append_distance(&mut route, points, settings.overcut_mm)?;
    }
    if settings.lead_out_mm > 0.0 {
        let last = *route.last().expect("validated route");
        let previous = route[route.len() - 2];
        route.push(last + unit(last - previous)? * settings.lead_out_mm);
    }

    let bridge_start = settings.lead_in_mm;
    let active_end = bridge_start + perimeter + settings.overcut_mm;
    let mut intervals = Vec::new();
    for center in centers {
        for repeat in [-perimeter, 0.0, perimeter, 2.0 * perimeter] {
            let center = bridge_start + repeat + center;
            let low = (center - settings.bridges.width_mm / 2.0).max(bridge_start);
            let high = (center + settings.bridges.width_mm / 2.0).min(active_end);
            if low < high {
                intervals.push((low, high));
            }
        }
    }
    let mut result = Vec::new();
    let mut distance = 0.0;
    for edge in route.windows(2) {
        if result.len().is_multiple_of(4096) && cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let length = edge[0].distance(edge[1]);
        let mut breaks = vec![0.0, length];
        for &(low, high) in &intervals {
            for boundary in [low - distance, high - distance] {
                if boundary > 0.0 && boundary < length {
                    breaks.push(boundary);
                }
            }
        }
        breaks.sort_by(f64::total_cmp);
        breaks.dedup_by(|left, right| (*left - *right).abs() <= 1e-10);
        for window in breaks.windows(2) {
            let start = edge[0] + (edge[1] - edge[0]) * (window[0] / length);
            let end = edge[0] + (edge[1] - edge[0]) * (window[1] / length);
            let middle = distance + (window[0] + window[1]) / 2.0;
            let bridge = intervals
                .iter()
                .any(|&(low, high)| low <= middle && middle <= high);
            push_span(
                &mut result,
                CutSpan {
                    start,
                    end,
                    power: if bridge {
                        SpanPower::Bridge(settings.bridges.power_percent / 100.0)
                    } else {
                        SpanPower::Layer
                    },
                },
            )?;
        }
        distance += length;
    }
    if !result.iter().any(|span| span.power == SpanPower::Layer) {
        return Err("Line extensions leave no full-power path".into());
    }
    Ok(result)
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Cancelled".into())
    } else {
        Ok(())
    }
}

fn scratch<T>(capacity: usize) -> Result<Vec<T>, String> {
    let mut result = Vec::new();
    result
        .try_reserve_exact(capacity)
        .map_err(|_| "Not enough memory for preparation materialization".to_owned())?;
    Ok(result)
}

fn clean_points<'a>(points: &'a [Point], cancel: &AtomicBool) -> Result<Cow<'a, [Point]>, String> {
    checkpoint(cancel)?;
    if points.len() < 2 {
        return Err("Line augmentation requires finite contour points".into());
    }
    let mut needs_cleaning = false;
    for (index, point) in points.iter().enumerate() {
        if index.is_multiple_of(1024) {
            checkpoint(cancel)?;
        }
        if !point.x.is_finite() || !point.y.is_finite() {
            return Err("Line augmentation requires finite contour points".into());
        }
        if index > 0 && points[index - 1].distance(*point) <= 1e-12 {
            needs_cleaning = true;
        }
    }
    if !needs_cleaning {
        return Ok(Cow::Borrowed(points));
    }
    let mut clean = scratch(points.len())?;
    for (index, point) in points.iter().enumerate() {
        if index.is_multiple_of(1024) {
            checkpoint(cancel)?;
        }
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
    Ok(Cow::Owned(clean))
}

fn validate_bridge_centers(centers: &[f64], perimeter: f64, width: f64) -> Result<(), String> {
    if centers
        .iter()
        .any(|center| !center.is_finite() || *center < 0.0 || *center >= perimeter)
    {
        return Err("Bridge centers must lie on the closed contour".into());
    }
    if centers.len() > 1 {
        for (index, center) in centers.iter().enumerate() {
            let next = centers[(index + 1) % centers.len()];
            if (next - center).rem_euclid(perimeter) - width < 0.002 {
                return Err("Bridges overlap or leave no usable powered gap".into());
            }
        }
    } else if centers.len() == 1 && perimeter - width < 0.002 {
        return Err("Bridge leaves no usable powered gap".into());
    }
    Ok(())
}

fn append_distance(route: &mut Vec<Point>, closed: &[Point], distance: f64) -> Result<(), String> {
    let mut remaining = distance;
    for edge in closed.windows(2) {
        if remaining <= 1e-12 {
            break;
        }
        let length = edge[0].distance(edge[1]);
        if remaining >= length {
            route.push(edge[1]);
            remaining -= length;
        } else {
            route.push(edge[0] + (edge[1] - edge[0]) * (remaining / length));
            remaining = 0.0;
        }
    }
    if remaining > 1e-8 {
        return Err("Overcut must not exceed one contour perimeter".into());
    }
    Ok(())
}

fn push_span(result: &mut Vec<CutSpan>, span: CutSpan) -> Result<(), String> {
    if result.len() >= MAX_AUGMENTED_SPANS {
        return Err("Line augmentation exceeds the complete move budget".into());
    }
    if span.start.distance(span.end) > 1e-12 {
        result.push(span);
    }
    Ok(())
}

fn unit(vector: kurbo::Vec2) -> Result<kurbo::Vec2, String> {
    let length = vector.hypot();
    if length <= 1e-12 {
        Err("A lead requires a nonzero tangent segment".into())
    } else {
        Ok(vector / length)
    }
}

fn circular_distance(left: f64, right: f64, perimeter: f64) -> f64 {
    (left - right).abs().min(perimeter - (left - right).abs())
}

fn point_inside(point: Point, polygon: &[Point], cancel: &AtomicBool) -> Result<bool, String> {
    let mut inside = false;
    for (index, edge) in polygon.windows(2).enumerate() {
        if index.is_multiple_of(1024) {
            checkpoint(cancel)?;
        }
        if (edge[0].y > point.y) != (edge[1].y > point.y)
            && point.x
                < (edge[1].x - edge[0].x) * (point.y - edge[0].y) / (edge[1].y - edge[0].y)
                    + edge[0].x
        {
            inside = !inside;
        }
    }
    Ok(inside)
}

fn segments_touch_or_cross(a: Point, b: Point, c: Point, d: Point, tolerance: f64) -> bool {
    let orientation = |p: Point, q: Point, r: Point| (q - p).cross(r - p);
    let oa = orientation(a, b, c);
    let ob = orientation(a, b, d);
    let oc = orientation(c, d, a);
    let od = orientation(c, d, b);
    if ((oa > tolerance && ob < -tolerance) || (oa < -tolerance && ob > tolerance))
        && ((oc > tolerance && od < -tolerance) || (oc < -tolerance && od > tolerance))
    {
        return true;
    }
    let point_segment_distance = |point: Point, start: Point, end: Point| {
        let delta = end - start;
        let t = (((point - start).dot(delta)) / delta.hypot2()).clamp(0.0, 1.0);
        point.distance(start + delta * t)
    };
    point_segment_distance(a, c, d) <= tolerance
        || point_segment_distance(b, c, d) <= tolerance
        || point_segment_distance(c, a, b) <= tolerance
        || point_segment_distance(d, a, b) <= tolerance
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(size: f64) -> Vec<Point> {
        vec![
            Point::new(0.0, 0.0),
            Point::new(size, 0.0),
            Point::new(size, size),
            Point::new(0.0, size),
            Point::new(0.0, 0.0),
        ]
    }

    #[test]
    fn defaults_do_not_subdivide_a_contour() {
        let points = square(10.0);
        let spans = augment_contour(
            &points,
            &CutSettings::default(),
            &[],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(spans.len(), 4);
        assert!(spans.iter().all(|span| span.power == SpanPower::Layer));
    }

    #[test]
    fn perforation_carries_phase_across_corners_and_clips_last_interval() {
        let settings = CutSettings {
            perforation: PerforationSettings {
                enabled: true,
                cut_mm: 6.0,
                skip_mm: 3.0,
            },
            ..CutSettings::default()
        };
        let spans =
            augment_contour(&square(10.0), &settings, &[], &AtomicBool::new(false)).unwrap();
        assert_eq!(spans[1].power, SpanPower::OffRapid);
        assert_eq!(spans[1].start, Point::new(6.0, 0.0));
        assert_eq!(spans[2].end, Point::new(10.0, 0.0));
        assert_eq!(spans[3].start, Point::new(10.0, 0.0));
        assert_eq!(spans[3].end, Point::new(10.0, 5.0));
    }

    #[test]
    fn automatic_and_manual_bridges_preserve_full_power_spans() {
        let automatic = CutSettings {
            bridges: BridgeSettings {
                mode: BridgeMode::Automatic {
                    count: 2,
                    skip_inner: false,
                },
                width_mm: 2.0,
                power_percent: 25.0,
            },
            ..CutSettings::default()
        };
        let auto =
            augment_contour(&square(10.0), &automatic, &[], &AtomicBool::new(false)).unwrap();
        assert!(auto
            .iter()
            .any(|span| span.power == SpanPower::Bridge(0.25)));
        assert!(auto.iter().any(|span| span.power == SpanPower::Layer));

        let mut manual = automatic;
        manual.bridges.mode = BridgeMode::Manual;
        let projected = project_manual_centers(
            &square(10.0),
            &[Point::new(5.0, 0.0)],
            0.01,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(projected, vec![5.0]);
        assert!(
            augment_contour(&square(10.0), &manual, &projected, &AtomicBool::new(false))
                .unwrap()
                .iter()
                .any(|span| span.power == SpanPower::Bridge(0.25))
        );
    }

    #[test]
    fn leads_and_overcut_extend_a_closed_route_without_changing_its_source() {
        let source = square(10.0);
        let settings = CutSettings {
            lead_in_mm: 2.0,
            lead_out_mm: 3.0,
            overcut_mm: 4.0,
            ..CutSettings::default()
        };
        let spans = augment_contour(&source, &settings, &[], &AtomicBool::new(false)).unwrap();
        assert_eq!(source, square(10.0));
        assert_eq!(spans.first().unwrap().start, Point::new(-2.0, 0.0));
        assert_eq!(spans.last().unwrap().end, Point::new(7.0, 0.0));
        assert!(spans.iter().all(|span| span.power == SpanPower::Layer));
    }

    #[test]
    fn containment_is_geometric_and_touching_is_rejected() {
        let outer = square(20.0);
        let inner = vec![
            Point::new(5.0, 5.0),
            Point::new(10.0, 5.0),
            Point::new(10.0, 10.0),
            Point::new(5.0, 10.0),
            Point::new(5.0, 5.0),
        ];
        assert_eq!(
            classify_inner_contours(&[outer.clone(), inner], 1e-7, &AtomicBool::new(false))
                .unwrap(),
            vec![false, true]
        );
        let touching = vec![
            Point::new(0.0, 5.0),
            Point::new(2.0, 5.0),
            Point::new(2.0, 7.0),
            Point::new(0.0, 7.0),
            Point::new(0.0, 5.0),
        ];
        assert!(
            classify_inner_contours(&[outer, touching], 1e-7, &AtomicBool::new(false)).is_err()
        );
    }

    #[test]
    fn cancellation_and_invalid_mixed_modes_publish_nothing() {
        let cancel = AtomicBool::new(true);
        let settings = CutSettings {
            perforation: PerforationSettings {
                enabled: true,
                ..PerforationSettings::default()
            },
            lead_in_mm: 1.0,
            ..CutSettings::default()
        };
        assert!(augment_contour(&square(10.0), &settings, &[], &cancel).is_err());

        let valid = CutSettings {
            perforation: PerforationSettings {
                enabled: true,
                cut_mm: 0.001,
                skip_mm: 0.001,
            },
            ..CutSettings::default()
        };
        assert_eq!(
            augment_contour(&square(100.0), &valid, &[], &cancel).unwrap_err(),
            "Cancelled"
        );
    }
}

#[cfg(test)]
#[path = "cut_settings/qualification292.rs"]
mod qualification292;
