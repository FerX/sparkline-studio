//! Read-only semantic center admission over retained source geometry.
use crate::document::{ContentSource, Object};
use crate::drawing::{DrawingKind, DrawingSession};
use crate::geometry::Geometry;
use kurbo::{PathEl, Point};

/// Source-semantic centers in normalized object coordinates, guarded by exact geometry identity.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ImportedCenters {
    pub geometry_sha256: String,
    pub points: Vec<[f64; 2]>,
}
impl ImportedCenters {
    pub(crate) fn fingerprint(geometry: &Geometry) -> String {
        use sha2::{Digest, Sha256};
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(geometry).expect("finite validated geometry"))
        )
    }
    pub(crate) fn validate(&self) -> Result<(), String> {
        if self.geometry_sha256.len() != 64
            || !self.geometry_sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || self.points.len() > 4096
            || self.points.iter().flatten().any(|v| !v.is_finite())
        {
            return Err("Invalid imported center provenance".into());
        }
        Ok(())
    }
    fn near(&self, object: &Object, cursor: Point, tolerance: f64) -> Option<Point> {
        let nearest = self
            .points
            .iter()
            .map(|p| {
                object.placement.map_point(Point::new(
                    object.origin[0] + p[0] * object.size[0],
                    object.origin[1] + p[1] * object.size[1],
                ))
            })
            .filter(|p| p.distance(cursor) <= tolerance)
            .min_by(|a, b| {
                a.distance_squared(cursor)
                    .total_cmp(&b.distance_squared(cursor))
            })?;
        (self.geometry_sha256 == Self::fingerprint(&object.geometry)).then_some(nearest)
    }
}

/// Retained semantic centers for a bounded multi-source translation query.
pub(crate) fn centers_in_region(
    object: &Object,
    region: kurbo::Rect,
    limit: usize,
) -> Result<Vec<Point>, crate::measurement::MeasureError> {
    if let Some(centers) = &object.snap_centers {
        let mut result = Vec::new();
        for p in &centers.points {
            let point = object.placement.map_point(Point::new(
                object.origin[0] + p[0] * object.size[0],
                object.origin[1] + p[1] * object.size[1],
            ));
            if region.contains(point) {
                if result.len() == limit {
                    return Err(crate::measurement::MeasureError::TooComplex);
                }
                result.push(point);
            }
        }
        if !result.is_empty()
            && (matches!(&object.geometry, Geometry::Path { ops } if ops.len() > 4096)
                || matches!(object.geometry, Geometry::Image { .. }))
        {
            return Err(crate::measurement::MeasureError::TooComplex);
        }
        if !result.is_empty()
            && centers.geometry_sha256 != ImportedCenters::fingerprint(&object.geometry)
        {
            result.clear();
        }
        return Ok(result);
    }
    if let Some(ContentSource::Drawing(source)) = &object.content_source {
        if matches!(
            source.kind,
            DrawingKind::ArcThreePoint | DrawingKind::ArcCenterStartEnd { .. }
        ) {
            let candidate = crate::drawing::source_arc_center(source)
                .map(|point| object.placement.map_point(point));
            if candidate.is_none_or(|point| !region.contains(point)) {
                return Ok(Vec::new());
            }
            if matches!(&object.geometry, Geometry::Path { ops } if ops.len() > 4096)
                || source
                    .points
                    .iter()
                    .flatten()
                    .any(|value| value.abs() > 1_000_000.)
            {
                return Err(crate::measurement::MeasureError::TooComplex);
            }
        }
    }
    let center = near_center(
        object,
        region.center(),
        region.width().hypot(region.height()) / 2.,
    );
    Ok(center.filter(|p| region.contains(*p)).into_iter().collect())
}

pub(crate) fn near_center(object: &Object, cursor: Point, tolerance: f64) -> Option<Point> {
    if let Some(centers) = &object.snap_centers {
        return centers.near(object, cursor, tolerance);
    }
    let (local, arc_source) = match &object.content_source {
        Some(ContentSource::Drawing(source)) => match source.kind {
            DrawingKind::ArcThreePoint | DrawingKind::ArcCenterStartEnd { .. } => {
                (crate::drawing::source_arc_center(source)?, Some(source))
            }
            DrawingKind::RegularPolygon { .. }
            | DrawingKind::Star { .. }
            | DrawingKind::DualStar { .. } => {
                source.validate().ok()?;
                (Point::new(source.points[0][0], source.points[0][1]), None)
            }
            _ => return None,
        },
        _ => match object.geometry {
            Geometry::Ellipse | Geometry::Rectangle => (
                Point::new(
                    object.origin[0] + object.size[0] / 2.,
                    object.origin[1] + object.size[1] / 2.,
                ),
                None,
            ),
            _ => return None,
        },
    };
    let center = object.placement.map_point(local);
    if !center.x.is_finite() || !center.y.is_finite() || center.distance(cursor) > tolerance {
        return None;
    }
    if let Some(source) = arc_source {
        let expected = DrawingSession::from_source(source, object.id)
            .ok()?
            .preview()
            .ok()??
            .path;
        if !same_local_path(&expected, &object.local_path()) {
            return None;
        }
    }
    Some(center)
}

fn same_local_path(left: &kurbo::BezPath, right: &kurbo::BezPath) -> bool {
    left.elements().len() == right.elements().len()
        && left.elements().iter().zip(right.elements()).all(|(a, b)| {
            let near = |a: Point, b: Point| a.distance(b) <= 1e-9;
            match (*a, *b) {
                (PathEl::MoveTo(a), PathEl::MoveTo(b)) | (PathEl::LineTo(a), PathEl::LineTo(b)) => {
                    near(a, b)
                }
                (PathEl::QuadTo(a, b), PathEl::QuadTo(c, d)) => near(a, c) && near(b, d),
                (PathEl::CurveTo(a, b, c), PathEl::CurveTo(d, e, f)) => {
                    near(a, d) && near(b, e) && near(c, f)
                }
                (PathEl::ClosePath, PathEl::ClosePath) => true,
                _ => false,
            }
        })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        document::Document,
        drawing::{ArcDirection, DrawingSource},
    };

    pub(crate) fn arc_object(kind: DrawingKind, points: Vec<[f64; 2]>) -> Object {
        let source = DrawingSource {
            kind,
            points,
            handles: vec![],
            closed: false,
        };
        let path = DrawingSession::from_source(&source, 1)
            .unwrap()
            .preview()
            .unwrap()
            .unwrap()
            .path;
        let mut document = Document::default();
        document.add("Arc", Geometry::Rectangle, [0., 0.], [1., 1.]);
        let object = &mut document.objects[0];
        crate::commands::replace_path(object, path).unwrap();
        object.content_source = Some(ContentSource::Drawing(Box::new(source)));
        object.clone()
    }

    pub(crate) fn short_arc() -> Object {
        arc_object(
            DrawingKind::ArcThreePoint,
            vec![
                [100. + 75_f64.sqrt(), 105.],
                [100. + 50_f64.sqrt(), 100. + 50_f64.sqrt()],
                [105., 100. + 75_f64.sqrt()],
            ],
        )
    }

    #[test]
    fn three_point_center_is_not_bbox_center_and_is_reachable_outside_arc_bounds() {
        let arc = short_arc();
        let before = arc.clone();
        let expected = Point::new(100., 100.);
        assert!(!arc.bounds().inflate(1., 1.).contains(expected));
        assert!(near_center(&arc, expected, 0.1).unwrap().distance(expected) < 1e-10);
        assert!(near_center(&arc, arc.bounds().center(), 0.1).is_none());
        assert_eq!(arc, before);
    }

    #[test]
    fn both_center_arc_directions_keep_the_declared_center() {
        for direction in [ArcDirection::Clockwise, ArcDirection::CounterClockwise] {
            let arc = arc_object(
                DrawingKind::ArcCenterStartEnd { direction },
                vec![[100., 100.], [110., 100.], [100., 110.]],
            );
            assert_eq!(
                near_center(&arc, Point::new(100., 100.), 0.1),
                Some(Point::new(100., 100.))
            );
        }
    }

    #[test]
    fn affine_center_maps_once_and_stale_or_converted_arc_has_no_false_center() {
        let mut arc = short_arc();
        arc.placement =
            crate::placement::AffinePlacement::new([2., 0.5, 1., 3., 7., -11.]).unwrap();
        let expected = Point::new(307., 339.);
        assert!(near_center(&arc, expected, 0.1).unwrap().distance(expected) < 1e-9);
        let Geometry::Path { ops } = &mut arc.geometry else {
            panic!("arc must retain cubic geometry");
        };
        if let crate::geometry::Op::C(control, _, _) = &mut ops[1] {
            control[0] += 1e-5;
        } else {
            panic!("expected original cubic control");
        }
        assert!(near_center(&arc, expected, 0.1).is_none());
        arc.content_source = None;
        assert!(near_center(&arc, arc.bounds().center(), 1.).is_none());
    }

    #[test]
    fn ellipse_and_rectangle_centers_are_affine_source_centers() {
        let mut document = Document::default();
        for geometry in [Geometry::Ellipse, Geometry::Rectangle] {
            document.add("Shape", geometry, [20., 30.], [20., 20.]);
            let object = document.objects.last_mut().unwrap();
            object.placement =
                crate::placement::AffinePlacement::new([2., 0.5, 1., 3., 7., -11.]).unwrap();
            assert_eq!(
                near_center(object, Point::new(107., 124.), 0.1),
                Some(Point::new(107., 124.))
            );
        }
    }

    #[test]
    fn source_center_is_translation_conditioned_and_rejects_collinear_points() {
        let mut source = DrawingSource {
            kind: DrawingKind::ArcThreePoint,
            points: vec![[1e12 + 10., 1e12], [1e12, 1e12 + 10.], [1e12 - 10., 1e12]],
            handles: vec![],
            closed: false,
        };
        assert_eq!(
            crate::drawing::source_arc_center(&source),
            Some(Point::new(1e12, 1e12))
        );
        source.points = vec![[1., 1.], [2., 2.], [3., 3.]];
        assert!(crate::drawing::source_arc_center(&source).is_none());
    }
}
