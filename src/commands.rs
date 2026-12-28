//! Validated document proposals for discrete artwork editing operations.
mod arrangement;
pub mod boxes;
pub mod cad;
pub mod calibration;
pub mod code;
pub mod copies;
pub mod drawing;
pub mod effects;
pub mod image;
pub mod image_trace;
pub(crate) mod layer_removal;
pub mod live_shapes;
pub mod materials;
pub mod modifier;
pub mod nesting;
mod nesting_roles;
pub mod node_editing;
pub mod optimization;
pub mod path_corners;
pub mod path_editing;
pub mod photo;
pub mod preparation;
pub mod processing;
pub mod series;
pub mod snapping;
pub mod svg;
pub mod symbols;
pub mod text;
pub mod text_path;
use crate::document::{Document, Geometry, GroupId, Object, Op};
use crate::placement::{AffinePlacement, MirrorAxis};
pub use arrangement::ArrangementReference;
use kurbo::{BezPath, PathEl, Rect, Shape};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug)]
pub enum Axis {
    Horizontal,
    Vertical,
}
#[derive(Clone, Copy, Debug)]
pub enum Alignment {
    Start,
    Center,
    End,
}
#[derive(Clone, Debug)]
pub enum ArtworkCommand {
    Duplicate {
        offset: [f64; 2],
    },
    Translate {
        delta: [f64; 2],
    },
    SetCurveControl {
        index: usize,
        point: [f64; 2],
    },
    Rotate {
        degrees: f64,
    },
    RotateAbout {
        degrees: f64,
        pivot: [f64; 2],
    },
    ScaleAbout {
        factors: [f64; 2],
        pivot: [f64; 2],
    },
    Shear {
        axis: Axis,
        factor: f64,
        opposite: f64,
    },
    Mirror {
        axis: Axis,
    },
    ConvertToPath,
    ConvertPolylineToSmoothCurve,
    /// Every contour of a plain path becomes an object of its own.
    SeparateContours,
    Align {
        axis: Axis,
        alignment: Alignment,
    },
    AlignCenters,
    AlignTo {
        axis: Option<Axis>,
        alignment: Alignment,
        reference: ArrangementReference,
        as_block: bool,
    },
    DistributeGaps {
        axis: Axis,
        gap_mm: Option<f64>,
        /// Queue every unit together instead of spacing each row or column apart.
        single_line: bool,
    },
    Group,
    Ungroup,
    GroupIn {
        parent: crate::document::GroupId,
    },
    UngroupIn {
        parent: crate::document::GroupId,
    },
    Distribute {
        axis: Axis,
    },
    MatchSize {
        axis: Axis,
    },
    Delete,
    SetNoGo {
        enabled: bool,
    },
    CreateUsableCutout,
}

/// Contours of one object, each starting at its own move.
fn contours_of(path: &BezPath) -> Vec<BezPath> {
    let mut contours: Vec<BezPath> = Vec::new();
    for element in path.elements() {
        if matches!(element, PathEl::MoveTo(_)) || contours.is_empty() {
            contours.push(BezPath::new());
        }
        contours.last_mut().expect("just pushed").push(*element);
    }
    contours.retain(|contour| contour.segments().next().is_some());
    contours
}

/// Whether separating the contours of the selected paths would turn a hole into
/// an object of its own: a closed contour that starts inside another closed
/// contour of the same object. Display advice only; the command does not depend on it.
pub fn separation_frees_holes(source: &Document, ids: &[u64]) -> bool {
    // Bounded advice: very large compounds are not examined.
    const MAX_CONTOURS: usize = 2_000;
    source
        .objects
        .iter()
        .filter(|object| ids.contains(&object.id))
        .filter(|object| matches!(object.geometry, Geometry::Path { .. }))
        .any(|object| {
            let closed: Vec<_> = contours_of(&object.path())
                .into_iter()
                .filter(|contour| matches!(contour.elements().last(), Some(PathEl::ClosePath)))
                .map(|contour| (contour.bounding_box(), contour))
                .collect();
            if closed.len() < 2 || closed.len() > MAX_CONTOURS {
                return false;
            }
            closed.iter().enumerate().any(|(inner, (inner_box, hole))| {
                let Some(PathEl::MoveTo(start)) = hole.elements().first().copied() else {
                    return false;
                };
                closed
                    .iter()
                    .enumerate()
                    .any(|(outer, (outer_box, contour))| {
                        outer != inner
                            && outer_box.union(*inner_box) == *outer_box
                            && contour.winding(start) != 0
                    })
            })
        })
}

pub struct Proposal {
    pub document: Document,
    pub selection: Vec<u64>,
}

/// Resolve the destination on the private draft so a failed assignment publishes nothing.
pub fn propose_duplicate(
    source: &Document,
    ids: &[u64],
    offset: [f64; 2],
    destination: Option<crate::palette::DuplicateLayer>,
    defaults: &crate::layer_defaults::LayerProgramDefaults,
) -> Result<Proposal, String> {
    let mut proposal = propose(source, ids, ArtworkCommand::Duplicate { offset })?;
    if let Some(destination) = destination {
        use crate::palette::DuplicateLayer;
        let layer = match destination {
            DuplicateLayer::Palette(key) => proposal
                .document
                .resolve_palette_layer_with_defaults(key, defaults)?,
            DuplicateLayer::Custom { id, .. } => source
                .active_job_layers()
                .find(|layer| layer.id == id && layer.palette_key.is_none())
                .map(|layer| layer.id)
                .ok_or("The custom layer is no longer available in this Job")?,
        };
        proposal.document.assign_layer(&proposal.selection, layer)?;
        proposal.document.validate()?;
    }
    Ok(proposal)
}

pub fn propose(
    source: &Document,
    ids: &[u64],
    command: ArtworkCommand,
) -> Result<Proposal, String> {
    propose_in_scope(source, ids, command, None, None)
}

/// Prepare a document proposal that cooperatively stops when `cancel` is set.
/// Cancellation is used only by background command workers; normal callers retain
/// the exact synchronous proposal behavior through [`propose`].
pub fn propose_cancellable(
    source: &Document,
    ids: &[u64],
    command: ArtworkCommand,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    propose_in_scope(source, ids, command, None, Some(cancel))
}

/// Only arrangement uses an explicit editing scope. Other commands keep their
/// own validation, including GroupIn and UngroupIn.
pub(crate) fn propose_in_scope(
    source: &Document,
    ids: &[u64],
    command: ArtworkCommand,
    scope: Option<GroupId>,
    cancel: Option<&AtomicBool>,
) -> Result<Proposal, String> {
    check_cancelled(cancel)?;
    source.validate()?;
    check_cancelled(cancel)?;
    let wanted: HashSet<_> = ids.iter().copied().collect();
    if wanted.is_empty() {
        return Err("Select artwork first".into());
    }
    let selected: Vec<_> = source
        .objects
        .iter()
        .filter(|o| wanted.contains(&o.id))
        .collect();
    if selected.len() != wanted.len() {
        return Err("Selection contains missing artwork".into());
    }
    let linked_closure = crate::linked_artwork::dependency_closure(&source.linked_artwork, ids);
    let complete_linked_selection =
        linked_closure.len() == wanted.len() && linked_closure.iter().all(|id| wanted.contains(id));
    if matches!(
        &command,
        ArtworkCommand::Duplicate { .. } | ArtworkCommand::Delete
    ) && !complete_linked_selection
    {
        return Err("Select each linked source and result together".into());
    }
    let selects_linked_output = source
        .linked_artwork
        .iter()
        .any(|link| wanted.contains(&link.output_id));
    if selects_linked_output
        && matches!(
            &command,
            ArtworkCommand::ConvertToPath
                | ArtworkCommand::ConvertPolylineToSmoothCurve
                | ArtworkCommand::SeparateContours
                | ArtworkCommand::MatchSize { .. }
                | ArtworkCommand::ScaleAbout { .. }
                | ArtworkCommand::Shear { .. }
                | ArtworkCommand::SetCurveControl { .. }
        )
    {
        return Err(
            "Linked results cannot be reshaped; edit the source or make them independent first"
                .into(),
        );
    }
    if !matches!(
        &command,
        ArtworkCommand::Duplicate { .. }
            | ArtworkCommand::Delete
            | ArtworkCommand::Translate { .. }
            | ArtworkCommand::ConvertToPath
            | ArtworkCommand::ConvertPolylineToSmoothCurve
    ) && selected
        .iter()
        .any(|object| object.location != selected[0].location)
    {
        return Err(
            "Select artwork in one Page or one Unplaced collection for this transform".into(),
        );
    }
    if matches!(
        command,
        ArtworkCommand::AlignTo { .. } | ArtworkCommand::DistributeGaps { .. }
    ) && ids.len() > 10_000
    {
        return Err("Arrangement is limited to 10000 selected objects per operation".into());
    }
    let mut draft = source.clone();
    let mut seen_order = HashSet::new();
    let mut result_ids = ids
        .iter()
        .copied()
        .filter(|id| seen_order.insert(*id))
        .collect::<Vec<_>>();
    let arranging = matches!(
        command,
        ArtworkCommand::Align { .. }
            | ArtworkCommand::AlignCenters
            | ArtworkCommand::AlignTo { .. }
            | ArtworkCommand::DistributeGaps { .. }
            | ArtworkCommand::Distribute { .. }
            | ArtworkCommand::MatchSize { .. }
    );
    let mut units = if arranging {
        arrangement_units(source, ids, &wanted, scope, cancel)?
    } else {
        Vec::new()
    };
    let bounds = if matches!(
        command,
        ArtworkCommand::Delete
            | ArtworkCommand::Group
            | ArtworkCommand::Ungroup
            | ArtworkCommand::GroupIn { .. }
            | ArtworkCommand::UngroupIn { .. }
    ) {
        Rect::ZERO
    } else if arranging {
        units
            .iter()
            .map(|unit| unit.bounds)
            .reduce(|a, b| a.union(b))
            .unwrap()
    } else {
        selected
            .iter()
            .map(|object| object.bounds())
            .reduce(|a, b| a.union(b))
            .unwrap()
    };
    match command {
        ArtworkCommand::CreateUsableCutout => {
            result_ids = vec![nesting_roles::create_cutout(&mut draft, ids, cancel)?];
        }
        ArtworkCommand::SetNoGo { enabled } => {
            nesting_roles::set_no_go(&mut draft, ids, enabled, cancel)?;
        }
        ArtworkCommand::Group | ArtworkCommand::GroupIn { .. } => {
            let parent = match command {
                ArtworkCommand::GroupIn { parent } => Some(parent),
                _ => source.group_parent_for_selection(ids),
            };
            if selected.len() < 2 || source.regroup_unit_count_in(ids, parent)? < 2 {
                return Err("Select at least two objects or complete groups".into());
            }
            draft.create_subgroup(selected[0].location, "Group", ids, parent)?;
        }
        ArtworkCommand::Ungroup | ArtworkCommand::UngroupIn { .. } => {
            let scope = match command {
                ArtworkCommand::UngroupIn { parent } => Some(parent),
                _ => None,
            };
            draft.ungroup_units(&wanted, scope)?;
        }
        ArtworkCommand::Delete => {
            // None of the removed IDs can survive in the resulting selection.
            result_ids.clear();
            draft.objects.retain(|o| !wanted.contains(&o.id));
            crate::document::box_copies::prune_removed(&mut draft);
            for group in &mut draft.groups {
                group.member_ids.retain(|id| !wanted.contains(id));
            }
            draft.groups.retain(|group| !group.member_ids.is_empty());
            draft
                .linked_artwork
                .retain(|link| link.endpoint_ids().iter().all(|id| !wanted.contains(id)));
        }
        ArtworkCommand::Duplicate { offset } => {
            finite_pair(offset)?;
            let copy_order = std::mem::take(&mut result_ids);
            let mut copied = HashMap::new();
            for original in selected {
                let mut copy = original.clone();
                copy.id = draft.next_id;
                draft.next_id = draft
                    .next_id
                    .checked_add(1)
                    .ok_or("Artwork identifier overflow")?;
                copy.name = format!("{} copy", original.name);
                copy.placement = copy.placement.translate_world(offset)?;
                copied.insert(original.id, copy.id);
                draft.objects.push(copy);
            }
            result_ids = copy_order.iter().map(|id| copied[id]).collect();
            let mut groups = source.groups.clone();
            for group in &mut groups {
                group.name = format!("{} copy", group.name);
            }
            draft.copy_groups(&groups, &copied, None)?;
            let mut remapped = crate::linked_artwork::remap_links(
                &source.linked_artwork,
                &copied,
                &mut draft.next_link_id,
            )?;
            for link in &mut remapped {
                if let crate::linked_artwork::LinkKind::PathArray(spec) = &mut link.kind {
                    spec.creation_frame = spec.creation_frame.translate_world(offset)?;
                }
            }
            draft.linked_artwork.extend(remapped);
            let lineage = crate::document::box_copies::BoxLineageSnapshot::capture(
                source,
                &copied.keys().copied().collect(),
            );
            crate::document::box_copies::record_copies(
                &mut draft, &lineage, &copied, true, None, false, false,
            )?;
        }
        ArtworkCommand::Translate { delta } => {
            finite_pair(delta)?;
            for o in draft.objects.iter_mut().filter(|o| wanted.contains(&o.id)) {
                o.placement = o.placement.translate_world(delta)?;
            }
        }
        ArtworkCommand::SetCurveControl { index, point } => {
            if selected.len() != 1 {
                return Err("Select a single cubic curve control".into());
            }
            let object = draft
                .objects
                .iter_mut()
                .find(|object| object.id == selected[0].id)
                .ok_or("Curve artwork no longer exists")?;
            drawing::set_curve_control(object, index, point)?;
        }
        ArtworkCommand::Rotate { degrees } | ArtworkCommand::RotateAbout { degrees, .. } => {
            let degrees = crate::rotation::signed_degrees(degrees)?;
            let pivot = match command {
                ArtworkCommand::RotateAbout { pivot, .. } => {
                    finite_pair(pivot)?;
                    kurbo::Point::new(pivot[0], pivot[1])
                }
                _ => bounds.center(),
            };
            if degrees != 0.0 {
                for o in draft.objects.iter_mut().filter(|o| wanted.contains(&o.id)) {
                    o.placement = o
                        .placement
                        .rotate_about_world(degrees.to_radians(), pivot)?;
                }
            }
        }
        ArtworkCommand::ScaleAbout { factors, pivot } => {
            let transform = scale_about_transform(factors, pivot)?;
            for object in draft
                .objects
                .iter_mut()
                .filter(|object| wanted.contains(&object.id))
            {
                object.placement = object.placement.then(transform)?;
            }
        }
        ArtworkCommand::Shear {
            axis,
            factor,
            opposite,
        } => {
            finite_pair([factor, opposite])?;
            if factor.atan().abs().to_degrees() >= 89. {
                return Err("Keep the shear angle below 89 degrees".into());
            }
            if factor != 0. {
                let transform = AffinePlacement::new(match axis {
                    Axis::Horizontal => [1., 0., factor, 1., -factor * opposite, 0.],
                    Axis::Vertical => [1., factor, 0., 1., 0., -factor * opposite],
                })?;
                for object in draft
                    .objects
                    .iter_mut()
                    .filter(|object| wanted.contains(&object.id))
                {
                    object.placement = object.placement.then(transform)?;
                }
            }
        }
        ArtworkCommand::Mirror { axis } => {
            let c = bounds.center();
            let mirror_axis = match axis {
                Axis::Horizontal => MirrorAxis::Vertical,
                Axis::Vertical => MirrorAxis::Horizontal,
            };
            for o in draft.objects.iter_mut().filter(|o| wanted.contains(&o.id)) {
                o.placement = o.placement.mirror_about_world(mirror_axis, c)?;
            }
        }
        ArtworkCommand::ConvertToPath => {
            if selected
                .iter()
                .any(|o| matches!(o.geometry, Geometry::Image { .. }))
            {
                return Err("Use Vectorize image to create paths from pixels".into());
            }
            for o in draft.objects.iter_mut().filter(|o| wanted.contains(&o.id)) {
                replace_path(o, o.path())?;
                o.content_source = None;
                o.snap_centers = None;
            }
        }
        ArtworkCommand::SeparateContours => {
            let mut separated = Vec::new();
            for object in &selected {
                check_cancelled(cancel)?;
                if !matches!(object.geometry, Geometry::Path { .. })
                    || object.content_source.is_some()
                {
                    return Err(format!(
                        "{}: convert to an editable path before separating its contours",
                        object.name
                    ));
                }
                let contours = contours_of(&object.path());
                if contours.len() < 2 {
                    continue;
                }
                let before = draft.next_id;
                path_editing::adopt_paths(
                    &mut draft,
                    &crate::path_editing::PathEditProposal {
                        source_ids: vec![object.id],
                        replacements: contours,
                        removed: Vec::new(),
                        bridge_anchors: Vec::new(),
                        tolerance_mm: 0.001,
                        diagnostics: Vec::new(),
                    },
                )?;
                separated.extend(before..draft.next_id);
            }
            if separated.is_empty() {
                return Err("Select a path with more than one contour".into());
            }
            result_ids.extend(separated);
        }
        ArtworkCommand::ConvertPolylineToSmoothCurve => {
            let replacements = selected
                .iter()
                .map(|object| {
                    check_cancelled(cancel)?;
                    smooth_curve_path(object, cancel)
                        .map(|path| (object.id, path))
                        .map_err(|reason| format!("{}: {reason}", object.name))
                })
                .collect::<Result<HashMap<_, _>, _>>()?;
            check_cancelled(cancel)?;
            for object in draft
                .objects
                .iter_mut()
                .filter(|object| wanted.contains(&object.id))
            {
                check_cancelled(cancel)?;
                let path = replacements
                    .get(&object.id)
                    .expect("validated smooth-curve replacement");
                replace_local_path(object, path.clone())?;
                object.content_source = None;
                object.snap_centers = None;
            }
        }
        ArtworkCommand::AlignTo {
            axis,
            alignment,
            reference,
            as_block,
        } => {
            let transforms = arrangement::align(
                source,
                &units,
                bounds,
                arrangement::AlignmentRequest {
                    scope,
                    axis,
                    alignment,
                    reference,
                    as_block,
                },
                cancel,
            )?;
            apply_unit_transforms(&mut draft, &units, &transforms)?;
        }
        ArtworkCommand::DistributeGaps {
            axis,
            gap_mm,
            single_line,
        } => {
            let transforms = arrangement::gaps(&units, axis, gap_mm, single_line, cancel)?;
            apply_unit_transforms(&mut draft, &units, &transforms)?;
        }
        ArtworkCommand::AlignCenters => {
            if units.len() < 2 {
                return Err("Select at least two objects or complete groups to align".into());
            }
            let target = bounds.center();
            let transforms = units
                .iter()
                .map(|unit| {
                    let center = unit.bounds.center();
                    AffinePlacement::new([1., 0., 0., 1., target.x - center.x, target.y - center.y])
                })
                .collect::<Result<Vec<_>, _>>()?;
            apply_unit_transforms(&mut draft, &units, &transforms)?;
        }
        ArtworkCommand::Align { axis, alignment } => {
            if units.len() < 2 {
                return Err("Select at least two objects or complete groups to align".into());
            }
            let coordinate = |r: Rect| match (axis, alignment) {
                (Axis::Horizontal, Alignment::Start) => r.x0,
                (Axis::Horizontal, Alignment::Center) => r.center().x,
                (Axis::Horizontal, Alignment::End) => r.x1,
                (Axis::Vertical, Alignment::Start) => r.y0,
                (Axis::Vertical, Alignment::Center) => r.center().y,
                (Axis::Vertical, Alignment::End) => r.y1,
            };
            let target = coordinate(bounds);
            let transforms = units
                .iter()
                .map(|unit| {
                    let mut delta = [0., 0.];
                    delta[axis_index(axis)] = target - coordinate(unit.bounds);
                    AffinePlacement::new([1., 0., 0., 1., delta[0], delta[1]])
                })
                .collect::<Result<Vec<_>, _>>()?;
            apply_unit_transforms(&mut draft, &units, &transforms)?;
        }
        ArtworkCommand::Distribute { axis } => {
            if units.len() < 3 {
                return Err(
                    "Select at least three objects or complete groups to distribute".into(),
                );
            }
            let center = |unit: &ArrangementUnit| {
                if matches!(axis, Axis::Horizontal) {
                    unit.bounds.center().x
                } else {
                    unit.bounds.center().y
                }
            };
            units.sort_by(|a, b| {
                center(a)
                    .total_cmp(&center(b))
                    .then(a.ids[0].cmp(&b.ids[0]))
            });
            let first = center(&units[0]);
            let last = center(&units[units.len() - 1]);
            let spacing = (last - first) / (units.len() - 1) as f64;
            let transforms = units
                .iter()
                .enumerate()
                .map(|(index, unit)| {
                    let mut delta = [0., 0.];
                    delta[axis_index(axis)] = first + index as f64 * spacing - center(unit);
                    AffinePlacement::new([1., 0., 0., 1., delta[0], delta[1]])
                })
                .collect::<Result<Vec<_>, _>>()?;
            apply_unit_transforms(&mut draft, &units, &transforms)?;
        }
        ArtworkCommand::MatchSize { axis } => {
            if units.len() < 2 {
                return Err("Select at least two objects or complete groups to match sizes".into());
            }
            let reference = units[0].bounds;
            let target = if matches!(axis, Axis::Horizontal) {
                reference.width()
            } else {
                reference.height()
            };
            let transforms = units
                .iter()
                .map(|unit| {
                    let old = unit.bounds;
                    let new = match axis {
                        Axis::Horizontal => Rect::new(old.x0, old.y0, old.x0 + target, old.y1),
                        Axis::Vertical => Rect::new(old.x0, old.y0, old.x1, old.y0 + target),
                    };
                    AffinePlacement::identity().resize_world_bounds(old, new)
                })
                .collect::<Result<Vec<_>, _>>()?;
            apply_unit_transforms(&mut draft, &units, &transforms)?;
        }
    }
    draft.validate()?;
    check_cancelled(cancel)?;
    // Arrangement only changes placements. Every input ID was verified above.
    if !arranging && !result_ids.is_empty() {
        if result_ids.len() <= 4 {
            result_ids.retain(|id| draft.objects.iter().any(|o| o.id == *id));
        } else {
            // Retain in request order, including the primary selection.
            let surviving: HashSet<_> = draft.objects.iter().map(|o| o.id).collect();
            result_ids.retain(|id| surviving.contains(id));
        }
    }
    Ok(Proposal {
        document: draft,
        selection: result_ids,
    })
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> Result<(), String> {
    if cancel.is_some_and(|cancel| cancel.load(Ordering::Acquire)) {
        Err("Smooth-curve conversion cancelled".into())
    } else {
        Ok(())
    }
}

/// Return why an object cannot be converted from a line-only polyline to the
/// canonical interpolating smooth curve. `None` means the conversion is valid.
pub fn smooth_curve_conversion_reason(object: &Object) -> Option<String> {
    if matches!(object.geometry, Geometry::Image { .. }) {
        return Some("Vectorize the image before converting it to a smooth curve".into());
    }
    if object.processing_policy == crate::document::ArtworkProcessingPolicy::ReferenceOnly {
        return Some("Reference points cannot be converted to smooth curves".into());
    }
    if !object.manual_bridge_anchors.is_empty() {
        return Some("Remove manual bridges before converting this polyline".into());
    }
    match &object.geometry {
        Geometry::Rectangle => None,
        Geometry::Path { ops } => line_only_ops_reason(ops, object.size),
        Geometry::Ellipse | Geometry::Curve { .. } => {
            Some("Only line-only polylines can be converted; existing curves are preserved".into())
        }
        Geometry::Image { .. } => unreachable!("image handled above"),
    }
}

fn smooth_curve_path(object: &Object, cancel: Option<&AtomicBool>) -> Result<BezPath, String> {
    let (points, periodic) = smooth_curve_input(object)?;
    crate::drawing::interpolating_bspline_path_cancellable(&points, periodic, &|| {
        cancel.is_some_and(|cancel| cancel.load(Ordering::Acquire))
    })
    .map_err(|error| format!("Cannot interpolate this polyline: {error}"))
}

fn smooth_curve_input(object: &Object) -> Result<(Vec<kurbo::Point>, bool), String> {
    if let Some(reason) = smooth_curve_conversion_reason(object) {
        return Err(reason);
    }
    line_only_subpath(&object.local_path())
}

fn line_only_ops_reason(ops: &[Op], size: [f64; 2]) -> Option<String> {
    const COINCIDENT_MM: f64 = 1e-9;
    let mut first: Option<[f64; 2]> = None;
    let mut previous: Option<[f64; 2]> = None;
    let mut anchors = 0usize;
    let mut closed = false;
    for (index, op) in ops.iter().enumerate() {
        if closed {
            return Some("The polyline contains geometry after its closed subpath".into());
        }
        let point = match *op {
            Op::M(point) if index == 0 => point,
            Op::M(_) => return Some("Compound paths must be separated before smoothing".into()),
            Op::L(point) => point,
            Op::Z => {
                closed = true;
                continue;
            }
            Op::Q(..) | Op::C(..) => {
                return Some(
                    "Only line-only polylines can be converted; existing curves are preserved"
                        .into(),
                )
            }
        };
        if !point[0].is_finite() || !point[1].is_finite() {
            return Some("Polyline coordinates must be finite".into());
        }
        if let Some(last) = previous {
            let dx: f64 = (point[0] - last[0]) * size[0];
            let dy: f64 = (point[1] - last[1]) * size[1];
            if dx.hypot(dy) <= COINCIDENT_MM {
                return Some("Adjacent polyline anchors must be distinct".into());
            }
        } else {
            first = Some(point);
        }
        previous = Some(point);
        anchors += 1;
    }
    let duplicate_closing_anchor = closed
        && anchors > 1
        && first.zip(previous).is_some_and(|(first, last)| {
            let dx: f64 = (first[0] - last[0]) * size[0];
            let dy: f64 = (first[1] - last[1]) * size[1];
            dx.hypot(dy) <= COINCIDENT_MM
        });
    let distinct = anchors - usize::from(duplicate_closing_anchor);
    let required = if closed { 3 } else { 2 };
    (distinct < required).then(|| {
        format!(
            "A {} polyline needs at least {required} distinct anchors",
            if closed { "closed" } else { "smooth" }
        )
    })
}

fn line_only_subpath(path: &BezPath) -> Result<(Vec<kurbo::Point>, bool), String> {
    const COINCIDENT_MM: f64 = 1e-9;
    let mut points = Vec::new();
    let mut closed = false;
    for (index, element) in path.elements().iter().enumerate() {
        if closed {
            return Err("The polyline contains geometry after its closed subpath".into());
        }
        match *element {
            PathEl::MoveTo(point) if index == 0 => points.push(point),
            PathEl::MoveTo(_) => {
                return Err("Compound paths must be separated before smoothing".into())
            }
            PathEl::LineTo(point) => points.push(point),
            PathEl::ClosePath => closed = true,
            PathEl::QuadTo(..) | PathEl::CurveTo(..) => {
                return Err(
                    "Only line-only polylines can be converted; existing curves are preserved"
                        .into(),
                )
            }
        }
    }
    if points
        .iter()
        .any(|point| !point.x.is_finite() || !point.y.is_finite())
    {
        return Err("Polyline coordinates must be finite".into());
    }
    if closed
        && points.len() > 1
        && points[0].distance(*points.last().expect("nonempty")) <= COINCIDENT_MM
    {
        points.pop();
    }
    let required = if closed { 3 } else { 2 };
    if points.len() < required {
        return Err(format!(
            "A {} polyline needs at least {required} distinct anchors",
            if closed { "closed" } else { "smooth" }
        ));
    }
    if points
        .windows(2)
        .any(|pair| pair[0].distance(pair[1]) <= COINCIDENT_MM)
        || (closed
            && points
                .last()
                .is_some_and(|last| last.distance(points[0]) <= COINCIDENT_MM))
    {
        return Err("Adjacent polyline anchors must be distinct".into());
    }
    Ok((points, closed))
}
struct ArrangementUnit {
    ids: Vec<u64>,
    bounds: Rect,
}

/// Count the outermost complete selected subtrees and ungrouped objects.
pub fn arrangement_unit_count(source: &Document, ids: &[u64]) -> Result<usize, String> {
    if source.groups.is_empty() {
        return Ok(ids.iter().copied().collect::<HashSet<_>>().len());
    }
    source.group_units(ids).map(|units| units.len())
}

pub(crate) fn arrangement_unit_count_in(
    source: &Document,
    ids: &[u64],
    scope: Option<GroupId>,
) -> Result<usize, String> {
    let Some(parent) = scope else {
        return arrangement_unit_count(source, ids);
    };
    let group = source
        .groups
        .iter()
        .find(|g| g.id == parent && g.source.is_none())
        .ok_or("The edited group is no longer available")?;
    let members: HashSet<_> = group.member_ids.iter().copied().collect();
    if ids.iter().any(|id| !members.contains(id)) {
        return Err("Selection is outside the edited group".into());
    }
    source.regroup_unit_count_in(ids, scope)
}
fn arrangement_units(
    source: &Document,
    ids: &[u64],
    wanted: &HashSet<u64>,
    scope: Option<GroupId>,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<ArrangementUnit>, String> {
    if scope.is_some() || !source.groups.is_empty() {
        arrangement_unit_count_in(source, ids, scope)?;
    }
    let grouped: HashMap<_, _> = source
        .groups
        .iter()
        .rev()
        .filter(|group| scope.is_none() || group.parent_id == scope)
        .filter(|group| group.member_ids.iter().all(|id| wanted.contains(id)))
        .flat_map(|group| group.member_ids.iter().map(move |id| (*id, group)))
        .collect();
    let objects: HashMap<_, _> = source
        .objects
        .iter()
        .map(|object| (object.id, object))
        .collect();
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for id in ids {
        check_cancelled(cancel)?;
        if seen.contains(id) {
            continue;
        }
        let members = grouped
            .get(id)
            .map_or_else(|| vec![*id], |group| group.member_ids.clone());
        let mut bounds = None;
        for member in &members {
            check_cancelled(cancel)?;
            let object = objects
                .get(member)
                .ok_or("Selected artwork no longer exists")?;
            let b = object.bounds();
            bounds = Some(bounds.map_or(b, |old: Rect| old.union(b)));
            seen.insert(*member);
        }
        result.push(ArrangementUnit {
            ids: members,
            bounds: bounds.unwrap(),
        });
    }
    Ok(result)
}
fn apply_unit_transforms(
    draft: &mut Document,
    units: &[ArrangementUnit],
    transforms: &[AffinePlacement],
) -> Result<(), String> {
    if units.len() != transforms.len() {
        return Err("Incomplete arrangement proposal".into());
    }
    let transforms: HashMap<_, _> = units
        .iter()
        .zip(transforms)
        .flat_map(|(unit, transform)| unit.ids.iter().map(move |id| (*id, *transform)))
        .collect();
    for object in &mut draft.objects {
        if let Some(transform) = transforms.get(&object.id) {
            object.placement = object.placement.then(*transform)?;
        }
    }
    Ok(())
}

fn axis_index(axis: Axis) -> usize {
    match axis {
        Axis::Horizontal => 0,
        Axis::Vertical => 1,
    }
}
fn finite_pair(v: [f64; 2]) -> Result<(), String> {
    if v.iter().all(|x| x.is_finite()) {
        Ok(())
    } else {
        Err("Coordinates must be finite".into())
    }
}

pub(crate) fn scale_about_transform(
    factors: [f64; 2],
    pivot: [f64; 2],
) -> Result<AffinePlacement, String> {
    finite_pair(factors)?;
    finite_pair(pivot)?;
    if factors.iter().any(|factor| *factor <= 0.) {
        return Err("Scale factors must be positive".into());
    }
    AffinePlacement::new([
        factors[0],
        0.,
        0.,
        factors[1],
        pivot[0] * (1. - factors[0]),
        pivot[1] * (1. - factors[1]),
    ])
}

/// Store transformed source curves, never their screen tessellation.
pub fn replace_path(object: &mut Object, path: BezPath) -> Result<(), String> {
    let anchors = object
        .manual_bridge_anchors
        .iter()
        .map(|p| {
            let point = object.placement.map_point(kurbo::Point::new(p[0], p[1]));
            [point.x, point.y]
        })
        .collect();
    replace_local_path(object, path)?;
    object.manual_bridge_anchors = anchors;
    object.placement = AffinePlacement::identity();
    Ok(())
}

/// Replace canonical local source curves while retaining the object's page pose.
/// Editors reopening parametric artwork must use this instead of `replace_path`.
pub fn replace_local_path(object: &mut Object, path: BezPath) -> Result<(), String> {
    if object.processing_policy == crate::document::ArtworkProcessingPolicy::ReferenceOnly {
        if let [PathEl::MoveTo(point)] = path.elements() {
            finite_pair([point.x, point.y])?;
            object.origin = [point.x, point.y];
            object.size = [crate::reference_points::REFERENCE_POINT_SIZE_MM; 2];
            object.geometry = Geometry::Path {
                ops: vec![Op::M([0., 0.])],
            };
            object.node_coupling = None;
            return Ok(());
        }
    }
    if path.elements().is_empty() {
        return Err("The resulting path is empty".into());
    }
    let b = path.bounding_box();
    let size = [b.width().max(1e-9), b.height().max(1e-9)];
    let p = |p: kurbo::Point| [(p.x - b.x0) / size[0], (p.y - b.y0) / size[1]];
    let ops = path
        .elements()
        .iter()
        .map(|e| match *e {
            PathEl::MoveTo(a) => Op::M(p(a)),
            PathEl::LineTo(a) => Op::L(p(a)),
            PathEl::QuadTo(a, b) => Op::Q(p(a), p(b)),
            PathEl::CurveTo(a, b, c) => Op::C(p(a), p(b), p(c)),
            PathEl::ClosePath => Op::Z,
        })
        .collect();
    object.origin = [b.x0, b.y0];
    object.size = size;
    object.geometry = Geometry::Path { ops };
    object.node_coupling = None;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::ContentSource;
    use crate::generators::StoredCode;
    use crate::linked_artwork::{self, LinkKind};
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn assert_path_close(actual: &BezPath, expected: &BezPath, tolerance: f64) {
        assert_eq!(actual.elements().len(), expected.elements().len());
        let close = |a: kurbo::Point, b: kurbo::Point| {
            assert!(a.distance(b) <= tolerance, "{a:?} != {b:?}")
        };
        for (actual, expected) in actual.elements().iter().zip(expected.elements()) {
            match (*actual, *expected) {
                (PathEl::MoveTo(a), PathEl::MoveTo(b)) | (PathEl::LineTo(a), PathEl::LineTo(b)) => {
                    close(a, b)
                }
                (PathEl::QuadTo(a1, a2), PathEl::QuadTo(b1, b2)) => {
                    close(a1, b1);
                    close(a2, b2);
                }
                (PathEl::CurveTo(a1, a2, a3), PathEl::CurveTo(b1, b2, b3)) => {
                    close(a1, b1);
                    close(a2, b2);
                    close(a3, b3);
                }
                (PathEl::ClosePath, PathEl::ClosePath) => {}
                pair => panic!("path element mismatch: {pair:?}"),
            }
        }
    }

    fn fixture() -> Document {
        let mut d = Document::default();
        d.add("A", Geometry::Rectangle, [10., 20.], [30., 10.]);
        d.add("B", Geometry::Ellipse, [70., 50.], [20., 20.]);
        d.add("C", Geometry::Rectangle, [45., 25.], [5., 5.]);
        d
    }

    #[test]
    fn arrangement_groups_keep_internal_geometry_and_reject_partial_units() {
        let mut d = fixture();
        d.add("D", Geometry::Rectangle, [140., 110.], [10., 10.]);
        let owner = d.objects[0].location;
        d.create_group(owner, "Pair", &[1, 3]).unwrap();
        let original = d.clone();
        let group_bounds = |doc: &Document| doc.objects[0].bounds().union(doc.objects[2].bounds());
        assert_eq!(arrangement_unit_count(&d, &[1, 3, 2, 4]).unwrap(), 3);
        assert!(arrangement_unit_count(&d, &[1, 2]).is_err());
        for command in [
            ArtworkCommand::AlignCenters,
            ArtworkCommand::Align {
                axis: Axis::Horizontal,
                alignment: Alignment::Start,
            },
            ArtworkCommand::Distribute {
                axis: Axis::Horizontal,
            },
            ArtworkCommand::Distribute {
                axis: Axis::Vertical,
            },
        ] {
            let result = propose(&d, &[1, 3, 2, 4], command.clone())
                .unwrap()
                .document;
            let delta0 = result.objects[0].bounds().center() - d.objects[0].bounds().center();
            let delta2 = result.objects[2].bounds().center() - d.objects[2].bounds().center();
            assert!((delta0 - delta2).hypot() < 1e-10);
            assert_eq!(result.groups, d.groups);
            for (after, before) in result.objects.iter().zip(&d.objects) {
                assert_eq!(after.geometry, before.geometry);
                assert_eq!(after.origin, before.origin);
                assert_eq!(after.size, before.size);
            }
            if let ArtworkCommand::Distribute { axis } = command {
                let centers = [
                    group_bounds(&result).center(),
                    result.objects[1].bounds().center(),
                    result.objects[3].bounds().center(),
                ];
                let mut values = centers.map(|p| {
                    if matches!(axis, Axis::Horizontal) {
                        p.x
                    } else {
                        p.y
                    }
                });
                values.sort_by(f64::total_cmp);
                assert!((values[1] - (values[0] + values[2]) / 2.).abs() < 1e-10);
            }
        }
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let result = propose(&d, &[2, 1, 3], ArtworkCommand::MatchSize { axis })
                .unwrap()
                .document;
            let old = group_bounds(&d);
            let new = group_bounds(&result);
            let reference = d.objects[1].bounds();
            assert!((new.x0 - old.x0).abs() < 1e-10 && (new.y0 - old.y0).abs() < 1e-10);
            if matches!(axis, Axis::Horizontal) {
                assert!((new.width() - reference.width()).abs() < 1e-10);
                assert!((new.height() - old.height()).abs() < 1e-10);
            } else {
                assert!((new.height() - reference.height()).abs() < 1e-10);
                assert!((new.width() - old.width()).abs() < 1e-10);
            }
            assert_eq!(result.objects[0].placement, result.objects[2].placement);
            let reference_result = propose(&d, &[1, 3, 2], ArtworkCommand::MatchSize { axis })
                .unwrap()
                .document;
            let matched = reference_result.objects[1].bounds();
            assert!(
                (if matches!(axis, Axis::Horizontal) {
                    matched.width() - old.width()
                } else {
                    matched.height() - old.height()
                })
                .abs()
                    < 1e-10
            );
        }
        for ids in [&[1, 2][..], &[1, 3][..]] {
            assert!(propose(&d, ids, ArtworkCommand::AlignCenters).is_err());
        }
        assert!(propose(
            &d,
            &[1, 3, 2],
            ArtworkCommand::Distribute {
                axis: Axis::Horizontal
            }
        )
        .is_err());
        assert_eq!(d, original);
    }

    #[test]
    fn command_and_copy_selection_keep_primary_input_order_without_duplicates() {
        let d = fixture();
        let translated = propose(
            &d,
            &[2, 1, 2],
            ArtworkCommand::Translate { delta: [5., 10.] },
        )
        .unwrap();
        assert_eq!(translated.selection, vec![2, 1]);
        let copied = propose(
            &d,
            &[2, 1, 2],
            ArtworkCommand::Duplicate { offset: [5., 10.] },
        )
        .unwrap();
        assert_eq!(copied.selection.len(), 2);
        let primary = copied
            .document
            .objects
            .iter()
            .find(|o| o.id == copied.selection[0])
            .unwrap();
        assert_eq!(primary.geometry, d.objects[1].geometry);
        assert_eq!(primary.origin, d.objects[1].origin);
        assert_eq!(primary.size, d.objects[1].size);
        assert!(
            primary
                .bounds()
                .center()
                .distance(d.objects[1].bounds().center() + kurbo::Vec2::new(5., 10.))
                < 1e-10
        );
        assert_eq!(d.objects.len(), 3);
        assert_eq!(copied.document.objects.len(), 5);
    }

    #[test]
    fn grouping_rejects_cross_owner_or_existing_members_without_partial_mutation() {
        let mut d = fixture();
        let second = d
            .add_page(d.active_job, "Other", [400., 400.], [500., 0.])
            .unwrap();
        d.objects[1].location = crate::document::ArtworkLocation::Page(second);
        let before = d.clone();
        assert!(propose(&d, &[1, 2], ArtworkCommand::Group).is_err());
        assert_eq!(d, before);
        assert!(propose(&d, &[1], ArtworkCommand::Group).is_err());
        assert!(propose(&d, &[1], ArtworkCommand::Ungroup).is_err());
        let grouped = propose(&d, &[1, 3], ArtworkCommand::Group)
            .unwrap()
            .document;
        assert!(propose(&grouped, &[1, 3], ArtworkCommand::Group).is_err());
        assert_eq!(grouped.objects, d.objects);
    }

    #[test]
    fn shear_preserves_mixed_group_sources_effects_assets_and_fixed_opposite_edge() {
        for axis in [Axis::Horizontal, Axis::Vertical] {
            for factor in [-0.75, 0.5] {
                let mut d = fixture();
                let id = d.add(
                    "Image",
                    Geometry::Image {
                        width: 1,
                        height: 1,
                        rgba: Arc::new(vec![1, 2, 3, 255]),
                    },
                    [100., 80.],
                    [20., 15.],
                );
                let o = &mut d.objects[0];
                let frame = [o.origin[0], o.origin[1], o.size[0], o.size[1]];
                o.content_source = Some(ContentSource::Effects(Box::new(
                    crate::document::EffectSource {
                        source_geometry: o.geometry.clone(),
                        source_origin: o.origin,
                        source_size: o.size,
                        source_text: None,
                        source_content: None,
                        stages: vec![crate::effect_stack::StoredStage {
                            id: "existing-stage".into(),
                            enabled: true,
                            frame,
                            fit_input: true,
                            effect: crate::effect_stack::StoredEffect::identity_envelope(frame)
                                .unwrap(),
                        }],
                        tolerance_mm: 0.01,
                        enabled: true,
                    },
                )));
                let ids = vec![1, 2, 3, id];
                d.create_group(d.objects[0].location, "Mixed", &ids)
                    .unwrap();
                let opposite = 20.;
                let result = propose(
                    &d,
                    &ids,
                    ArtworkCommand::Shear {
                        axis,
                        factor,
                        opposite,
                    },
                )
                .unwrap();
                assert_eq!(result.document.groups, d.groups);
                for (old, new) in d.objects.iter().zip(&result.document.objects) {
                    assert_eq!(old.geometry, new.geometry);
                    assert_eq!(old.content_source, new.content_source);
                    assert_eq!(old.origin, new.origin);
                    assert_eq!(old.size, new.size);
                    assert_eq!(old.layer_id, new.layer_id);
                    assert_eq!(old.location, new.location);
                    for local in [kurbo::Point::new(0., 0.), kurbo::Point::new(25., 42.)] {
                        let p = old.placement.map_point(local);
                        let q = new.placement.map_point(local);
                        let expected = match axis {
                            Axis::Horizontal => {
                                kurbo::Point::new(p.x + factor * (p.y - opposite), p.y)
                            }
                            Axis::Vertical => {
                                kurbo::Point::new(p.x, p.y + factor * (p.x - opposite))
                            }
                        };
                        assert!(q.distance(expected) < 1e-10);
                    }
                }
                let (Geometry::Image { rgba: original, .. }, Geometry::Image { rgba: changed, .. }) =
                    (&d.objects[3].geometry, &result.document.objects[3].geometry)
                else {
                    panic!("image lost");
                };
                assert!(Arc::ptr_eq(original, changed));
            }
        }
    }

    #[test]
    fn shear_invalid_or_linked_output_is_atomic_and_zero_is_exact_identity() {
        let d = fixture();
        for (factor, opposite) in [
            (f64::NAN, 0.),
            (f64::INFINITY, 0.),
            (1., f64::NAN),
            (100., 0.),
            (1., 1e20),
        ] {
            assert!(propose(
                &d,
                &[1, 2],
                ArtworkCommand::Shear {
                    axis: Axis::Horizontal,
                    factor,
                    opposite
                }
            )
            .is_err());
        }
        assert_eq!(
            propose(
                &d,
                &[1, 2],
                ArtworkCommand::Shear {
                    axis: Axis::Vertical,
                    factor: 0.,
                    opposite: 20.
                }
            )
            .unwrap()
            .document,
            d
        );
        let (linked, source, output) = linked_fixture();
        let before = linked.clone();
        assert!(propose(
            &linked,
            &[source, output],
            ArtworkCommand::Shear {
                axis: Axis::Horizontal,
                factor: 0.5,
                opposite: 0.
            }
        )
        .is_err());
        assert_eq!(linked, before);
        assert!(propose(
            &linked,
            &[source],
            ArtworkCommand::Shear {
                axis: Axis::Horizontal,
                factor: 0.5,
                opposite: 0.
            }
        )
        .is_ok());
    }

    fn linked_fixture() -> (Document, u64, u64) {
        let d = fixture();
        let source = d.objects[0].id;
        let proposal = linked_artwork::create_in_document(
            &d,
            source,
            LinkKind::Clone,
            [40.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        let output = proposal.selection[0];
        (proposal.document, source, output)
    }
    #[test]
    fn shared_scale_preserves_source_and_applies_same_world_affine() {
        let mut document = fixture();
        document.objects[1].placement = document.objects[1]
            .placement
            .rotate_about_world(0.37, kurbo::Point::new(80., 60.))
            .unwrap();
        let before = document.clone();
        let result = propose(
            &document,
            &[1, 2],
            ArtworkCommand::ScaleAbout {
                factors: [1.5, 0.75],
                pivot: [12.3, -4.5],
            },
        )
        .unwrap();
        for (old, new) in before.objects.iter().zip(&result.document.objects).take(2) {
            assert_eq!(old.geometry, new.geometry);
            assert_eq!(old.origin, new.origin);
            assert_eq!(old.size, new.size);
            let p = old
                .placement
                .map_point(kurbo::Point::new(old.origin[0], old.origin[1]));
            let q = new
                .placement
                .map_point(kurbo::Point::new(old.origin[0], old.origin[1]));
            assert!((q.x - (12.3 + (p.x - 12.3) * 1.5)).abs() < 1e-10);
            assert!((q.y - (-4.5 + (p.y + 4.5) * 0.75)).abs() < 1e-10);
        }
        assert_eq!(document, before);
        assert_eq!(result.document.objects[2], document.objects[2]);
    }
    #[test]
    fn scale_rejects_nonfinite_collapse_and_linked_outputs_atomically() {
        let document = fixture();
        for factors in [[0., 1.], [-1., 1.], [f64::NAN, 1.], [1e20, 1.]] {
            assert!(propose(
                &document,
                &[1, 2],
                ArtworkCommand::ScaleAbout {
                    factors,
                    pivot: [0., 0.]
                }
            )
            .is_err());
        }
        let (document, source, output) = linked_fixture();
        assert!(propose(
            &document,
            &[source, output],
            ArtworkCommand::ScaleAbout {
                factors: [2., 2.],
                pivot: [0., 0.]
            }
        )
        .is_err());
        assert!(propose(
            &document,
            &[source],
            ArtworkCommand::ScaleAbout {
                factors: [2., 2.],
                pivot: [0., 0.]
            }
        )
        .is_ok());
    }

    #[test]
    fn duplicate_keeps_source_identity_and_shared_image_bytes() {
        let d = fixture();
        let r = propose(&d, &[1, 2], ArtworkCommand::Duplicate { offset: [5., -2.] }).unwrap();
        assert_eq!(d.objects.len(), 3);
        assert_eq!(r.document.objects.len(), 5);
        assert_eq!(r.selection, vec![4, 5]);
        assert_eq!(r.document.objects[3].origin, [10., 20.]);
        assert_eq!(
            r.document.objects[3]
                .placement
                .map_point(kurbo::Point::new(10., 20.)),
            kurbo::Point::new(15., 18.)
        );
        assert_eq!(r.document.objects[4].layer_id, d.objects[1].layer_id);
    }

    #[test]
    fn linked_duplicate_and_delete_require_the_complete_dependency_closure() {
        let (document, source, output) = linked_fixture();
        assert!(propose(
            &document,
            &[output],
            ArtworkCommand::Duplicate { offset: [5.0, 0.0] }
        )
        .err()
        .unwrap()
        .contains("source and result"));
        assert!(propose(&document, &[source], ArtworkCommand::Delete)
            .err()
            .unwrap()
            .contains("source and result"));

        let duplicate = propose(
            &document,
            &[source, output],
            ArtworkCommand::Duplicate { offset: [5.0, 0.0] },
        )
        .unwrap();
        assert_eq!(duplicate.selection.len(), 2);
        assert_eq!(duplicate.document.linked_artwork.len(), 2);
        linked_artwork::require_document_fresh(&duplicate.document).unwrap();

        let deleted = propose(&document, &[source, output], ArtworkCommand::Delete).unwrap();
        assert!(deleted.document.linked_artwork.is_empty());
        assert!(deleted
            .document
            .objects
            .iter()
            .all(|object| object.id != source && object.id != output));
    }

    #[test]
    fn linked_output_allows_pose_changes_but_rejects_source_shape_commands() {
        let (document, _, output) = linked_fixture();
        let translated = propose(
            &document,
            &[output],
            ArtworkCommand::Translate { delta: [3.0, -2.0] },
        )
        .unwrap();
        linked_artwork::require_document_fresh(&translated.document).unwrap();
        assert!(propose(&document, &[output], ArtworkCommand::ConvertToPath)
            .err()
            .unwrap()
            .contains("make them independent"));
        assert!(propose(
            &document,
            &[output],
            ArtworkCommand::ConvertPolylineToSmoothCurve
        )
        .err()
        .unwrap()
        .contains("make them independent"));
    }
    #[test]
    fn rotation_preserves_curves_and_exact_bbox() {
        let d = fixture();
        let r = propose(&d, &[2], ArtworkCommand::Rotate { degrees: 90. }).unwrap();
        let p = r.document.objects[1].path();
        assert!(p
            .elements()
            .iter()
            .any(|x| matches!(x, PathEl::CurveTo(..))));
        let b = p.bounding_box();
        assert!(
            (b.width() - 20.).abs() < 1e-10,
            "bbox={b:?}; original={:?}",
            d.objects[1].path().bounding_box()
        );
        assert!((b.center().x - 80.).abs() < 1e-10);
    }
    #[test]
    fn invalid_batch_has_no_partial_effect() {
        let d = fixture();
        assert!(propose(&d, &[1, 999], ArtworkCommand::Translate { delta: [2., 3.] }).is_err());
        assert_eq!(d, fixture());
        assert!(propose(
            &d,
            &[1],
            ArtworkCommand::Translate {
                delta: [f64::NAN, 0.]
            }
        )
        .is_err());
    }
    #[test]
    fn double_mirror_restores_every_curve_control() {
        let d = fixture();
        let a = propose(
            &d,
            &[2],
            ArtworkCommand::Mirror {
                axis: Axis::Horizontal,
            },
        )
        .unwrap();
        let b = propose(
            &a.document,
            &[2],
            ArtworkCommand::Mirror {
                axis: Axis::Horizontal,
            },
        )
        .unwrap();
        for (a, b) in d.objects[1]
            .path()
            .elements()
            .iter()
            .zip(b.document.objects[1].path().elements())
        {
            if let (PathEl::CurveTo(a, b, c), PathEl::CurveTo(x, y, z)) = (a, b) {
                assert!(a.distance(*x) < 1e-10);
                assert!(b.distance(*y) < 1e-10);
                assert!(c.distance(*z) < 1e-10);
            }
        }
    }
    #[test]
    fn align_and_distribute_use_geometric_bounds() {
        let d = fixture();
        let a = propose(
            &d,
            &[1, 2, 3],
            ArtworkCommand::Align {
                axis: Axis::Vertical,
                alignment: Alignment::Start,
            },
        )
        .unwrap();
        assert!(a
            .document
            .objects
            .iter()
            .all(|o| (o.bounds().y0 - 20.).abs() < 1e-12));
        let b = propose(
            &d,
            &[1, 2, 3],
            ArtworkCommand::Distribute {
                axis: Axis::Horizontal,
            },
        )
        .unwrap();
        let mut c = b
            .document
            .objects
            .iter()
            .map(|o| o.bounds().center().x)
            .collect::<Vec<_>>();
        c.sort_by(f64::total_cmp);
        assert!((c[1] - (c[0] + c[2]) / 2.).abs() < 1e-12);
    }
    #[test]
    fn conversion_is_cubic_and_does_not_close_open_curve() {
        let mut d = fixture();
        let id = d.add(
            "Open",
            Geometry::Curve {
                points: [[0., 0.], [0.2, 0.8], [0.8, 0.2], [1., 1.]],
            },
            [0., 0.],
            [10., 20.],
        );
        let r = propose(&d, &[id], ArtworkCommand::ConvertToPath).unwrap();
        assert!(matches!(
            r.document.objects[3].geometry,
            Geometry::Path { .. }
        ));
        assert!(!r.document.objects[3]
            .path()
            .elements()
            .iter()
            .any(|e| matches!(e, PathEl::ClosePath)));
    }

    #[test]
    fn convert_to_path_preserves_visible_analytic_and_imported_geometry_ownership() {
        let mut document = fixture();
        let imported = document.add(
            "Imported SVG path",
            Geometry::Path {
                ops: vec![
                    Op::M([0.0, 0.0]),
                    Op::L([0.4, 0.1]),
                    Op::Q([0.6, 0.9], [1.0, 1.0]),
                ],
            },
            [100.0, 30.0],
            [40.0, 25.0],
        );
        document.objects[3].imported_source = Some(crate::document::ImportedSource {
            format: crate::document::ImportedFormat::Svg,
            source_sha256: "a".repeat(64),
            element_id: Some("wire".into()),
            group_ids: vec!["drawing".into()],
        });
        for object in &mut document.objects {
            object.placement = AffinePlacement::new([0.8, 0.6, -0.6, 0.8, 13.0, -5.0]).unwrap();
        }
        let location = document.objects[0].location;
        let analytic = document.objects[0].id;
        document
            .create_group(location, "Analytic", &[analytic, imported])
            .unwrap();

        for id in document.objects.iter().map(|object| object.id) {
            let source = document
                .objects
                .iter()
                .find(|object| object.id == id)
                .unwrap();
            let expected_path = source.path();
            let expected_location = source.location;
            let expected_layer = source.layer_id;
            let expected_provenance = source.imported_source.clone();
            let result = propose(&document, &[id], ArtworkCommand::ConvertToPath).unwrap();
            let converted = result
                .document
                .objects
                .iter()
                .find(|object| object.id == id)
                .unwrap();
            assert_path_close(&converted.path(), &expected_path, 1e-9);
            assert_eq!(converted.location, expected_location);
            assert_eq!(converted.layer_id, expected_layer);
            assert_eq!(converted.imported_source, expected_provenance);
            assert_eq!(result.document.groups, document.groups);
            assert!(matches!(converted.geometry, Geometry::Path { .. }));
        }
    }

    #[test]
    fn smooth_curve_conversion_interpolates_open_polyline_anchors() {
        let mut document = Document::default();
        let id = document.add(
            "Open wire",
            Geometry::Path {
                ops: vec![
                    Op::M([0.0, 0.0]),
                    Op::L([0.25, 0.8]),
                    Op::L([0.75, 0.2]),
                    Op::L([1.0, 1.0]),
                ],
            },
            [10.0, 20.0],
            [40.0, 30.0],
        );
        let source_anchors = document.objects[0]
            .local_path()
            .elements()
            .iter()
            .filter_map(|element| match element {
                PathEl::MoveTo(point) | PathEl::LineTo(point) => Some(*point),
                _ => None,
            })
            .collect::<Vec<_>>();
        let result = propose(
            &document,
            &[id],
            ArtworkCommand::ConvertPolylineToSmoothCurve,
        )
        .unwrap();
        let converted = &result.document.objects[0];
        assert!(matches!(converted.geometry, Geometry::Path { .. }));
        let endpoints = converted
            .local_path()
            .elements()
            .iter()
            .filter_map(|element| match element {
                PathEl::MoveTo(point) => Some(*point),
                PathEl::CurveTo(_, _, point) => Some(*point),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(endpoints.len(), source_anchors.len());
        for (actual, expected) in endpoints.iter().zip(source_anchors) {
            assert!(
                actual.distance(expected) < 1e-9,
                "{actual:?} != {expected:?}"
            );
        }
        assert!(!converted
            .local_path()
            .elements()
            .iter()
            .any(|element| matches!(element, PathEl::LineTo(_) | PathEl::ClosePath)));
    }

    #[test]
    fn smooth_curve_conversion_is_periodic_and_preserves_object_ownership() {
        let mut document = fixture();
        let id = document.objects[0].id;
        document.objects[0].placement =
            AffinePlacement::new([0.8, 0.6, -0.6, 0.8, 12.0, -7.0]).unwrap();
        document.objects[0].fill = Some([12, 34, 56]);
        document.objects[0].stroke_width_mm = 0.42;
        document.objects[0].content_source = Some(ContentSource::Drawing(Box::new(
            crate::drawing::DrawingSource {
                kind: crate::drawing::DrawingKind::Polyline,
                points: vec![[10.0, 20.0], [40.0, 20.0], [40.0, 30.0], [10.0, 30.0]],
                handles: Vec::new(),
                closed: true,
            },
        )));
        let location = document.objects[0].location;
        document.create_group(location, "Owned", &[id]).unwrap();
        let before = document.objects[0].clone();
        let result = propose(
            &document,
            &[id],
            ArtworkCommand::ConvertPolylineToSmoothCurve,
        )
        .unwrap();
        let converted = &result.document.objects[0];
        assert_eq!(converted.id, before.id);
        assert_eq!(converted.location, before.location);
        assert_eq!(converted.layer_id, before.layer_id);
        assert_eq!(converted.fill, before.fill);
        assert_eq!(converted.stroke_width_mm, before.stroke_width_mm);
        assert_eq!(converted.placement, before.placement);
        assert_eq!(converted.imported_source, before.imported_source);
        assert_eq!(
            converted.contributor_provenance,
            before.contributor_provenance
        );
        assert!(converted.content_source.is_none());
        assert_eq!(result.document.groups, document.groups);
        assert!(matches!(
            converted.local_path().elements().last(),
            Some(PathEl::ClosePath)
        ));
        assert_eq!(
            converted
                .local_path()
                .elements()
                .iter()
                .filter(|element| matches!(element, PathEl::CurveTo(..)))
                .count(),
            4
        );
    }

    #[test]
    fn smooth_curve_conversion_interpolates_local_anchors_under_sheared_nonuniform_pose() {
        let mut document = Document::default();
        let id = document.add(
            "Posed wire",
            Geometry::Path {
                ops: vec![
                    Op::M([0.0, 0.0]),
                    Op::L([0.2, 0.8]),
                    Op::L([0.75, 0.15]),
                    Op::L([1.0, 1.0]),
                ],
            },
            [10.0, 20.0],
            [80.0, 35.0],
        );
        document.objects[0].placement =
            AffinePlacement::new([1.6, 0.35, 0.55, 0.7, 13.0, -9.0]).unwrap();
        let before = document.objects[0].clone();
        let local_anchors = before
            .local_path()
            .elements()
            .iter()
            .filter_map(|element| match element {
                PathEl::MoveTo(point) | PathEl::LineTo(point) => Some(*point),
                _ => None,
            })
            .collect::<Vec<_>>();
        let expected_world = local_anchors
            .iter()
            .map(|point| before.placement.map_point(*point))
            .collect::<Vec<_>>();

        let proposal = propose(
            &document,
            &[id],
            ArtworkCommand::ConvertPolylineToSmoothCurve,
        )
        .unwrap();
        let converted = &proposal.document.objects[0];
        assert_eq!(converted.placement, before.placement);
        let actual_world = converted
            .local_path()
            .elements()
            .iter()
            .filter_map(|element| match element {
                PathEl::MoveTo(point) | PathEl::CurveTo(_, _, point) => {
                    Some(converted.placement.map_point(*point))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(actual_world.len(), expected_world.len());
        for (actual, expected) in actual_world.iter().zip(expected_world) {
            assert!(
                actual.distance(expected) < 1e-8,
                "{actual:?} != {expected:?}"
            );
        }
    }

    #[test]
    fn smooth_curve_conversion_rejects_curves_bridges_compounds_and_mixed_batches_atomically() {
        let mut document = fixture();
        let original = document.clone();
        assert!(propose(
            &document,
            &[document.objects[0].id, document.objects[1].id],
            ArtworkCommand::ConvertPolylineToSmoothCurve,
        )
        .err()
        .unwrap()
        .contains("Only line-only polylines"));
        assert_eq!(document, original);

        document.objects[0].manual_bridge_anchors.push([12.0, 20.0]);
        assert!(smooth_curve_conversion_reason(&document.objects[0])
            .unwrap()
            .contains("manual bridges"));

        document.objects[0].manual_bridge_anchors.clear();
        document.objects[0].geometry = Geometry::Path {
            ops: vec![
                Op::M([0.0, 0.0]),
                Op::L([1.0, 0.0]),
                Op::M([0.0, 1.0]),
                Op::L([1.0, 1.0]),
            ],
        };
        assert!(smooth_curve_conversion_reason(&document.objects[0])
            .unwrap()
            .contains("Compound paths"));
    }

    #[test]
    fn smooth_curve_conversion_canonicalizes_closed_anchor_and_refuses_non_artwork() {
        let mut document = Document::default();
        let closed = document.add(
            "Closed wire",
            Geometry::Path {
                ops: vec![
                    Op::M([0.0, 0.0]),
                    Op::L([1.0, 0.0]),
                    Op::L([0.5, 1.0]),
                    Op::L([0.0, 0.0]),
                    Op::Z,
                ],
            },
            [0.0, 0.0],
            [20.0, 20.0],
        );
        let result = propose(
            &document,
            &[closed],
            ArtworkCommand::ConvertPolylineToSmoothCurve,
        )
        .unwrap();
        assert_eq!(
            result.document.objects[0]
                .local_path()
                .elements()
                .iter()
                .filter(|element| matches!(element, PathEl::CurveTo(..)))
                .count(),
            3
        );

        let image = document.add(
            "Raster",
            Geometry::Image {
                width: 1,
                height: 1,
                rgba: Arc::new(vec![0, 0, 0, 255]),
            },
            [0.0, 0.0],
            [10.0, 10.0],
        );
        assert!(propose(
            &document,
            &[image],
            ArtworkCommand::ConvertPolylineToSmoothCurve,
        )
        .err()
        .unwrap()
        .contains("Vectorize"));

        document.objects[0].processing_policy =
            crate::document::ArtworkProcessingPolicy::ReferenceOnly;
        assert!(smooth_curve_conversion_reason(&document.objects[0])
            .unwrap()
            .contains("Reference points"));
    }

    #[test]
    fn source_preserving_transforms_keep_code_metadata_and_image_bytes() {
        let mut document = Document::default();
        let code = document.add("QR", Geometry::Rectangle, [10., 10.], [40., 40.]);
        document.objects[0].content_source =
            Some(ContentSource::Code(Box::new(StoredCode::qr("quiet-zone"))));
        let bytes = Arc::new(vec![0, 0, 0, 255, 255, 255, 255, 255]);
        let image = document.add(
            "Image",
            Geometry::Image {
                width: 2,
                height: 1,
                rgba: bytes.clone(),
            },
            [70., 10.],
            [20., 10.],
        );
        let rotated = propose(
            &document,
            &[code, image],
            ArtworkCommand::Rotate { degrees: 37. },
        )
        .unwrap();
        assert!(matches!(
            rotated.document.objects[0].content_source,
            Some(ContentSource::Code(_))
        ));
        assert_eq!(rotated.document.objects[0].origin, [10., 10.]);
        assert_eq!(rotated.document.objects[0].size, [40., 40.]);
        let Geometry::Image { rgba, .. } = &rotated.document.objects[1].geometry else {
            panic!("image geometry expected")
        };
        assert!(Arc::ptr_eq(&bytes, rgba));
        assert!(!rotated.document.objects[0].placement.is_identity());
        assert!(!rotated.document.objects[1].placement.is_identity());
    }

    #[test]
    fn local_source_replacement_retains_pose_while_world_replacement_resets_it() {
        let mut object = fixture().objects.remove(0);
        object.placement = object
            .placement
            .rotate_about_world(0.4, object.bounds().center())
            .unwrap();
        let pose = object.placement;
        let local = object.local_path();
        replace_local_path(&mut object, local.clone()).unwrap();
        assert_eq!(object.placement, pose);
        replace_path(&mut object, pose.map_path(local)).unwrap();
        assert!(object.placement.is_identity());
    }
    #[test]
    fn explicit_rotation_pivot_preserves_sources_and_numeric_wheel_equivalence() {
        let document = fixture();
        let before = document.clone();
        let delta = crate::rotation::numeric_clockwise_delta(Some(0.0), -90.0).unwrap();
        let pivot = [5.0, 7.0];
        let numeric = propose(
            &document,
            &[1, 2],
            ArtworkCommand::RotateAbout {
                degrees: delta,
                pivot,
            },
        )
        .unwrap();
        let wheel = propose(
            &document,
            &[1, 2],
            ArtworkCommand::RotateAbout {
                degrees: 90.0,
                pivot,
            },
        )
        .unwrap();
        assert_eq!(numeric.document, wheel.document);
        for (original, rotated) in document.objects.iter().zip(&numeric.document.objects) {
            assert_eq!(original.local_path(), rotated.local_path());
            assert_eq!(original.id, rotated.id);
            assert_eq!(original.layer_id, rotated.layer_id);
            let local_pivot = original
                .placement
                .inverse()
                .unwrap()
                .map_point(kurbo::Point::new(pivot[0], pivot[1]));
            assert!(
                rotated
                    .placement
                    .map_point(local_pivot)
                    .distance(kurbo::Point::new(pivot[0], pivot[1]))
                    < 1e-9
            );
        }
        assert_eq!(document, before);
        assert_eq!(
            propose(
                &document,
                &[1, 2],
                ArtworkCommand::RotateAbout {
                    degrees: 360.0,
                    pivot
                }
            )
            .unwrap()
            .document,
            document
        );
        assert!(propose(
            &document,
            &[1, 2],
            ArtworkCommand::RotateAbout {
                degrees: 90.0,
                pivot: [f64::NAN, 0.0]
            }
        )
        .is_err());
        assert!(propose(
            &document,
            &[1, 999],
            ArtworkCommand::RotateAbout {
                degrees: 90.0,
                pivot
            }
        )
        .is_err());
    }
}

#[cfg(test)]
mod separate_contours_tests {
    use super::*;
    use crate::path_editing::PathEditProposal;

    fn add(doc: &mut Document, name: &str, path: BezPath) -> u64 {
        let id = doc.add(name, Geometry::Rectangle, [0., 0.], [1., 1.]);
        path_editing::adopt_paths(
            doc,
            &PathEditProposal {
                source_ids: vec![id],
                replacements: vec![path],
                removed: vec![],
                bridge_anchors: vec![],
                tolerance_mm: 0.001,
                diagnostics: vec![],
            },
        )
        .unwrap();
        id
    }
    fn compound() -> BezPath {
        let mut path = kurbo::Rect::new(0., 0., 30., 20.).to_path(0.1);
        path.extend(kurbo::Circle::new((10., 10.), 4.).to_path(0.001));
        path.move_to((40., 0.));
        path.line_to((50., 10.));
        path
    }

    #[test]
    fn every_contour_becomes_an_object_with_the_same_shape_layer_and_group() {
        let mut doc = Document::default();
        let id = add(&mut doc, "Compound", compound());
        let other = doc.add("Other", Geometry::Rectangle, [60., 0.], [5., 5.]);
        doc.create_group(doc.objects[0].location, "Pair", &[id, other])
            .unwrap();
        let source = doc.objects.iter().find(|o| o.id == id).unwrap().clone();
        let result = propose(&doc, &[id], ArtworkCommand::SeparateContours).unwrap();
        let after = &result.document;
        assert_eq!(after.objects.len(), 4);
        assert_eq!(result.selection.len(), 3);
        let mut joined = BezPath::new();
        for object in after
            .objects
            .iter()
            .filter(|o| result.selection.contains(&o.id))
        {
            assert_eq!(object.layer_id, source.layer_id);
            assert_eq!(object.location, source.location);
            assert_eq!(
                object
                    .path()
                    .elements()
                    .iter()
                    .filter(|e| matches!(e, PathEl::MoveTo(_)))
                    .count(),
                1
            );
            joined.extend(object.path());
        }
        assert!((joined.perimeter(1e-9) - source.path().perimeter(1e-9)).abs() < 1e-9);
        assert_eq!(joined.bounding_box(), source.path().bounding_box());
        // The pieces take the place of the source inside its group.
        assert_eq!(after.groups[0].member_ids.len(), 4);
        // The source document is untouched.
        assert_eq!(doc.objects.len(), 2);
        // The circle is a hole of the rectangle; the pieces have none left.
        assert!(separation_frees_holes(&doc, &[id]));
        assert!(!separation_frees_holes(&doc, &[other]));
        assert!(!separation_frees_holes(after, &result.selection));
    }

    #[test]
    fn single_contours_native_shapes_and_images_are_refused_without_changes() {
        let mut doc = Document::default();
        let single = add(
            &mut doc,
            "Single",
            kurbo::Rect::new(0., 0., 5., 5.).to_path(0.1),
        );
        let native = doc.add("Native", Geometry::Ellipse, [10., 0.], [5., 5.]);
        let compound = add(&mut doc, "Compound", compound());
        assert!(propose(&doc, &[single], ArtworkCommand::SeparateContours).is_err());
        assert!(propose(&doc, &[native], ArtworkCommand::SeparateContours).is_err());
        // A native shape in the selection refuses the whole command.
        assert!(propose(&doc, &[native, compound], ArtworkCommand::SeparateContours).is_err());
        // A single contour beside a compound is left as it is.
        let result = propose(&doc, &[single, compound], ArtworkCommand::SeparateContours).unwrap();
        assert_eq!(result.document.objects.len(), 5);
        assert_eq!(result.selection.len(), 4);
    }
}
