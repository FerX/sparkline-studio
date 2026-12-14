//! Bounded curve approximation and display-only degradation.
#[cfg(test)]
use crate::document::Object;
use eframe::egui;
use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    hash::{Hash, Hasher},
    sync::Arc,
};

const MAX_CACHED_PATHS: usize = 32_768;
const MAX_CACHED_POINTS: usize = 250_000;
pub(super) const DISPLAY_WARNING: &str = "canvas-display-degraded";

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct PathCacheKey {
    source: u64,
    bucket: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct DisplayPath {
    pub(super) subpaths: Arc<Vec<Vec<[f64; 2]>>>,
    degraded: bool,
    pub(super) placeholder: bool,
}
struct CachedPath {
    display: DisplayPath,
    points: usize,
}
#[derive(Default, serde::Serialize)]
pub(super) struct PathCacheObservation {
    hits: u64,
    misses: u64,
    evictions: u64,
    retained_paths: usize,
    retained_points: usize,
}

#[derive(Default)]
struct PathRenderCache {
    entries: HashMap<PathCacheKey, CachedPath>,
    insertion_order: VecDeque<PathCacheKey>,
    points: usize,
    observation: Option<PathCacheObservation>,
}
impl PathRenderCache {
    #[cfg(test)]
    fn get_or_insert(&mut self, object: &Object, tolerance: f64) -> DisplayPath {
        let bucket = crate::display_curves::quality_bucket(
            crate::display_curves::TARGET_PHYSICAL_ERROR_PX / tolerance,
            1.,
            crate::placement::AffinePlacement::identity(),
        )
        .unwrap();
        self.get_path(&object.local_path(), bucket)
    }
    fn get_path(
        &mut self,
        path: &kurbo::BezPath,
        bucket: crate::display_curves::QualityBucket,
    ) -> DisplayPath {
        let key = PathCacheKey {
            source: path_source_key(path),
            bucket: bucket.step,
        };
        if let Some(entry) = self.entries.get(&key) {
            if let Some(observation) = &mut self.observation {
                observation.hits += 1;
            }
            return entry.display.clone();
        }
        if let Some(observation) = &mut self.observation {
            observation.misses += 1;
        }
        let display = display_with_budget(path, bucket);
        let points = display.subpaths.iter().map(Vec::len).sum();
        if points > MAX_CACHED_POINTS {
            return display;
        }
        while self.entries.len() >= MAX_CACHED_PATHS
            || self.points.saturating_add(points) > MAX_CACHED_POINTS
        {
            let oldest = self
                .insertion_order
                .pop_front()
                .expect("over-budget cache is nonempty");
            let removed = self.entries.remove(&oldest).expect("queued path is cached");
            self.points -= removed.points;
            if let Some(observation) = &mut self.observation {
                observation.evictions += 1;
            }
        }
        self.points += points;
        self.insertion_order.push_back(key);
        self.entries.insert(
            key,
            CachedPath {
                display: display.clone(),
                points,
            },
        );
        display
    }
}
thread_local! {
    static PATH_RENDER_CACHE: RefCell<PathRenderCache> = RefCell::new(PathRenderCache::default());
}
pub(super) fn begin_observation() {
    PATH_RENDER_CACHE
        .with(|cache| cache.borrow_mut().observation = Some(PathCacheObservation::default()));
}

pub(super) fn finish_observation() -> PathCacheObservation {
    PATH_RENDER_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let mut observation = cache.observation.take().unwrap_or_default();
        observation.retained_paths = cache.entries.len();
        observation.retained_points = cache.points;
        observation
    })
}

fn path_source_key(path: &kurbo::BezPath) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for element in path.elements() {
        std::mem::discriminant(element).hash(&mut hasher);
        let mut point = |p: kurbo::Point| {
            hasher.write_u64(p.x.to_bits());
            hasher.write_u64(p.y.to_bits());
        };
        match *element {
            kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p) => point(p),
            kurbo::PathEl::QuadTo(a, b) => {
                point(a);
                point(b);
            }
            kurbo::PathEl::CurveTo(a, b, c) => {
                point(a);
                point(b);
                point(c);
            }
            kurbo::PathEl::ClosePath => {}
        }
    }
    hasher.finish()
}
fn display_with_budget(
    path: &kurbo::BezPath,
    requested: crate::display_curves::QualityBucket,
) -> DisplayPath {
    use crate::display_curves::{flatten_result, DisplayCurveError, QualityBucket};
    for attempt in 0..3 {
        let bucket = QualityBucket {
            step: requested.step.saturating_sub(attempt * 8),
        };
        match flatten_result(path, bucket) {
            Ok(result) => {
                return DisplayPath {
                    subpaths: Arc::new(result.subpaths),
                    degraded: attempt > 0,
                    placeholder: false,
                }
            }
            Err(DisplayCurveError::ResourceLimit { .. }) => {}
            Err(_) => break,
        }
    }
    // A marked control-bounds placeholder is explicit, bounded and never masquerades
    // as a partially truncated source path. Full source remains editable/exportable.
    let mut bounds: Option<kurbo::Rect> = None;
    let mut include = |point: kurbo::Point| {
        if point.x.is_finite() && point.y.is_finite() {
            bounds = Some(bounds.map_or(kurbo::Rect::from_points(point, point), |r| {
                r.union_pt(point)
            }));
        }
    };
    for element in path.elements() {
        match *element {
            kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p) => include(p),
            kurbo::PathEl::QuadTo(a, b) => {
                include(a);
                include(b);
            }
            kurbo::PathEl::CurveTo(a, b, c) => {
                include(a);
                include(b);
                include(c);
            }
            kurbo::PathEl::ClosePath => {}
        }
    }
    let paths = bounds
        .map(|r| {
            vec![vec![
                [r.x0, r.y0],
                [r.x1, r.y0],
                [r.x1, r.y1],
                [r.x0, r.y1],
                [r.x0, r.y0],
            ]]
        })
        .unwrap_or_default();
    DisplayPath {
        subpaths: Arc::new(paths),
        degraded: true,
        placeholder: true,
    }
}
pub(super) fn display_path(
    ctx: &egui::Context,
    path: &kurbo::BezPath,
    zoom: f32,
    placement: crate::placement::AffinePlacement,
) -> DisplayPath {
    let display = match crate::display_curves::quality_bucket(
        f64::from(zoom),
        f64::from(ctx.pixels_per_point()),
        placement,
    ) {
        Ok(bucket) => PATH_RENDER_CACHE.with(|cache| cache.borrow_mut().get_path(path, bucket)),
        Err(_) => display_with_budget(
            path,
            crate::display_curves::QualityBucket { step: i32::MAX },
        ),
    };
    if display.degraded {
        ctx.data_mut(|data| {
            let id = egui::Id::new(DISPLAY_WARNING);
            let level = data
                .get_temp::<u8>(id)
                .unwrap_or(0)
                .max(if display.placeholder { 2 } else { 1 });
            data.insert_temp(id, level);
        });
    }
    display
}

#[cfg(test)]
mod tests {
    use super::super::tests::rectangle;
    use super::*;
    use crate::document::Geometry;

    #[test]
    fn observation_counts_hits_misses_and_evictions() {
        let mut cache = PathRenderCache {
            observation: Some(PathCacheObservation::default()),
            ..Default::default()
        };
        let object = rectangle(1, 10.);
        cache.get_or_insert(&object, 0.1);
        cache.get_or_insert(&object, 0.1);
        for id in 2..=MAX_CACHED_PATHS as u64 + 1 {
            cache.get_or_insert(&rectangle(id, id as f64 + 10.), 0.1);
        }
        let observation = cache.observation.take().unwrap();
        assert_eq!(observation.hits, 1);
        assert_eq!(observation.misses, (MAX_CACHED_PATHS + 1) as u64);
        assert_eq!(observation.evictions, 1);
    }

    #[test]
    fn render_cache_reuses_unchanged_source_and_invalidates_geometry() {
        let mut cache = PathRenderCache::default();
        let object = rectangle(1, 10.0);
        let first = cache.get_or_insert(&object, 0.1);
        let second = cache.get_or_insert(&object, 0.1);
        assert_eq!(first, second);
        assert_eq!(cache.entries.len(), 1);

        let mut moved = object.clone();
        moved.origin[0] += 0.25;
        cache.get_or_insert(&moved, 0.1);
        assert_eq!(cache.entries.len(), 2);
    }

    #[test]
    fn render_cache_ignore_pose_but_not_canonical_source() {
        let mut cache = PathRenderCache::default();
        let object = rectangle(1, 10.0);
        cache.get_or_insert(&object, 0.1);
        let mut posed = object.clone();
        posed.placement =
            crate::placement::AffinePlacement::new([0.0, 1.0, -1.0, 0.0, 180.0, 15.0]).unwrap();
        cache.get_or_insert(&posed, 0.1);
        assert_eq!(cache.entries.len(), 1);
    }

    #[test]
    fn render_cache_keys_zoom_tolerance_and_is_bounded() {
        let mut cache = PathRenderCache::default();
        let object = rectangle(1, 10.0);
        cache.get_or_insert(&object, 0.1);
        cache.get_or_insert(&object, 0.05);
        assert_eq!(cache.entries.len(), 2);

        for id in 2..=(MAX_CACHED_PATHS as u64 + 20) {
            cache.get_or_insert(&rectangle(id, id as f64), 0.1);
        }
        assert_eq!(cache.entries.len(), cache.insertion_order.len());
        assert!(cache.entries.len() <= MAX_CACHED_PATHS);
        assert!(cache.points <= MAX_CACHED_POINTS);
        assert_eq!(
            cache.points,
            cache
                .entries
                .values()
                .map(|entry| entry.points)
                .sum::<usize>()
        );
    }

    #[test]
    fn point_budget_evicts_even_when_entry_limit_is_not_reached() {
        let mut cache = PathRenderCache::default();
        let bucket = crate::display_curves::QualityBucket { step: 0 };
        for offset in 0..3 {
            let mut path = kurbo::BezPath::new();
            path.move_to((0., offset as f64));
            for x in 1..90_000 {
                path.line_to((x as f64, (x % 2 + offset) as f64));
            }
            assert!(!cache.get_path(&path, bucket).degraded);
        }
        assert_eq!(cache.entries.len(), 2);
        assert_eq!(cache.insertion_order.len(), 2);
        assert_eq!(cache.points, 180_000);
    }

    #[test]
    fn dense_scan_reuses_both_display_buckets_in_reverse_order() {
        let mut cache = PathRenderCache {
            observation: Some(PathCacheObservation::default()),
            ..Default::default()
        };
        let mut object = rectangle(1, 0.);
        for index in 0..10_000 {
            object.origin[0] = index as f64;
            cache.get_or_insert(&object, 0.1);
            cache.get_or_insert(&object, 0.05);
        }
        for index in (0..10_000).rev() {
            object.origin[0] = index as f64;
            cache.get_or_insert(&object, 0.05);
            cache.get_or_insert(&object, 0.1);
        }
        let observation = cache.observation.unwrap();
        assert_eq!(observation.misses, 20_000);
        assert_eq!(observation.hits, 20_000);
        assert_eq!(observation.evictions, 0);
        assert!(cache.points <= MAX_CACHED_POINTS);
    }

    #[test]
    fn physical_render_cache_reuses_bucket_and_preserves_document_sources() {
        use crate::display_curves::quality_bucket;
        let mut object = rectangle(1, 10.);
        object.geometry = Geometry::Ellipse;
        let before = serde_json::to_vec(&object).unwrap();
        let path = object.local_path();
        let mut cache = PathRenderCache::default();
        let bucket = quality_bucket(3.91, 2., object.placement).unwrap();
        let first = cache.get_path(&path, bucket);
        let nearby = cache.get_path(&path, quality_bucket(3.93, 2., object.placement).unwrap());
        assert!(Arc::ptr_eq(&first.subpaths, &nearby.subpaths));
        assert!(!first.degraded);
        assert!(!first.placeholder);
        object.placement.matrix[4] = 200.;
        let translated = cache.get_path(&path, quality_bucket(3.91, 2., object.placement).unwrap());
        assert!(Arc::ptr_eq(&first.subpaths, &translated.subpaths));
        object.placement.matrix[0] = 10.;
        let scaled = cache.get_path(&path, quality_bucket(3.91, 2., object.placement).unwrap());
        assert!(!Arc::ptr_eq(&first.subpaths, &scaled.subpaths));
        object.placement = crate::placement::AffinePlacement::identity();
        assert_eq!(serde_json::to_vec(&object).unwrap(), before);
        assert!(path
            .elements()
            .iter()
            .any(|el| matches!(el, kurbo::PathEl::CurveTo(..))));
    }

    #[test]
    fn exhausted_display_quality_is_complete_marked_and_cached_not_retried() {
        let mut path = kurbo::BezPath::new();
        path.move_to((0., 0.));
        for _ in 0..2000 {
            path.curve_to((1e9, 1e9), (-1e9, 1e9), (0., 0.));
        }
        let before = path.clone();
        let bucket = crate::display_curves::QualityBucket { step: 100 };
        let mut cache = PathRenderCache::default();
        let first = cache.get_path(&path, bucket);
        assert!(first.degraded && first.placeholder);
        assert_eq!(first.subpaths.len(), 1);
        assert_eq!(first.subpaths[0].len(), 5);
        let repeated = cache.get_path(&path, bucket);
        assert!(Arc::ptr_eq(&first.subpaths, &repeated.subpaths));
        assert_eq!(cache.points, 5);
        assert_eq!(cache.entries.len(), 1);
        assert_eq!(path, before);
    }

    #[test]
    fn render_zoom_cache_comparison_retains_quality_without_per_step_refinement() {
        let mut object = rectangle(1, 10.);
        object.geometry = Geometry::Ellipse;
        object.size = [40., 40.];
        let path = object.local_path();
        let started = std::time::Instant::now();
        let mut old_points = 0;
        let mut old_keys = std::collections::HashSet::new();
        for index in 0..200 {
            let zoom = 3.90 + f64::from(index) * 0.001;
            let tolerance = 0.35 / zoom;
            old_keys.insert(tolerance.to_bits());
            kurbo::flatten(path.elements().iter().copied(), tolerance, |_| {
                old_points += 1
            });
        }
        let old_time = started.elapsed();
        let started = std::time::Instant::now();
        let mut cache = PathRenderCache::default();
        for index in 0..200 {
            let zoom = 3.90 + f64::from(index) * 0.001;
            let bucket = crate::display_curves::quality_bucket(zoom, 2., object.placement).unwrap();
            assert!(!cache.get_path(&path, bucket).degraded);
        }
        let new_time = started.elapsed();
        assert_eq!(old_keys.len(), 200);
        assert_eq!(cache.entries.len(), 2);
        assert!(cache
            .entries
            .values()
            .all(|entry| entry.points > old_points / 200));
        eprintln!("render zoom corpus: old200 refinements {:?}, new2 refinements+198 hits {:?}; old mean points={}, new cached points={}",old_time,new_time,old_points/200,cache.points);
    }
}
