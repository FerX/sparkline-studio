//! Recognition of persisted, non-machining reference-point artwork.

use crate::document::{ArtworkProcessingPolicy, Object, Op};
use crate::geometry::Geometry;
use kurbo::Point;

pub const REFERENCE_POINT_SIZE_MM: f64 = 1.0e-9;

/// Returns the placed Page-space point only for the canonical reference-point shape.
pub fn reference_point(object: &Object) -> Option<Point> {
    if object.processing_policy != ArtworkProcessingPolicy::ReferenceOnly
        || object.processing_assigned
        || !object
            .size
            .iter()
            .all(|value| value.is_finite() && *value > 0.0)
        || !object.origin.iter().all(|value| value.is_finite())
    {
        return None;
    }
    let Geometry::Path { ops } = &object.geometry else {
        return None;
    };
    if ops.as_slice() != [Op::M([0.0, 0.0])] {
        return None;
    }
    let point = object
        .placement
        .map_point(Point::new(object.origin[0], object.origin[1]));
    (point.x.is_finite() && point.y.is_finite()).then_some(point)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{ArtworkLocation, DEFAULT_LAYER_ID, DEFAULT_PAGE_ID};
    use crate::placement::AffinePlacement;

    fn fixture() -> Object {
        Object {
            id: 7,
            name: "Reference".into(),
            origin: [2.0, 3.0],
            size: [REFERENCE_POINT_SIZE_MM; 2],
            placement: AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 10.0, 20.0]).unwrap(),
            manual_bridge_anchors: Vec::new(),
            node_coupling: None,
            color: [188, 0, 124],
            fill: None,
            source_fill_rule: None,
            stroke_width_mm: 0.0,
            visible: true,
            geometry: Geometry::Path {
                ops: vec![Op::M([0.0, 0.0])],
            },
            layer_id: DEFAULT_LAYER_ID,
            location: ArtworkLocation::Page(DEFAULT_PAGE_ID),
            content_source: None,
            processing_assigned: false,
            processing_policy: ArtworkProcessingPolicy::ReferenceOnly,
            nesting_role: crate::document::ArtworkNestingRole::Material,
            imported_source: None,
            snap_centers: None,
            contributor_provenance: Vec::new(),
            drafting: Default::default(),
        }
    }

    #[test]
    fn canonical_point_applies_pose_and_copy_preserves_geometry() {
        let object = fixture();
        assert_eq!(reference_point(&object), Some(Point::new(7.0, 22.0)));
        let copied = object.clone();
        assert_eq!(copied.geometry, object.geometry);
        assert_eq!(reference_point(&copied), reference_point(&object));
    }

    #[test]
    fn noncanonical_or_machining_objects_are_not_reference_points() {
        let mut object = fixture();
        object.processing_assigned = true;
        assert_eq!(reference_point(&object), None);
        object.processing_assigned = false;
        object.size[0] = 0.0;
        assert_eq!(reference_point(&object), None);
        object.size = [REFERENCE_POINT_SIZE_MM; 2];
        object.geometry = Geometry::Path {
            ops: vec![Op::M([0.0, 0.0]), Op::L([1.0, 0.0])],
        };
        assert_eq!(reference_point(&object), None);
    }

    #[test]
    fn scaled_storage_and_move_only_renormalization_keep_the_same_point() {
        let mut object = fixture();
        object.size = [4.0, 9.0];
        assert_eq!(reference_point(&object), Some(Point::new(7.0, 22.0)));

        let expected = reference_point(&object);
        let mut path = kurbo::BezPath::new();
        path.move_to((object.origin[0], object.origin[1]));
        crate::commands::replace_local_path(&mut object, path).unwrap();
        assert_eq!(object.size, [REFERENCE_POINT_SIZE_MM; 2]);
        assert_eq!(reference_point(&object), expected);
        let point = expected.unwrap();
        assert_eq!(object.bounds(), kurbo::Rect::from_points(point, point));
        assert_eq!(object.local_bounds(), kurbo::Rect::new(2., 3., 2., 3.));
    }
}
