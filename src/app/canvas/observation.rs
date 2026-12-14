//! Measurements scoped to a single traversal of the canvas artwork loop.
use super::display_paths::{self, PathCacheObservation};
use crate::geometry_read_cache::GeometryReadCacheStats;
use std::time::Instant;

#[derive(serde::Serialize)]
struct BoundsObservation {
    hits: u64,
    misses: u64,
    bypasses: u64,
}

#[derive(serde::Serialize)]
pub(in crate::app) struct ArtworkLoopObservation {
    app_pass: u64,
    elapsed_ms: f64,
    bounds: BoundsObservation,
    paths: PathCacheObservation,
}

pub(super) struct ArtworkLoopSample {
    start: Instant,
    before: GeometryReadCacheStats,
}

impl ArtworkLoopSample {
    pub(super) fn begin(before: GeometryReadCacheStats) -> Self {
        display_paths::begin_observation();
        Self {
            start: Instant::now(),
            before,
        }
    }

    pub(super) fn finish(
        self,
        app_pass: u64,
        after: GeometryReadCacheStats,
    ) -> ArtworkLoopObservation {
        ArtworkLoopObservation {
            app_pass,
            elapsed_ms: self.start.elapsed().as_secs_f64() * 1000.,
            bounds: BoundsObservation {
                hits: after.hits.saturating_sub(self.before.hits),
                misses: after.misses.saturating_sub(self.before.misses),
                bypasses: after.bypasses.saturating_sub(self.before.bypasses),
            },
            paths: display_paths::finish_observation(),
        }
    }
}
