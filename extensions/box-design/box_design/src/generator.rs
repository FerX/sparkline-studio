use crate::{
    assembly,
    cancel::CancellationToken,
    error::BoxError,
    geometry::{
        self, bounds, finger_quad_segmented_outward_with_complement, finger_rectangle_outward,
        finger_rectangle_segmented, finger_rectangle_segmented_outward_with_complement, rectangle,
        rectangular_hole, rounded_support,
    },
    layout, split,
    types::*,
};
use sha2::{Digest, Sha256};

const MAX_PANELS: usize = 512;

pub fn validate_definition(d: &BoxDefinition) -> Result<(), BoxError> {
    for (name, v) in [
        ("width", d.width),
        ("depth", d.depth),
        ("height", d.height),
        ("thickness", d.thickness),
        ("divider_height", d.divider_height),
    ] {
        if !v.is_finite() || v <= 0.0 || v > 1000.0 {
            return Err(BoxError::input(
                name,
                "enter a positive finite dimension up to 1000 mm",
            ));
        }
    }
    if !(0.5..=20.0).contains(&d.thickness) {
        return Err(BoxError::input(
            "thickness",
            "material thickness must be 0.5–20 mm",
        ));
    }
    if d.height < 3.0 * d.thickness {
        return Err(BoxError::input(
            "height",
            "box height must be at least three material thicknesses",
        ));
    }
    if let Some(front) = d.front_height {
        if !front.is_finite() || front <= 0.0 || front > 1000.0 {
            return Err(BoxError::input(
                "front_height",
                "enter a positive finite dimension up to 1000 mm",
            ));
        }
        if front < 3.0 * d.thickness {
            return Err(BoxError::input(
                "front_height",
                "front height must be at least three material thicknesses",
            ));
        }
    }
    if d.sloped() {
        // Every lid style assumes a level rim, and panel splitting has not
        // been qualified on trapezoids: refuse both instead of approximating.
        if d.lid_style != LidStyle::None {
            return Err(BoxError::input(
                "lid_style",
                "a box with a sloping rim cannot have a lid yet",
            ));
        }
        if d.split.is_some() {
            return Err(BoxError::input(
                "split",
                "a box with a sloping rim cannot split oversized panels yet",
            ));
        }
    }
    if let Some(rise) = d.floor_rise {
        if !rise.is_finite() || rise < 0.0 || rise > d.depth / 2.0 {
            return Err(BoxError::input(
                "floor_rise",
                "the floor can rise by at most half the box depth",
            ));
        }
    }
    if d.tilted() {
        // Lids assume a level box and splitting has not been qualified on
        // panels crossed by the floor: refuse both instead of approximating.
        if d.lid_style != LidStyle::None {
            return Err(BoxError::input(
                "lid_style",
                "a box with a tilted floor cannot have a lid yet",
            ));
        }
        if d.split.is_some() {
            return Err(BoxError::input(
                "split",
                "a box with a tilted floor cannot split oversized panels yet",
            ));
        }
    }
    if d.divider_height > d.lowest_wall_height() {
        return Err(BoxError::input(
            "divider_height",
            if d.sloped() {
                "flat dividers cannot be taller than the lower wall"
            } else {
                "dividers cannot be taller than the box"
            },
        ));
    }
    let fw = d.finger_width.unwrap_or(2.0 * d.thickness);
    let fs = d.finger_space.unwrap_or(2.0 * d.thickness);
    if !(0.5..=50.0).contains(&fw) || !(0.5..=50.0).contains(&fs) {
        return Err(BoxError::input(
            "finger_width",
            "joint widths must be 0.5–50 mm",
        ));
    }
    if !d.joint_clearance.is_finite()
        || d.joint_clearance < 0.0
        || d.joint_clearance > 0.5_f64.min(d.thickness / 3.0)
        || d.joint_clearance >= fw.min(fs) / 2.0
    {
        return Err(BoxError::input(
            "joint_clearance",
            "clearance exceeds the bounded complementary-joint limit",
        ));
    }
    for (name, v, max) in [
        ("lid_clearance", d.lid_clearance, 2.0),
        ("lid_play", d.lid_play, 2.0),
        ("lid_height", d.lid_height, 200.0),
        ("brim_height", d.brim_height, 200.0),
        ("handle_height", d.handle_height, 200.0),
    ] {
        if !v.is_finite() || v < 0.0 || v > max {
            return Err(BoxError::input(name, "invalid lid dimension"));
        }
    }
    if d.handle_clearance > 0.5_f64.min(d.thickness / 3.0) {
        return Err(BoxError::input(
            "handle_clearance",
            "handle clearance exceeds 0.5 mm or one third thickness",
        ));
    }
    if let Some(s) = &d.split {
        if !s.usable_width.is_finite()
            || !s.usable_height.is_finite()
            || !(10.0..=2000.0).contains(&s.usable_width)
            || !(10.0..=2000.0).contains(&s.usable_height)
        {
            return Err(BoxError::input("split", "usable area must be 10–2000 mm"));
        }
        if !s.pitch.is_finite()
            || !s.depth.is_finite()
            || s.pitch < 3.0 * d.thickness
            || s.pitch > 12.0 * d.thickness
            || s.depth < 0.25 * d.thickness
            || s.depth > d.thickness
        {
            return Err(BoxError::input(
                "split",
                "seam pitch/depth is outside the supported material-relative range",
            ));
        }
        if s.method == SeamMethod::Backing
            || s.panel_methods
                .values()
                .any(|item| item.method == SeamMethod::Backing)
        {
            let w = s.backing_width.unwrap_or(6.0 * d.thickness);
            if w < 4.0 * d.thickness || w > 20.0 * d.thickness {
                return Err(BoxError::input(
                    "split.backing_width",
                    "backing width must be 4–20 material thicknesses",
                ));
            }
        }
        if s.panel_overrides.len() > MAX_PANELS || s.panel_methods.len() > MAX_PANELS {
            return Err(BoxError::input(
                "split.panel_overrides",
                "too many panel-specific split settings",
            ));
        }
        for (panel_id, override_) in &s.panel_overrides {
            if panel_id.is_empty() || panel_id.len() > 256 || override_.source_signature.len() != 64
            {
                return Err(BoxError::input(
                    "split.panel_overrides",
                    "panel ids and source signatures are malformed",
                ));
            }
            let seam_count = override_.primary_positions.len()
                + override_
                    .secondary_groups
                    .iter()
                    .map(|group| group.positions.len())
                    .sum::<usize>();
            if seam_count > 128 || override_.secondary_groups.len() > 129 {
                return Err(BoxError::input(
                    "split.panel_overrides",
                    "manual seam plan exceeds bounded limits",
                ));
            }
        }
        for (panel_id, override_) in &s.panel_methods {
            if panel_id.is_empty() || panel_id.len() > 256 || override_.source_signature.len() != 64
            {
                return Err(BoxError::input(
                    "split.panel_methods",
                    "panel ids and source signatures are malformed",
                ));
            }
        }
    }
    layout::evaluate(d)?;
    if let Some(links) = &d.wall_links {
        if links.groups.iter().any(Vec::is_empty) {
            return Err(BoxError::input(
                "wall_links",
                "linked-wall groups cannot be empty",
            ));
        }
        let mut grouped = std::collections::HashSet::new();
        for reference in links.groups.iter().flatten() {
            if !reference.position.is_finite()
                || !reference.low.is_finite()
                || !reference.high.is_finite()
                || reference.low >= reference.high
            {
                return Err(BoxError::input(
                    "wall_links",
                    "wall references must be finite ordered spans",
                ));
            }
            let key = format!(
                "{:?}/{:.9}/{:.9}/{:.9}",
                reference.axis, reference.position, reference.low, reference.high
            );
            if !grouped.insert(key) {
                return Err(BoxError::input(
                    "wall_links",
                    "grouped wall references must be unique",
                ));
            }
        }
        let mut free = std::collections::HashSet::new();
        for reference in &links.free {
            let key = format!(
                "{:?}/{:.9}/{:.9}/{:.9}",
                reference.axis, reference.position, reference.low, reference.high
            );
            if !grouped.contains(&key) || !free.insert(key) {
                return Err(BoxError::input(
                    "wall_links",
                    "free wall references must be a unique subset of grouped references",
                ));
            }
        }
    }
    validate_inset(d)?;
    Ok(())
}

fn validate_inset(d: &BoxDefinition) -> Result<(), BoxError> {
    if d.lid_style != LidStyle::Inset {
        return Ok(());
    }
    let eval = layout::evaluate(d)?;
    if eval.walls.is_empty() {
        return Err(BoxError::input(
            "lid_style",
            "inset lid requires internal dividers",
        ));
    }
    if d.divider_height + d.thickness > d.height + 1e-7 {
        return Err(BoxError::input(
            "divider_height",
            "lower dividers or increase box height for the inset lid",
        ));
    }
    let w = d.width - 2.0 * d.lid_clearance;
    let h = d.depth - 2.0 * d.lid_clearance;
    if w <= d.thickness || h <= d.thickness {
        return Err(BoxError::input(
            "lid_clearance",
            "inset lid has no usable panel",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    for o in &d.inset_openings {
        if !seen.insert(*o) {
            return Err(BoxError::input("inset_openings", "duplicate opening"));
        }
    }
    if d.inset_slot_length < d.inset_slot_width {
        return Err(BoxError::input(
            "inset_slot_length",
            "slot length must be at least slot width",
        ));
    }
    if d.inset_slot_placement == SlotPlacement::Edge {
        validate_edge_slots(d, w, h)?;
    }
    Ok(())
}

/// Notches must leave half a thickness of material at the corners, between
/// each other and around the center hole.
fn validate_edge_slots(d: &BoxDefinition, w: f64, h: f64) -> Result<(), BoxError> {
    let (length, depth) = (d.inset_slot_length, d.inset_slot_width);
    let margin = d.thickness / 2.0;
    let slots: Vec<_> = d
        .inset_openings
        .iter()
        .filter(|opening| **opening != InsetOpening::Center)
        .copied()
        .collect();
    if slots.is_empty() {
        return Ok(());
    }
    if !(depth > 0.0 && depth.is_finite() && length.is_finite()) {
        return Err(BoxError::input(
            "inset_slot_width",
            "edge slots need a positive depth",
        ));
    }
    // Rectangles enclosing the notches, as [min x, min y, max x, max y].
    let area = |opening: InsetOpening| {
        let (x0, y0) = ((w - length) / 2.0, (h - length) / 2.0);
        match opening {
            InsetOpening::Top => [x0, 0.0, x0 + length, depth],
            InsetOpening::Bottom => [x0, h - depth, x0 + length, h],
            InsetOpening::Left => [0.0, y0, depth, y0 + length],
            InsetOpening::Right => [w - depth, y0, w, y0 + length],
            InsetOpening::Center => unreachable!("the center hole is not a notch"),
        }
    };
    for (index, &opening) in slots.iter().enumerate() {
        let horizontal = matches!(opening, InsetOpening::Top | InsetOpening::Bottom);
        let (along, across) = if horizontal { (w, h) } else { (h, w) };
        if (along - length) / 2.0 < margin {
            return Err(BoxError::input(
                "inset_slot_length",
                "edge slot leaves insufficient corner material",
            ));
        }
        if across - depth < margin {
            return Err(BoxError::input(
                "inset_slot_width",
                "edge slot is deeper than the panel allows",
            ));
        }
        let a = area(opening);
        for &other in &slots[index + 1..] {
            let b = area(other);
            let gap_x = (b[0] - a[2]).max(a[0] - b[2]);
            let gap_y = (b[1] - a[3]).max(a[1] - b[3]);
            if gap_x.max(gap_y) < margin {
                return Err(BoxError::input(
                    "inset_slot_width",
                    "edge slots leave insufficient material between them",
                ));
            }
        }
        if d.inset_openings.contains(&InsetOpening::Center) {
            let dx = (a[0] - w / 2.0).max(w / 2.0 - a[2]).max(0.0);
            let dy = (a[1] - h / 2.0).max(h / 2.0 - a[3]).max(0.0);
            if dx.hypot(dy) - d.inset_hole_diameter / 2.0 < margin {
                return Err(BoxError::input(
                    "inset_openings",
                    "edge slot is too close to the center hole",
                ));
            }
        }
    }
    Ok(())
}

fn check(cancel: &CancellationToken) -> Result<(), BoxError> {
    if cancel.is_cancelled() {
        Err(BoxError::Cancelled)
    } else {
        Ok(())
    }
}

pub fn generate(
    request: &GenerateRequest,
    cancel: &CancellationToken,
) -> Result<BoxProposal, BoxError> {
    if request.schema != SCHEMA_V1 {
        return Err(BoxError::InvalidRequest {
            message: format!("unsupported request schema {}", request.schema),
        });
    }
    validate_definition(&request.definition)?;
    check(cancel)?;
    let bytes = serde_json::to_vec(&request.definition).map_err(|e| BoxError::InvalidRequest {
        message: e.to_string(),
    })?;
    let fingerprint = format!("{:x}", Sha256::digest(bytes));
    let d = &request.definition;
    let eval = layout::evaluate(d)?;
    let mut panels = Vec::new();
    let mut joints = Vec::new();
    let mut graph = Vec::new();
    let tilted = d.tilted();
    let (tan, _, cos) = d.floor_slope();
    panels.push(if tilted {
        make_tilted_floor(d, &eval, &mut joints)
    } else {
        make_floor(d, &eval, &mut joints)
    });
    check(cancel)?;
    // Internal heights stand on the floor, which a tilt lifts; the walls
    // around a tilted floor also reach down to the table.
    let foot = d.wall_foot();
    let (front, back) = (
        d.front_wall_height() + d.floor_lift_at(0.0) + foot,
        d.height + d.floor_lift_at(d.depth) + foot,
    );
    // Side walls run from the front corner (local x = 0) to the back corner.
    for (id, role, length, heights, assembly) in [
        (
            "wall/front",
            PanelRole::FrontWall,
            d.width,
            [front, front],
            AssemblyTransform {
                translate: [0.0, 0.0, d.thickness],
                rotate_deg: [90.0, 0.0, 0.0],
            },
        ),
        (
            "wall/back",
            PanelRole::BackWall,
            d.width,
            [back, back],
            AssemblyTransform {
                translate: [0.0, d.depth + d.thickness, d.thickness],
                rotate_deg: [90.0, 0.0, 0.0],
            },
        ),
        (
            "wall/left",
            PanelRole::LeftWall,
            d.depth,
            [front, back],
            AssemblyTransform {
                translate: [0.0, d.depth, d.thickness],
                rotate_deg: [90.0, 0.0, 90.0],
            },
        ),
        (
            "wall/right",
            PanelRole::RightWall,
            d.depth,
            [front, back],
            AssemblyTransform {
                translate: [d.width + d.thickness, d.depth, d.thickness],
                rotate_deg: [90.0, 0.0, 90.0],
            },
        ),
    ] {
        // A tilted floor passes through the walls, which then stand on the
        // table with a plain lower edge.
        let spans = if tilted {
            Vec::new()
        } else {
            outer_wall_spans(id, length, &eval.walls, d)
        };
        let complement_sides = matches!(role, PanelRole::LeftWall | PanelRole::RightWall);
        let mut p = make_wall(
            id,
            role,
            length,
            heights,
            0.0,
            &spans,
            complement_sides,
            d,
            assembly,
            &mut joints,
        );
        add_outer_wall_slots(&mut p, id, heights[0].max(heights[1]), &eval.walls, d);
        if tilted {
            add_wall_floor_slots(&mut p, id, heights[0].max(heights[1]), &eval.walls, d);
        }
        let jid = format!("joint/{id}/floor");
        graph.push(AssemblyMate {
            id: format!("mate/{id}/floor"),
            first_panel: "floor".into(),
            second_panel: id.into(),
            joint_run: jid,
        });
        panels.push(p);
        check(cancel)?
    }
    for wall in &eval.walls {
        let len = wall.high - wall.low;
        let (role, assembly) = match wall.axis {
            Axis::X => (
                PanelRole::VerticalDivider,
                AssemblyTransform {
                    translate: [
                        wall.position + d.thickness,
                        wall.low + d.thickness,
                        d.thickness,
                    ],
                    rotate_deg: [90.0, 0.0, 90.0],
                },
            ),
            Axis::Y => (
                PanelRole::HorizontalDivider,
                AssemblyTransform {
                    translate: [
                        wall.low + d.thickness,
                        wall.position + d.thickness,
                        d.thickness,
                    ],
                    rotate_deg: [90.0, 0.0, 0.0],
                },
            ),
        };
        // A divider running from front to back follows the floor: its lower
        // edge climbs with it and is longer than its plan length.
        let follows_floor = tilted && wall.axis == Axis::X;
        let mut spans = divider_spans(wall, &eval.walls, d);
        if follows_floor {
            for span in &mut spans {
                *span = (span.0 / cos, span.1 / cos);
            }
        }
        let mut p = make_wall(
            &wall.id,
            role,
            len,
            [d.divider_height, d.divider_height],
            if follows_floor { len * tan } else { 0.0 },
            &spans,
            false,
            d,
            assembly,
            &mut joints,
        );
        add_divider_crossing_slots(&mut p, wall, &eval.walls, d);
        graph.push(AssemblyMate {
            id: format!("mate/{}/floor", wall.id),
            first_panel: "floor".into(),
            second_panel: wall.id.clone(),
            joint_run: format!("joint/{}/floor", wall.id),
        });
        panels.push(p);
        check(cancel)?
    }
    add_lid(d, &mut panels, &mut joints, &mut graph, cancel)?;
    assembly::assign_frames(d, &mut panels)?;
    for p in panels.iter_mut() {
        view_from_above(p, d.thickness);
    }
    if let Some(policy) = &d.split {
        panels = split::split_panels(panels, policy, d.thickness, cancel)?
    }
    if panels.len() > MAX_PANELS {
        return Err(BoxError::ResourceLimit {
            message: format!("{} panels exceeds limit {MAX_PANELS}", panels.len()),
        });
    }
    if d.assembly_references {
        for (index, p) in panels.iter_mut().enumerate() {
            check(cancel)?;
            let text = if p.role == PanelRole::BackingStrip {
                format!("B{:02}", index + 1)
            } else {
                format!("P{:02}", index + 1)
            };
            let b = p.bounds.clone();
            if b.max_x - b.min_x < d.reference_height * 2.0 + d.reference_margin * 2.0
                || b.max_y - b.min_y < d.reference_height + d.reference_margin * 2.0
            {
                return Err(BoxError::InvalidGeometry {
                    message: format!("{} has no safe assembly-reference area", p.id),
                });
            }
            // Under a sloping rim the corner of the bounds lies outside the
            // side wall: lower the code below the rim over its own width.
            // The body of a tilted floor starts one tenon depth inside its
            // bounds: keep the code off the tenons.
            let inset = if tilted && p.role == PanelRole::Floor {
                d.thickness
            } else {
                0.0
            };
            let x = b.min_x + inset + d.reference_margin;
            let drop = if tilted {
                let ends = [x, x + 2.0 * d.reference_height];
                match p.role {
                    PanelRole::Floor => inset,
                    PanelRole::LeftWall | PanelRole::RightWall => ends
                        .map(|x| {
                            let x = x.clamp(0.0, d.depth);
                            d.body_top() - d.wall_height_at(x) - d.floor_lift_at(x)
                        })
                        .into_iter()
                        .fold(0.0, f64::max),
                    PanelRole::VerticalDivider => ends
                        .map(|x| (b.max_x - d.thickness - x).max(0.0) * tan)
                        .into_iter()
                        .fold(0.0, f64::max),
                    _ => 0.0,
                }
            } else if d.sloped() && matches!(p.role, PanelRole::LeftWall | PanelRole::RightWall) {
                let rim = d.rim_height();
                [x, x + 2.0 * d.reference_height]
                    .map(|x| rim - d.wall_height_at(x))
                    .into_iter()
                    .fold(0.0, f64::max)
            } else {
                0.0
            };
            if b.min_y + drop + d.reference_height + 2.0 * d.reference_margin > b.max_y {
                return Err(BoxError::InvalidGeometry {
                    message: format!("{} has no safe assembly-reference area", p.id),
                });
            }
            p.marks.push(SemanticMark::AssemblyReference {
                id: format!("reference/{}", p.id),
                text,
                height: d.reference_height,
                origin: Point {
                    x,
                    y: b.min_y + drop + d.reference_margin,
                },
            })
        }
    }
    for p in &panels {
        geometry::validate_contour(&p.outer).map_err(|error| BoxError::InvalidGeometry {
            message: format!("{}: {error}", p.id),
        })?;
        for h in &p.holes {
            geometry::validate_contour(h).map_err(|error| BoxError::InvalidGeometry {
                message: format!("{}: {error}", p.id),
            })?
        }
    }
    let stats = Statistics {
        panel_count: panels.len(),
        cut_contours: panels.len() + panels.iter().map(|p| p.holes.len()).sum::<usize>(),
        hole_count: panels.iter().map(|p| p.holes.len()).sum(),
        mark_count: panels.iter().map(|p| p.marks.len()).sum(),
    };
    Ok(BoxProposal {
        schema: SCHEMA_V1,
        algorithm_revision: ALGORITHM_REVISION.into(),
        operation_id: request.operation_id.clone(),
        document_id: request.document_id.clone(),
        document_revision: request.document_revision,
        generation: request.generation,
        definition_fingerprint: fingerprint,
        panels,
        joints,
        assembly_graph: graph,
        warnings: vec![],
        tolerances: Tolerances {
            input: 1e-9,
            coincidence: 1e-8,
            display_flattening: 0.05,
            interference: 1e-6,
            legacy_oracle: 0.001,
        },
        statistics: stats,
    })
}

/// Builds the original unsplit panel set and reviews the requested split plan.
///
/// This is intentionally the same generation path used by final manufacturing;
/// the only difference is that the split policy is temporarily removed while
/// the immutable source panels are produced.
pub fn review_splits(
    request: &GenerateRequest,
    cancel: &CancellationToken,
) -> Result<split::SplitReview, BoxError> {
    let policy = request
        .definition
        .split
        .as_ref()
        .ok_or_else(|| BoxError::InvalidRequest {
            message: "split review requires split settings".into(),
        })?;
    let mut base_request = request.clone();
    base_request.definition.split = None;
    base_request.definition.assembly_references = false;
    let base = generate(&base_request, cancel)?;
    split::review_panels(&base.panels, policy, request.definition.thickness, cancel)
}

/// `panel_height` is the wall's own local height, where its floor edge lies:
/// slots keep their distance from the floor whatever the wall's top does.
fn add_outer_wall_slots(
    panel: &mut Panel,
    panel_id: &str,
    panel_height: f64,
    walls: &[layout::Wall],
    d: &BoxDefinition,
) {
    let candidates: Vec<_> = match panel_id {
        "wall/front" => walls
            .iter()
            .filter(|wall| wall.axis == Axis::X && wall.low.abs() < 1e-8)
            .collect(),
        "wall/back" => walls
            .iter()
            .filter(|wall| wall.axis == Axis::X && (wall.high - d.depth).abs() < 1e-8)
            .collect(),
        "wall/left" => walls
            .iter()
            .filter(|wall| wall.axis == Axis::Y && wall.low.abs() < 1e-8)
            .collect(),
        "wall/right" => walls
            .iter()
            .filter(|wall| wall.axis == Axis::Y && (wall.high - d.width).abs() < 1e-8)
            .collect(),
        _ => vec![],
    };
    let target = d.finger_width.unwrap_or(2.0 * d.thickness);
    let spacing = d.finger_space.unwrap_or(2.0 * d.thickness);
    // The same count as the tenons on the divider's ends, which keep one
    // space of margin: dividing the bare height gave one opening too many for
    // heights just above a multiple of the pitch, and then none matched.
    let count = ((d.divider_height - spacing).max(0.0) / (target + spacing))
        .floor()
        .max(1.0) as usize;
    let occupied = count as f64 * target + count.saturating_sub(1) as f64 * spacing;
    let margin = (d.divider_height - occupied).max(0.0) / 2.0;
    let slot_width = d.thickness + d.joint_clearance;
    for wall in candidates {
        // Where the divider stands: on a tilted floor, the floor line under
        // its end; an upright divider rests on the floor with its back face.
        let floor = panel_height
            - d.wall_foot()
            - d.floor_lift_at(match panel_id {
                "wall/front" => 0.0,
                "wall/back" => d.depth,
                _ => wall.position + d.thickness / 2.0,
            });
        for index in 0..count {
            let y = floor - d.divider_height + margin + index as f64 * (target + spacing)
                - d.joint_clearance / 2.0;
            let bounds = Bounds {
                min_x: wall.position - slot_width / 2.0,
                min_y: y,
                max_x: wall.position + slot_width / 2.0,
                max_y: y + target + d.joint_clearance,
            };
            panel.holes.push(rectangular_hole(
                bounds.min_x,
                bounds.min_y,
                bounds.max_x,
                bounds.max_y,
            ));
            panel.marks.push(SemanticMark::DividerSlot {
                id: format!("slot/{panel_id}/{}/{index}", wall.id),
                axis: wall.axis,
                bounds,
            });
        }
    }
}

fn add_divider_crossing_slots(
    panel: &mut Panel,
    wall: &layout::Wall,
    walls: &[layout::Wall],
    d: &BoxDefinition,
) {
    for other in walls.iter().filter(|other| other.axis != wall.axis) {
        let along = other.position - wall.low;
        let intersects = perpendicular_mates_wall(wall, other, d.thickness);
        if !intersects || along <= 0.0 || along >= wall.high - wall.low {
            continue;
        }
        let crosses_center = other.low < wall.position && wall.position < other.high;
        // On a tilted floor the two dividers stand at different levels: how
        // far the other one's top lies below this panel's local y = 0.
        let back_face = |divider: &layout::Wall| divider.position + d.thickness / 2.0;
        let sink = match wall.axis {
            _ if !d.tilted() => 0.0,
            Axis::X => d.floor_lift_at(wall.high) - d.floor_lift_at(back_face(other)),
            Axis::Y if crosses_center => 0.0,
            Axis::Y => {
                let end = if other.low > wall.position {
                    other.low
                } else {
                    other.high
                };
                d.floor_lift_at(back_face(wall)) - d.floor_lift_at(end)
            }
        };
        if !crosses_center {
            let half_width = (d.thickness + d.joint_clearance) / 2.0;
            let finger = d.finger_width.unwrap_or(2.0 * d.thickness);
            let space = d.finger_space.unwrap_or(2.0 * d.thickness);
            for (index, (start, end)) in finger_intervals(d.divider_height, finger, space)
                .into_iter()
                .enumerate()
            {
                let bounds = Bounds {
                    min_x: along - half_width,
                    min_y: start - d.joint_clearance / 2.0 + sink,
                    max_x: along + half_width,
                    max_y: end + d.joint_clearance / 2.0 + sink,
                };
                panel.holes.push(rectangular_hole(
                    bounds.min_x,
                    bounds.min_y,
                    bounds.max_x,
                    bounds.max_y,
                ));
                panel.marks.push(SemanticMark::DividerSlot {
                    id: format!("slot/{}/{}/{index}", panel.id, other.id),
                    axis: wall.axis,
                    bounds,
                });
            }
            continue;
        }
        let half_width = d.thickness / 2.0;
        if d.tilted() && wall.axis == Axis::X {
            // The half-lap opens on this divider's sloping top edge and ends
            // where the crossing divider's own half-lap begins.
            let (tan, _, _) = d.floor_slope();
            let length = wall.high - wall.low;
            let top = |x: f64| (length - x) * tan;
            let bottom = sink + d.divider_height / 2.0;
            let (x0, x1) = (along - half_width, along + half_width);
            panel.holes.push(Contour::Polygon {
                points: vec![
                    Point { x: x0, y: top(x0) },
                    Point { x: x1, y: top(x1) },
                    Point { x: x1, y: bottom },
                    Point { x: x0, y: bottom },
                ],
                closed: true,
            });
            panel.marks.push(SemanticMark::DividerSlot {
                id: format!("slot/{}/{}", panel.id, other.id),
                axis: wall.axis,
                bounds: Bounds {
                    min_x: x0,
                    min_y: top(x1),
                    max_x: x1,
                    max_y: bottom,
                },
            });
            continue;
        }
        let bounds = if wall.axis == Axis::Y {
            Bounds {
                min_x: along - half_width,
                min_y: d.divider_height / 2.0,
                max_x: along + half_width,
                max_y: d.divider_height,
            }
        } else {
            Bounds {
                min_x: along - half_width,
                min_y: 0.0,
                max_x: along + half_width,
                max_y: d.divider_height / 2.0,
            }
        };
        panel.holes.push(rectangular_hole(
            bounds.min_x,
            bounds.min_y,
            bounds.max_x,
            bounds.max_y,
        ));
        panel.marks.push(SemanticMark::DividerSlot {
            id: format!("slot/{}/{}", panel.id, other.id),
            axis: wall.axis,
            bounds,
        });
    }
}

fn joint_meta(id: String, length: f64, d: &BoxDefinition) -> JointRun {
    let finger = d.finger_width.unwrap_or(2.0 * d.thickness);
    let space = d.finger_space.unwrap_or(2.0 * d.thickness);
    let count = ((length - finger).max(0.0) / (finger + space))
        .floor()
        .max(1.0) as u32;
    let occupied = count as f64 * finger + count.saturating_sub(1) as f64 * space;
    JointRun {
        id,
        nominal_length: length,
        count,
        finger: finger - d.joint_clearance,
        space: space + d.joint_clearance,
        end_remainder: length - occupied,
        clearance: d.joint_clearance,
        penetration: d.thickness,
    }
}

/// Turns a horizontal plate so its cut-local frame shows it from above.
///
/// Cut-local y is the sheet's downward axis. The Design view draws the plan
/// from above with the front at the bottom, so a floor or lid plate whose
/// local y followed world +y reached the sheet mirrored, seen from below.
/// Mirroring local y and turning the frame over keeps every point and the
/// material volume in place; only the face that looks at the sheet changes.
/// Upright panels already stand with their top up and are left unchanged.
fn view_from_above(p: &mut Panel, thickness: f64) {
    let Some(frame) = p.assembly_frame.as_mut() else {
        return;
    };
    // A tilted floor faces up without its normal being the world's.
    if frame.n != [0.0, 0.0, 1.0] && !(p.role == PanelRole::Floor && frame.n[2] > 0.0) {
        return;
    }
    let span = p.bounds.min_y + p.bounds.max_y;
    for axis in 0..3 {
        frame.origin[axis] += span * frame.v[axis] + thickness * frame.n[axis];
        frame.v[axis] = -frame.v[axis];
        frame.n[axis] = -frame.n[axis];
    }
    let flip = |point: &mut Point| point.y = span - point.y;
    let flip_contour = |contour: &mut Contour| match contour {
        Contour::Polygon { points, .. } => {
            points.iter_mut().for_each(flip);
            // Keep the winding the contour had before the mirror.
            points.reverse();
        }
        Contour::Circle { center, .. } => flip(center),
        Contour::Capsule { start, end, .. } => {
            flip(start);
            flip(end);
        }
    };
    flip_contour(&mut p.outer);
    p.holes.iter_mut().for_each(flip_contour);
    let flip_bounds = |bounds: &mut Bounds| {
        (bounds.min_y, bounds.max_y) = (span - bounds.max_y, span - bounds.min_y);
    };
    for mark in &mut p.marks {
        match mark {
            SemanticMark::DividerSlot { bounds, .. } | SemanticMark::HandleSlot { bounds, .. } => {
                flip_bounds(bounds)
            }
            SemanticMark::Seam { path, .. } => path.iter_mut().for_each(flip),
            // The text box is anchored at its top-left corner and must stay
            // readable: move the box, never mirror the glyphs.
            SemanticMark::AssemblyReference { origin, height, .. } => {
                origin.y = span - origin.y - *height
            }
        }
    }
    flip_bounds(&mut p.bounds);
}

fn panel(
    id: &str,
    role: PanelRole,
    outer: Contour,
    holes: Vec<Contour>,
    marks: Vec<SemanticMark>,
    assembly: AssemblyTransform,
    mates: Vec<String>,
) -> Panel {
    let b = bounds(&outer);
    Panel {
        id: id.into(),
        source_id: id.into(),
        role,
        outer,
        holes,
        marks,
        bounds: b,
        assembly,
        assembly_frame: None,
        mating_edges: mates,
        split: None,
    }
}

fn spans_without_crossings(
    length: f64,
    crossings: impl IntoIterator<Item = f64>,
    thickness: f64,
) -> Vec<(f64, f64)> {
    let mut crossings: Vec<_> = crossings.into_iter().collect();
    crossings.sort_by(f64::total_cmp);
    crossings.dedup_by(|a, b| (*a - *b).abs() < 1e-8);
    let mut spans = Vec::new();
    let mut start = 0.0;
    for crossing in crossings {
        let low = (crossing - thickness / 2.0).clamp(0.0, length);
        let high = (crossing + thickness / 2.0).clamp(0.0, length);
        if low > start + 1e-8 {
            spans.push((start, low));
        }
        start = start.max(high);
    }
    if start < length - 1e-8 {
        spans.push((start, length));
    }
    spans
}

fn reverse_spans(spans: &[(f64, f64)], length: f64) -> Vec<(f64, f64)> {
    spans
        .iter()
        .rev()
        .map(|(low, high)| (length - high, length - low))
        .collect()
}

fn outer_wall_spans(
    panel_id: &str,
    length: f64,
    walls: &[layout::Wall],
    d: &BoxDefinition,
) -> Vec<(f64, f64)> {
    // The retained legacy contract phases both opposing boundary joints from
    // every divider coordinate, including a divider that occupies only part
    // of the corresponding axis. This keeps opposing wall/floor edges paired.
    let crossings = walls.iter().filter_map(|wall| match panel_id {
        "wall/front" | "wall/back" if wall.axis == Axis::X => Some(wall.position),
        "wall/left" | "wall/right" if wall.axis == Axis::Y => Some(wall.position),
        _ => None,
    });
    spans_without_crossings(length, crossings, d.thickness)
}

fn divider_spans(
    wall: &layout::Wall,
    walls: &[layout::Wall],
    d: &BoxDefinition,
) -> Vec<(f64, f64)> {
    let crossings = walls.iter().filter_map(|other| {
        (other.axis != wall.axis && perpendicular_mates_wall(wall, other, d.thickness))
            .then_some(other.position - wall.low)
    });
    spans_without_crossings(wall.high - wall.low, crossings, d.thickness)
}

fn floor_edge_segments(d: &BoxDefinition, walls: &[layout::Wall]) -> [Vec<(f64, f64)>; 4] {
    let horizontal = |_front: bool| {
        let crossings = walls
            .iter()
            .filter_map(|wall| (wall.axis == Axis::X).then_some(wall.position));
        spans_without_crossings(d.width, crossings, d.thickness)
            .into_iter()
            .map(|(low, high)| (low + d.thickness, high + d.thickness))
            .collect::<Vec<_>>()
    };
    let vertical = |_left: bool| {
        let crossings = walls
            .iter()
            .filter_map(|wall| (wall.axis == Axis::Y).then_some(wall.position));
        spans_without_crossings(d.depth, crossings, d.thickness)
            .into_iter()
            .map(|(low, high)| (low + d.thickness, high + d.thickness))
            .collect::<Vec<_>>()
    };
    let width = d.width + 2.0 * d.thickness;
    let height = d.depth + 2.0 * d.thickness;
    let top = horizontal(true);
    let right = vertical(false);
    let bottom = reverse_spans(&horizontal(false), width);
    let left = reverse_spans(&vertical(true), height);
    [top, right, bottom, left]
}

fn make_floor(
    d: &BoxDefinition,
    eval: &layout::EvaluatedLayout,
    joints: &mut Vec<JointRun>,
) -> Panel {
    let w = d.width + 2.0 * d.thickness;
    let h = d.depth + 2.0 * d.thickness;
    let (out, _) = finger_rectangle_segmented(
        w,
        h,
        d.thickness,
        d.finger_width.unwrap_or(2.0 * d.thickness),
        d.finger_space.unwrap_or(2.0 * d.thickness),
        d.joint_clearance,
        floor_edge_segments(d, &eval.walls),
    );
    let mut holes = Vec::new();
    let mut marks = Vec::new();
    for wall in &eval.walls {
        add_floor_joint_slots(wall, &eval.walls, d, &mut holes, &mut marks);
    }
    for (id, l) in [
        ("joint/floor/front", w),
        ("joint/floor/right", h),
        ("joint/floor/back", w),
        ("joint/floor/left", h),
    ] {
        joints.push(joint_meta(id.into(), l, d))
    }
    panel(
        "floor",
        PanelRole::Floor,
        out,
        holes,
        marks,
        AssemblyTransform {
            translate: [0.0, 0.0, 0.0],
            rotate_deg: [0.0, 0.0, 0.0],
        },
        vec![],
    )
}

fn add_floor_joint_slots(
    wall: &layout::Wall,
    walls: &[layout::Wall],
    d: &BoxDefinition,
    holes: &mut Vec<Contour>,
    marks: &mut Vec<SemanticMark>,
) {
    let half_width = (d.thickness + d.joint_clearance) / 2.0;
    let target = d.finger_width.unwrap_or(2.0 * d.thickness);
    let spacing = d.finger_space.unwrap_or(2.0 * d.thickness);
    let mut crossings: Vec<_> = walls
        .iter()
        .filter(|other| {
            other.axis != wall.axis && perpendicular_mates_wall(wall, other, d.thickness)
        })
        .map(|other| other.position)
        .collect();
    crossings.sort_by(f64::total_cmp);
    let mut spans = Vec::new();
    let mut start = wall.low;
    for crossing in &crossings {
        spans.push((start, crossing - d.thickness / 2.0));
        start = crossing + d.thickness / 2.0;
    }
    spans.push((start, wall.high));
    let mut slot_index = 0;
    for (low, high) in spans {
        let length = high - low;
        for (start, end) in finger_intervals(length, target, spacing) {
            let a = (low + start - d.joint_clearance / 2.0).max(low);
            let b = (low + end + d.joint_clearance / 2.0).min(high);
            let bounds = match wall.axis {
                Axis::X => Bounds {
                    min_x: wall.position + d.thickness - half_width,
                    min_y: a + d.thickness,
                    max_x: wall.position + d.thickness + half_width,
                    max_y: b + d.thickness,
                },
                Axis::Y => Bounds {
                    min_x: a + d.thickness,
                    min_y: wall.position + d.thickness - half_width,
                    max_x: b + d.thickness,
                    max_y: wall.position + d.thickness + half_width,
                },
            };
            holes.push(rectangular_hole(
                bounds.min_x,
                bounds.min_y,
                bounds.max_x,
                bounds.max_y,
            ));
            marks.push(SemanticMark::DividerSlot {
                id: format!("slot/{}/{slot_index}", wall.id),
                axis: wall.axis,
                bounds,
            });
            slot_index += 1;
        }
    }
}

/// Length of a tilted floor along its slope. Its ends are cut square to its
/// own faces: the upper front corner meets the front wall and the lower back
/// corner the back wall, which leaves a sliver open above the back edge.
fn tilted_floor_length(d: &BoxDefinition) -> f64 {
    let (_, sin, cos) = d.floor_slope();
    (d.depth - d.thickness * sin) / cos
}

/// Where the tenons of a tilted floor may stand: along the width for the
/// front and back walls, and along the floor's own sloping length for the
/// side walls. The floor and the walls it passes through both read this.
fn tilted_floor_spans(d: &BoxDefinition, walls: &[layout::Wall]) -> [Vec<(f64, f64)>; 2] {
    let (_, sin, cos) = d.floor_slope();
    let across = walls
        .iter()
        .filter_map(|wall| (wall.axis == Axis::X).then_some(wall.position));
    // An upright divider covers more of the sloping floor than its thickness.
    let footprint = d.thickness * (1.0 + sin) / cos;
    let along = walls.iter().filter_map(|wall| {
        (wall.axis == Axis::Y).then_some((wall.position - d.thickness * sin / 2.0) / cos)
    });
    [
        spans_without_crossings(d.width, across, d.thickness),
        spans_without_crossings(tilted_floor_length(d), along, footprint),
    ]
}

/// The floor of a box whose floor climbs towards the back: as wide as the
/// inside, as long as the slope, with tenons that pass through all four
/// walls. Local y runs up the slope from the front wall's inner face.
fn make_tilted_floor(
    d: &BoxDefinition,
    eval: &layout::EvaluatedLayout,
    joints: &mut Vec<JointRun>,
) -> Panel {
    let (_, sin, cos) = d.floor_slope();
    let length = tilted_floor_length(d);
    let finger = d.finger_width.unwrap_or(2.0 * d.thickness);
    let space = d.finger_space.unwrap_or(2.0 * d.thickness);
    let [across, along] = tilted_floor_spans(d, &eval.walls);
    // Front and back tenons cross their wall at an angle: this depth brings
    // their leading corner flush with the wall's outer face.
    let through = d.thickness / cos;
    let (out, _) = finger_quad_segmented_outward_with_complement(
        d.width,
        [0.0, 0.0],
        [length, length],
        [through, d.thickness, through, d.thickness],
        finger,
        space,
        d.joint_clearance,
        [
            across.clone(),
            along.clone(),
            reverse_spans(&across, d.width),
            reverse_spans(&along, length),
        ],
        [false; 4],
    );
    let mut holes = Vec::new();
    let mut marks = Vec::new();
    let half_width = (d.thickness + d.joint_clearance) / 2.0;
    for wall in &eval.walls {
        let mut slot_index = 0;
        for (low, high) in divider_spans(wall, &eval.walls, d) {
            // Tenons of a divider that follows the floor are spaced along the
            // slope; an upright divider's along its own length.
            let scale = if wall.axis == Axis::X { cos } else { 1.0 };
            let (low, high) = ((wall.low + low) / scale, (wall.low + high) / scale);
            for (start, end) in finger_intervals(high - low, finger, space) {
                let a = (low + start - d.joint_clearance / 2.0).max(low);
                let b = (low + end + d.joint_clearance / 2.0).min(high);
                let bounds = match wall.axis {
                    Axis::X => Bounds {
                        min_x: wall.position - half_width,
                        min_y: a,
                        max_x: wall.position + half_width,
                        max_y: b,
                    },
                    // Upright tenons cross the sloping floor at an angle:
                    // the opening covers their path through its thickness.
                    Axis::Y => Bounds {
                        min_x: a,
                        min_y: (wall.position - d.thickness / 2.0 - d.thickness * sin) / cos
                            - d.joint_clearance / 2.0,
                        max_x: b,
                        max_y: (wall.position + d.thickness / 2.0) / cos + d.joint_clearance / 2.0,
                    },
                };
                holes.push(rectangular_hole(
                    bounds.min_x,
                    bounds.min_y,
                    bounds.max_x,
                    bounds.max_y,
                ));
                marks.push(SemanticMark::DividerSlot {
                    id: format!("slot/{}/{slot_index}", wall.id),
                    axis: wall.axis,
                    bounds,
                });
                slot_index += 1;
            }
        }
    }
    for (id, l) in [
        ("joint/floor/front", d.width),
        ("joint/floor/right", length),
        ("joint/floor/back", d.width),
        ("joint/floor/left", length),
    ] {
        joints.push(joint_meta(id.into(), l, d))
    }
    panel(
        "floor",
        PanelRole::Floor,
        out,
        holes,
        marks,
        AssemblyTransform {
            translate: [0.0, 0.0, 0.0],
            rotate_deg: [0.0, 0.0, 0.0],
        },
        vec![],
    )
}

/// Openings through which a tilted floor's tenons pass a wall. `panel_height`
/// is the wall's local y at the table.
fn add_wall_floor_slots(
    panel: &mut Panel,
    panel_id: &str,
    panel_height: f64,
    walls: &[layout::Wall],
    d: &BoxDefinition,
) {
    let (tan, sin, cos) = d.floor_slope();
    let finger = d.finger_width.unwrap_or(2.0 * d.thickness);
    let space = d.finger_space.unwrap_or(2.0 * d.thickness);
    let clearance = d.joint_clearance;
    // Local y of a height above a level floor's upper face.
    let local = |z: f64| panel_height - d.wall_foot() - z;
    let [across, along] = tilted_floor_spans(d, walls);
    let sideways = matches!(panel_id, "wall/left" | "wall/right");
    let mut index = 0;
    for (low, high) in if sideways { along } else { across } {
        for (start, end) in finger_intervals(high - low, finger, space) {
            let (a, b) = (low + start - clearance / 2.0, low + end + clearance / 2.0);
            let points = if sideways {
                // The floor meets a side wall square: its section there is
                // the tenon, turned by the floor's angle. `q` is the depth
                // below the floor's upper face.
                let corner = |s: f64, q: f64| Point {
                    x: s * cos + q * sin,
                    y: local(d.floor_lift_at(0.0) + s * sin - q * cos),
                };
                let (top, under) = (-clearance / 2.0, d.thickness + clearance / 2.0);
                vec![
                    corner(a, top),
                    corner(b, top),
                    corner(b, under),
                    corner(a, under),
                ]
            } else {
                // The floor crosses the front and back walls at an angle:
                // the opening spans its section at both faces of the wall.
                let (upper, lower) = if panel_id == "wall/front" {
                    (
                        d.floor_lift_at(0.0),
                        d.floor_lift_at(-d.thickness) - d.thickness / cos,
                    )
                } else {
                    (
                        d.floor_lift_at(d.depth) + d.thickness * tan,
                        d.floor_lift_at(d.depth) - d.thickness / cos,
                    )
                };
                let (y0, y1) = (
                    local(upper) - clearance / 2.0,
                    local(lower) + clearance / 2.0,
                );
                vec![
                    Point { x: a, y: y0 },
                    Point { x: b, y: y0 },
                    Point { x: b, y: y1 },
                    Point { x: a, y: y1 },
                ]
            };
            let hole = Contour::Polygon {
                points,
                closed: true,
            };
            panel.marks.push(SemanticMark::DividerSlot {
                id: format!("slot/{panel_id}/floor/{index}"),
                axis: if sideways { Axis::Y } else { Axis::X },
                bounds: bounds(&hole),
            });
            panel.holes.push(hole);
            index += 1;
        }
    }
}

fn perpendicular_mates_wall(wall: &layout::Wall, other: &layout::Wall, t: f64) -> bool {
    if wall.axis == other.axis
        || !(wall.low + 1e-8 < other.position && other.position < wall.high - 1e-8)
    {
        return false;
    }
    let crosses_center = other.low < wall.position && wall.position < other.high;
    let terminates_at_positive_face = (other.low - (wall.position + t / 2.0)).abs() < 1e-8;
    let terminates_at_negative_face = (other.high - (wall.position - t / 2.0)).abs() < 1e-8;
    crosses_center || terminates_at_positive_face || terminates_at_negative_face
}

/// `heights` are the wall's left and right edge heights; they differ only on
/// the side walls of a box whose rim slopes. `climb` is how far the lower
/// edge rises from left to right, for a divider that follows a tilted floor;
/// `bottom_spans` then run along that sloping edge.
#[allow(clippy::too_many_arguments)]
fn make_wall(
    id: &str,
    role: PanelRole,
    length: f64,
    heights: [f64; 2],
    climb: f64,
    bottom_spans: &[(f64, f64)],
    complement_sides: bool,
    d: &BoxDefinition,
    assembly: AssemblyTransform,
    joints: &mut Vec<JointRun>,
) -> Panel {
    let mut segments: [Vec<(f64, f64)>; 4] = std::array::from_fn(|_| Vec::new());
    // Each vertical edge carries the joint of its own corner height.
    segments[1].push((0.0, heights[1]));
    let bottom_length = if climb == 0.0 {
        length
    } else {
        length.hypot(climb)
    };
    segments[2].extend(reverse_spans(bottom_spans, bottom_length));
    segments[3].push((0.0, heights[0]));
    // Local y = 0 is the higher of the two upper corners.
    let lowest = heights[0].max(heights[1] + climb);
    let (out, _) = finger_quad_segmented_outward_with_complement(
        length,
        [lowest - heights[0], lowest - climb - heights[1]],
        [lowest, lowest - climb],
        [d.thickness; 4],
        d.finger_width.unwrap_or(2.0 * d.thickness),
        d.finger_space.unwrap_or(2.0 * d.thickness),
        d.joint_clearance,
        segments,
        [false, complement_sides, false, complement_sides],
    );
    for (suffix, l) in [
        ("right", heights[1]),
        ("floor", length),
        ("left", heights[0]),
    ] {
        joints.push(joint_meta(format!("joint/{id}/{suffix}"), l, d))
    }
    panel(
        id,
        role,
        out,
        vec![],
        vec![],
        assembly,
        vec![format!("joint/{id}/floor")],
    )
}

fn finger_intervals(length: f64, finger: f64, space: f64) -> Vec<(f64, f64)> {
    let count = ((length - space).max(0.0) / (finger + space))
        .floor()
        .max(1.0) as usize;
    let leftover = length - count as f64 * (finger + space) + space;
    let margin = leftover / 2.0;
    (0..count)
        .map(|index| {
            let start = margin + index as f64 * (finger + space);
            (start, start + finger)
        })
        .collect()
}

fn add_flat_brim_holes(d: &BoxDefinition, holes: &mut Vec<Contour>) {
    let finger = d.finger_width.unwrap_or(2.0 * d.thickness);
    let space = d.finger_space.unwrap_or(2.0 * d.thickness);
    // The lid top is drawn with an extra material-thickness border on every
    // side. The layout positions the brim slots from the nominal box corner,
    // therefore their local top-panel coordinates include that border.
    let inset = d.thickness + d.lid_clearance;
    let horizontal_length = d.width - 2.0 * d.lid_clearance;
    for (start, end) in finger_intervals(horizontal_length, finger, space) {
        let x1 = inset + start;
        let x2 = inset + end;
        holes.push(rectangular_hole(x1, inset, x2, inset + d.thickness));
        holes.push(rectangular_hole(
            x1,
            d.depth - d.lid_clearance,
            x2,
            d.depth + d.thickness - d.lid_clearance,
        ));
    }
    let vertical_length = d.depth - 2.0 * d.thickness - 2.0 * d.lid_clearance;
    for (start, end) in finger_intervals(vertical_length, finger, space) {
        let y1 = d.thickness + inset + start;
        let y2 = d.thickness + inset + end;
        holes.push(rectangular_hole(inset, y1, inset + d.thickness, y2));
        holes.push(rectangular_hole(
            d.width - d.lid_clearance,
            y1,
            d.width + d.thickness - d.lid_clearance,
            y2,
        ));
    }
}

fn add_flat_fang_holes(d: &BoxDefinition, holes: &mut Vec<Contour>) {
    let inset = d.thickness + d.lid_clearance;
    let size = d.fang_size.max(d.thickness);
    for (x, y) in [
        (inset, inset),
        (d.width + 2.0 * d.thickness - inset - size, inset),
        (inset, d.depth + 2.0 * d.thickness - inset - size),
        (
            d.width + 2.0 * d.thickness - inset - size,
            d.depth + 2.0 * d.thickness - inset - size,
        ),
    ] {
        holes.push(rectangular_hole(x, y, x + size, y + size));
    }
}

fn add_lid(
    d: &BoxDefinition,
    panels: &mut Vec<Panel>,
    joints: &mut Vec<JointRun>,
    graph: &mut Vec<AssemblyMate>,
    cancel: &CancellationToken,
) -> Result<(), BoxError> {
    if d.lid_style == LidStyle::None {
        return Ok(());
    }
    check(cancel)?;
    let (w, h) = match d.lid_style {
        LidStyle::Inset | LidStyle::Flat => (
            d.width - 2.0 * d.lid_clearance,
            d.depth - 2.0 * d.lid_clearance,
        ),
        LidStyle::OverTheTop => (
            d.width + 2.0 * d.thickness + d.lid_play,
            d.depth + 2.0 * d.thickness + d.lid_play,
        ),
        LidStyle::OnTop | LidStyle::FlatBrim | LidStyle::FlatFang => (d.width, d.depth),
        LidStyle::None => unreachable!(),
    };
    if w <= d.thickness || h <= d.thickness {
        return Err(BoxError::input(
            "lid_clearance",
            "lid dimensions have no usable material",
        ));
    }
    let mut holes = Vec::new();
    let mut handle_slot = None;
    if d.lid_style == LidStyle::Inset {
        for opening in &d.inset_openings {
            if d.inset_slot_placement == SlotPlacement::Edge && *opening != InsetOpening::Center {
                // Notches belong to the outline, not to the holes.
                continue;
            }
            let c = match opening {
                InsetOpening::Center => Contour::Circle {
                    center: Point {
                        x: w / 2.0,
                        y: h / 2.0,
                    },
                    radius: d.inset_hole_diameter / 2.0,
                },
                InsetOpening::Top => Contour::Capsule {
                    start: Point {
                        x: (w - d.inset_slot_length + d.inset_slot_width) / 2.0,
                        y: d.inset_slot_inset,
                    },
                    end: Point {
                        x: (w + d.inset_slot_length - d.inset_slot_width) / 2.0,
                        y: d.inset_slot_inset,
                    },
                    radius: d.inset_slot_width / 2.0,
                },
                InsetOpening::Bottom => Contour::Capsule {
                    start: Point {
                        x: (w - d.inset_slot_length + d.inset_slot_width) / 2.0,
                        y: h - d.inset_slot_inset,
                    },
                    end: Point {
                        x: (w + d.inset_slot_length - d.inset_slot_width) / 2.0,
                        y: h - d.inset_slot_inset,
                    },
                    radius: d.inset_slot_width / 2.0,
                },
                InsetOpening::Left => Contour::Capsule {
                    start: Point {
                        x: d.inset_slot_inset,
                        y: (h - d.inset_slot_length + d.inset_slot_width) / 2.0,
                    },
                    end: Point {
                        x: d.inset_slot_inset,
                        y: (h + d.inset_slot_length - d.inset_slot_width) / 2.0,
                    },
                    radius: d.inset_slot_width / 2.0,
                },
                InsetOpening::Right => Contour::Capsule {
                    start: Point {
                        x: w - d.inset_slot_inset,
                        y: (h - d.inset_slot_length + d.inset_slot_width) / 2.0,
                    },
                    end: Point {
                        x: w - d.inset_slot_inset,
                        y: (h + d.inset_slot_length - d.inset_slot_width) / 2.0,
                    },
                    radius: d.inset_slot_width / 2.0,
                },
            };
            let b = bounds(&c);
            if b.min_x < d.thickness / 2.0
                || b.min_y < d.thickness / 2.0
                || b.max_x > w - d.thickness / 2.0
                || b.max_y > h - d.thickness / 2.0
            {
                return Err(BoxError::input(
                    "inset_openings",
                    "opening leaves insufficient edge material",
                ));
            }
            holes.push(c)
        }
    }
    if d.lid_handle != LidHandle::None {
        let span = match d.handle_axis {
            HandleAxis::Horizontal => w,
            HandleAxis::Vertical => h,
        };
        let hw = if d.handle_width > 0.0 {
            d.handle_width
        } else if d.lid_handle == LidHandle::Knob {
            d.handle_height
        } else {
            span / 2.0
        };
        if hw + 2.0 * d.thickness + d.handle_clearance >= span {
            return Err(BoxError::input(
                "handle_width",
                "handle does not fit the lid",
            ));
        }
        let (handle, slot_length) = geometry::lid_handle_profile(d, hw)?;
        let slot_thickness = d.thickness + d.handle_clearance;
        handle_slot = Some(match d.handle_axis {
            HandleAxis::Horizontal => [slot_length, slot_thickness],
            HandleAxis::Vertical => [slot_thickness, slot_length],
        });
        panels.push(panel(
            "lid/handle",
            PanelRole::Handle,
            handle,
            vec![],
            vec![],
            AssemblyTransform {
                translate: [d.width / 2.0, d.depth / 2.0, d.height + d.thickness],
                rotate_deg: [90.0, 0.0, 0.0],
            },
            vec!["joint/lid/handle".into()],
        ));
        joints.push(joint_meta("joint/lid/handle".into(), hw, d));
        graph.push(AssemblyMate {
            id: "mate/lid/handle".into(),
            first_panel: "lid/top".into(),
            second_panel: "lid/handle".into(),
            joint_run: "joint/lid/handle".into(),
        })
    }
    if d.lid_style == LidStyle::FlatBrim {
        add_flat_brim_holes(d, &mut holes);
    } else if d.lid_style == LidStyle::FlatFang {
        add_flat_fang_holes(d, &mut holes);
    }
    let (top_id, top_role, top_outer) = if d.lid_style == LidStyle::Flat {
        ("lid/bottom", PanelRole::LidBottom, rectangle(w, h))
    } else if d.lid_style == LidStyle::Inset {
        let outer = if d.inset_slot_placement == SlotPlacement::Edge {
            geometry::notched_rectangle(
                w,
                h,
                d.inset_slot_length,
                d.inset_slot_width,
                [
                    InsetOpening::Top,
                    InsetOpening::Right,
                    InsetOpening::Bottom,
                    InsetOpening::Left,
                ]
                .map(|side| d.inset_openings.contains(&side)),
            )
        } else {
            rectangle(w, h)
        };
        ("lid/top", PanelRole::LidTop, outer)
    } else if matches!(d.lid_style, LidStyle::OverTheTop | LidStyle::OnTop) {
        let (outer, _) = finger_rectangle_outward(
            w,
            h,
            d.thickness,
            d.finger_width.unwrap_or(2.0 * d.thickness),
            d.finger_space.unwrap_or(2.0 * d.thickness),
            d.joint_clearance,
            [true; 4],
        );
        ("lid/top", PanelRole::LidTop, outer)
    } else {
        (
            "lid/top",
            PanelRole::LidTop,
            rectangle(w + 2.0 * d.thickness, h + 2.0 * d.thickness),
        )
    };
    let first_plate = panels.len();
    panels.push(panel(
        top_id,
        top_role,
        top_outer,
        holes.clone(),
        Vec::new(),
        AssemblyTransform {
            translate: [
                d.thickness + d.lid_clearance,
                d.thickness + d.lid_clearance,
                d.height + d.thickness,
            ],
            rotate_deg: [0.0, 0.0, 0.0],
        },
        vec![],
    ));
    if d.lid_style == LidStyle::Flat {
        panels.push(panel(
            "lid/top",
            PanelRole::LidTop,
            rectangle(d.width + 2.0 * d.thickness, d.depth + 2.0 * d.thickness),
            holes,
            Vec::new(),
            AssemblyTransform {
                translate: [d.thickness, d.thickness, d.height + 2.0 * d.thickness],
                rotate_deg: [0.0, 0.0, 0.0],
            },
            vec![],
        ));
    }
    if let Some([sx, sy]) = handle_slot {
        for plate in &mut panels[first_plate..] {
            let cx = plate.bounds.min_x.midpoint(plate.bounds.max_x);
            let cy = plate.bounds.min_y.midpoint(plate.bounds.max_y);
            let hole = rectangular_hole(cx - sx / 2., cy - sy / 2., cx + sx / 2., cy + sy / 2.);
            plate.marks.push(SemanticMark::HandleSlot {
                id: "slot/lid/handle".into(),
                bounds: bounds(&hole),
            });
            plate.holes.push(hole);
        }
    }
    if matches!(
        d.lid_style,
        LidStyle::OverTheTop | LidStyle::OnTop | LidStyle::FlatBrim
    ) {
        let lengths = if d.lid_style == LidStyle::FlatBrim {
            [
                d.width - 2.0 * d.lid_clearance,
                d.depth - 2.0 * d.thickness - 2.0 * d.lid_clearance,
                d.width - 2.0 * d.lid_clearance,
                d.depth - 2.0 * d.thickness - 2.0 * d.lid_clearance,
            ]
        } else {
            [w, h, w, h]
        };
        for (i, len) in lengths.into_iter().enumerate() {
            let id = format!("lid/brim/{i}");
            let side_height = if d.lid_style == LidStyle::FlatBrim {
                d.brim_height
            } else {
                d.lid_height
            };
            let profile_length = len;
            let (outer, side_holes) = if d.lid_style == LidStyle::FlatBrim {
                let (outer, _) = finger_rectangle_outward(
                    profile_length,
                    side_height,
                    d.thickness,
                    d.finger_width.unwrap_or(2.0 * d.thickness),
                    d.finger_space.unwrap_or(2.0 * d.thickness),
                    d.joint_clearance,
                    [false, false, true, false],
                );
                (outer, Vec::new())
            } else {
                let mut segments: [Vec<(f64, f64)>; 4] = std::array::from_fn(|_| Vec::new());
                let full_height = side_height + d.thickness;
                segments[1].push((0.0, full_height));
                segments[3].push((0.0, full_height));
                let complement_sides = i == 0 || i == 2;
                let (outer, _) = finger_rectangle_segmented_outward_with_complement(
                    profile_length,
                    full_height,
                    d.thickness,
                    d.finger_width.unwrap_or(2.0 * d.thickness),
                    d.finger_space.unwrap_or(2.0 * d.thickness),
                    d.joint_clearance,
                    segments,
                    [false, complement_sides, false, complement_sides],
                );
                let holes = finger_intervals(
                    profile_length,
                    d.finger_width.unwrap_or(2.0 * d.thickness),
                    d.finger_space.unwrap_or(2.0 * d.thickness),
                )
                .into_iter()
                .map(|(start, end)| {
                    rectangular_hole(start, side_height, end, side_height + d.thickness)
                })
                .collect();
                (outer, holes)
            };
            panels.push(panel(
                &id,
                if d.lid_style == LidStyle::FlatBrim {
                    PanelRole::LidBrim
                } else {
                    PanelRole::LidSide
                },
                outer,
                side_holes,
                vec![],
                AssemblyTransform {
                    translate: [0.0, 0.0, d.height],
                    rotate_deg: [90.0, 0.0, i as f64 * 90.0],
                },
                vec![],
            ))
        }
        if d.lid_style == LidStyle::OnTop {
            for i in 0..4 {
                let id = format!("lid/support/{i}");
                panels.push(panel(
                    &id,
                    PanelRole::LidSupport,
                    rounded_support(4.0 * d.thickness, d.lid_height + d.thickness, d.thickness),
                    vec![],
                    vec![],
                    AssemblyTransform {
                        translate: [0.0, 0.0, d.height],
                        rotate_deg: [90.0, 0.0, i as f64 * 90.0],
                    },
                    vec![],
                ));
            }
        }
    }
    if d.lid_style == LidStyle::FlatFang {
        let s = if d.fang_size > 0.0 {
            d.fang_size
        } else {
            d.thickness
        };
        if s >= w.min(h) / 2.0 {
            return Err(BoxError::input("fang_size", "corner tabs overlap"));
        }
        for i in 0..4 {
            panels.push(panel(
                &format!("lid/fang/{i}"),
                PanelRole::LidFang,
                rectangle(d.thickness, 2.0 * s),
                vec![],
                vec![],
                AssemblyTransform {
                    translate: [0.0, 0.0, d.height],
                    rotate_deg: [90.0, 0.0, i as f64 * 90.0],
                },
                vec![],
            ))
        }
    }
    Ok(())
}

#[doc(hidden)]
#[cfg(test)]
pub fn split_oversized_legacy(
    mut panels: Vec<Panel>,
    s: &SplitPolicy,
    t: f64,
    cancel: &CancellationToken,
) -> Result<Vec<Panel>, BoxError> {
    let mut out = Vec::new();
    for p in panels.drain(..) {
        check(cancel)?;
        let b = &p.bounds;
        let mut uw = s.usable_width;
        let mut uh = s.usable_height;
        if s.rotate && (b.max_x - b.min_x <= s.usable_height && b.max_y - b.min_y <= s.usable_width)
        {
            uw = s.usable_height;
            uh = s.usable_width
        }
        let nx = ((b.max_x - b.min_x) / uw).ceil() as usize;
        let ny = ((b.max_y - b.min_y) / uh).ceil() as usize;
        if nx <= 1 && ny <= 1 {
            out.push(p);
            continue;
        }
        if !p.holes.is_empty() {
            for hole in &p.holes {
                let hb = bounds(hole);
                for i in 1..nx {
                    let x = b.min_x + (b.max_x - b.min_x) * i as f64 / nx as f64;
                    if hb.min_x - s.depth <= x && x <= hb.max_x + s.depth {
                        return Err(BoxError::Unsupported {
                            message: format!("split seam for {} crosses a protected opening", p.id),
                        });
                    }
                }
                for i in 1..ny {
                    let y = b.min_y + (b.max_y - b.min_y) * i as f64 / ny as f64;
                    if hb.min_y - s.depth <= y && y <= hb.max_y + s.depth {
                        return Err(BoxError::Unsupported {
                            message: format!("split seam for {} crosses a protected opening", p.id),
                        });
                    }
                }
            }
        }
        let count = nx * ny;
        for iy in 0..ny {
            for ix in 0..nx {
                let x0 = b.min_x + (b.max_x - b.min_x) * ix as f64 / nx as f64;
                let x1 = b.min_x + (b.max_x - b.min_x) * (ix + 1) as f64 / nx as f64;
                let y0 = b.min_y + (b.max_y - b.min_y) * iy as f64 / ny as f64;
                let y1 = b.min_y + (b.max_y - b.min_y) * (iy + 1) as f64 / ny as f64;
                let id = format!("{}/piece/{:02}", p.id, iy * nx + ix + 1);
                let mut marks = Vec::new();
                if ix > 0 {
                    marks.push(seam_mark_legacy(&p.id, 'x', x0, y0, y1, s, ix)?)
                }
                if ix + 1 < nx {
                    marks.push(seam_mark_legacy(&p.id, 'x', x1, y0, y1, s, ix + 1)?)
                }
                if iy > 0 {
                    marks.push(seam_mark_legacy(&p.id, 'y', y0, x0, x1, s, iy)?)
                }
                if iy + 1 < ny {
                    marks.push(seam_mark_legacy(&p.id, 'y', y1, x0, x1, s, iy + 1)?)
                }
                let mut outer = geometry::clip_polygon_rect(&p.outer, x0, y0, x1, y1)?;
                for mark in &marks {
                    if let SemanticMark::Seam { path, .. } = mark {
                        let axis = if (path[0].x - path[1].x).abs() < 1e-7 {
                            'x'
                        } else {
                            'y'
                        };
                        let position = if axis == 'x' { path[0].x } else { path[0].y };
                        geometry::replace_boundary_with_seam(&mut outer, axis, position, path)?;
                    }
                }
                let holes = p
                    .holes
                    .iter()
                    .filter(|hole| {
                        let hb = bounds(hole);
                        hb.min_x >= x0 - 1e-8
                            && hb.max_x <= x1 + 1e-8
                            && hb.min_y >= y0 - 1e-8
                            && hb.max_y <= y1 + 1e-8
                    })
                    .cloned()
                    .collect();
                let mut child = panel(
                    &id,
                    p.role.clone(),
                    outer,
                    holes,
                    marks,
                    p.assembly.clone(),
                    p.mating_edges.clone(),
                );
                child.source_id = p.source_id.clone();
                child.assembly_frame = p.assembly_frame.clone();
                child.split = Some(SplitProvenance {
                    parent_id: p.id.clone(),
                    piece_index: iy * nx + ix,
                    piece_count: count,
                    seams: child
                        .marks
                        .iter()
                        .filter_map(|m| {
                            if let SemanticMark::Seam { id, .. } = m {
                                Some(id.clone())
                            } else {
                                None
                            }
                        })
                        .collect(),
                });
                out.push(child)
            }
        }
        if s.method == SeamMethod::Backing {
            let w = s.backing_width.unwrap_or(6.0 * t);
            for i in 1..nx {
                let id = format!("{}/backing/x/{i}", p.id);
                let mut backing = panel(
                    &id,
                    PanelRole::BackingStrip,
                    rectangle(w, b.max_y - b.min_y),
                    vec![],
                    vec![],
                    AssemblyTransform {
                        translate: [0.0, 0.0, 0.0],
                        rotate_deg: [0.0, 0.0, 0.0],
                    },
                    vec![],
                );
                backing.source_id = p.source_id.clone();
                backing.assembly_frame = p.assembly_frame.as_ref().map(|frame| {
                    let seam_x = b.min_x + (b.max_x - b.min_x) * i as f64 / nx as f64;
                    assembly::translated_local(frame, seam_x - w / 2.0, b.min_y, -t)
                });
                out.push(backing)
            }
            for i in 1..ny {
                let id = format!("{}/backing/y/{i}", p.id);
                let mut backing = panel(
                    &id,
                    PanelRole::BackingStrip,
                    rectangle(b.max_x - b.min_x, w),
                    vec![],
                    vec![],
                    AssemblyTransform {
                        translate: [0.0, 0.0, 0.0],
                        rotate_deg: [0.0, 0.0, 0.0],
                    },
                    vec![],
                );
                backing.source_id = p.source_id.clone();
                backing.assembly_frame = p.assembly_frame.as_ref().map(|frame| {
                    let seam_y = b.min_y + (b.max_y - b.min_y) * i as f64 / ny as f64;
                    assembly::translated_local(frame, b.min_x, seam_y - w / 2.0, -t)
                });
                out.push(backing)
            }
        }
    }
    Ok(out)
}

#[doc(hidden)]
#[cfg(test)]
pub fn seam_mark_legacy(
    parent: &str,
    axis: char,
    pos: f64,
    start: f64,
    end: f64,
    s: &SplitPolicy,
    index: usize,
) -> Result<SemanticMark, BoxError> {
    if s.method == SeamMethod::Backing {
        let path = if axis == 'x' {
            vec![Point { x: pos, y: start }, Point { x: pos, y: end }]
        } else {
            vec![Point { x: start, y: pos }, Point { x: end, y: pos }]
        };
        return Ok(SemanticMark::Seam {
            id: format!("seam/{parent}/{axis}/{index}"),
            method: s.method,
            path,
        });
    }
    let n = ((end - start - 2.0 * s.pitch) / s.pitch).floor() as usize;
    if s.method != SeamMethod::Backing && n < 1 {
        return Err(BoxError::Unsupported {
            message: format!("{parent}: panel is too narrow for the requested seam"),
        });
    }
    let mut path = vec![];
    if axis == 'x' {
        path.push(Point { x: pos, y: start });
        for i in 0..n {
            let y = start + s.pitch * (i as f64 + 1.0);
            path.extend([
                Point { x: pos, y },
                Point {
                    x: pos + s.depth,
                    y: y + s.pitch * 0.25,
                },
                Point {
                    x: pos + s.depth,
                    y: y + s.pitch * 0.75,
                },
                Point {
                    x: pos,
                    y: y + s.pitch,
                },
            ])
        }
        path.push(Point { x: pos, y: end })
    } else {
        path.push(Point { x: start, y: pos });
        for i in 0..n {
            let x = start + s.pitch * (i as f64 + 1.0);
            path.extend([
                Point { x, y: pos },
                Point {
                    x: x + s.pitch * 0.25,
                    y: pos + s.depth,
                },
                Point {
                    x: x + s.pitch * 0.75,
                    y: pos + s.depth,
                },
                Point {
                    x: x + s.pitch,
                    y: pos,
                },
            ])
        }
        path.push(Point { x: end, y: pos })
    }
    Ok(SemanticMark::Seam {
        id: format!("seam/{parent}/{axis}/{index}"),
        method: s.method,
        path,
    })
}
