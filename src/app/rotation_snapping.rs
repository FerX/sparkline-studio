//! Fixed-pivot angular snapping over bounded, immutable straight-edge directions.
use super::*;
use crate::preferences::SnapPreferences;
use kurbo::Point;

#[derive(Default)]
pub(super) struct RotationSnap {
    pub base_clockwise: f64,
    pub radius: f64,
    source: Vec<f64>,
    targets: Vec<(f64, [Point; 2])>,
    pub limited: bool,
}
impl RotationSnap {
    fn alignment_available(&self, preferences: &SnapPreferences) -> bool {
        preferences.rotation_alignment
            && !self.limited
            && !self.source.is_empty()
            && !self.targets.is_empty()
    }

    pub(super) fn available(&self, preferences: &SnapPreferences) -> bool {
        preferences.rotation_angles || self.alignment_available(preferences)
    }

    pub fn capture(app: &Studio, ids: &[u64], base: f64, radius: f64) -> Self {
        let mut result = Self {
            base_clockwise: base,
            radius,
            ..Self::default()
        };
        if !app.doc.snapping.rotation_alignment {
            return result;
        }
        let mut elements = 0usize;
        for object in app
            .editable_objects()
            .filter(|object| app.doc.artwork_visible(object))
        {
            let Ok(path) = super::moving_snapping::bounded_path(object) else {
                result.limited = true;
                break;
            };
            elements += path.elements().len();
            if elements > 1024 {
                result.limited = true;
                break;
            }
            for segment in path.segments() {
                let kurbo::PathSeg::Line(line) = segment else {
                    continue;
                };
                let vector = line.p1 - line.p0;
                if vector.hypot() < 1e-9 {
                    continue;
                }
                let angle = vector.y.atan2(vector.x);
                if ids.contains(&object.id) {
                    result.source.push(angle);
                } else {
                    result.targets.push((angle, [line.p0, line.p1]));
                }
                if result.source.len() > 128 || result.targets.len() > 128 {
                    result.limited = true;
                    break;
                }
            }
            if result.limited {
                break;
            }
        }
        if result.limited {
            result.source.clear();
            result.targets.clear();
        }
        result
    }

    pub fn resolve(
        &self,
        raw: f64,
        preferences: &SnapPreferences,
        enabled: bool,
        zoom: f32,
    ) -> (f64, bool, Option<[Point; 2]>) {
        if !enabled {
            return (raw, false, None);
        }
        let mut best = if preferences.rotation_angles {
            let step = f64::from(preferences.rotation_step_degrees).to_radians();
            Some((
                ((self.base_clockwise + raw) / step).round() * step - self.base_clockwise,
                None,
            ))
        } else {
            None
        };
        if self.alignment_available(preferences) {
            let quarter = std::f64::consts::FRAC_PI_2;
            for source in &self.source {
                for (target, edge) in &self.targets {
                    let correction =
                        (target - source - raw + quarter / 2.).rem_euclid(quarter) - quarter / 2.;
                    if 2. * self.radius * (correction.abs() / 2.).sin() > 6. / f64::from(zoom) {
                        continue;
                    }
                    let candidate = raw + correction;
                    if best
                        .as_ref()
                        .is_none_or(|(old, _)| correction.abs() <= (old - raw).abs())
                    {
                        best = Some((candidate, Some(*edge)));
                    }
                }
            }
        }
        best.map_or((raw, false, None), |(angle, edge)| (angle, true, edge))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn angle_steps_absolute_pose_and_free_override_340() {
        let mut prefs = SnapPreferences {
            rotation_angles: true,
            ..Default::default()
        };
        for step in [5, 10, 15, 30] {
            prefs.rotation_step_degrees = step;
            let snap = RotationSnap {
                base_clockwise: 7f64.to_radians(),
                radius: 20.,
                ..Default::default()
            };
            let raw = (f64::from(step) * 1.2 - 7.).to_radians();
            let (result, active, _) = snap.resolve(raw, &prefs, true, 2.);
            assert!(active);
            assert!((result + snap.base_clockwise - f64::from(step).to_radians()).abs() < 1e-12);
            assert_eq!(snap.resolve(raw, &prefs, false, 2.).0, raw);
        }
    }
    #[test]
    fn edges_align_without_translating_and_respect_screen_catch_340() {
        let prefs = SnapPreferences {
            rotation_alignment: true,
            rotation_angles: true,
            ..Default::default()
        };
        let edge = [Point::new(100., 100.), Point::new(120., 107.2794)];
        let snap = RotationSnap {
            radius: 50.,
            source: vec![0.],
            targets: vec![(20f64.to_radians(), edge)],
            ..Default::default()
        };
        let (angle, _, target) = snap.resolve(19f64.to_radians(), &prefs, true, 2.);
        assert!((angle.to_degrees() - 20.).abs() < 1e-10);
        assert_eq!(target, Some(edge));
        let (_, _, target) = snap.resolve(19f64.to_radians(), &prefs, true, 100.);
        assert!(target.is_none());
        let (angle, _, target) = snap.resolve(109f64.to_radians(), &prefs, true, 2.);
        assert!((angle.to_degrees() - 110.).abs() < 1e-10);
        assert_eq!(target, Some(edge));
    }
    #[test]
    fn capture_excludes_selected_hidden_and_refuses_entire_oversized_set_340() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc.snapping.rotation_alignment = true;
        let source = app
            .doc
            .add("Source", Geometry::Rectangle, [0., 0.], [10., 10.]);
        app.select_single(Some(source));
        assert!(RotationSnap::capture(&app, &[source], 0., 10.)
            .targets
            .is_empty());
        let target = app
            .doc
            .add("Hidden", Geometry::Rectangle, [20., 0.], [10., 10.]);
        app.doc
            .objects
            .iter_mut()
            .find(|o| o.id == target)
            .unwrap()
            .visible = false;
        assert!(RotationSnap::capture(&app, &[source], 0., 10.)
            .targets
            .is_empty());
        for i in 0..40 {
            app.doc.add(
                "Target",
                Geometry::Rectangle,
                [f64::from(i) * 20., 20.],
                [10., 10.],
            );
        }
        let snap = RotationSnap::capture(&app, &[source], 0., 10.);
        assert!(snap.limited && snap.source.is_empty() && snap.targets.is_empty());
        let prefs = SnapPreferences {
            rotation_alignment: true,
            rotation_angles: true,
            ..Default::default()
        };
        assert!(
            (snap
                .resolve(17f64.to_radians(), &prefs, true, 2.)
                .0
                .to_degrees()
                - 15.)
                .abs()
                < 1e-10
        );
    }
    #[test]
    fn preference_migration_steps_and_atomic_quick_change_340() {
        let old = serde_json::json!({"enabled":true,"endpoint":false});
        let prefs: SnapPreferences = serde_json::from_value(old).unwrap();
        assert!(!prefs.rotation_angles && !prefs.rotation_alignment);
        assert_eq!(prefs.rotation_step_degrees, 15);
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let dir = tempfile::tempdir().unwrap();
        app.preferences_path = dir.path().join("preferences.json");
        let before = app.doc.clone();
        let original = app.preferences.clone();
        for step in [5, 10, 15, 30] {
            assert!(app.change_view_preference(
                &ctx,
                super::super::view_preferences::ViewPreference::SnapSettings(SnapPreferences {
                    rotation_angles: true,
                    rotation_alignment: true,
                    rotation_step_degrees: step,
                    ..app.doc.snapping.clone()
                })
            ));
            assert_eq!(app.doc.snapping.rotation_step_degrees, step);
            assert!(app.doc.snapping.rotation_angles && app.doc.snapping.rotation_alignment);
            assert_eq!(app.preferences, original);
        }
        assert!(!app.preferences_path.exists());
        assert!(!app.change_view_preference(
            &ctx,
            super::super::view_preferences::ViewPreference::SnapSettings(SnapPreferences {
                rotation_step_degrees: 7,
                ..app.doc.snapping.clone()
            })
        ));
        assert_eq!(app.doc.snapping.rotation_step_degrees, 30);
        assert_eq!(app.doc.objects, before.objects);
        assert_eq!(app.history.undo.len(), 4);
    }
}
