//! Rotation conventions at the boundary between Y-down artwork and legacy numeric angles.
use crate::placement::AffinePlacement;

/// Normalize a clockwise/counterclockwise angle without changing its convention.
pub fn signed_degrees(degrees: f64) -> Result<f64, String> {
    if !degrees.is_finite() || degrees.abs() > 1e9 {
        return Err("Rotation must be finite and within ±1,000,000,000 degrees".into());
    }
    let value = (degrees + 180.0).rem_euclid(360.0) - 180.0;
    Ok(if value == -0.0 { 0.0 } else { value })
}

/// Counterclockwise placement orientation, not the visual tangent of source geometry.
pub fn common_counterclockwise(placements: &[AffinePlacement]) -> Result<Option<f64>, String> {
    if placements.is_empty() {
        return Err("Select artwork first".into());
    }
    let mut common = None;
    let mut mixed = false;
    for placement in placements {
        placement.validate()?;
        let [a, b, _, _, _, _] = placement.matrix;
        let angle = signed_degrees(-b.atan2(a).to_degrees())?;
        if let Some(first) = common {
            if signed_degrees(angle - first)?.abs() > 1e-7 {
                mixed = true;
            }
        } else {
            common = Some(angle);
        }
    }
    Ok(if mixed { None } else { common })
}

/// Convert a legacy numeric draft to the clockwise command delta.
pub fn numeric_clockwise_delta(common_ccw: Option<f64>, entered_ccw: f64) -> Result<f64, String> {
    signed_degrees(common_ccw.unwrap_or(0.0) - signed_degrees(entered_ccw)?)
}

/// Explicit editor mode: absolute placement is defined only for a common pose.
/// A mixed selection must remain rigid rather than independently realigning parts.
pub fn explicit_clockwise_delta(
    common_ccw: Option<f64>,
    entered_ccw: f64,
    relative: bool,
) -> Result<f64, String> {
    if !relative && common_ccw.is_none() {
        return Err("Absolute rotation requires a common selection orientation".into());
    }
    numeric_clockwise_delta(if relative { None } else { common_ccw }, entered_ccw)
}

pub fn clock_angle(index: usize) -> Option<i32> {
    (index < 24).then(|| {
        if index <= 12 {
            index as i32 * 15
        } else {
            (index as i32 - 24) * 15
        }
    })
}

/// Session-only centre binding. It never mutates artwork or owns undo history.
#[derive(Default)]
pub struct SelectionPivot {
    binding: Option<(crate::document::ArtworkLocation, u64, Vec<PivotSource>)>,
    custom: Option<[f64; 2]>,
}

#[derive(Clone)]
pub struct PivotSource {
    pub id: u64,
    pub form: [u8; 32],
    pub placement: AffinePlacement,
}

impl SelectionPivot {
    pub fn needs_sync(
        &self,
        page: impl Into<crate::document::ArtworkLocation>,
        revision: u64,
        ids: &[u64],
    ) -> bool {
        let page = page.into();
        self.binding
            .as_ref()
            .is_none_or(|(old_page, old_revision, sources)| {
                *old_page != page
                    || *old_revision != revision
                    || !sources.iter().map(|s| s.id).eq(ids.iter().copied())
            })
    }

    /// Inputs are sorted by stable ID. Invalid mappings discard only UI state.
    pub fn synchronize(
        &mut self,
        page: impl Into<crate::document::ArtworkLocation>,
        revision: u64,
        sources: Vec<PivotSource>,
    ) {
        let page = page.into();
        if let Some(point) = self.custom {
            let mapping = self.binding.as_ref().and_then(|(old_page, _, old)| {
                if *old_page != page
                    || old.is_empty()
                    || old.len() != sources.len()
                    || old
                        .iter()
                        .zip(&sources)
                        .any(|(a, b)| a.id != b.id || a.form != b.form)
                {
                    return None;
                }
                let first = old[0]
                    .placement
                    .inverse()
                    .ok()?
                    .then(sources[0].placement)
                    .ok()?;
                for (before, after) in old.iter().zip(&sources) {
                    let expected = before.placement.then(first).ok()?;
                    if expected
                        .matrix
                        .iter()
                        .zip(after.placement.matrix)
                        .any(|(a, b)| {
                            (a - b).abs() > 1e-9 + 64.0 * f64::EPSILON * a.abs().max(b.abs())
                        })
                    {
                        return None;
                    }
                }
                let p = first.map_point(kurbo::Point::new(point[0], point[1]));
                let mapped = [p.x, p.y];
                valid_point(mapped).then_some(mapped)
            });
            self.custom = mapping;
        }
        self.binding = Some((page, revision, sources));
    }

    pub fn point(&self, default: [f64; 2]) -> [f64; 2] {
        self.custom.unwrap_or(default)
    }
    pub fn set(&mut self, point: [f64; 2]) -> Result<(), String> {
        if !valid_point(point) || self.binding.as_ref().is_none_or(|(_, _, s)| s.is_empty()) {
            return Err(
                "Select artwork and enter finite centre coordinates within the document range"
                    .into(),
            );
        }
        self.custom = Some(point);
        Ok(())
    }
    pub fn reset(&mut self) {
        self.custom = None;
    }
}

fn valid_point(point: [f64; 2]) -> bool {
    point.iter().all(|v| v.is_finite() && v.abs() <= 1e9)
}

/// Exact source identity without allocating paths or reading raster pixel buffers.
pub fn source_fingerprint(
    geometry: &crate::geometry::Geometry,
    origin: [f64; 2],
    size: [f64; 2],
) -> [u8; 32] {
    use crate::geometry::{Geometry, Op};
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    fn point(hash: &mut Sha256, p: [f64; 2]) {
        for v in p {
            hash.update(v.to_bits().to_le_bytes());
        }
    }
    point(&mut hash, origin);
    point(&mut hash, size);
    match geometry {
        Geometry::Rectangle => hash.update([0]),
        Geometry::Ellipse => hash.update([1]),
        Geometry::Curve { points } => {
            hash.update([2]);
            for p in points {
                point(&mut hash, *p);
            }
        }
        Geometry::Path { ops } => {
            hash.update([3]);
            for op in ops {
                match op {
                    Op::M(a) => {
                        hash.update([0]);
                        point(&mut hash, *a);
                    }
                    Op::L(a) => {
                        hash.update([1]);
                        point(&mut hash, *a);
                    }
                    Op::Q(a, b) => {
                        hash.update([2]);
                        point(&mut hash, *a);
                        point(&mut hash, *b);
                    }
                    Op::C(a, b, c) => {
                        hash.update([3]);
                        point(&mut hash, *a);
                        point(&mut hash, *b);
                        point(&mut hash, *c);
                    }
                    Op::Z => hash.update([4]),
                }
            }
        }
        Geometry::Image { .. } => hash.update([4]),
    }
    hash.finalize().into()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn source(id: u64, pose: AffinePlacement) -> PivotSource {
        PivotSource {
            id,
            form: [id as u8; 32],
            placement: pose,
        }
    }
    #[test]
    fn custom_pivot_tracks_common_transform_and_undo_without_own_history() {
        let mut pivot = SelectionPivot::default();
        let identity = AffinePlacement::identity();
        pivot.synchronize(1, 0, vec![source(1, identity), source(2, identity)]);
        pivot.set([3., 7.]).unwrap();
        let shifted = identity.translate_world([10., -2.]).unwrap();
        pivot.synchronize(1, 1, vec![source(1, shifted), source(2, shifted)]);
        assert_eq!(pivot.point([0., 0.]), [13., 5.]);
        pivot.synchronize(1, 2, vec![source(1, identity), source(2, identity)]);
        assert_eq!(pivot.point([0., 0.]), [3., 7.]);
        let turned = identity
            .rotate_about_world(0.7, kurbo::Point::new(3., 7.))
            .unwrap();
        pivot.synchronize(1, 3, vec![source(1, turned), source(2, turned)]);
        let p = pivot.point([0., 0.]);
        assert!((p[0] - 3.).abs() < 1e-10 && (p[1] - 7.).abs() < 1e-10);
        pivot.reset();
        assert_eq!(pivot.point([20., 30.]), [20., 30.]);
    }
    #[test]
    fn pivot_invalidates_on_form_selection_page_and_nonuniform_changes() {
        let identity = AffinePlacement::identity();
        for case in 0..4 {
            let mut pivot = SelectionPivot::default();
            pivot.synchronize(1, 0, vec![source(1, identity), source(2, identity)]);
            pivot.set([3., 7.]).unwrap();
            let mut sources = vec![source(1, identity), source(2, identity)];
            let page = if case == 0 { 2 } else { 1 };
            if case == 1 {
                sources[1].form = [9; 32];
            }
            if case == 2 {
                sources[1].id = 3;
            }
            if case == 3 {
                sources[1].placement = identity.translate_world([1., 0.]).unwrap();
            }
            pivot.synchronize(page, 1, sources);
            assert_eq!(pivot.point([40., 50.]), [40., 50.], "case {case}");
        }
        let mut pivot = SelectionPivot::default();
        assert!(pivot.set([0., 0.]).is_err());
        pivot.synchronize(1, 0, vec![source(1, identity)]);
        assert!(pivot.set([f64::NAN, 0.]).is_err());
        assert!(pivot.set([1e10, 0.]).is_err());
        assert!(!pivot.needs_sync(1, 0, &[1]));
        assert!(pivot.needs_sync(1, 1, &[1]));
        assert!(pivot.needs_sync(2, 0, &[1]));
        assert!(pivot.needs_sync(1, 0, &[2]));
    }
    #[test]
    fn fingerprint_preserves_exact_curve_values_and_ignores_pixel_payload() {
        use crate::geometry::{Geometry, Op};
        let mut g = Geometry::Path {
            ops: vec![Op::M([0., 0.]), Op::Q([0.4, 0.5], [1., 1.])],
        };
        let original = source_fingerprint(&g, [0., 0.], [10., 20.]);
        if let Geometry::Path { ops } = &mut g {
            ops[1] = Op::Q([0.40000000000001, 0.5], [1., 1.]);
        }
        assert_ne!(original, source_fingerprint(&g, [0., 0.], [10., 20.]));
        let a = Geometry::Image {
            width: 1,
            height: 1,
            rgba: std::sync::Arc::new(vec![0; 4]),
        };
        let b = Geometry::Image {
            width: 1,
            height: 1,
            rgba: std::sync::Arc::new(vec![255; 4]),
        };
        assert_eq!(
            source_fingerprint(&a, [0., 0.], [10., 20.]),
            source_fingerprint(&b, [0., 0.], [10., 20.])
        );
        assert_ne!(
            source_fingerprint(&a, [0., 0.], [10., 20.]),
            source_fingerprint(&b, [0., 0.], [11., 20.])
        );
    }
    #[test]
    fn numeric_absolute_and_relative_follow_the_page_axis_convention() {
        let angle =
            AffinePlacement::new(kurbo::Affine::rotate(30_f64.to_radians()).as_coeffs()).unwrap();
        assert!((common_counterclockwise(&[angle]).unwrap().unwrap() + 30.0).abs() < 1e-10);
        assert!((numeric_clockwise_delta(Some(-30.0), 90.0).unwrap() + 120.0).abs() < 1e-10);
        assert_eq!(numeric_clockwise_delta(None, 90.0).unwrap(), -90.0);
        assert_eq!(numeric_clockwise_delta(Some(170.0), -170.0).unwrap(), -20.0);
        assert_eq!(
            common_counterclockwise(&[AffinePlacement::identity(), angle]).unwrap(),
            None
        );
        assert!(numeric_clockwise_delta(None, f64::NAN).is_err());
    }
    #[test]
    fn clock_has_no_duplicate_seam_and_matches_cardinal_positions() {
        assert_eq!(clock_angle(0), Some(0));
        assert_eq!(clock_angle(6), Some(90));
        assert_eq!(clock_angle(12), Some(180));
        assert_eq!(clock_angle(18), Some(-90));
        assert_eq!(clock_angle(23), Some(-15));
        assert_eq!(clock_angle(24), None);
        let angles = (0..24)
            .map(|i| clock_angle(i).unwrap())
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(angles.len(), 24);
    }
    #[test]
    fn mixed_selection_does_not_hide_a_later_invalid_placement() {
        let turned = AffinePlacement::new(kurbo::Affine::rotate(0.4).as_coeffs()).unwrap();
        let invalid = AffinePlacement {
            matrix: [f64::NAN, 0.0, 0.0, 1.0, 0.0, 0.0],
        };
        assert!(common_counterclockwise(&[AffinePlacement::identity(), turned, invalid]).is_err());
    }
}

#[cfg(test)]
mod explicit_mode_tests {
    use super::*;
    #[test]
    fn explicit_modes_keep_signs_and_refuse_undefined_absolute_pose() {
        assert_eq!(
            explicit_clockwise_delta(Some(30.), 45., true).unwrap(),
            -45.
        );
        assert_eq!(
            explicit_clockwise_delta(Some(30.), 45., false).unwrap(),
            -15.
        );
        assert_eq!(explicit_clockwise_delta(Some(30.), 0., false).unwrap(), 30.);
        assert_eq!(explicit_clockwise_delta(Some(0.), 0., false).unwrap(), 0.);
        assert!(explicit_clockwise_delta(None, 0., false).is_err());
        assert_eq!(explicit_clockwise_delta(None, 15., true).unwrap(), -15.);
        for value in [f64::NAN, f64::INFINITY, 1e10] {
            assert!(explicit_clockwise_delta(Some(0.), value, true).is_err());
            assert!(explicit_clockwise_delta(Some(0.), value, false).is_err());
        }
    }
}
