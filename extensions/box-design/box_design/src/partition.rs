//! Pure, document-independent compartment editing for rectangular boxes.
//!
//! Coordinates are normalized fractions of the internal box width/depth. The
//! editor may preview a candidate, but only these validated operations produce
//! a new canonical layout. Outer walls are immutable.

use crate::{
    error::BoxError,
    types::{Axis, BoxDefinition, WallLayout, WallLinks, WallReference},
};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const EPS: f64 = 1e-8;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CellId {
    pub x: usize,
    pub y: usize,
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct WallId {
    pub axis: Axis,
    pub x: usize,
    pub y: usize,
}

impl Ord for WallId {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        axis_rank(self.axis)
            .cmp(&axis_rank(other.axis))
            .then_with(|| self.x.cmp(&other.x))
            .then_with(|| self.y.cmp(&other.y))
    }
}

impl PartialOrd for WallId {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub id: CellId,
    pub bounds: [f64; 4],
    pub tiles: Vec<[f64; 4]>,
    pub area: f64,
    pub rectangular: bool,
    pub members: Vec<CellId>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Wall {
    pub id: WallId,
    pub axis: Axis,
    pub position: f64,
    pub bounds: [f64; 4],
}

impl Wall {
    pub fn clear_before(&self, thickness: f64) -> f64 {
        match self.axis {
            Axis::X => self.position - self.bounds[0] - thickness / 2.0,
            Axis::Y => self.position - self.bounds[1] - thickness / 2.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EvaluatedPartition {
    pub cells: Vec<Cell>,
    pub walls: Vec<Wall>,
}

pub fn layout_from_grid(definition: &BoxDefinition) -> Result<WallLayout, BoxError> {
    let nx = definition.columns as usize;
    let ny = definition.rows as usize;
    if nx == 0 || ny == 0 {
        return Err(input("columns", "row and column counts must be positive"));
    }
    let clear_x = (definition.width - (nx - 1) as f64 * definition.thickness) / nx as f64;
    let clear_y = (definition.depth - (ny - 1) as f64 * definition.thickness) / ny as f64;
    if clear_x < 3.0 * definition.thickness - 1e-7 || clear_y < 3.0 * definition.thickness - 1e-7 {
        return Err(input(
            "wall_layout",
            "each compartment must measure at least three material thicknesses",
        ));
    }
    let xs = (1..nx)
        .map(|i| (i as f64 * clear_x + (i as f64 - 0.5) * definition.thickness) / definition.width)
        .collect();
    let ys = (1..ny)
        .map(|i| (i as f64 * clear_y + (i as f64 - 0.5) * definition.thickness) / definition.depth)
        .collect();
    let mut vertical = vec![vec![true; nx + 1]; ny];
    let mut horizontal = vec![vec![true; nx]; ny + 1];
    for removed in &definition.removed {
        match removed.axis {
            Axis::X if removed.x > 0 && removed.x < nx && removed.y < ny => {
                vertical[removed.y][removed.x] = false;
            }
            Axis::Y if removed.y > 0 && removed.y < ny && removed.x < nx => {
                horizontal[removed.y][removed.x] = false;
            }
            _ => return Err(input("removed", "only internal walls can be removed")),
        }
    }
    Ok(WallLayout {
        xs,
        ys,
        vertical,
        horizontal,
    })
}

pub fn canonical_layout(definition: &BoxDefinition) -> Result<WallLayout, BoxError> {
    if !definition.compartments {
        return Ok(empty_layout());
    }
    let layout = match &definition.wall_layout {
        Some(layout) => layout.clone(),
        None => layout_from_grid(definition)?,
    };
    evaluate(
        &layout,
        definition.width,
        definition.depth,
        definition.thickness,
    )?;
    Ok(layout)
}

pub fn evaluate(
    layout: &WallLayout,
    width: f64,
    depth: f64,
    thickness: f64,
) -> Result<EvaluatedPartition, BoxError> {
    validate_shape(layout)?;
    let xs: Vec<_> = layout.xs.iter().map(|value| value * width).collect();
    let ys: Vec<_> = layout.ys.iter().map(|value| value * depth).collect();
    let x0: Vec<_> = std::iter::once(0.0)
        .chain(xs.iter().map(|value| value + thickness / 2.0))
        .collect();
    let x1: Vec<_> = xs
        .iter()
        .map(|value| value - thickness / 2.0)
        .chain(std::iter::once(width))
        .collect();
    let y0: Vec<_> = std::iter::once(0.0)
        .chain(ys.iter().map(|value| value + thickness / 2.0))
        .collect();
    let y1: Vec<_> = ys
        .iter()
        .map(|value| value - thickness / 2.0)
        .chain(std::iter::once(depth))
        .collect();
    let overlapping_x = x0.iter().zip(&x1).enumerate().any(|(band, (a, b))| {
        b - a < 0.02 && layout.vertical.iter().any(|row| row[band] && row[band + 1])
    });
    let overlapping_y = y0.iter().zip(&y1).enumerate().any(|(band, (a, b))| {
        b - a < 0.02
            && (0..layout.horizontal[0].len()).any(|column| {
                layout.horizontal[band][column] && layout.horizontal[band + 1][column]
            })
    });
    if overlapping_x || overlapping_y {
        return Err(input(
            "wall_layout",
            "align parallel dividers or leave one thickness between their positions",
        ));
    }
    let nx = x0.len();
    let ny = y0.len();
    let mut pending: BTreeSet<_> = (0..ny)
        .flat_map(|y| (0..nx).map(move |x| CellId { x, y }))
        .collect();
    let mut groups = Vec::new();
    let mut owner = HashMap::new();
    while let Some(first) = pending.iter().next().copied() {
        let mut stack = vec![first];
        let mut members = BTreeSet::new();
        while let Some(cell) = stack.pop() {
            if !pending.remove(&cell) {
                continue;
            }
            members.insert(cell);
            if cell.x > 0 && !layout.vertical[cell.y][cell.x] {
                stack.push(CellId {
                    x: cell.x - 1,
                    y: cell.y,
                });
            }
            if cell.x + 1 < nx && !layout.vertical[cell.y][cell.x + 1] {
                stack.push(CellId {
                    x: cell.x + 1,
                    y: cell.y,
                });
            }
            if cell.y > 0 && !layout.horizontal[cell.y][cell.x] {
                stack.push(CellId {
                    x: cell.x,
                    y: cell.y - 1,
                });
            }
            if cell.y + 1 < ny && !layout.horizontal[cell.y + 1][cell.x] {
                stack.push(CellId {
                    x: cell.x,
                    y: cell.y + 1,
                });
            }
        }
        let index = groups.len();
        for member in &members {
            owner.insert(*member, index);
        }
        groups.push(members);
    }

    let mut tiles = vec![Vec::new(); groups.len()];
    for (cell, index) in &owner {
        tiles[*index].push(atomic_cell_bounds(layout, *cell, &x0, &x1, &y0, &y1));
    }
    for y in 0..ny {
        for x in 1..nx {
            if !layout.vertical[y][x] {
                let left = atomic_cell_bounds(layout, CellId { x: x - 1, y }, &x0, &x1, &y0, &y1);
                let right = atomic_cell_bounds(layout, CellId { x, y }, &x0, &x1, &y0, &y1);
                tiles[owner[&CellId { x: x - 1, y }]].push([
                    left[2].min(right[0]),
                    left[1].max(right[1]),
                    left[2].max(right[0]),
                    left[3].min(right[3]),
                ]);
            }
        }
    }
    for y in 1..ny {
        for x in 0..nx {
            if !layout.horizontal[y][x] {
                let below = atomic_cell_bounds(layout, CellId { x, y: y - 1 }, &x0, &x1, &y0, &y1);
                let above = atomic_cell_bounds(layout, CellId { x, y }, &x0, &x1, &y0, &y1);
                tiles[owner[&CellId { x, y: y - 1 }]].push([
                    below[0].max(above[0]),
                    below[3].min(above[1]),
                    below[2].min(above[2]),
                    below[3].max(above[1]),
                ]);
            }
        }
    }
    for y in 1..ny {
        for x in 1..nx {
            if !layout.vertical[y - 1][x]
                && !layout.vertical[y][x]
                && !layout.horizontal[y][x - 1]
                && !layout.horizontal[y][x]
            {
                let lower_left =
                    atomic_cell_bounds(layout, CellId { x: x - 1, y: y - 1 }, &x0, &x1, &y0, &y1);
                let upper_right = atomic_cell_bounds(layout, CellId { x, y }, &x0, &x1, &y0, &y1);
                tiles[owner[&CellId { x: x - 1, y: y - 1 }]].push([
                    lower_left[2].min(upper_right[0]),
                    lower_left[3].min(upper_right[1]),
                    lower_left[2].max(upper_right[0]),
                    lower_left[3].max(upper_right[1]),
                ]);
            }
        }
    }

    let mut cells = Vec::with_capacity(groups.len());
    for (members, mut cell_tiles) in groups.into_iter().zip(tiles) {
        cell_tiles.sort_by(|a, b| a[1].total_cmp(&b[1]).then_with(|| a[0].total_cmp(&b[0])));
        let bounds = [
            cell_tiles
                .iter()
                .map(|v| v[0])
                .fold(f64::INFINITY, f64::min),
            cell_tiles
                .iter()
                .map(|v| v[1])
                .fold(f64::INFINITY, f64::min),
            cell_tiles
                .iter()
                .map(|v| v[2])
                .fold(f64::NEG_INFINITY, f64::max),
            cell_tiles
                .iter()
                .map(|v| v[3])
                .fold(f64::NEG_INFINITY, f64::max),
        ];
        let area = rectangle_union_area(&cell_tiles);
        let rectangular = (area - (bounds[2] - bounds[0]) * (bounds[3] - bounds[1])).abs() < 1e-5;
        if (bounds[2] - bounds[0]).min(bounds[3] - bounds[1]) < 3.0 * thickness - 1e-7 {
            return Err(input(
                "wall_layout",
                "each compartment must measure at least three material thicknesses",
            ));
        }
        let members: Vec<_> = members.into_iter().collect();
        cells.push(Cell {
            id: members[0],
            bounds,
            tiles: cell_tiles,
            area,
            rectangular,
            members,
        });
    }
    let walls = evaluate_walls(layout, &x0, &x1, &y0, &y1, &xs, &ys);
    Ok(EvaluatedPartition { cells, walls })
}

fn atomic_cell_bounds(
    layout: &WallLayout,
    cell: CellId,
    x0: &[f64],
    x1: &[f64],
    y0: &[f64],
    y1: &[f64],
) -> [f64; 4] {
    let (mut left, mut right) = (x0[cell.x], x1[cell.x]);
    if right < left {
        match (
            layout.vertical[cell.y][cell.x],
            layout.vertical[cell.y][cell.x + 1],
        ) {
            (true, false) => right = left,
            (false, true) => left = right,
            (false, false) => {
                let midpoint = (left + right) / 2.0;
                left = midpoint;
                right = midpoint;
            }
            (true, true) => unreachable!("overlapping present dividers are rejected"),
        }
    }
    let (mut bottom, mut top) = (y0[cell.y], y1[cell.y]);
    if top < bottom {
        match (
            layout.horizontal[cell.y][cell.x],
            layout.horizontal[cell.y + 1][cell.x],
        ) {
            (true, false) => top = bottom,
            (false, true) => bottom = top,
            (false, false) => {
                let midpoint = (bottom + top) / 2.0;
                bottom = midpoint;
                top = midpoint;
            }
            (true, true) => unreachable!("overlapping present dividers are rejected"),
        }
    }
    [left, bottom, right, top]
}

fn rectangle_union_area(rectangles: &[[f64; 4]]) -> f64 {
    let mut xs: Vec<_> = rectangles
        .iter()
        .filter(|rect| rect[2] > rect[0] && rect[3] > rect[1])
        .flat_map(|rect| [rect[0], rect[2]])
        .collect();
    xs.sort_by(f64::total_cmp);
    xs.dedup_by(|a, b| (*a - *b).abs() < EPS);
    xs.windows(2)
        .map(|window| {
            let (left, right) = (window[0], window[1]);
            let mut intervals: Vec<_> = rectangles
                .iter()
                .filter(|rect| rect[0] < right - EPS && rect[2] > left + EPS && rect[3] > rect[1])
                .map(|rect| (rect[1], rect[3]))
                .collect();
            intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut covered = 0.0;
            let mut current: Option<(f64, f64)> = None;
            for (low, high) in intervals {
                match current {
                    Some((start, end)) if low <= end + EPS => {
                        current = Some((start, end.max(high)))
                    }
                    Some((start, end)) => {
                        covered += end - start;
                        current = Some((low, high));
                    }
                    None => current = Some((low, high)),
                }
            }
            if let Some((start, end)) = current {
                covered += end - start;
            }
            (right - left) * covered
        })
        .sum()
}

pub fn add_divider(
    layout: &WallLayout,
    cell: CellId,
    axis: Axis,
    width: f64,
    depth: f64,
    thickness: f64,
) -> Result<(WallLayout, WallId), BoxError> {
    let evaluated = evaluate(layout, width, depth, thickness)?;
    let room = evaluated
        .cells
        .iter()
        .find(|candidate| candidate.id == cell)
        .ok_or_else(|| input("wall_layout", "select a compartment"))?;
    let (position, old_axis) = match axis {
        Axis::X => (
            (room.bounds[0] + room.bounds[2]) / (2.0 * width),
            &layout.xs,
        ),
        Axis::Y => (
            (room.bounds[1] + room.bounds[3]) / (2.0 * depth),
            &layout.ys,
        ),
    };
    let position = old_axis
        .iter()
        .copied()
        .find(|value| (*value - position).abs() < 1e-7)
        .unwrap_or(position);
    let mut result = refine(
        layout,
        if axis == Axis::X {
            inserted(&layout.xs, position)
        } else {
            layout.xs.clone()
        },
        if axis == Axis::Y {
            inserted(&layout.ys, position)
        } else {
            layout.ys.clone()
        },
    );
    match axis {
        Axis::X => {
            let index = result.xs.iter().position(|v| *v == position).unwrap() + 1;
            for y in 0..result.vertical.len() {
                let sample = CellId {
                    x: band(&layout.xs, position),
                    y: band(&layout.ys, band_midpoint(&result.ys, y)),
                };
                if room.members.contains(&sample) {
                    result.vertical[y][index] = true;
                }
            }
        }
        Axis::Y => {
            let index = result.ys.iter().position(|v| *v == position).unwrap() + 1;
            for x in 0..result.horizontal[index].len() {
                let sample = CellId {
                    x: band(&layout.xs, band_midpoint(&result.xs, x)),
                    y: band(&layout.ys, position),
                };
                if room.members.contains(&sample) {
                    result.horizontal[index][x] = true;
                }
            }
        }
    }
    let result = compact(result);
    let evaluated = evaluate(&result, width, depth, thickness)?;
    let extent = if axis == Axis::X { width } else { depth };
    let wall = evaluated
        .walls
        .iter()
        .filter(|wall| wall.axis == axis && (wall.position - position * extent).abs() < 1e-6)
        .min_by(|a, b| wall_distance_to_room(a, room).total_cmp(&wall_distance_to_room(b, room)))
        .ok_or_else(|| input("wall_layout", "new divider was not retained"))?;
    Ok((result, wall.id))
}

pub fn remove_divider(layout: &WallLayout, wall: WallId) -> Result<WallLayout, BoxError> {
    let mut result = layout.clone();
    match wall.axis {
        Axis::X
            if wall.x > 0
                && wall.x + 1 < result.vertical[0].len()
                && wall.y < result.vertical.len() =>
        {
            let end = segment_end(&result, wall);
            for row in wall.y..=end {
                result.vertical[row][wall.x] = false;
            }
        }
        Axis::Y
            if wall.y > 0
                && wall.y + 1 < result.horizontal.len()
                && wall.x < result.horizontal[0].len() =>
        {
            let end = segment_end(&result, wall);
            for column in wall.x..=end {
                result.horizontal[wall.y][column] = false;
            }
        }
        _ => return Err(input("wall_layout", "select an internal wall segment")),
    }
    Ok(compact(result))
}

pub fn default_links(layout: &WallLayout) -> Result<WallLinks, BoxError> {
    validate_shape(layout)?;
    let references = references(layout);
    let mut pending: BTreeSet<_> = references.keys().copied().collect();
    let mut groups = Vec::new();
    while let Some(first) = pending.iter().next().copied() {
        let run = movement_paths(layout, first, true)?;
        let members: Vec<_> = pending.intersection(&run).copied().collect();
        for member in &members {
            pending.remove(member);
        }
        groups.push(
            members
                .into_iter()
                .map(|id| references[&id].clone())
                .collect(),
        );
    }
    Ok(WallLinks {
        groups: canonical_groups(groups),
        free: Vec::new(),
    })
}

pub fn toggle_link(
    layout: &WallLayout,
    links: &WallLinks,
    wall: WallId,
) -> Result<WallLinks, BoxError> {
    let references = references(layout);
    validate_links(&references, links)?;
    let selected = references
        .get(&wall)
        .ok_or_else(|| input("wall_links", "select an internal wall segment"))?;
    let group_index = group_index(links, selected)
        .ok_or_else(|| input("wall_links", "selected wall is not grouped"))?;
    let mut groups = links.groups.clone();
    let mut free = links.free.clone();
    if groups[group_index].len() > 1 {
        groups[group_index].retain(|reference| !same_reference(reference, selected));
        groups.push(vec![selected.clone()]);
        free.push(selected.clone());
    } else {
        // A segment that moves alone, detached or left behind, rejoins the
        // contiguous segments on its line: the ones still linked when there
        // are any, otherwise every aligned one.
        let aligned: Vec<_> = movement_paths(layout, wall, true)?
            .iter()
            .filter_map(|id| references.get(id))
            .filter(|reference| !same_reference(reference, selected))
            .cloned()
            .collect();
        let mut targets: Vec<_> = aligned
            .iter()
            .filter(|reference| !contains_reference(&free, reference))
            .cloned()
            .collect();
        if targets.is_empty() {
            targets = aligned;
        }
        if targets.is_empty() {
            return Err(input("wall_links", "no aligned segment is available"));
        }
        let mut joined = Vec::new();
        groups.retain(|group| {
            let absorbed = group.iter().any(|reference| {
                same_reference(reference, selected) || contains_reference(&targets, reference)
            });
            if absorbed {
                joined.extend(group.iter().cloned());
            }
            !absorbed
        });
        free.retain(|reference| !contains_reference(&joined, reference));
        groups.push(joined);
    }
    let result = WallLinks {
        groups: canonical_groups(groups),
        free: canonical_references(free),
    };
    validate_links(&references, &result)?;
    Ok(result)
}

/// Segment identities are shared with the movement operation. Parallel walls
/// at the same coordinate can belong to different groups.
pub struct DividerLinkState {
    pub members: BTreeSet<WallId>,
    pub can_toggle: bool,
}

pub fn divider_link_state(
    layout: &WallLayout,
    links: &WallLinks,
    wall: WallId,
) -> Result<DividerLinkState, BoxError> {
    validate_shape(layout)?;
    let references = references(layout);
    let (_, members) = selected_group(&references, links, wall)?;
    let can_toggle = members.len() > 1
        || movement_paths(layout, wall, true)?.iter().any(|id| {
            references
                .get(id)
                .is_some_and(|candidate| !same_reference(candidate, &references[&wall]))
        });
    Ok(DividerLinkState {
        members,
        can_toggle,
    })
}

fn selected_group(
    references: &BTreeMap<WallId, WallReference>,
    links: &WallLinks,
    wall: WallId,
) -> Result<(usize, BTreeSet<WallId>), BoxError> {
    let selected = references
        .get(&wall)
        .ok_or_else(|| input("wall_links", "selected wall is not grouped"))?;
    let index = group_index(links, selected)
        .ok_or_else(|| input("wall_links", "selected wall is not grouped"))?;
    let group = &links.groups[index];
    let members = references
        .iter()
        .filter(|(id, reference)| {
            id.axis == wall.axis
                && (reference.position - selected.position).abs() < EPS
                && contains_reference(group, reference)
        })
        .map(|(id, _)| *id)
        .collect();
    Ok((index, members))
}

pub fn move_divider(
    layout: &WallLayout,
    links: &WallLinks,
    wall: WallId,
    clear_before: f64,
    width: f64,
    depth: f64,
    thickness: f64,
) -> Result<(WallLayout, WallLinks, WallId), BoxError> {
    let evaluated = evaluate(layout, width, depth, thickness)?;
    let source_wall = evaluated
        .walls
        .iter()
        .find(|candidate| candidate.id == wall)
        .ok_or_else(|| input("wall_layout", "select an internal wall segment"))?;
    let references = references(layout);
    validate_links(&references, links)?;
    let (index, grouped_paths) = selected_group(&references, links, wall)?;
    let group = &links.groups[index];
    let mut bands = BTreeSet::new();
    for path in grouped_paths {
        for affected in movement_paths(layout, path, false)? {
            bands.insert(if wall.axis == Axis::X {
                affected.y
            } else {
                affected.x
            });
        }
    }
    let extent = if wall.axis == Axis::X { width } else { depth };
    let reference = if wall.axis == Axis::X {
        source_wall.bounds[0]
    } else {
        source_wall.bounds[1]
    };
    let position = (reference + clear_before + thickness / 2.0) / extent;
    // Landing on another divider's line must share its exact coordinate, or
    // the two segments could never be linked again.
    let lines = if wall.axis == Axis::X {
        &layout.xs
    } else {
        &layout.ys
    };
    let position = lines
        .iter()
        .copied()
        .find(|line| (line - position).abs() < 1e-9)
        .unwrap_or(position);
    let (moved, target) = move_with_bands(layout, wall, position, &bands, width, depth, thickness)?;
    let mut shifted = links.clone();
    for candidate_group in &mut shifted.groups {
        for reference in candidate_group {
            if group
                .iter()
                .any(|candidate| same_reference(candidate, reference))
            {
                reference.position = position;
            }
        }
    }
    for reference in &mut shifted.free {
        if group
            .iter()
            .any(|candidate| same_reference(candidate, reference))
        {
            reference.position = position;
        }
    }
    let shifted = remap_links(&shifted, &moved)?;
    Ok((moved, shifted, target))
}

pub fn remap_links(links: &WallLinks, layout: &WallLayout) -> Result<WallLinks, BoxError> {
    let current = references(layout);
    let mut groups: BTreeMap<usize, Vec<WallReference>> = BTreeMap::new();
    let mut fresh = Vec::new();
    let mut free = Vec::new();
    for reference in current.values() {
        let candidates: Vec<_> = links
            .groups
            .iter()
            .enumerate()
            .filter(|(_, group)| {
                group.iter().any(|old| {
                    old.axis == reference.axis
                        && (old.position - reference.position).abs() < EPS
                        && old.high.min(reference.high) - old.low.max(reference.low) > EPS
                })
            })
            .map(|(index, _)| index)
            .collect();
        if candidates.len() == 1 {
            let index = candidates[0];
            if links.groups[index]
                .iter()
                .any(|old| contains_reference(&links.free, old))
            {
                fresh.push(vec![reference.clone()]);
                free.push(reference.clone());
            } else {
                groups.entry(index).or_default().push(reference.clone());
            }
        } else {
            fresh.push(vec![reference.clone()]);
            if !candidates.is_empty() {
                free.push(reference.clone());
            }
        }
    }
    let mut all_groups: Vec<_> = groups.into_values().collect();
    all_groups.extend(fresh);
    let result = WallLinks {
        groups: canonical_groups(all_groups),
        free: canonical_references(free),
    };
    validate_links(&current, &result)?;
    Ok(result)
}

fn move_with_bands(
    layout: &WallLayout,
    wall: WallId,
    position: f64,
    bands: &BTreeSet<usize>,
    width: f64,
    depth: f64,
    thickness: f64,
) -> Result<(WallLayout, WallId), BoxError> {
    let source_center = evaluate(layout, width, depth, thickness)?
        .walls
        .into_iter()
        .find(|candidate| candidate.id == wall)
        .map(|candidate| match candidate.axis {
            Axis::X => (candidate.bounds[1] + candidate.bounds[3]) / 2.0,
            Axis::Y => (candidate.bounds[0] + candidate.bounds[2]) / 2.0,
        })
        .ok_or_else(|| input("wall_layout", "select an internal wall segment"))?;
    if !(0.0..1.0).contains(&position) {
        return Err(input("wall_layout", "keep dividers inside the box"));
    }
    let old = match wall.axis {
        Axis::X => *layout
            .xs
            .get(wall.x - 1)
            .ok_or_else(|| input("wall_layout", "select an internal wall segment"))?,
        Axis::Y => *layout
            .ys
            .get(wall.y - 1)
            .ok_or_else(|| input("wall_layout", "select an internal wall segment"))?,
    };
    if (position - old).abs() < 1e-9 {
        return Ok((layout.clone(), wall));
    }
    let blocked = match wall.axis {
        Axis::X => layout.xs.iter().enumerate().any(|(index, coordinate)| {
            (*coordinate - old).abs() >= EPS
                && *coordinate >= old.min(position)
                && *coordinate <= old.max(position)
                && bands.iter().any(|row| layout.vertical[*row][index + 1])
        }),
        Axis::Y => layout.ys.iter().enumerate().any(|(index, coordinate)| {
            (*coordinate - old).abs() >= EPS
                && *coordinate >= old.min(position)
                && *coordinate <= old.max(position)
                && bands
                    .iter()
                    .any(|column| layout.horizontal[index + 1][*column])
        }),
    };
    if blocked {
        return Err(input("wall_layout", "do not cross another divider"));
    }
    let mut result = refine(
        layout,
        if wall.axis == Axis::X {
            inserted(&layout.xs, position)
        } else {
            layout.xs.clone()
        },
        if wall.axis == Axis::Y {
            inserted(&layout.ys, position)
        } else {
            layout.ys.clone()
        },
    );
    match wall.axis {
        Axis::X => {
            let previous = result.xs.iter().position(|value| *value == old).unwrap() + 1;
            let current = result
                .xs
                .iter()
                .position(|value| *value == position)
                .unwrap()
                + 1;
            for row in bands {
                result.vertical[*row][previous] = false;
                result.vertical[*row][current] = true;
            }
            for row in bands.iter().flat_map(|band| [*band, *band + 1]) {
                let left = layout.horizontal[row][wall.x - 1];
                let right = layout.horizontal[row][wall.x];
                let retained =
                    (row > 0 && !bands.contains(&(row - 1)) && layout.vertical[row - 1][wall.x])
                        || (row < layout.vertical.len()
                            && !bands.contains(&row)
                            && layout.vertical[row][wall.x]);
                if left != right {
                    for column in previous.min(current)..previous.max(current) {
                        let value = if position > old { left } else { right };
                        result.horizontal[row][column] =
                            value || (retained && result.horizontal[row][column]);
                    }
                }
            }
        }
        Axis::Y => {
            let previous = result.ys.iter().position(|value| *value == old).unwrap() + 1;
            let current = result
                .ys
                .iter()
                .position(|value| *value == position)
                .unwrap()
                + 1;
            for column in bands {
                result.horizontal[previous][*column] = false;
                result.horizontal[current][*column] = true;
            }
            for column in bands.iter().flat_map(|band| [*band, *band + 1]) {
                let above = layout.vertical[wall.y - 1][column];
                let below = layout.vertical[wall.y][column];
                let retained = (column > 0
                    && !bands.contains(&(column - 1))
                    && layout.horizontal[wall.y][column - 1])
                    || (column < layout.horizontal[wall.y].len()
                        && !bands.contains(&column)
                        && layout.horizontal[wall.y][column]);
                if above != below {
                    for row in previous.min(current)..previous.max(current) {
                        let value = if position > old { above } else { below };
                        result.vertical[row][column] =
                            value || (retained && result.vertical[row][column]);
                    }
                }
            }
        }
    }
    let result = compact(result);
    let evaluated = evaluate(&result, width, depth, thickness)?;
    let absolute = position * if wall.axis == Axis::X { width } else { depth };
    let target = evaluated
        .walls
        .iter()
        .filter(|candidate| {
            candidate.axis == wall.axis && (candidate.position - absolute).abs() < 1e-6
        })
        .min_by(|a, b| {
            (wall_center(a) - source_center)
                .abs()
                .total_cmp(&(wall_center(b) - source_center).abs())
        })
        .ok_or_else(|| input("wall_layout", "moved divider was not retained"))?;
    Ok((result, target.id))
}

fn wall_center(wall: &Wall) -> f64 {
    match wall.axis {
        Axis::X => (wall.bounds[1] + wall.bounds[3]) / 2.0,
        Axis::Y => (wall.bounds[0] + wall.bounds[2]) / 2.0,
    }
}

fn evaluate_walls(
    layout: &WallLayout,
    x0: &[f64],
    x1: &[f64],
    y0: &[f64],
    y1: &[f64],
    xs: &[f64],
    ys: &[f64],
) -> Vec<Wall> {
    let nx = x0.len();
    let ny = y0.len();
    let mut walls = Vec::new();
    for x in 1..nx {
        let mut y = 0;
        while y < ny {
            if !layout.vertical[y][x] {
                y += 1;
                continue;
            }
            let id = WallId {
                axis: Axis::X,
                x,
                y,
            };
            let end = segment_end(layout, id);
            let mut left = x - 1;
            let mut right = x;
            while left > 0 && !layout.vertical[y][left] {
                left -= 1;
            }
            while right + 1 < nx && !layout.vertical[y][right + 1] {
                right += 1;
            }
            walls.push(Wall {
                id,
                axis: Axis::X,
                position: xs[x - 1],
                bounds: [x0[left], y0[y], x1[right], y1[end]],
            });
            y = end + 1;
        }
    }
    for y in 1..ny {
        let mut x = 0;
        while x < nx {
            if !layout.horizontal[y][x] {
                x += 1;
                continue;
            }
            let id = WallId {
                axis: Axis::Y,
                x,
                y,
            };
            let end = segment_end(layout, id);
            let mut above = y - 1;
            let mut below = y;
            while above > 0 && !layout.horizontal[above][x] {
                above -= 1;
            }
            while below + 1 < ny && !layout.horizontal[below + 1][x] {
                below += 1;
            }
            walls.push(Wall {
                id,
                axis: Axis::Y,
                position: ys[y - 1],
                bounds: [x0[x], y0[above], x1[end], y1[below]],
            });
            x = end + 1;
        }
    }
    walls
}

fn validate_shape(layout: &WallLayout) -> Result<(), BoxError> {
    if layout
        .xs
        .iter()
        .chain(&layout.ys)
        .any(|value| !value.is_finite() || *value <= 0.0 || *value >= 1.0)
        || layout.xs.windows(2).any(|pair| pair[0] >= pair[1])
        || layout.ys.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err(input(
            "wall_layout",
            "divider coordinates must be ordered fractions inside the box",
        ));
    }
    let nx = layout.xs.len() + 1;
    let ny = layout.ys.len() + 1;
    if layout.vertical.len() != ny
        || layout.vertical.iter().any(|row| row.len() != nx + 1)
        || layout.horizontal.len() != ny + 1
        || layout.horizontal.iter().any(|row| row.len() != nx)
    {
        return Err(input(
            "wall_layout",
            "wall mask dimensions do not match divider coordinates",
        ));
    }
    if layout.vertical.iter().any(|row| !row[0] || !row[nx])
        || layout.horizontal[0].iter().any(|value| !*value)
        || layout.horizontal[ny].iter().any(|value| !*value)
    {
        return Err(input(
            "wall_layout",
            "rectangular outer walls must remain present",
        ));
    }
    Ok(())
}

fn empty_layout() -> WallLayout {
    WallLayout {
        xs: Vec::new(),
        ys: Vec::new(),
        vertical: vec![vec![true, true]],
        horizontal: vec![vec![true], vec![true]],
    }
}

fn refine(layout: &WallLayout, xs: Vec<f64>, ys: Vec<f64>) -> WallLayout {
    let x_midpoints = midpoints(&xs);
    let y_midpoints = midpoints(&ys);
    let mut vertical = Vec::new();
    for y in &y_midpoints {
        let mut row = vec![true];
        for x in &xs {
            row.push(
                layout
                    .xs
                    .iter()
                    .position(|old| old == x)
                    .is_some_and(|index| layout.vertical[band(&layout.ys, *y)][index + 1]),
            );
        }
        row.push(true);
        vertical.push(row);
    }
    let mut horizontal = vec![vec![true; x_midpoints.len()]];
    for y in &ys {
        let row = if let Some(index) = layout.ys.iter().position(|old| old == y) {
            x_midpoints
                .iter()
                .map(|x| layout.horizontal[index + 1][band(&layout.xs, *x)])
                .collect()
        } else {
            vec![false; x_midpoints.len()]
        };
        horizontal.push(row);
    }
    horizontal.push(vec![true; x_midpoints.len()]);
    WallLayout {
        xs,
        ys,
        vertical,
        horizontal,
    }
}

fn compact(mut layout: WallLayout) -> WallLayout {
    for index in (1..=layout.xs.len()).rev() {
        let unused = layout.vertical.iter().all(|row| !row[index]);
        let no_ends = layout
            .horizontal
            .iter()
            .all(|row| row[index - 1] == row[index]);
        if unused && no_ends {
            layout.xs.remove(index - 1);
            for row in &mut layout.vertical {
                row.remove(index);
            }
            for row in &mut layout.horizontal {
                row.remove(index);
            }
        }
    }
    for index in (1..=layout.ys.len()).rev() {
        if layout.horizontal[index].iter().all(|value| !*value)
            && layout.vertical[index - 1] == layout.vertical[index]
        {
            layout.ys.remove(index - 1);
            layout.horizontal.remove(index);
            layout.vertical.remove(index);
        }
    }
    layout
}

fn segment_end(layout: &WallLayout, wall: WallId) -> usize {
    let mut end = if wall.axis == Axis::X { wall.y } else { wall.x };
    match wall.axis {
        Axis::X => {
            while end + 1 < layout.vertical.len()
                && layout.vertical[end + 1][wall.x]
                && !layout.horizontal[end + 1][wall.x - 1..=wall.x]
                    .iter()
                    .any(|value| *value)
            {
                end += 1;
            }
        }
        Axis::Y => {
            while end + 1 < layout.horizontal[0].len()
                && layout.horizontal[wall.y][end + 1]
                && !(layout.vertical[wall.y - 1][end + 1] || layout.vertical[wall.y][end + 1])
            {
                end += 1;
            }
        }
    }
    end
}

fn movement_paths(
    layout: &WallLayout,
    wall: WallId,
    whole: bool,
) -> Result<BTreeSet<WallId>, BoxError> {
    let (line, mut start) = match wall.axis {
        Axis::X if wall.x > 0 && wall.x + 1 < layout.vertical[0].len() => (
            layout
                .vertical
                .iter()
                .map(|row| row[wall.x])
                .collect::<Vec<_>>(),
            wall.y,
        ),
        Axis::Y if wall.y > 0 && wall.y + 1 < layout.horizontal.len() => {
            (layout.horizontal[wall.y].clone(), wall.x)
        }
        _ => return Err(input("wall_layout", "select an internal wall segment")),
    };
    if !line.get(start).copied().unwrap_or(false) {
        return Err(input("wall_layout", "select an internal wall segment"));
    }
    let mut end = segment_end(layout, wall);
    if whole {
        while start > 0 && line[start - 1] {
            start -= 1;
        }
        while end + 1 < line.len() && line[end + 1] {
            end += 1;
        }
    }
    Ok((start..=end)
        .map(|band| match wall.axis {
            Axis::X => WallId {
                axis: Axis::X,
                x: wall.x,
                y: band,
            },
            Axis::Y => WallId {
                axis: Axis::Y,
                x: band,
                y: wall.y,
            },
        })
        .collect())
}

fn references(layout: &WallLayout) -> BTreeMap<WallId, WallReference> {
    let xs: Vec<_> = std::iter::once(0.0)
        .chain(layout.xs.iter().copied())
        .chain(std::iter::once(1.0))
        .collect();
    let ys: Vec<_> = std::iter::once(0.0)
        .chain(layout.ys.iter().copied())
        .chain(std::iter::once(1.0))
        .collect();
    let mut result = BTreeMap::new();
    // The index addresses the layout grid and the wall id, not only `xs`.
    #[allow(clippy::needless_range_loop)]
    for x in 1..xs.len() - 1 {
        let mut y = 0;
        while y + 1 < ys.len() {
            if !layout.vertical[y][x] {
                y += 1;
                continue;
            }
            let id = WallId {
                axis: Axis::X,
                x,
                y,
            };
            let end = segment_end(layout, id);
            result.insert(
                id,
                WallReference {
                    axis: Axis::X,
                    position: xs[x],
                    low: ys[y],
                    high: ys[end + 1],
                },
            );
            y = end + 1;
        }
    }
    #[allow(clippy::needless_range_loop)]
    for y in 1..ys.len() - 1 {
        let mut x = 0;
        while x + 1 < xs.len() {
            if !layout.horizontal[y][x] {
                x += 1;
                continue;
            }
            let id = WallId {
                axis: Axis::Y,
                x,
                y,
            };
            let end = segment_end(layout, id);
            result.insert(
                id,
                WallReference {
                    axis: Axis::Y,
                    position: ys[y],
                    low: xs[x],
                    high: xs[end + 1],
                },
            );
            x = end + 1;
        }
    }
    result
}

fn validate_links(
    references: &BTreeMap<WallId, WallReference>,
    links: &WallLinks,
) -> Result<(), BoxError> {
    if links.groups.iter().any(Vec::is_empty) {
        return Err(input("wall_links", "linked-wall groups cannot be empty"));
    }
    let mut seen = Vec::new();
    for group in &links.groups {
        if group.windows(2).any(|pair| {
            pair[0].axis != pair[1].axis || (pair[0].position - pair[1].position).abs() >= EPS
        }) {
            return Err(input("wall_links", "linked walls must be collinear"));
        }
        for reference in group {
            if !references
                .values()
                .any(|candidate| same_reference(candidate, reference))
                || contains_reference(&seen, reference)
            {
                return Err(input(
                    "wall_links",
                    "linked-wall groups must cover each wall exactly once",
                ));
            }
            seen.push(reference.clone());
        }
    }
    if seen.len() != references.len() {
        return Err(input(
            "wall_links",
            "linked-wall groups must cover each wall exactly once",
        ));
    }
    let mut free = Vec::new();
    for reference in &links.free {
        if !contains_reference(&seen, reference) || contains_reference(&free, reference) {
            return Err(input(
                "wall_links",
                "free wall references must be a unique subset of grouped references",
            ));
        }
        free.push(reference.clone());
    }
    Ok(())
}

fn group_index(links: &WallLinks, reference: &WallReference) -> Option<usize> {
    links
        .groups
        .iter()
        .position(|group| contains_reference(group, reference))
}

fn canonical_groups(mut groups: Vec<Vec<WallReference>>) -> Vec<Vec<WallReference>> {
    groups.retain(|group| !group.is_empty());
    for group in &mut groups {
        *group = canonical_references(std::mem::take(group));
    }
    groups.sort_by(|a, b| reference_order(&a[0], &b[0]));
    groups
}

fn canonical_references(mut values: Vec<WallReference>) -> Vec<WallReference> {
    values.sort_by(reference_order);
    values.dedup_by(|a, b| same_reference(a, b));
    values
}

fn reference_order(a: &WallReference, b: &WallReference) -> std::cmp::Ordering {
    axis_rank(a.axis)
        .cmp(&axis_rank(b.axis))
        .then_with(|| a.position.total_cmp(&b.position))
        .then_with(|| a.low.total_cmp(&b.low))
        .then_with(|| a.high.total_cmp(&b.high))
}

fn axis_rank(axis: Axis) -> u8 {
    match axis {
        Axis::X => 0,
        Axis::Y => 1,
    }
}

fn same_reference(a: &WallReference, b: &WallReference) -> bool {
    a.axis == b.axis
        && (a.position - b.position).abs() < EPS
        && (a.low - b.low).abs() < EPS
        && (a.high - b.high).abs() < EPS
}

fn contains_reference(values: &[WallReference], target: &WallReference) -> bool {
    values.iter().any(|value| same_reference(value, target))
}

fn inserted(values: &[f64], value: f64) -> Vec<f64> {
    let mut result = values.to_vec();
    if !result
        .iter()
        .any(|candidate| (*candidate - value).abs() < EPS)
    {
        result.push(value);
        result.sort_by(f64::total_cmp);
    }
    result
}

fn midpoints(values: &[f64]) -> Vec<f64> {
    std::iter::once(0.0)
        .chain(values.iter().copied())
        .zip(values.iter().copied().chain(std::iter::once(1.0)))
        .map(|(a, b)| (a + b) / 2.0)
        .collect()
}

fn band(values: &[f64], point: f64) -> usize {
    values.iter().filter(|value| **value < point).count()
}

fn band_midpoint(values: &[f64], band_index: usize) -> f64 {
    let low = if band_index == 0 {
        0.0
    } else {
        values[band_index - 1]
    };
    let high = values.get(band_index).copied().unwrap_or(1.0);
    (low + high) / 2.0
}

fn wall_distance_to_room(wall: &Wall, room: &Cell) -> f64 {
    let center = match wall.axis {
        Axis::X => (wall.bounds[1] + wall.bounds[3]) / 2.0,
        Axis::Y => (wall.bounds[0] + wall.bounds[2]) / 2.0,
    };
    let room_center = match wall.axis {
        Axis::X => (room.bounds[1] + room.bounds[3]) / 2.0,
        Axis::Y => (room.bounds[0] + room.bounds[2]) / 2.0,
    };
    (center - room_center).abs()
}

fn input(field: &str, message: &str) -> BoxError {
    BoxError::input(field, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn definition() -> BoxDefinition {
        BoxDefinition {
            width: 180.0,
            depth: 120.0,
            height: 60.0,
            front_height: None,
            floor_rise: None,
            thickness: 3.0,
            compartments: true,
            columns: 3,
            rows: 2,
            divider_height: 45.0,
            removed: Vec::new(),
            wall_layout: None,
            wall_links: None,
            finger_width: Some(6.0),
            finger_space: Some(6.0),
            joint_clearance: 0.0,
            lid_style: Default::default(),
            lid_handle: Default::default(),
            lid_clearance: 0.1,
            lid_play: 0.3,
            lid_height: 12.0,
            brim_height: 3.0,
            handle_height: 24.0,
            fitted_handles: false,
            handle_width: 0.0,
            handle_axis: Default::default(),
            handle_clearance: 0.0,
            fang_size: 0.0,
            inset_openings: Vec::new(),
            inset_slot_placement: Default::default(),
            inset_hole_diameter: 20.0,
            inset_slot_length: 30.0,
            inset_slot_width: 10.0,
            inset_slot_inset: 15.0,
            assembly_references: false,
            reference_height: 3.0,
            reference_margin: 2.0,
            split: None,
        }
    }

    #[test]
    fn regular_grid_evaluates_expected_cells_and_internal_walls() {
        let definition = definition();
        let layout = layout_from_grid(&definition).unwrap();
        let evaluated = evaluate(
            &layout,
            definition.width,
            definition.depth,
            definition.thickness,
        )
        .unwrap();
        assert_eq!(evaluated.cells.len(), 6);
        assert_eq!(evaluated.walls.len(), 7);
    }

    #[test]
    fn add_move_remove_round_trip_preserves_outer_walls() {
        let mut definition = definition();
        definition.columns = 1;
        definition.rows = 1;
        let layout = layout_from_grid(&definition).unwrap();
        let cell = evaluate(&layout, 180.0, 120.0, 3.0).unwrap().cells[0].id;
        let (added, wall) = add_divider(&layout, cell, Axis::X, 180.0, 120.0, 3.0).unwrap();
        let links = default_links(&added).unwrap();
        let (moved, _, moved_wall) =
            move_divider(&added, &links, wall, 40.0, 180.0, 120.0, 3.0).unwrap();
        let removed = remove_divider(&moved, moved_wall).unwrap();
        assert_eq!(removed, layout);
    }

    #[test]
    fn linked_segments_move_together_and_detached_segment_stays() {
        let definition = definition();
        let layout = layout_from_grid(&definition).unwrap();
        let links = default_links(&layout).unwrap();
        let vertical: Vec<_> = evaluate(&layout, 180.0, 120.0, 3.0)
            .unwrap()
            .walls
            .into_iter()
            .filter(|wall| wall.axis == Axis::X)
            .collect();
        let selected = vertical[0].id;
        let linked = divider_link_state(&layout, &links, selected).unwrap();
        assert!(linked.can_toggle);
        assert_eq!(
            linked.members,
            vertical
                .iter()
                .filter(|w| w.id.x == selected.x)
                .map(|w| w.id)
                .collect()
        );
        let detached = toggle_link(&layout, &links, selected).unwrap();
        let free = divider_link_state(&layout, &detached, selected).unwrap();
        assert_eq!(free.members, BTreeSet::from([selected]));
        assert!(free.can_toggle);
        let sibling = linked.members.iter().find(|id| **id != selected).unwrap();
        let other = divider_link_state(&layout, &detached, *sibling).unwrap();
        assert!(!other.members.contains(&selected));
        let restored = toggle_link(&layout, &detached, selected).unwrap();
        assert_eq!(
            divider_link_state(&layout, &restored, selected)
                .unwrap()
                .members,
            linked.members
        );
        let (moved, _, _) =
            move_divider(&layout, &detached, selected, 30.0, 180.0, 120.0, 3.0).unwrap();
        let old_position = vertical[0].position / 180.0;
        assert!(moved
            .xs
            .iter()
            .any(|value| (*value - old_position).abs() < EPS));
        assert!(moved
            .xs
            .iter()
            .any(|value| (*value - old_position).abs() > 0.05));
    }

    #[test]
    fn narrow_virtual_band_is_valid_when_open_walls_form_large_room() {
        let mut definition = definition();
        definition.columns = 2;
        definition.rows = 1;
        let mut layout = layout_from_grid(&definition).unwrap();
        let xs = inserted(&layout.xs, layout.xs[0] + 0.01);
        layout = refine(&layout, xs, layout.ys.clone());
        let evaluated = evaluate(&layout, 180.0, 120.0, 3.0).unwrap();
        assert_eq!(evaluated.cells.len(), 2);
        assert!(evaluated
            .cells
            .iter()
            .flat_map(|cell| &cell.members)
            .any(|cell| cell.x == 2));
        assert!(evaluated.walls.iter().any(|wall| wall.id
            == WallId {
                axis: Axis::X,
                x: 1,
                y: 0
            }));
    }

    #[test]
    fn crossing_another_parallel_divider_is_rejected() {
        let definition = definition();
        let layout = layout_from_grid(&definition).unwrap();
        let links = default_links(&layout).unwrap();
        let wall = evaluate(&layout, 180.0, 120.0, 3.0)
            .unwrap()
            .walls
            .into_iter()
            .find(|wall| wall.axis == Axis::X)
            .unwrap();
        assert!(move_divider(&layout, &links, wall.id, 150.0, 180.0, 120.0, 3.0).is_err());
    }

    #[test]
    fn outer_walls_are_not_editable() {
        let definition = definition();
        let layout = layout_from_grid(&definition).unwrap();
        let outer = WallId {
            axis: Axis::X,
            x: 0,
            y: 0,
        };
        assert!(remove_divider(&layout, outer).is_err());
        assert!(move_divider(
            &layout,
            &default_links(&layout).unwrap(),
            outer,
            20.0,
            definition.width,
            definition.depth,
            definition.thickness,
        )
        .is_err());
    }

    #[test]
    fn separated_segments_realign_exactly_and_rejoin_from_either_one() {
        let definition = definition();
        let layout = layout_from_grid(&definition).unwrap();
        let links = default_links(&layout).unwrap();
        let (width, depth, thickness) = (definition.width, definition.depth, definition.thickness);
        let walls = |layout: &WallLayout| -> Vec<Wall> {
            evaluate(layout, width, depth, thickness)
                .unwrap()
                .walls
                .into_iter()
                .filter(|wall| wall.axis == Axis::X)
                .collect()
        };
        let first = walls(&layout)[0].clone();
        let lines = layout.xs.len();
        let home = first.clear_before(thickness);
        let detached = toggle_link(&layout, &links, first.id).unwrap();
        let (apart, apart_links, moved) = move_divider(
            &layout,
            &detached,
            first.id,
            home + 7.3,
            width,
            depth,
            thickness,
        )
        .unwrap();
        assert_eq!(apart.xs.len(), lines + 1);
        assert!(
            !divider_link_state(&apart, &apart_links, moved)
                .unwrap()
                .can_toggle
        );
        // A position off by rounding noise still lands on the neighbour's line.
        let (back, back_links, moved) = move_divider(
            &apart,
            &apart_links,
            moved,
            home + 3e-8,
            width,
            depth,
            thickness,
        )
        .unwrap();
        assert_eq!(back.xs, layout.xs);
        let sibling = walls(&back)
            .into_iter()
            .find(|wall| wall.id.x == moved.x && wall.id != moved)
            .unwrap()
            .id;
        for start in [moved, sibling] {
            let alone = divider_link_state(&back, &back_links, start).unwrap();
            assert_eq!(alone.members, BTreeSet::from([start]));
            assert!(alone.can_toggle);
            let joined = toggle_link(&back, &back_links, start).unwrap();
            assert_eq!(joined, links);
            assert_eq!(
                divider_link_state(&back, &joined, start).unwrap().members,
                BTreeSet::from([moved, sibling])
            );
        }
        // Two detached segments have no linked neighbour and still rejoin.
        let both = toggle_link(&layout, &links, first.id).unwrap();
        let mut both_free = both.clone();
        both_free.free = both
            .groups
            .iter()
            .flatten()
            .filter(|r| r.axis == Axis::X && (r.position - layout.xs[0]).abs() < EPS)
            .cloned()
            .collect();
        assert_eq!(toggle_link(&layout, &both_free, first.id).unwrap(), links);
    }

    #[test]
    fn an_isolated_segment_cannot_be_detached_from_itself() {
        let mut definition = definition();
        definition.columns = 2;
        definition.rows = 1;
        let layout = layout_from_grid(&definition).unwrap();
        let wall = evaluate(
            &layout,
            definition.width,
            definition.depth,
            definition.thickness,
        )
        .unwrap()
        .walls[0]
            .id;
        assert!(toggle_link(&layout, &default_links(&layout).unwrap(), wall).is_err());
    }
}
