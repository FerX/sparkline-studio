//! Native modifier proposals and complete UI/AI output admission.
pub(crate) mod native;
use crate::document::{ArtworkNestingRole, ArtworkProcessingPolicy, Document, Geometry, Object};
use crate::geometry_services::{
    self as geometry, BooleanOperation, GeometryProposal, LineJoin, PlanarOptions,
};
use kurbo::{BezPath, Shape};
use native::{compute_offsets_cancellable_indexed, modifier_output_provenance, OffsetSettings};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BooleanKind {
    Union,
    Difference,
    Intersection,
    Xor,
}
impl BooleanKind {
    fn native(self) -> BooleanOperation {
        match self {
            Self::Union => BooleanOperation::Union,
            Self::Difference => BooleanOperation::Difference,
            Self::Intersection => BooleanOperation::Intersection,
            Self::Xor => BooleanOperation::Xor,
        }
    }
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    OutwardOrLeft,
    InwardOrRight,
    Both,
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Cap {
    Straight,
    Round,
}
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Join {
    Round,
    Bevel,
    Miter,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OffsetSpec {
    pub distance_mm: f64,
    pub count: usize,
    pub step_mm: f64,
    pub side: Side,
    pub close_open: bool,
    pub cap: Cap,
    pub join: Join,
    pub keep_original: bool,
    pub select_result: bool,
}
impl Default for OffsetSpec {
    fn default() -> Self {
        Self {
            distance_mm: 1.,
            count: 1,
            step_mm: 1.,
            side: Side::Both,
            close_open: false,
            cap: Cap::Straight,
            join: Join::Round,
            keep_original: true,
            select_result: true,
        }
    }
}
impl OffsetSpec {
    pub(crate) fn native_settings(&self) -> OffsetSettings {
        OffsetSettings {
            distance: self.distance_mm,
            count: self.count,
            step: self.step_mm,
            side: match self.side {
                Side::OutwardOrLeft => 0,
                Side::InwardOrRight => 1,
                Side::Both => 2,
            },
            close: self.close_open,
            cap: if self.cap == Cap::Round { 1 } else { 0 },
            join: match self.join {
                Join::Round => LineJoin::Round,
                Join::Bevel => LineJoin::Bevel,
                Join::Miter => LineJoin::Miter,
            },
            options: PlanarOptions::default(),
        }
    }
}

pub(crate) struct Publication<'a> {
    pub name: &'a str,
    pub keep_original: bool,
    pub select_result: bool,
    pub output_sources: Option<&'a [usize]>,
    pub base_id: Option<u64>,
}
pub struct Prepared {
    pub proposal: super::Proposal,
    pub created_count: usize,
    pub max_error_mm: f64,
    pub diagnostics: Vec<geometry::GeometryDiagnostic>,
}
fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Modifier calculation cancelled".into())
    } else {
        Ok(())
    }
}
fn sources(document: &Document, ids: &[u64], cancel: &AtomicBool) -> Result<Vec<Object>, String> {
    checkpoint(cancel)?;
    if ids.is_empty() {
        return Err("Modifier has no sources".into());
    }
    let mut unique = std::collections::HashSet::new();
    let mut sources = Vec::with_capacity(ids.len());
    for id in ids {
        checkpoint(cancel)?;
        if !unique.insert(*id) {
            return Err("Modifier sources are duplicated".into());
        }
        let object = document
            .objects
            .iter()
            .find(|o| o.id == *id)
            .ok_or("Modifier source no longer exists")?;
        if matches!(object.geometry, Geometry::Image { .. })
            || crate::reference_points::reference_point(object).is_some()
        {
            return Err(
                "Modifier requires vector paths, not raster images or reference points".into(),
            );
        }
        if object.is_no_go() {
            return Err("Return the no-go zone to artwork before applying modifiers".into());
        }
        sources.push(object.clone());
    }
    Ok(sources)
}
/// Admit all paths into one private candidate before any live document publication.
pub(crate) fn adopt(
    mut draft: Document,
    ids: &[u64],
    result: &GeometryProposal,
    options: Publication<'_>,
    cancel: &AtomicBool,
) -> Result<super::Proposal, String> {
    let sources = sources(&draft, ids, cancel)?;
    let mapped = options.output_sources.is_some();
    if !mapped
        && sources
            .iter()
            .any(|o| o.nesting_role == ArtworkNestingRole::CutoutPart)
        && sources
            .iter()
            .any(|o| o.nesting_role != ArtworkNestingRole::CutoutPart)
    {
        return Err("Modifier sources must share the usable cut-out role".into());
    }
    if !mapped && sources.iter().any(|o| o.location != sources[0].location) {
        return Err("Boolean sources must share one Page or Unplaced owner frame".into());
    }
    if result.paths.is_empty()
        || draft
            .objects
            .len()
            .checked_add(result.paths.len())
            .is_none_or(|n| n > crate::document::MAX_DOCUMENT_OBJECTS)
        || u64::try_from(result.paths.len())
            .ok()
            .and_then(|n| draft.next_id.checked_add(n))
            .is_none()
    {
        return Err("The complete modifier result exceeds document capacity or is empty".into());
    }
    let base = options
        .base_id
        .map(|id| {
            sources
                .iter()
                .find(|o| o.id == id)
                .ok_or("Modifier base is not a source")
        })
        .transpose()?;
    let provenance =
        modifier_output_provenance(&sources, options.output_sources, result.paths.len())?;
    let combined = if mapped {
        ArtworkProcessingPolicy::Any
    } else {
        ArtworkProcessingPolicy::combine_for_geometry(sources.iter().map(|o| o.processing_policy))?
    };
    if !result.max_error_mm.is_finite()
        || result.max_error_mm < 0.
        || ![
            result.bounds.x0,
            result.bounds.y0,
            result.bounds.x1,
            result.bounds.y1,
        ]
        .iter()
        .all(|n| n.is_finite())
    {
        return Err("Invalid geometry proposal metadata".into());
    }
    for path in &result.paths {
        checkpoint(cancel)?;
        geometry::validate_path(path).map_err(|e| e.to_string())?;
    }
    let mut created = Vec::new();
    for (index, path) in result.paths.iter().cloned().enumerate() {
        checkpoint(cancel)?;
        let source = if let Some(mapping) = options.output_sources {
            // Native contributor admission above validates every mapping index.
            &sources[mapping[index]]
        } else {
            base.unwrap_or(&sources[0])
        };
        let id = draft.add(options.name, Geometry::Rectangle, [0., 0.], [1., 1.]);
        let output = draft
            .objects
            .iter_mut()
            .find(|o| o.id == id)
            .expect("created identity");
        output.location = source.location;
        if source.nesting_role == ArtworkNestingRole::CutoutPart {
            output.nesting_role = source.nesting_role;
        }
        output.processing_assigned = source.processing_assigned;
        output.processing_policy = if mapped {
            source.processing_policy
        } else {
            combined
        };
        if output.processing_policy == ArtworkProcessingPolicy::ReferenceOnly {
            output.processing_assigned = false;
        }
        output.layer_id = source.layer_id;
        output.color = source.color;
        output.fill = source.fill;
        output.stroke_width_mm = source.stroke_width_mm;
        let contributors = provenance
            .for_output(index)
            .ok_or("Modifier provenance mapping is incomplete")?;
        output.imported_source = (contributors.len() == 1).then(|| contributors[0].clone());
        output.contributor_provenance = if contributors.len() > 1 {
            contributors.to_vec()
        } else {
            Vec::new()
        };
        super::replace_path(output, path)?;
        created.push(id);
    }
    if !options.keep_original {
        for object in draft.objects.iter_mut().filter(|o| ids.contains(&o.id)) {
            checkpoint(cancel)?;
            object.visible = false;
        }
    }
    let selection = if options.select_result {
        created
    } else {
        ids.iter()
            .copied()
            .filter(|id| draft.objects.iter().any(|o| o.id == *id && o.visible))
            .collect()
    };
    draft.validate()?;
    checkpoint(cancel)?;
    Ok(super::Proposal {
        document: draft,
        selection,
    })
}
fn combine_materials(
    left: GeometryProposal,
    right: GeometryProposal,
    operation: BooleanOperation,
    cancel: &AtomicBool,
) -> Result<GeometryProposal, String> {
    checkpoint(cancel)?;
    let mut output = geometry::boolean_closed(
        &left.paths,
        &right.paths,
        operation,
        PlanarOptions::default(),
    )
    .map_err(|error| error.to_string())?;
    checkpoint(cancel)?;
    output.max_error_mm += left.max_error_mm + right.max_error_mm;
    if !output.max_error_mm.is_finite() {
        return Err("Composed Boolean error bound is invalid".into());
    }
    for diagnostic in left.diagnostics.into_iter().chain(right.diagnostics) {
        if !output.diagnostics.contains(&diagnostic) {
            output.diagnostics.push(diagnostic);
        }
    }
    Ok(output)
}
fn reduce_materials(
    paths: &[BezPath],
    operation: BooleanOperation,
    cancel: &AtomicBool,
) -> Result<GeometryProposal, String> {
    let mut queue = std::collections::VecDeque::with_capacity(paths.len());
    for path in paths {
        checkpoint(cancel)?;
        geometry::validate_path(path).map_err(|e| e.to_string())?;
        queue.push_back(GeometryProposal {
            paths: vec![path.clone()],
            bounds: path.bounding_box(),
            max_error_mm: 0.,
            diagnostics: Vec::new(),
        });
    }
    while queue.len() > 1 {
        let left = queue.pop_front().expect("two materials");
        let right = queue.pop_front().expect("two materials");
        queue.push_back(combine_materials(left, right, operation, cancel)?);
    }
    queue
        .pop_front()
        .ok_or("Boolean requires source material".into())
}
/// Each object is its own material set. Do not apply EvenOdd parity across clip
/// objects for Union/Difference/Intersection; retain it within each source's holes.
pub(crate) fn prepare_boolean(
    paths: &[BezPath],
    operation: BooleanOperation,
    cancel: &AtomicBool,
) -> Result<GeometryProposal, String> {
    checkpoint(cancel)?;
    if paths.len() < 2 {
        return Err("Boolean requires at least two sources".into());
    }
    let mut output = if paths.len() == 2 || matches!(operation, BooleanOperation::Xor) {
        geometry::boolean_closed(
            &paths[..1],
            &paths[1..],
            operation,
            PlanarOptions::default(),
        )
        .map_err(|e| e.to_string())?
    } else if matches!(operation, BooleanOperation::Difference) {
        let clip = reduce_materials(&paths[1..], BooleanOperation::Union, cancel)?;
        let base = reduce_materials(&paths[..1], BooleanOperation::Union, cancel)?;
        combine_materials(base, clip, BooleanOperation::Difference, cancel)?
    } else {
        reduce_materials(paths, operation, cancel)?
    };
    checkpoint(cancel)?;
    if paths.len() > 2 {
        output.diagnostics.push(geometry::GeometryDiagnostic {
        code:"native-boolean-composition",
        message:format!("Combined {} distinct object materials using native {:?}; conservative composed error bound {} mm",paths.len(),operation,output.max_error_mm),
    });
    }
    Ok(output)
}

pub fn boolean(
    document: &Document,
    base: u64,
    others: &[u64],
    operation: BooleanKind,
    keep_original: bool,
    select_result: bool,
    cancel: &AtomicBool,
) -> Result<Prepared, String> {
    if others.is_empty() {
        return Err("Boolean requires at least two sources".into());
    }
    let ids = std::iter::once(base)
        .chain(others.iter().copied())
        .collect::<Vec<_>>();
    let sources = sources(document, &ids, cancel)?;
    if sources.iter().any(|o| o.location != sources[0].location) {
        return Err("Boolean sources must share one Page or Unplaced owner frame".into());
    }
    let mut paths = Vec::with_capacity(sources.len());
    for source in &sources {
        checkpoint(cancel)?;
        paths.push(source.path());
    }
    // Existing fixed-grid library calls are not interruptible internally. Check before
    // and after; the host worker remains cancellable and never adopts a late result.
    let result = prepare_boolean(&paths, operation.native(), cancel)?;
    checkpoint(cancel)?;
    let proposal = adopt(
        document.clone(),
        &ids,
        &result,
        Publication {
            name: "Boolean",
            keep_original,
            select_result,
            output_sources: None,
            base_id: Some(base),
        },
        cancel,
    )?;
    Ok(Prepared {
        proposal,
        created_count: result.paths.len(),
        max_error_mm: result.max_error_mm,
        diagnostics: result.diagnostics,
    })
}
pub fn offset(
    document: &Document,
    ids: &[u64],
    spec: &OffsetSpec,
    cancel: &AtomicBool,
) -> Result<Prepared, String> {
    if !spec.distance_mm.is_finite()
        || !(1..=1000).contains(&spec.count)
        || !spec.step_mm.is_finite()
        || !(0.001..=1000.).contains(&spec.step_mm)
    {
        return Err("Invalid native offset settings".into());
    }
    let sources = sources(document, ids, cancel)?;
    let mut paths = Vec::with_capacity(sources.len());
    for source in &sources {
        checkpoint(cancel)?;
        paths.push(source.path());
    }
    let mut mapping = Vec::new();
    let result = compute_offsets_cancellable_indexed(
        &paths,
        spec.native_settings(),
        cancel,
        |source, count| mapping.extend(std::iter::repeat_n(source, count)),
    )
    .map_err(|e| e.to_string())?;
    let proposal = adopt(
        document.clone(),
        ids,
        &result,
        Publication {
            name: "Offset",
            keep_original: spec.keep_original,
            select_result: spec.select_result,
            output_sources: Some(&mapping),
            base_id: None,
        },
        cancel,
    )?;
    Ok(Prepared {
        proposal,
        created_count: result.paths.len(),
        max_error_mm: result.max_error_mm,
        diagnostics: result.diagnostics,
    })
}
#[cfg(test)]
pub(crate) mod tests;
