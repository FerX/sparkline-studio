//! Bounded vector input shared by the area overlay and pattern views.
use crate::{
    document::{ArtworkProcessingPolicy, ContentSource, Geometry, Object},
    placement::AffinePlacement,
};
use kurbo::BezPath;

pub(super) const MAX_ELEMENTS: usize = 250_000;

pub(super) struct Vector {
    pub id: u64,
    pub code: bool,
    geometry: Geometry,
    origin: [f64; 2],
    size: [f64; 2],
    placement: AffinePlacement,
}

impl Vector {
    pub fn capture(o: &Object, budget: &mut usize) -> Result<Option<Self>, ()> {
        if !o.visible
            || !o.processing_assigned
            || o.is_no_go()
            || o.processing_policy == ArtworkProcessingPolicy::ReferenceOnly
            || matches!(o.geometry, Geometry::Image { .. })
        {
            return Ok(None);
        }
        *budget = budget
            .checked_sub(match &o.geometry {
                Geometry::Path { ops } => ops.len().max(1),
                _ => 16,
            })
            .ok_or(())?;
        Ok(Some(Self {
            id: o.id,
            code: matches!(o.content_source, Some(ContentSource::Code(_))),
            geometry: o.geometry.clone(),
            origin: o.origin,
            size: o.size,
            placement: o.placement,
        }))
    }

    pub fn path(self) -> BezPath {
        self.placement
            .map_path(self.geometry.path(self.origin, self.size))
    }
}
