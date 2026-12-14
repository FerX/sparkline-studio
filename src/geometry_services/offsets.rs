//! Partition offset sources without changing their curves or fill topology.

use super::{
    close_open_offset, closed_offset, flatten_closed_paths, offset_closed,
    parallel_open_cancellable, planar_proposal, validate_path, GeometryError, GeometryProposal,
    LineJoin, OffsetSide, OpenCap, PlanarOptions,
};
use kurbo::{BezPath, PathEl};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(crate) struct OffsetTopology {
    pub(crate) has_open: bool,
    pub(crate) has_closed: bool,
}

impl OffsetTopology {
    pub(crate) fn detect(paths: &[BezPath]) -> Self {
        let mut topology = Self::default();
        for path in paths {
            let mut open = false;
            for element in path.elements() {
                match element {
                    PathEl::MoveTo(_) => {
                        topology.has_open |= open;
                        open = true;
                    }
                    PathEl::ClosePath => {
                        topology.has_closed = true;
                        open = false;
                    }
                    _ => {}
                }
            }
            topology.has_open |= open;
            if topology.has_open && topology.has_closed {
                break;
            }
        }
        topology
    }
}

pub(crate) enum OffsetComponent {
    Open(BezPath),
    ClosedRegion(BezPath),
}

impl OffsetComponent {
    pub(crate) fn is_open(&self) -> bool {
        matches!(self, Self::Open(_))
    }

    pub(crate) fn calculate(
        &self,
        distance_mm: f64,
        side: OffsetSide,
        join: LineJoin,
        cap_open: Option<OpenCap>,
        options: PlanarOptions,
        cancel: &AtomicBool,
    ) -> Result<GeometryProposal, GeometryError> {
        checkpoint(cancel)?;
        let result = match (self, cap_open) {
            (Self::ClosedRegion(path), _) => {
                let distance = match side {
                    OffsetSide::Left => distance_mm,
                    OffsetSide::Right => -distance_mm,
                };
                offset_closed(std::slice::from_ref(path), distance, join, options)
            }
            (Self::Open(path), Some(cap)) => {
                close_open_offset(path, distance_mm, join, cap, options)
            }
            (Self::Open(path), None) => {
                parallel_open_cancellable(path, distance_mm, side, join, options, cancel)
            }
        }?;
        checkpoint(cancel)?;
        Ok(result)
    }
}

/// Keep the closed region at the first closed subpath for persisted linked results.
pub(crate) fn offset_components(
    source: &BezPath,
    cancel: &AtomicBool,
) -> Result<Vec<OffsetComponent>, GeometryError> {
    checkpoint(cancel)?;
    validate_path(source)?;
    let elements = source.elements();
    let mut components = Vec::new();
    let mut region = BezPath::new();
    let mut region_index = None;
    let mut start = 0;
    for end in 1..=elements.len() {
        checkpoint(cancel)?;
        if !matches!(elements.get(end), None | Some(PathEl::MoveTo(_))) {
            continue;
        }
        let subpath = &elements[start..end];
        if matches!(subpath.last(), Some(PathEl::ClosePath)) {
            region_index.get_or_insert(components.len());
            region.extend(subpath.iter().copied());
        } else {
            components.push(OffsetComponent::Open(BezPath::from_vec(subpath.to_vec())));
        }
        start = end;
    }
    if let Some(index) = region_index {
        components.insert(index, OffsetComponent::ClosedRegion(region));
    }
    checkpoint(cancel)?;
    Ok(components)
}

pub(crate) fn unite_open_bands(
    bands: &BezPath,
    options: PlanarOptions,
    cancel: &AtomicBool,
) -> Result<GeometryProposal, GeometryError> {
    checkpoint(cancel)?;
    let shapes = flatten_closed_paths(std::slice::from_ref(bands), options.flatten_tolerance_mm)?;
    let united = closed_offset::unite_bands(&shapes, options.grid_mm, cancel)?;
    checkpoint(cancel)?;
    planar_proposal(united, options, "fixed-grid-open-band-union")
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), GeometryError> {
    if cancel.load(Ordering::Relaxed) {
        Err(GeometryError::Cancelled)
    } else {
        Ok(())
    }
}
