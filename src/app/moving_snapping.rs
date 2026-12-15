//! Bounded source-feature capture for one immutable whole-object drag.
use super::*;
use crate::measurement::MeasureError;
use crate::preferences::SnapPreferences;
use kurbo::{ParamCurve, ParamCurveArclen, Point};

pub(super) const MAX_SOURCE_POINTS: usize = 256;
pub(super) const MAX_ELEMENTS: usize = 1024;
pub(super) const MAX_QUERY_WORK: usize = 8192;

pub(super) struct SourceCache {
    pub preferences: SnapPreferences,
    pub points: Result<Vec<Point>, MeasureError>,
}

pub(super) fn bounded_path(
    object: &crate::document::Object,
) -> Result<kurbo::BezPath, MeasureError> {
    if matches!(&object.geometry, Geometry::Path { ops } if ops.len() > MAX_ELEMENTS)
        || (matches!(object.geometry, Geometry::Ellipse)
            && object.size.iter().any(|v| v.abs() > 1_000_000.))
    {
        return Err(MeasureError::TooComplex);
    }
    let path = object.path();
    if path.elements().len() > MAX_ELEMENTS {
        return Err(MeasureError::TooComplex);
    }
    Ok(path)
}

fn capture<'a>(
    objects: impl Iterator<Item = &'a crate::document::Object>,
    preferences: &SnapPreferences,
) -> Result<Vec<Point>, MeasureError> {
    if !(preferences.endpoint
        || preferences.midpoint
        || preferences.center
        || preferences.grid
        || preferences.intersections
        || preferences.perpendicular
        || preferences.tangent
        || preferences.nearest)
    {
        return Ok(Vec::new());
    }
    let mut points = Vec::new();
    let mut elements = 0usize;
    for object in objects {
        let path = bounded_path(object)?;
        elements = elements.saturating_add(path.elements().len());
        if elements > MAX_ELEMENTS {
            return Err(MeasureError::TooComplex);
        }
        if preferences.endpoint
            || preferences.grid
            || preferences.intersections
            || preferences.perpendicular
            || preferences.tangent
            || preferences.nearest
        {
            points.extend(path.elements().iter().filter_map(|element| match element {
                kurbo::PathEl::MoveTo(point) => Some(*point),
                _ => None,
            }));
        }
        for segment in path.segments() {
            if preferences.endpoint
                || preferences.grid
                || preferences.intersections
                || preferences.perpendicular
                || preferences.tangent
                || preferences.nearest
            {
                points.extend([segment.start(), segment.end()]);
            }
            if preferences.midpoint {
                let length = segment.arclen(1e-8);
                points.push(segment.eval(segment.inv_arclen(length / 2., 1e-8)));
            }
        }
        if preferences.center {
            points.extend(crate::snap_centers::centers_in_region(
                object,
                kurbo::Rect::new(-f64::MAX / 4., -f64::MAX / 4., f64::MAX / 4., f64::MAX / 4.),
                MAX_SOURCE_POINTS,
            )?);
        }
        if points.len() > MAX_ELEMENTS * 3 {
            return Err(MeasureError::TooComplex);
        }
    }
    if points.iter().any(|p| !p.x.is_finite() || !p.y.is_finite()) {
        return Err(MeasureError::TooComplex);
    }
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then_with(|| a.y.total_cmp(&b.y)));
    points.dedup();
    if points.len() > MAX_SOURCE_POINTS {
        return Err(MeasureError::TooComplex);
    }
    Ok(points)
}

impl Studio {
    pub(super) fn snap_moving_objects(
        &self,
        position: [f64; 2],
    ) -> Option<crate::measurement::SnapResult> {
        use crate::measurement::{snap_with_centers, SnapKind, SnapResult};
        let drag = self.drag.as_ref()?;
        let preferences = &self.doc.snapping;
        let cursor = Point::new(position[0], position[1]);
        let grab = Point::new(drag.start[0], drag.start[1]);
        let delta = cursor - grab;
        let tolerance = 6. / self.zoom as f64;
        let sources = match drag.snap_sources.as_ref().map(|cache| &cache.points) {
            Some(Ok(points)) => points.as_slice(),
            Some(Err(_)) => {
                self.move_snap_limited.set(true);
                &[]
            }
            None => &[],
        };
        let probes: Vec<_> = sources.iter().map(|point| *point + delta).collect();
        let region = probes
            .iter()
            .map(|p| kurbo::Rect::from_points(*p, *p))
            .reduce(|a, b| a.union(b))
            .map(|r| r.inflate(tolerance, tolerance));
        let mut paths = Vec::new();
        let mut guide_paths = Vec::new();
        let mut centers = Vec::new();
        let mut target_bounds = Vec::new();
        let mut work = 0usize;
        let layout_enabled = preferences.bbox_corners
            || preferences.bbox_edges
            || preferences.bbox_midpoints
            || preferences.bbox_center
            || preferences.alignment
            || preferences.equal_spacing;
        for object in self
            .doc
            .objects_at(drag.location)
            .filter(|object| self.doc.artwork_visible(object) && !drag.includes(object.id))
        {
            let bounds = self.object_metrics(object).world;
            let guide = self.doc.construction_guide(object);
            if layout_enabled && guide.is_none() {
                target_bounds.push(bounds);
            }
            if self.move_snap_limited.get() || probes.is_empty() {
                continue;
            }
            if preferences.center && guide.is_none() {
                if let Some(region) = region {
                    match crate::snap_centers::centers_in_region(
                        object,
                        region,
                        MAX_QUERY_WORK / sources.len().max(1),
                    ) {
                        Ok(points) => centers.extend(points.into_iter().filter(|point| {
                            probes
                                .iter()
                                .any(|probe| probe.distance(*point) <= tolerance)
                        })),
                        Err(_) => self.move_snap_limited.set(true),
                    }
                }
            }
            if probes.iter().any(|probe| {
                bounds.inflate(tolerance, tolerance).contains(*probe)
                    && guide.as_ref().is_none_or(|g| g.admits(*probe))
            }) {
                match bounded_path(object) {
                    Ok(path) => {
                        work = work.saturating_add(path.elements().len());
                        if guide.is_some() {
                            guide_paths.push(path);
                        } else {
                            paths.push(path);
                        }
                    }
                    Err(_) => self.move_snap_limited.set(true),
                }
            }
            if work
                .saturating_add(centers.len())
                .saturating_mul(sources.len())
                > MAX_QUERY_WORK
            {
                self.move_snap_limited.set(true);
            }
        }
        let base_len = paths.len();
        paths.extend(guide_paths);
        let [w, h] = self.doc.page_size();
        let sheet = kurbo::Rect::new(0., 0., w, h);
        let mut kinds = Vec::new();
        for (enabled, kind) in [
            (preferences.endpoint, SnapKind::Endpoint),
            (preferences.midpoint, SnapKind::Midpoint),
            (preferences.center, SnapKind::Center),
            (preferences.intersections, SnapKind::Intersection),
            (preferences.perpendicular, SnapKind::Perpendicular),
            (preferences.tangent, SnapKind::Tangent),
            (preferences.nearest, SnapKind::Nearest),
            (preferences.grid, SnapKind::Grid),
        ] {
            if enabled {
                kinds.push(kind);
            }
        }
        let mut best: Option<(SnapResult, (Point, Point))> = None;
        if !self.move_snap_limited.get() {
            for (source, probe) in sources.iter().zip(&probes) {
                match snap_with_centers(
                    if sheet.contains(*probe) {
                        &paths
                    } else {
                        &paths[..base_len]
                    },
                    *probe,
                    Some(*source),
                    &kinds,
                    tolerance,
                    Some(preferences.base_grid_step_mm()),
                    Some(&centers),
                ) {
                    Ok(Some(candidate)) => {
                        let correction = candidate.point - *probe;
                        let next = SnapResult {
                            point: cursor + correction,
                            ..candidate
                        };
                        if best.as_ref().is_none_or(|(old, _)| {
                            next.distance_mm
                                .total_cmp(&old.distance_mm)
                                .then_with(|| {
                                    crate::measurement::snap_priority(next.kind)
                                        .cmp(&crate::measurement::snap_priority(old.kind))
                                })
                                .is_lt()
                        }) {
                            best = Some((next, (*probe, candidate.point)));
                        }
                    }
                    Err(_) => {
                        self.move_snap_limited.set(true);
                        best = None;
                        break;
                    }
                    Ok(None) => {}
                }
            }
        }
        let page = if self.editing_pool.is_none() {
            self.doc
                .active_page_record()
                .ok()
                .map(|page| kurbo::Rect::new(0., 0., page.size[0], page.size[1]))
        } else {
            None
        };
        let moving = drag.snap_bounds.map(|bounds| (bounds, grab));
        let layout = moving.and_then(|moving| {
            crate::layout_snapping::snap(
                cursor,
                &target_bounds,
                page,
                Some(moving),
                preferences,
                tolerance,
            )
        });
        match (best, layout) {
            (Some((geometry, contact)), layout)
                if layout
                    .is_none_or(|layout| geometry.distance_mm <= layout.result.distance_mm) =>
            {
                self.move_snap_contact.set(Some(contact));
                Some(geometry)
            }
            (_, Some(layout)) => {
                self.layout_snap_guides.set(layout.guides);
                let correction = layout.result.point - cursor;
                let center = drag
                    .snap_bounds
                    .map(|bounds| bounds.center() + (layout.result.point - grab));
                let contact = layout.contact.or_else(|| {
                    center.map(|center| {
                        Point::new(
                            layout.guides[0].unwrap_or(center.x),
                            layout.guides[1].unwrap_or(center.y),
                        )
                    })
                });
                self.move_snap_contact
                    .set(contact.map(|target| (target - correction, target)));
                Some(layout.result)
            }
            _ => None,
        }
    }

    pub(super) fn capture_moving_snap_sources(&mut self) {
        let Some(drag) = self
            .drag
            .as_ref()
            .filter(|drag| self.tool == Tool::Select && drag.handle.is_none())
        else {
            return;
        };
        let preferences = &self.doc.snapping;
        if drag
            .snap_sources
            .as_ref()
            .is_some_and(|cache| &cache.preferences == preferences)
        {
            return;
        }
        let points = capture(
            self.doc
                .objects_at(drag.location)
                .filter(|object| self.doc.artwork_visible(object) && drag.includes(object.id)),
            preferences,
        );
        let preferences = preferences.clone();
        self.drag.as_mut().unwrap().snap_sources = Some(SourceCache {
            preferences,
            points,
        });
    }
}
