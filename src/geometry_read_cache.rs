//! Bounded, view-owned cache for exact canonical artwork bounds.
//!
//! The caller supplies a monotonically changing document epoch. Every accepted
//! source mutation, Undo/Redo and whole-document replacement must change that
//! epoch before another read. Cache values never enter document serialization.

use crate::document::Object;
use kurbo::Rect;
use std::collections::HashMap;

pub const DEFAULT_BOUNDS_CACHE_ENTRIES: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectBounds {
    pub world: Rect,
    pub world_size: [f64; 2],
}

impl ObjectBounds {
    fn from_object(object: &Object) -> Self {
        let world = object.bounds();
        Self {
            world,
            world_size: [world.width(), world.height()],
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GeometryReadCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub bypasses: u64,
}

#[derive(Debug)]
pub struct GeometryReadCache {
    epoch: Option<u64>,
    entries: HashMap<u64, ObjectBounds>,
    max_entries: usize,
    stats: GeometryReadCacheStats,
}

impl Default for GeometryReadCache {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_BOUNDS_CACHE_ENTRIES)
            .expect("the default geometry cache capacity is valid")
    }
}

impl GeometryReadCache {
    pub fn with_capacity(max_entries: usize) -> Result<Self, String> {
        if max_entries == 0 {
            return Err("Geometry read cache capacity must be positive".into());
        }
        Ok(Self {
            epoch: None,
            entries: HashMap::new(),
            max_entries,
            stats: GeometryReadCacheStats::default(),
        })
    }

    /// Return canonical Page-local world bounds for `object`.
    ///
    /// A changed epoch invalidates every prior entry, including an entry with
    /// the same object ID from a replaced document.
    pub fn bounds(&mut self, epoch: u64, object: &Object) -> ObjectBounds {
        self.sync_epoch(epoch);
        if let Some(&bounds) = self.entries.get(&object.id) {
            self.stats.hits = self.stats.hits.saturating_add(1);
            return bounds;
        }

        let bounds = ObjectBounds::from_object(object);
        self.stats.misses = self.stats.misses.saturating_add(1);
        // Retain the admitted entries for the epoch so a long scan cannot
        // eject them before the next pass.
        if self.entries.len() < self.max_entries {
            self.entries.insert(object.id, bounds);
        } else {
            self.stats.bypasses = self.stats.bypasses.saturating_add(1);
        }
        bounds
    }

    pub fn clear(&mut self) {
        self.epoch = None;
        self.entries.clear();
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn stats(&self) -> GeometryReadCacheStats {
        self.stats
    }

    fn sync_epoch(&mut self, epoch: u64) {
        if self.epoch != Some(epoch) {
            self.entries.clear();
            self.epoch = Some(epoch);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::{ContentSource, Document, Geometry, Op},
        generators::StoredCode,
    };
    use std::{hint::black_box, time::Instant};

    fn complex_object(ops: usize) -> Object {
        assert!(ops >= 2);
        let mut path = Vec::with_capacity(ops);
        path.push(Op::M([0.0, 0.0]));
        for index in 1..ops {
            path.push(Op::L([
                (index % 100) as f64 / 100.0,
                (index / 100) as f64 / 100.0,
            ]));
        }
        let mut document = Document::default();
        let id = document.add(
            "cache fixture",
            Geometry::Path { ops: path },
            [12.25, -3.5],
            [84.0, 31.0],
        );
        document
            .objects
            .into_iter()
            .find(|object| object.id == id)
            .unwrap()
    }

    #[test]
    fn warm_hit_is_exact_and_does_not_repeat_a_miss() {
        let object = complex_object(10_000);
        let expected = object.bounds();
        let mut cache = GeometryReadCache::with_capacity(2).unwrap();

        let cold = cache.bounds(7, &object);
        let warm = cache.bounds(7, &object);

        assert_eq!(cold.world, expected);
        assert_eq!(warm, cold);
        assert_eq!(cache.stats().hits, 1);
        assert_eq!(cache.stats().misses, 1);
    }

    #[test]
    fn epoch_change_invalidates_reused_object_id_and_pose() {
        let object = complex_object(64);
        let mut replacement = object.clone();
        replacement.origin = [400.0, 500.0];
        replacement.placement = replacement
            .placement
            .rotate_about_world(0.37, replacement.bounds().center())
            .unwrap();
        assert_eq!(replacement.id, object.id);
        let mut cache = GeometryReadCache::default();

        let first = cache.bounds(10, &object);
        let second = cache.bounds(11, &replacement);

        assert_ne!(first.world, second.world);
        assert_eq!(second.world, replacement.bounds());
        assert_eq!(cache.stats().misses, 2);
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn over_capacity_reads_keep_admitted_bounds_and_compute_exact_results() {
        let mut document = Document::default();
        for index in 0..3 {
            document.add(
                "Object",
                Geometry::Rectangle,
                [index as f64 * 10.0, 0.0],
                [5.0, 5.0],
            );
        }
        let mut cache = GeometryReadCache::with_capacity(2).unwrap();
        for _ in 0..2 {
            for object in &document.objects {
                assert_eq!(cache.bounds(1, object).world, object.bounds());
            }
        }

        assert_eq!(cache.len(), 2);
        assert_eq!(cache.stats().hits, 2);
        assert_eq!(cache.stats().misses, 4);
        assert_eq!(cache.stats().bypasses, 2);
    }

    #[test]
    fn dense_epoch_reuses_exact_bounds_after_order_changes() {
        let template = complex_object(4);
        let objects: Vec<_> = (0..10_000)
            .map(|id| {
                let mut object = template.clone();
                object.id = id;
                object.origin[0] = id as f64;
                object
            })
            .collect();
        let mut cache = GeometryReadCache::default();
        for object in &objects {
            assert_eq!(cache.bounds(7, object).world, object.bounds());
        }
        for object in objects.iter().rev() {
            assert_eq!(cache.bounds(7, object).world, object.bounds());
        }
        assert_eq!(cache.stats().hits, 10_000);
        assert_eq!(cache.stats().misses, 10_000);
        assert_eq!(cache.stats().bypasses, 0);
    }

    #[test]
    fn code_source_preserves_declared_bounds_semantics() {
        let mut document = Document::default();
        let id = document.add(
            "code",
            Geometry::Path {
                ops: vec![Op::M([0.0, 0.0]), Op::L([0.1, 0.1])],
            },
            [4.0, 7.0],
            [80.0, 30.0],
        );
        let object = document
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap();
        object.content_source = Some(ContentSource::Code(Box::new(StoredCode::qr("cache"))));
        object.placement = object
            .placement
            .rotate_about_world(0.25, object.local_bounds().center())
            .unwrap();
        let expected = object.bounds();
        let mut cache = GeometryReadCache::default();

        assert_eq!(cache.bounds(1, object).world, expected);
    }

    #[test]
    fn zero_capacity_is_rejected_and_clear_removes_entries() {
        assert!(GeometryReadCache::with_capacity(0).is_err());
        let object = complex_object(4);
        let mut cache = GeometryReadCache::default();
        cache.bounds(1, &object);
        cache.clear();
        assert!(cache.is_empty());
    }

    #[test]
    #[ignore = "release-only diagnostic; run with cargo test --release -- --ignored --nocapture"]
    #[allow(clippy::assertions_on_constants)]
    fn release_benchmark_10k_bounds_cold_and_warm() {
        assert!(
            !cfg!(debug_assertions),
            "run this diagnostic with cargo test --release"
        );
        let object = complex_object(10_000);
        for _ in 0..8 {
            black_box(object.bounds());
        }
        let mut cache = GeometryReadCache::default();
        black_box(cache.bounds(1, &object));

        const BATCHES: usize = 35;
        const DISCARD: usize = 5;
        const DIRECT_PER_BATCH: usize = 20;
        const WARM_PER_BATCH: usize = 5_000;
        let mut direct = Vec::with_capacity(BATCHES);
        let mut cold = Vec::with_capacity(BATCHES);
        let mut warm = Vec::with_capacity(BATCHES);
        let mut epoch = 10_u64;
        for batch in 0..BATCHES {
            let direct_start = Instant::now();
            for _ in 0..DIRECT_PER_BATCH {
                black_box(object.bounds());
            }
            direct.push(direct_start.elapsed().as_nanos() / DIRECT_PER_BATCH as u128);

            epoch += 1;
            let cold_start = Instant::now();
            black_box(cache.bounds(epoch, &object));
            cold.push(cold_start.elapsed().as_nanos());

            let warm_start = Instant::now();
            for _ in 0..WARM_PER_BATCH {
                black_box(cache.bounds(epoch, &object));
            }
            warm.push(warm_start.elapsed().as_nanos() / WARM_PER_BATCH as u128);

            // Alternate an extra untimed direct read so every measured batch
            // does not have an identical cache/thermal predecessor.
            if batch % 2 == 0 {
                black_box(object.bounds());
            }
        }

        fn report(name: &str, mut samples: Vec<u128>) {
            samples.drain(..DISCARD);
            samples.sort_unstable();
            let median = samples[samples.len() / 2];
            let p95 = samples[(samples.len() * 95 / 100).min(samples.len() - 1)];
            eprintln!("10k bounds {name}: median {median} ns, p95 {p95} ns");
        }
        report("direct", direct);
        report("cold", cold);
        report("warm", warm);
    }
}
