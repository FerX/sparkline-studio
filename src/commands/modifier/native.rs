//! Native free-offset preparation and contributor mapping.
use crate::geometry_services::{
    self as geometry,
    offsets::{offset_components, unite_open_bands, OffsetComponent},
    GeometryDiagnostic, GeometryProposal, LineJoin, OffsetSide, OpenCap, PlanarOptions,
};
use kurbo::{BezPath, Rect};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) enum ModifierOutputProvenance {
    Mapped {
        sources: Vec<Vec<crate::document::ImportedSource>>,
        mapping: Vec<usize>,
    },
    Combined(Vec<crate::document::ImportedSource>),
}

impl ModifierOutputProvenance {
    pub(super) fn for_output(&self, output: usize) -> Option<&[crate::document::ImportedSource]> {
        match self {
            Self::Mapped { sources, mapping } => {
                sources.get(*mapping.get(output)?).map(Vec::as_slice)
            }
            Self::Combined(provenance) => Some(provenance),
        }
    }
}

pub(super) fn modifier_output_provenance(
    sources: &[crate::document::Object],
    output_sources: Option<&[usize]>,
    output_count: usize,
) -> Result<ModifierOutputProvenance, String> {
    if sources.is_empty() {
        return Err("Modifier provenance has no source".into());
    }
    if let Some(mapping) = output_sources {
        if mapping.len() != output_count {
            return Err("Modifier provenance mapping is incomplete".into());
        }
        let canonical = sources
            .iter()
            .map(|source| {
                crate::document::Object::canonical_imported_contributors(
                    source
                        .imported_source
                        .iter()
                        .chain(&source.contributor_provenance)
                        .cloned(),
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        if mapping.iter().any(|index| *index >= canonical.len()) {
            return Err("Modifier provenance references a missing source".into());
        }
        Ok(ModifierOutputProvenance::Mapped {
            sources: canonical,
            mapping: mapping.to_vec(),
        })
    } else {
        let combined = crate::document::Object::canonical_imported_contributors(
            sources
                .iter()
                .flat_map(|source| {
                    source
                        .imported_source
                        .iter()
                        .chain(&source.contributor_provenance)
                })
                .cloned(),
        )?;
        Ok(ModifierOutputProvenance::Combined(combined))
    }
}

pub(crate) struct OffsetSettings {
    pub(crate) distance: f64,
    pub(crate) count: usize,
    pub(crate) step: f64,
    pub(crate) side: u8,
    pub(crate) close: bool,
    pub(crate) cap: u8,
    pub(crate) join: LineJoin,
    pub(crate) options: PlanarOptions,
}
#[derive(Debug)]
pub(crate) enum ModifierComputeError {
    Geometry(geometry::GeometryError),
    Cancelled,
    OutputCapacity,
}

impl std::fmt::Display for ModifierComputeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Geometry(error) => error.fmt(formatter),
            Self::Cancelled => formatter.write_str("Modifier calculation cancelled"),
            Self::OutputCapacity => {
                formatter.write_str("The complete modifier result exceeds document capacity")
            }
        }
    }
}

impl From<geometry::GeometryError> for ModifierComputeError {
    fn from(error: geometry::GeometryError) -> Self {
        match error {
            geometry::GeometryError::Cancelled => Self::Cancelled,
            error => Self::Geometry(error),
        }
    }
}

pub(crate) fn compute_offsets_cancellable_indexed(
    paths: &[BezPath],
    s: OffsetSettings,
    cancel: &AtomicBool,
    mut completed_piece: impl FnMut(usize, usize),
) -> Result<GeometryProposal, ModifierComputeError> {
    let sides: &[OffsetSide] = match s.side {
        1 => &[OffsetSide::Right],
        2 => &[OffsetSide::Left, OffsetSide::Right],
        _ => &[OffsetSide::Left],
    };
    let cap = s.close.then_some(if s.cap == 1 {
        OpenCap::Round
    } else {
        OpenCap::Straight
    });
    let open_sides = if cap.is_some() { &sides[..1] } else { sides };
    let mut output = OffsetAssembly::default();
    let mut remaining_compound_elements = crate::document::MAX_PATH_OPERATIONS;
    for (source_index, path) in paths.iter().enumerate() {
        let components = offset_components(path, cancel)?;
        let open: Vec<_> = components.iter().filter(|piece| piece.is_open()).collect();
        let closed = components.iter().find(|piece| !piece.is_open());
        let calculate = |piece: &OffsetComponent, distance, side| {
            piece.calculate(distance, side, s.join, cap, s.options, cancel)
        };
        let mut record = |piece: GeometryProposal| -> Result<(), ModifierComputeError> {
            let produced = piece.paths.len();
            output.append(piece)?;
            completed_piece(source_index, produced);
            Ok(())
        };
        for index in 0..s.count {
            cancellation_checkpoint(cancel)?;
            let distance = s.distance + index as f64 * s.step;
            if let Some(region) = closed {
                for &side in sides {
                    let result = calculate(region, distance, side)?;
                    if components.len() > 1 {
                        reserve_compound_paths(&mut remaining_compound_elements, &result.paths)?;
                    }
                    record(result)?;
                }
            }
            if !open.is_empty() {
                for &side in open_sides {
                    let result = compose_open_offsets(
                        &open,
                        |piece| calculate(piece, distance, side),
                        cap.map(|_| s.options),
                        &mut remaining_compound_elements,
                        cancel,
                    )?;
                    if open.len() == 1 && closed.is_some() {
                        reserve_compound_paths(&mut remaining_compound_elements, &result.paths)?;
                    }
                    record(result)?;
                }
            }
        }
    }
    cancellation_checkpoint(cancel)?;
    output.finish()
}

fn compose_open_offsets(
    components: &[&OffsetComponent],
    calculate: impl Fn(&OffsetComponent) -> Result<GeometryProposal, geometry::GeometryError>,
    unite_caps: Option<PlanarOptions>,
    remaining_elements: &mut usize,
    cancel: &AtomicBool,
) -> Result<GeometryProposal, ModifierComputeError> {
    if let [component] = components {
        return Ok(calculate(component)?);
    }
    let mut compound = BezPath::new();
    let mut output = OffsetAssembly::default();
    for component in components {
        let mut piece = calculate(component)?;
        reserve_compound_paths(remaining_elements, &piece.paths)?;
        piece
            .diagnostics
            .retain(|diagnostic| !output.diagnostics.contains(diagnostic));
        for path in output.merge_metadata(piece) {
            cancellation_checkpoint(cancel)?;
            compound.extend(path.elements().iter().copied());
        }
    }
    if let Some(options) = unite_caps {
        let united = unite_open_bands(&compound, options, cancel)?;
        reserve_compound_paths(remaining_elements, &united.paths)?;
        compound = united
            .paths
            .iter()
            .flat_map(|path| path.elements().iter().copied())
            .collect::<BezPath>();
        output.bounds = Some(united.bounds);
        output.max_error_mm += united.max_error_mm;
        output.diagnostics.extend(united.diagnostics);
    }
    output.paths.push(compound);
    output.finish()
}

fn reserve_compound_paths(
    remaining: &mut usize,
    paths: &[BezPath],
) -> Result<(), ModifierComputeError> {
    *remaining = paths
        .iter()
        .try_fold(*remaining, |left, path| {
            left.checked_sub(path.elements().len())
        })
        .ok_or(ModifierComputeError::OutputCapacity)?;
    Ok(())
}

#[derive(Default)]
struct OffsetAssembly {
    paths: Vec<BezPath>,
    bounds: Option<Rect>,
    max_error_mm: f64,
    diagnostics: Vec<GeometryDiagnostic>,
}

impl OffsetAssembly {
    fn append(&mut self, result: GeometryProposal) -> Result<(), ModifierComputeError> {
        if self
            .paths
            .len()
            .checked_add(result.paths.len())
            .is_none_or(|len| len > crate::document::MAX_DOCUMENT_OBJECTS)
        {
            return Err(ModifierComputeError::OutputCapacity);
        }
        let paths = self.merge_metadata(result);
        self.paths.extend(paths);
        Ok(())
    }

    fn merge_metadata(&mut self, result: GeometryProposal) -> Vec<BezPath> {
        self.bounds = Some(
            self.bounds
                .map_or(result.bounds, |b| b.union(result.bounds)),
        );
        self.max_error_mm = self.max_error_mm.max(result.max_error_mm);
        self.diagnostics.extend(result.diagnostics);
        result.paths
    }

    fn finish(self) -> Result<GeometryProposal, ModifierComputeError> {
        Ok(GeometryProposal {
            paths: self.paths,
            bounds: self.bounds.ok_or(geometry::GeometryError::EmptyResult)?,
            max_error_mm: self.max_error_mm,
            diagnostics: self.diagnostics,
        })
    }
}

fn cancellation_checkpoint(cancel: &AtomicBool) -> Result<(), ModifierComputeError> {
    if cancel.load(Ordering::Relaxed) {
        Err(ModifierComputeError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offset_compound_capacity_counts_all_paths_across_passes() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((1., 0.));
        let mut remaining = 5;
        reserve_compound_paths(&mut remaining, std::slice::from_ref(&path)).unwrap();
        assert!(matches!(
            reserve_compound_paths(&mut remaining, &[path.clone(), path.clone()]),
            Err(ModifierComputeError::OutputCapacity)
        ));
        assert_eq!(remaining, 3);
        reserve_compound_paths(&mut remaining, &[path]).unwrap();
        assert_eq!(remaining, 1);
    }
}
