//! Exact reviewed-palette raster regions and unique shared outlines.
//!
//! Tone adjustment is deliberately outside this module. The caller supplies one
//! immutable, already-adjusted RGBA source; this service applies only alpha review,
//! palette assignment and exact pixel-cell boundary extraction.

#[cfg(test)]
use super::CancellationToken;
use super::{ImageCancellation, ImageError, ImageSource};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const CHECK_INTERVAL: usize = 4_096;

type GridPoint = [u32; 2];
type Edge = (GridPoint, GridPoint);

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewedPalette {
    pub colors: Vec<[u8; 3]>,
    pub included: Vec<bool>,
    pub alpha_cutoff: u8,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorOutput {
    FillRegions,
    UniqueSharedOutlines,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColorRegionSettings {
    pub palette: ReviewedPalette,
    pub output: ColorOutput,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ColorRegionLimits {
    pub max_pixels: u64,
    pub max_unique_colors: usize,
    pub max_colors: usize,
    pub max_edges: usize,
    pub max_paths: usize,
    pub max_points: usize,
    pub max_work_units: u64,
}

impl Default for ColorRegionLimits {
    fn default() -> Self {
        Self {
            max_pixels: 4_000_000,
            max_unique_colors: 65_536,
            max_colors: 256,
            max_edges: 500_000,
            max_paths: 50_000,
            max_points: 500_000,
            max_work_units: 256_000_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColorRegionPath {
    pub points_mm: Vec<[f64; 2]>,
    pub closed: bool,
    pub palette_index: Option<usize>,
    pub depth: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ColorRegionResult {
    pub source: ImageSource,
    pub reviewed_palette: ReviewedPalette,
    pub output: ColorOutput,
    pub palette: Vec<[u8; 3]>,
    pub paths: Vec<ColorRegionPath>,
    pub adjacent_palette_pairs: Vec<[usize; 2]>,
    pub excluded_pixels: u64,
    pub shared_boundary_mm: f64,
}

#[derive(Clone, Debug)]
struct GridPath {
    points: Vec<GridPoint>,
    closed: bool,
    palette_index: Option<usize>,
    depth: usize,
}

struct WorkBudget {
    used: u64,
    limit: u64,
    #[cfg(test)]
    cancel_after_work: Option<(u64, CancellationToken)>,
}

impl WorkBudget {
    fn new(limit: u64) -> Self {
        Self {
            used: 0,
            limit,
            #[cfg(test)]
            cancel_after_work: None,
        }
    }

    fn consume(&mut self, units: usize) -> Result<(), ImageError> {
        self.used = self
            .used
            .checked_add(units as u64)
            .ok_or(ImageError::CommandBudgetExceeded)?;
        if self.used > self.limit {
            return Err(ImageError::CommandBudgetExceeded);
        }
        #[cfg(test)]
        if let Some((threshold, token)) = &self.cancel_after_work {
            if self.used >= *threshold {
                token.cancel();
            }
        }
        Ok(())
    }
}

pub fn suggest_color_palette(
    processed_source: &ImageSource,
    count: usize,
    alpha_cutoff: u8,
    limits: &ColorRegionLimits,
    cancel: &dyn ImageCancellation,
) -> Result<Vec<[u8; 3]>, ImageError> {
    let pixels = validate_source(processed_source, limits)?;
    let mut work = WorkBudget::new(limits.max_work_units);
    if count == 0 || count > limits.max_colors.min(256) {
        return Err(ImageError::InvalidSettings(
            "palette count exceeds the color-region limits",
        ));
    }
    let mut counts = BTreeMap::<[u8; 3], u64>::new();
    for (index, pixel) in processed_source.rgba.chunks_exact(4).enumerate() {
        if index.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        work.consume(1)?;
        if pixel[3] < alpha_cutoff {
            continue;
        }
        let color = [pixel[0], pixel[1], pixel[2]];
        if let Some(value) = counts.get_mut(&color) {
            *value = value.checked_add(1).ok_or(ImageError::InvalidDimensions)?;
        } else {
            if counts.len() >= limits.max_unique_colors {
                return Err(ImageError::ShapeBudgetExceeded);
            }
            counts.insert(color, 1);
        }
    }
    if counts.is_empty() {
        return Err(ImageError::InvalidSettings(
            "no visible colors are available for a palette",
        ));
    }
    debug_assert_eq!(pixels, processed_source.rgba.len() / 4);
    let mut boxes = vec![counts.into_iter().collect::<Vec<_>>()];
    while boxes.len() < count {
        cancel.checkpoint()?;
        let mut best: Option<(u128, usize)> = None;
        for (index, entries) in boxes.iter().enumerate() {
            work.consume(entries.len().max(1))?;
            if entries.len() < 2 {
                continue;
            }
            let spread = channel_spreads(entries).into_iter().max().unwrap_or(0) as u128;
            let weight = entries
                .iter()
                .map(|(_, count)| u128::from(*count))
                .sum::<u128>();
            let score = spread * weight;
            if best.is_none_or(|candidate| (score, index) > candidate) {
                best = Some((score, index));
            }
        }
        let Some((_, box_index)) = best else { break };
        let mut entries = boxes.remove(box_index);
        let spreads = channel_spreads(&entries);
        let axis = (0..3)
            .max_by_key(|axis| (spreads[*axis], 2 - *axis))
            .unwrap();
        work.consume(sort_work(entries.len()))?;
        entries.sort_by_key(|(color, _)| color[axis]);
        let total = entries.iter().map(|(_, value)| *value).sum::<u64>();
        let mut cumulative = 0u64;
        let mut midpoint = 1usize;
        for (index, (_, value)) in entries.iter().enumerate() {
            cumulative = cumulative
                .checked_add(*value)
                .ok_or(ImageError::InvalidDimensions)?;
            if cumulative.saturating_mul(2) >= total {
                midpoint = (index + 1).clamp(1, entries.len() - 1);
                break;
            }
        }
        let right = entries.split_off(midpoint);
        boxes.push(entries);
        boxes.push(right);
    }
    let mut palette = boxes
        .iter()
        .map(|entries| {
            work.consume(entries.len())?;
            weighted_color(entries)
        })
        .collect::<Result<Vec<_>, _>>()?;
    palette.sort_unstable();
    palette.dedup();
    cancel.checkpoint()?;
    Ok(palette)
}

fn sort_work(length: usize) -> usize {
    if length < 2 {
        return length;
    }
    length.saturating_mul(usize::BITS as usize - (length - 1).leading_zeros() as usize)
}

pub fn trace_color_regions(
    processed_source: &ImageSource,
    settings: &ColorRegionSettings,
    limits: &ColorRegionLimits,
    cancel: &dyn ImageCancellation,
) -> Result<ColorRegionResult, ImageError> {
    let pixel_count = validate_source(processed_source, limits)?;
    validate_palette(&settings.palette, limits)?;
    let mut work = WorkBudget::new(limits.max_work_units);
    cancel.checkpoint()?;
    let width = processed_source.width as usize;
    let height = processed_source.height as usize;
    let mut labels = vec![u16::MAX; pixel_count];
    let mut excluded_pixels = 0u64;
    for (index, pixel) in processed_source.rgba.chunks_exact(4).enumerate() {
        if index.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        work.consume(settings.palette.colors.len().saturating_add(1))?;
        if pixel[3] < settings.palette.alpha_cutoff {
            continue;
        }
        let label = nearest_color([pixel[0], pixel[1], pixel[2]], &settings.palette.colors);
        labels[index] = label as u16;
        if !settings.palette.included[label] {
            excluded_pixels += 1;
        }
    }

    let mut region_edges = vec![Vec::<Edge>::new(); settings.palette.colors.len()];
    let mut unique_edges = BTreeSet::<Edge>::new();
    let mut adjacent_palette_pairs = BTreeSet::<[usize; 2]>::new();
    let mut edge_count = 0usize;
    for y in 0..height {
        for x in 0..width {
            let offset = y * width + x;
            if offset.is_multiple_of(CHECK_INTERVAL) {
                cancel.checkpoint()?;
            }
            work.consume(4)?;
            let label = labels[offset];
            if label == u16::MAX || !settings.palette.included[label as usize] {
                continue;
            }
            let label_index = label as usize;
            let x = x as u32;
            let y = y as u32;
            for (a, b, neighbour) in [
                (
                    [x, y],
                    [x + 1, y],
                    y.checked_sub(1).map(|ny| (x as usize, ny as usize)),
                ),
                (
                    [x + 1, y],
                    [x + 1, y + 1],
                    Some((x as usize + 1, y as usize)),
                ),
                (
                    [x + 1, y + 1],
                    [x, y + 1],
                    Some((x as usize, y as usize + 1)),
                ),
                (
                    [x, y + 1],
                    [x, y],
                    x.checked_sub(1).map(|nx| (nx as usize, y as usize)),
                ),
            ] {
                let neighbour_label = neighbour.and_then(|(nx, ny)| {
                    (nx < width && ny < height).then(|| labels[ny * width + nx])
                });
                let same = neighbour_label == Some(label);
                if same {
                    continue;
                }
                if let Some(other) = neighbour_label.filter(|other| {
                    *other != u16::MAX
                        && settings.palette.included[usize::from(*other)]
                        && *other != label
                }) {
                    let pair = [usize::from(label), usize::from(other)];
                    adjacent_palette_pairs.insert(if pair[0] < pair[1] {
                        pair
                    } else {
                        [pair[1], pair[0]]
                    });
                }
                edge_count = edge_count
                    .checked_add(1)
                    .ok_or(ImageError::EdgeBudgetExceeded)?;
                if edge_count > limits.max_edges {
                    return Err(ImageError::EdgeBudgetExceeded);
                }
                region_edges[label_index].push((a, b));
                unique_edges.insert(canonical_edge(a, b));
            }
        }
    }
    if unique_edges.is_empty() {
        return Err(ImageError::InvalidSettings(
            "no included visible color-region geometry",
        ));
    }

    let grid_paths = match settings.output {
        ColorOutput::FillRegions => {
            let mut output = Vec::new();
            for (label, edges) in region_edges.iter().enumerate() {
                cancel.checkpoint()?;
                if edges.is_empty() {
                    continue;
                }
                let remaining = remaining_output_limits(limits, &output)?;
                let mut rings = walk_directed_rings(edges, &remaining, cancel, &mut work)?;
                verify_label_rings(
                    &rings,
                    label,
                    &labels,
                    &settings.palette.included,
                    [width, height],
                    cancel,
                    &mut work,
                )?;
                let mut depths = Vec::with_capacity(rings.len());
                for index in 0..rings.len() {
                    depths.push(ring_depth(index, &rings, cancel, &mut work)?);
                }
                for (ring, depth) in rings.iter_mut().zip(depths) {
                    ring.palette_index = Some(label);
                    ring.depth = depth;
                }
                output.extend(rings);
            }
            output
        }
        ColorOutput::UniqueSharedOutlines => {
            walk_unique_edges(&unique_edges, limits, cancel, &mut work)?
        }
    };
    enforce_path_budgets(&grid_paths, limits)?;
    let shared_boundary_mm = shared_boundary_length(
        &region_edges,
        &unique_edges,
        processed_source.physical_mm,
        processed_source.width,
        processed_source.height,
        cancel,
        &mut work,
    )?;
    let paths = physical_paths(
        grid_paths,
        processed_source.physical_mm,
        processed_source.width,
        processed_source.height,
        cancel,
        &mut work,
    )?;
    Ok(ColorRegionResult {
        source: processed_source.clone(),
        reviewed_palette: settings.palette.clone(),
        output: settings.output,
        palette: settings.palette.colors.clone(),
        paths,
        adjacent_palette_pairs: adjacent_palette_pairs.into_iter().collect(),
        excluded_pixels,
        shared_boundary_mm,
    })
}

fn validate_source(source: &ImageSource, limits: &ColorRegionLimits) -> Result<usize, ImageError> {
    if limits.max_pixels == 0
        || limits.max_unique_colors == 0
        || limits.max_colors == 0
        || limits.max_edges == 0
        || limits.max_paths == 0
        || limits.max_points == 0
        || limits.max_work_units == 0
    {
        return Err(ImageError::InvalidSettings(
            "color-region limits must be positive",
        ));
    }
    let pixels = u64::from(source.width)
        .checked_mul(u64::from(source.height))
        .ok_or(ImageError::InvalidDimensions)?;
    let expected = usize::try_from(pixels)
        .ok()
        .and_then(|value| value.checked_mul(4))
        .ok_or(ImageError::InvalidDimensions)?;
    if source.width == 0 || source.height == 0 {
        return Err(ImageError::InvalidDimensions);
    }
    if source.rgba.len() != expected {
        return Err(ImageError::InvalidByteLength {
            expected,
            actual: source.rgba.len(),
        });
    }
    if pixels > limits.max_pixels {
        return Err(ImageError::PixelBudgetExceeded);
    }
    if !source.physical_mm.into_iter().all(f64::is_finite)
        || source.physical_mm.into_iter().any(|value| value <= 0.0)
    {
        return Err(ImageError::InvalidPhysicalSize);
    }
    usize::try_from(pixels).map_err(|_| ImageError::InvalidDimensions)
}

fn validate_palette(
    palette: &ReviewedPalette,
    limits: &ColorRegionLimits,
) -> Result<(), ImageError> {
    if palette.colors.is_empty()
        || palette.colors.len() > limits.max_colors.min(256)
        || palette.included.len() != palette.colors.len()
        || palette
            .colors
            .iter()
            .copied()
            .collect::<BTreeSet<_>>()
            .len()
            != palette.colors.len()
    {
        return Err(ImageError::InvalidSettings(
            "invalid reviewed color palette",
        ));
    }
    Ok(())
}

fn channel_spreads(entries: &[([u8; 3], u64)]) -> [u8; 3] {
    let mut low = [u8::MAX; 3];
    let mut high = [u8::MIN; 3];
    for (color, _) in entries {
        for axis in 0..3 {
            low[axis] = low[axis].min(color[axis]);
            high[axis] = high[axis].max(color[axis]);
        }
    }
    [high[0] - low[0], high[1] - low[1], high[2] - low[2]]
}

fn weighted_color(entries: &[([u8; 3], u64)]) -> Result<[u8; 3], ImageError> {
    let total = entries
        .iter()
        .map(|(_, count)| u128::from(*count))
        .sum::<u128>();
    if total == 0 {
        return Err(ImageError::InvalidSettings("empty palette bucket"));
    }
    let mut result = [0u8; 3];
    for axis in 0..3 {
        let sum = entries
            .iter()
            .map(|(color, count)| u128::from(color[axis]) * u128::from(*count))
            .sum::<u128>();
        result[axis] = round_ratio_ties_even(sum, total) as u8;
    }
    Ok(result)
}

fn round_ratio_ties_even(numerator: u128, denominator: u128) -> u128 {
    let whole = numerator / denominator;
    let remainder = numerator % denominator;
    match remainder.saturating_mul(2).cmp(&denominator) {
        std::cmp::Ordering::Less => whole,
        std::cmp::Ordering::Greater => whole + 1,
        std::cmp::Ordering::Equal if whole % 2 == 1 => whole + 1,
        std::cmp::Ordering::Equal => whole,
    }
}

fn nearest_color(pixel: [u8; 3], palette: &[[u8; 3]]) -> usize {
    palette
        .iter()
        .enumerate()
        .min_by_key(|(index, color)| {
            let distance = (0..3)
                .map(|axis| {
                    let delta = i32::from(pixel[axis]) - i32::from(color[axis]);
                    delta * delta
                })
                .sum::<i32>();
            (distance, *index)
        })
        .map(|(index, _)| index)
        .unwrap_or(0)
}

fn canonical_edge(a: GridPoint, b: GridPoint) -> Edge {
    if a <= b {
        (a, b)
    } else {
        (b, a)
    }
}

fn remaining_output_limits(
    limits: &ColorRegionLimits,
    paths: &[GridPath],
) -> Result<ColorRegionLimits, ImageError> {
    let used_points = paths.iter().try_fold(0usize, |sum, path| {
        sum.checked_add(path.points.len())
            .ok_or(ImageError::CommandBudgetExceeded)
    })?;
    Ok(ColorRegionLimits {
        max_paths: limits
            .max_paths
            .checked_sub(paths.len())
            .ok_or(ImageError::ContourBudgetExceeded)?,
        max_points: limits
            .max_points
            .checked_sub(used_points)
            .ok_or(ImageError::CommandBudgetExceeded)?,
        ..*limits
    })
}

fn direction(a: GridPoint, b: GridPoint) -> u8 {
    match (b[0] as i64 - a[0] as i64, b[1] as i64 - a[1] as i64) {
        (1, 0) => 0,
        (0, 1) => 1,
        (-1, 0) => 2,
        (0, -1) => 3,
        _ => 4,
    }
}

fn walk_directed_rings(
    edges: &[Edge],
    limits: &ColorRegionLimits,
    cancel: &dyn ImageCancellation,
    work: &mut WorkBudget,
) -> Result<Vec<GridPath>, ImageError> {
    let mut outgoing = BTreeMap::<GridPoint, Vec<GridPoint>>::new();
    let mut unused = BTreeSet::<Edge>::new();
    for (index, &(a, b)) in edges.iter().enumerate() {
        if index.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        work.consume(1)?;
        outgoing.entry(a).or_default().push(b);
        unused.insert((a, b));
    }
    for values in outgoing.values_mut() {
        values.sort_unstable();
    }
    let mut paths = Vec::new();
    let mut points = 0usize;
    while let Some(&(start, next)) = unused.iter().next() {
        cancel.checkpoint()?;
        if paths.len() >= limits.max_paths {
            return Err(ImageError::ContourBudgetExceeded);
        }
        points = points
            .checked_add(1)
            .ok_or(ImageError::CommandBudgetExceeded)?;
        if points > limits.max_points {
            return Err(ImageError::CommandBudgetExceeded);
        }
        let mut ring = vec![start];
        let mut previous = start;
        let mut current = next;
        unused.remove(&(start, next));
        while current != start {
            if ring.len().is_multiple_of(CHECK_INTERVAL) {
                cancel.checkpoint()?;
            }
            work.consume(1)?;
            ring.push(current);
            points = points
                .checked_add(1)
                .ok_or(ImageError::CommandBudgetExceeded)?;
            if points > limits.max_points || ring.len() > edges.len() + 1 {
                return Err(ImageError::CommandBudgetExceeded);
            }
            let incoming = direction(previous, current);
            let candidate = outgoing
                .get(&current)
                .into_iter()
                .flatten()
                .filter(|&&target| unused.contains(&(current, target)))
                .min_by_key(|&&target| {
                    let turn = (direction(current, target) + 4 - incoming) % 4;
                    let rank = match turn {
                        1 => 0,
                        0 => 1,
                        3 => 2,
                        _ => 3,
                    };
                    (rank, target)
                })
                .copied()
                .ok_or(ImageError::OpenBoundary)?;
            unused.remove(&(current, candidate));
            previous = current;
            current = candidate;
        }
        if ring.len() < 4 || signed_area2(&ring) == 0 {
            return Err(ImageError::OpenBoundary);
        }
        paths.push(GridPath {
            points: ring,
            closed: true,
            palette_index: None,
            depth: 0,
        });
    }
    if paths.iter().map(|path| path.points.len()).sum::<usize>() != edges.len() {
        return Err(ImageError::OpenBoundary);
    }
    Ok(paths)
}

fn walk_unique_edges(
    edges: &BTreeSet<Edge>,
    limits: &ColorRegionLimits,
    cancel: &dyn ImageCancellation,
    work: &mut WorkBudget,
) -> Result<Vec<GridPath>, ImageError> {
    let mut adjacency = BTreeMap::<GridPoint, Vec<GridPoint>>::new();
    for (index, &(a, b)) in edges.iter().enumerate() {
        if index.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        work.consume(1)?;
        adjacency.entry(a).or_default().push(b);
        adjacency.entry(b).or_default().push(a);
    }
    for neighbours in adjacency.values_mut() {
        neighbours.sort_unstable();
    }
    let mut unused = edges.clone();
    let mut paths = Vec::new();
    let mut point_count = 0usize;
    for (&start, neighbours) in &adjacency {
        if neighbours.len() == 2 {
            continue;
        }
        for &next in neighbours {
            if !unused.contains(&canonical_edge(start, next)) {
                continue;
            }
            if paths.len() >= limits.max_paths {
                return Err(ImageError::ContourBudgetExceeded);
            }
            let path = walk_unique_chain(
                start,
                next,
                &adjacency,
                &mut unused,
                limits.max_points.saturating_sub(point_count),
                cancel,
                work,
            )?;
            point_count = point_count
                .checked_add(path.points.len())
                .ok_or(ImageError::CommandBudgetExceeded)?;
            paths.push(path);
        }
    }
    while let Some(&(start, next)) = unused.iter().next() {
        if paths.len() >= limits.max_paths {
            return Err(ImageError::ContourBudgetExceeded);
        }
        let path = walk_unique_chain(
            start,
            next,
            &adjacency,
            &mut unused,
            limits.max_points.saturating_sub(point_count),
            cancel,
            work,
        )?;
        point_count = point_count
            .checked_add(path.points.len())
            .ok_or(ImageError::CommandBudgetExceeded)?;
        paths.push(path);
    }
    if !unused.is_empty() {
        return Err(ImageError::OpenBoundary);
    }
    enforce_path_budgets(&paths, limits)?;
    Ok(paths)
}

fn walk_unique_chain(
    start: GridPoint,
    next: GridPoint,
    adjacency: &BTreeMap<GridPoint, Vec<GridPoint>>,
    unused: &mut BTreeSet<Edge>,
    point_budget: usize,
    cancel: &dyn ImageCancellation,
    work: &mut WorkBudget,
) -> Result<GridPath, ImageError> {
    if point_budget == 0 {
        return Err(ImageError::CommandBudgetExceeded);
    }
    let mut points = vec![start];
    let mut previous = start;
    let mut current = next;
    if !unused.remove(&canonical_edge(start, next)) {
        return Err(ImageError::OpenBoundary);
    }
    let closed;
    loop {
        cancel.checkpoint()?;
        work.consume(1)?;
        if current == start {
            closed = true;
            break;
        }
        if points.len() >= point_budget {
            return Err(ImageError::CommandBudgetExceeded);
        }
        points.push(current);
        let neighbours = adjacency.get(&current).ok_or(ImageError::OpenBoundary)?;
        if neighbours.len() != 2 {
            closed = false;
            break;
        }
        let candidate = neighbours
            .iter()
            .copied()
            .find(|point| *point != previous)
            .ok_or(ImageError::OpenBoundary)?;
        let edge = canonical_edge(current, candidate);
        if !unused.remove(&edge) {
            closed = false;
            break;
        }
        previous = current;
        current = candidate;
    }
    if points.len() < if closed { 4 } else { 2 } {
        return Err(ImageError::OpenBoundary);
    }
    Ok(GridPath {
        points,
        closed,
        palette_index: None,
        depth: 0,
    })
}

fn verify_label_rings(
    rings: &[GridPath],
    label: usize,
    labels: &[u16],
    included: &[bool],
    dimensions: [usize; 2],
    cancel: &dyn ImageCancellation,
    work: &mut WorkBudget,
) -> Result<(), ImageError> {
    let [width, height] = dimensions;
    let mut crossings_by_row = vec![Vec::<u32>::new(); height];
    let mut visited_edges = 0usize;
    for ring in rings {
        for index in 0..ring.points.len() {
            if visited_edges.is_multiple_of(CHECK_INTERVAL) {
                cancel.checkpoint()?;
            }
            visited_edges += 1;
            work.consume(1)?;
            let a = ring.points[index];
            let b = ring.points[(index + 1) % ring.points.len()];
            if a[0] != b[0] {
                continue;
            }
            let low = a[1].min(b[1]) as usize;
            let high = a[1].max(b[1]) as usize;
            if high != low + 1 || low >= height {
                return Err(ImageError::OpenBoundary);
            }
            crossings_by_row[low].push(a[0]);
        }
    }
    for y in 0..height {
        if y.is_multiple_of(64) {
            cancel.checkpoint()?;
        }
        let crossings = &mut crossings_by_row[y];
        crossings.sort_unstable();
        if !crossings.len().is_multiple_of(2) {
            return Err(ImageError::OpenBoundary);
        }
        let mut pair_index = 0usize;
        for x in 0..width {
            if x.is_multiple_of(CHECK_INTERVAL) {
                cancel.checkpoint()?;
            }
            work.consume(1)?;
            while pair_index + 1 < crossings.len() && x >= crossings[pair_index + 1] as usize {
                pair_index += 2;
            }
            let reconstructed = pair_index + 1 < crossings.len()
                && crossings[pair_index] as usize <= x
                && x < crossings[pair_index + 1] as usize;
            let actual = labels[y * width + x] == label as u16 && included[label];
            if reconstructed != actual {
                return Err(ImageError::Vectorizer(
                    "color-region raster reconstruction mismatch".into(),
                ));
            }
        }
    }
    Ok(())
}

fn ring_depth(
    index: usize,
    all: &[GridPath],
    cancel: &dyn ImageCancellation,
    work: &mut WorkBudget,
) -> Result<usize, ImageError> {
    let ring = &all[index];
    let a = ring.points[0];
    let b = ring.points[1];
    let dx = i64::from(b[0]) - i64::from(a[0]);
    let dy = i64::from(b[1]) - i64::from(a[1]);
    // Exact quarter-grid sample on the label side of the directed unit edge.
    let sample = [
        2 * (i64::from(a[0]) + i64::from(b[0])) - dy,
        2 * (i64::from(a[1]) + i64::from(b[1])) + dx,
    ];
    let mut depth = 0usize;
    for (other_index, other) in all.iter().enumerate() {
        if other_index == index {
            continue;
        }
        if point_in_ring(sample, &other.points, cancel, work)? {
            depth += 1;
        }
    }
    Ok(depth)
}

fn point_in_ring(
    point_quarters: [i64; 2],
    ring: &[GridPoint],
    cancel: &dyn ImageCancellation,
    work: &mut WorkBudget,
) -> Result<bool, ImageError> {
    let mut inside = false;
    for index in 0..ring.len() {
        if index.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        work.consume(1)?;
        let a = ring[index];
        let b = ring[(index + 1) % ring.len()];
        let ax = i128::from(a[0]) * 4;
        let ay = i128::from(a[1]) * 4;
        let bx = i128::from(b[0]) * 4;
        let by = i128::from(b[1]) * 4;
        let px = i128::from(point_quarters[0]);
        let py = i128::from(point_quarters[1]);
        let denominator = by - ay;
        if (ay > py) != (by > py) {
            let left = (px - ax) * denominator;
            let right = (bx - ax) * (py - ay);
            let crosses_right = if denominator > 0 {
                left < right
            } else {
                left > right
            };
            if crosses_right {
                inside = !inside;
            }
        }
    }
    Ok(inside)
}

fn signed_area2(points: &[GridPoint]) -> i128 {
    (0..points.len())
        .map(|index| {
            let a = points[index];
            let b = points[(index + 1) % points.len()];
            i128::from(a[0]) * i128::from(b[1]) - i128::from(b[0]) * i128::from(a[1])
        })
        .sum()
}

fn enforce_path_budgets(paths: &[GridPath], limits: &ColorRegionLimits) -> Result<(), ImageError> {
    if paths.len() > limits.max_paths {
        return Err(ImageError::ContourBudgetExceeded);
    }
    let points = paths.iter().try_fold(0usize, |sum, path| {
        sum.checked_add(path.points.len())
            .ok_or(ImageError::CommandBudgetExceeded)
    })?;
    if points > limits.max_points {
        return Err(ImageError::CommandBudgetExceeded);
    }
    Ok(())
}

fn shared_boundary_length(
    region: &[Vec<Edge>],
    unique: &BTreeSet<Edge>,
    physical: [f64; 2],
    width: u32,
    height: u32,
    cancel: &dyn ImageCancellation,
    work: &mut WorkBudget,
) -> Result<f64, ImageError> {
    let sx = physical[0] / f64::from(width);
    let sy = physical[1] / f64::from(height);
    let length = |(a, b): Edge| if a[0] == b[0] { sy } else { sx };
    let mut total = 0.0;
    let mut count = 0usize;
    for edge in region.iter().flatten().copied() {
        if count.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        count += 1;
        work.consume(1)?;
        total += length(edge);
    }
    let mut union = 0.0;
    for edge in unique.iter().copied() {
        if count.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        count += 1;
        work.consume(1)?;
        union += length(edge);
    }
    Ok((total - union).max(0.0))
}

fn physical_paths(
    paths: Vec<GridPath>,
    physical: [f64; 2],
    width: u32,
    height: u32,
    cancel: &dyn ImageCancellation,
    work: &mut WorkBudget,
) -> Result<Vec<ColorRegionPath>, ImageError> {
    let sx = physical[0] / f64::from(width);
    let sy = physical[1] / f64::from(height);
    let mut output = Vec::with_capacity(paths.len());
    for (index, path) in paths.into_iter().enumerate() {
        if index.is_multiple_of(256) {
            cancel.checkpoint()?;
        }
        let mut points_mm = Vec::with_capacity(path.points.len());
        for (point_index, point) in path.points.into_iter().enumerate() {
            if point_index.is_multiple_of(CHECK_INTERVAL) {
                cancel.checkpoint()?;
            }
            work.consume(1)?;
            points_mm.push([f64::from(point[0]) * sx, f64::from(point[1]) * sy]);
        }
        if points_mm.iter().flatten().any(|value| !value.is_finite()) {
            return Err(ImageError::InvalidPhysicalSize);
        }
        output.push(ColorRegionPath {
            points_mm,
            closed: path.closed,
            palette_index: path.palette_index,
            depth: path.depth,
        });
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn source(rows: &[&[[u8; 4]]]) -> ImageSource {
        let height = rows.len() as u32;
        let width = rows[0].len() as u32;
        let rgba = rows
            .iter()
            .flat_map(|row| row.iter().flat_map(|pixel| pixel.iter().copied()))
            .collect();
        ImageSource::new(width, height, Arc::new(rgba), [width as f64, height as f64]).unwrap()
    }

    fn settings(
        output: ColorOutput,
        colors: Vec<[u8; 3]>,
        included: Vec<bool>,
    ) -> ColorRegionSettings {
        ColorRegionSettings {
            palette: ReviewedPalette {
                colors,
                included,
                alpha_cutoff: 1,
            },
            output,
        }
    }

    fn area2(path: &ColorRegionPath) -> f64 {
        (0..path.points_mm.len())
            .map(|index| {
                let a = path.points_mm[index];
                let b = path.points_mm[(index + 1) % path.points_mm.len()];
                a[0] * b[1] - b[0] * a[1]
            })
            .sum()
    }

    #[test]
    fn palette_is_weighted_deterministic_and_ties_to_even() {
        let black = [0, 0, 0, 255];
        let white = [255, 255, 255, 255];
        let image = source(&[&[black, black, white], &[black, white, white]]);
        let a = suggest_color_palette(
            &image,
            2,
            1,
            &Default::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        let b = suggest_color_palette(
            &image,
            2,
            1,
            &Default::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!(a, vec![[0, 0, 0], [255, 255, 255]]);
        assert_eq!(a, b);
        assert_eq!(round_ratio_ties_even(2, 4), 0);
        assert_eq!(round_ratio_ties_even(6, 4), 2);
    }

    #[test]
    fn fill_regions_preserve_checkerboard_diagonal_components() {
        let r = [255, 0, 0, 255];
        let b = [0, 0, 255, 255];
        let image = source(&[&[r, b], &[b, r]]);
        let result = trace_color_regions(
            &image,
            &settings(
                ColorOutput::FillRegions,
                vec![[255, 0, 0], [0, 0, 255]],
                vec![true, true],
            ),
            &Default::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!(
            result
                .paths
                .iter()
                .filter(|p| p.palette_index == Some(0))
                .count(),
            2
        );
        assert_eq!(
            result
                .paths
                .iter()
                .filter(|p| p.palette_index == Some(1))
                .count(),
            2
        );
        assert!(result.paths.iter().all(|path| path.closed));
    }

    #[test]
    fn holes_and_islands_have_stable_depths() {
        let k = [0, 0, 0, 255];
        let w = [255, 255, 255, 255];
        let image = source(&[
            &[k, k, k, k, k],
            &[k, w, w, w, k],
            &[k, w, k, w, k],
            &[k, w, w, w, k],
            &[k, k, k, k, k],
        ]);
        let result = trace_color_regions(
            &image,
            &settings(
                ColorOutput::FillRegions,
                vec![[0, 0, 0], [255, 255, 255]],
                vec![true, false],
            ),
            &Default::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        let mut depths = result.paths.iter().map(|p| p.depth).collect::<Vec<_>>();
        depths.sort_unstable();
        assert_eq!(depths, vec![0, 1, 2]);
        assert!(result.paths.iter().all(|path| {
            (path.depth.is_multiple_of(2) && area2(path) > 0.0)
                || (!path.depth.is_multiple_of(2) && area2(path) < 0.0)
        }));
        let filled_area = result
            .paths
            .iter()
            .map(|path| {
                area2(path).abs()
                    * 0.5
                    * if path.depth.is_multiple_of(2) {
                        1.0
                    } else {
                        -1.0
                    }
            })
            .sum::<f64>();
        assert_eq!(filled_area, 17.0);
    }

    #[test]
    fn shared_outline_uses_each_canonical_edge_once() {
        let r = [255, 0, 0, 255];
        let b = [0, 0, 255, 255];
        let image = source(&[&[r, b]]);
        let result = trace_color_regions(
            &image,
            &settings(
                ColorOutput::UniqueSharedOutlines,
                vec![[255, 0, 0], [0, 0, 255]],
                vec![true, true],
            ),
            &Default::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        let edge_count = result
            .paths
            .iter()
            .map(|path| path.points_mm.len() - usize::from(!path.closed))
            .sum::<usize>();
        assert_eq!(edge_count, 7);
        assert_eq!(result.shared_boundary_mm, 1.0);
        assert_eq!(result.adjacent_palette_pairs, vec![[0, 1]]);
        assert_eq!(result.output, ColorOutput::UniqueSharedOutlines);
        assert_eq!(
            result.reviewed_palette.colors,
            vec![[255, 0, 0], [0, 0, 255]]
        );
        assert_eq!(result.reviewed_palette.included, vec![true, true]);
        assert_eq!(result.reviewed_palette.alpha_cutoff, 1);
    }

    #[test]
    fn alpha_exclusion_and_palette_exclusion_are_distinct() {
        let r = [255, 0, 0, 255];
        let transparent = [0, 0, 0, 0];
        let b = [0, 0, 255, 255];
        let image = source(&[&[r, transparent, b]]);
        let result = trace_color_regions(
            &image,
            &settings(
                ColorOutput::FillRegions,
                vec![[255, 0, 0], [0, 0, 255]],
                vec![true, false],
            ),
            &Default::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!(result.excluded_pixels, 1);
        assert_eq!(result.paths.len(), 1);
        assert!(result.adjacent_palette_pairs.is_empty());
    }

    #[test]
    fn transparent_and_excluded_border_neighbours_never_index_outside_labels() {
        let r = [255, 0, 0, 255];
        let b = [0, 0, 255, 255];
        let transparent = [0, 0, 0, 0];
        let image = source(&[
            &[transparent, b, transparent],
            &[b, r, b],
            &[transparent, b, transparent],
        ]);
        let result = trace_color_regions(
            &image,
            &settings(
                ColorOutput::FillRegions,
                vec![[255, 0, 0], [0, 0, 255]],
                vec![true, false],
            ),
            &Default::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!(result.paths.len(), 1);
        assert_eq!(result.excluded_pixels, 4);
        assert!(result.adjacent_palette_pairs.is_empty());
    }

    #[test]
    fn adjacency_is_sorted_unique_and_ignores_diagonal_contact() {
        let r = [255, 0, 0, 255];
        let g = [0, 255, 0, 255];
        let b = [0, 0, 255, 255];
        let transparent = [0, 0, 0, 0];
        let image = source(&[&[r, b, g], &[transparent, r, transparent]]);
        let result = trace_color_regions(
            &image,
            &settings(
                ColorOutput::FillRegions,
                vec![[255, 0, 0], [0, 255, 0], [0, 0, 255]],
                vec![true, true, true],
            ),
            &Default::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!(result.adjacent_palette_pairs, vec![[0, 2], [1, 2]]);
    }

    #[test]
    fn palette_distance_ties_keep_first_reviewed_color() {
        assert_eq!(nearest_color([128, 0, 0], &[[0, 0, 0], [255, 0, 0]]), 1);
        assert_eq!(nearest_color([127, 0, 0], &[[0, 0, 0], [254, 0, 0]]), 0);
    }

    #[test]
    fn strict_settings_reject_unknown_fields_and_duplicate_palette_entries() {
        let json = r#"{
            "palette":{"colors":[[0,0,0]],"included":[true],"alpha_cutoff":1},
            "output":"fill_regions","future":true
        }"#;
        assert!(serde_json::from_str::<ColorRegionSettings>(json).is_err());

        let pixel = [0, 0, 0, 255];
        let image = source(&[&[pixel]]);
        let duplicate = settings(
            ColorOutput::FillRegions,
            vec![[0, 0, 0], [0, 0, 0]],
            vec![true, true],
        );
        assert_eq!(
            trace_color_regions(
                &image,
                &duplicate,
                &Default::default(),
                &CancellationToken::default()
            ),
            Err(ImageError::InvalidSettings(
                "invalid reviewed color palette"
            ))
        );
    }

    #[test]
    fn palette_suggestion_has_an_explicit_unique_color_budget() {
        let image = source(&[&[[0, 0, 0, 255], [1, 0, 0, 255]]]);
        let limits = ColorRegionLimits {
            max_unique_colors: 1,
            ..Default::default()
        };
        assert_eq!(
            suggest_color_palette(&image, 1, 1, &limits, &CancellationToken::default()),
            Err(ImageError::ShapeBudgetExceeded)
        );
    }

    #[test]
    fn cancelled_and_budgets_fail_without_result() {
        let pixel = [0, 0, 0, 255];
        let image = source(&[&[pixel, pixel]]);
        let cancel = CancellationToken::default();
        cancel.cancel();
        assert_eq!(
            trace_color_regions(
                &image,
                &settings(ColorOutput::FillRegions, vec![[0, 0, 0]], vec![true]),
                &Default::default(),
                &cancel
            ),
            Err(ImageError::Cancelled)
        );
        let limits = ColorRegionLimits {
            max_pixels: 1,
            ..Default::default()
        };
        assert_eq!(
            trace_color_regions(
                &image,
                &settings(ColorOutput::FillRegions, vec![[0, 0, 0]], vec![true]),
                &limits,
                &CancellationToken::default()
            ),
            Err(ImageError::PixelBudgetExceeded)
        );
        let limits = ColorRegionLimits {
            max_edges: 1,
            ..Default::default()
        };
        assert_eq!(
            trace_color_regions(
                &image,
                &settings(ColorOutput::FillRegions, vec![[0, 0, 0]], vec![true]),
                &limits,
                &CancellationToken::default()
            ),
            Err(ImageError::EdgeBudgetExceeded)
        );
        let limits = ColorRegionLimits {
            max_points: 3,
            ..Default::default()
        };
        assert_eq!(
            trace_color_regions(
                &source(&[&[pixel]]),
                &settings(ColorOutput::FillRegions, vec![[0, 0, 0]], vec![true]),
                &limits,
                &CancellationToken::default()
            ),
            Err(ImageError::CommandBudgetExceeded)
        );
        let limits = ColorRegionLimits {
            max_work_units: 1,
            ..Default::default()
        };
        assert_eq!(
            trace_color_regions(
                &source(&[&[pixel]]),
                &settings(ColorOutput::FillRegions, vec![[0, 0, 0]], vec![true]),
                &limits,
                &CancellationToken::default()
            ),
            Err(ImageError::CommandBudgetExceeded)
        );
    }

    #[test]
    fn cancellation_interrupts_containment_work_after_it_started() {
        let ring = (0..500_000)
            .map(|index| [index as u32, (index & 1) as u32])
            .collect::<Vec<_>>();
        let cancel = CancellationToken::default();
        let mut work = WorkBudget::new(u64::MAX);
        // Cancel after real containment work, without relying on scheduler speed.
        work.cancel_after_work = Some((1, cancel.clone()));
        let result = point_in_ring([1, 1], &ring, &cancel, &mut work);
        assert_eq!(result, Err(ImageError::Cancelled));
        assert_eq!(work.used, CHECK_INTERVAL as u64);
    }

    #[test]
    fn source_arc_and_output_are_repeatable() {
        let pixel = [12, 34, 56, 255];
        let image = source(&[&[pixel]]);
        let cfg = settings(ColorOutput::FillRegions, vec![[12, 34, 56]], vec![true]);
        let a = trace_color_regions(
            &image,
            &cfg,
            &Default::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        let b = trace_color_regions(
            &image,
            &cfg,
            &Default::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert!(Arc::ptr_eq(&a.source.rgba, &image.rgba));
        assert_eq!(a, b);
    }
}
