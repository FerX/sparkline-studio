//! Bounded Lee thinning and exact pixel-graph extraction for centerline tracing.
//!
//! This is intentionally independent from VTracer: centerlines are open graph
//! paths, not closed outline regions. The thinning order and local predicates
//! match the 2-D path through scikit-image 0.26's Lee implementation used by
//! the legacy application.

#[cfg(test)]
use super::CancellationToken;
use super::{ImageCancellation, ImageError, ImageSource};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const CHECK_INTERVAL: usize = 4_096;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CenterlineSettings {
    pub threshold: u8,
    pub max_pixels: u64,
    pub max_paths: usize,
    pub max_points: usize,
}

impl Default for CenterlineSettings {
    fn default() -> Self {
        Self {
            threshold: 128,
            max_pixels: 4_000_000,
            max_paths: 100_000,
            max_points: 16_000_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CenterlinePath {
    pub points_mm: Vec<[f64; 2]>,
    pub closed: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CenterlineMetrics {
    pub components: usize,
    pub cycles: usize,
    pub edges: usize,
    pub endpoints: usize,
    pub junctions: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CenterlineResult {
    pub paths: Vec<CenterlinePath>,
    pub isolated_mm: Vec<[f64; 2]>,
    pub metrics: CenterlineMetrics,
    pub source: ImageSource,
}

pub fn trace_centerline(
    source: &ImageSource,
    settings: &CenterlineSettings,
    cancel: &dyn ImageCancellation,
) -> Result<CenterlineResult, ImageError> {
    let (width, height) = validate(source, settings)?;
    cancel.checkpoint()?;
    let mask = threshold_mask(source, settings.threshold, cancel)?;
    let expected_topology = raster_topology(&mask, width, height, cancel)?;
    let thin = lee_thin(&mask, width, height, cancel)?;
    if raster_topology(&thin, width, height, cancel)? != expected_topology {
        return centerline_error("Lee thinning changed raster topology");
    }
    let graph = extract_graph(&thin, &mask, width, height, settings, cancel)?;
    if (graph.metrics.components, graph.metrics.cycles) != expected_topology {
        return centerline_error("centerline graph topology differs from the source mask");
    }

    let sx = source.physical_mm[0] / width as f64;
    let sy = source.physical_mm[1] / height as f64;
    // ImageSource, VTracer paths and the standalone canvas all share a
    // top-left, y-down local frame. Pose maps that local frame into the page;
    // flipping here would mirror centerlines relative to their source image.
    let map = |point: [f64; 2]| [point[0] * sx, point[1] * sy];
    let paths = graph
        .paths
        .into_iter()
        .map(|path| CenterlinePath {
            points_mm: path.points.into_iter().map(map).collect(),
            closed: path.closed,
        })
        .collect();
    let isolated_mm = graph.isolated.into_iter().map(map).collect();
    Ok(CenterlineResult {
        paths,
        isolated_mm,
        metrics: graph.metrics,
        source: source.clone(),
    })
}

fn validate(
    source: &ImageSource,
    settings: &CenterlineSettings,
) -> Result<(usize, usize), ImageError> {
    let pixels = u64::from(source.width)
        .checked_mul(u64::from(source.height))
        .ok_or(ImageError::InvalidDimensions)?;
    let expected = usize::try_from(pixels)
        .ok()
        .and_then(|count| count.checked_mul(4))
        .ok_or(ImageError::InvalidDimensions)?;
    if source.width == 0 || source.height == 0 || source.rgba.len() != expected {
        return Err(ImageError::InvalidDimensions);
    }
    if !source.physical_mm.into_iter().all(f64::is_finite)
        || source.physical_mm.into_iter().any(|value| value <= 0.0)
    {
        return Err(ImageError::InvalidPhysicalSize);
    }
    if settings.max_pixels == 0 || settings.max_paths == 0 || settings.max_points == 0 {
        return Err(ImageError::InvalidSettings(
            "centerline budgets must be positive",
        ));
    }
    if pixels > settings.max_pixels {
        return Err(ImageError::PixelBudgetExceeded);
    }
    Ok((source.width as usize, source.height as usize))
}

fn threshold_mask(
    source: &ImageSource,
    threshold: u8,
    cancel: &dyn ImageCancellation,
) -> Result<Vec<bool>, ImageError> {
    let mut mask = Vec::with_capacity(source.rgba.len() / 4);
    for (index, rgba) in source.rgba.chunks_exact(4).enumerate() {
        if index.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        // The editor normally supplies an opaque tone-processed source. Keep
        // alpha behavior safe for direct callers by compositing onto white.
        let alpha = u32::from(rgba[3]);
        let luminance = (2126 * u32::from(rgba[0])
            + 7152 * u32::from(rgba[1])
            + 722 * u32::from(rgba[2])
            + 5_000)
            / 10_000;
        let composite = (luminance * alpha + 255 * (255 - alpha) + 127) / 255;
        mask.push(composite <= u32::from(threshold));
    }
    Ok(mask)
}

fn lee_thin(
    source: &[bool],
    width: usize,
    height: usize,
    cancel: &dyn ImageCancellation,
) -> Result<Vec<bool>, ImageError> {
    let padded_width = width.checked_add(2).ok_or(ImageError::InvalidDimensions)?;
    let padded_height = height.checked_add(2).ok_or(ImageError::InvalidDimensions)?;
    let padded_len = padded_width
        .checked_mul(padded_height)
        .ok_or(ImageError::InvalidDimensions)?;
    let mut image = vec![false; padded_len];
    for y in 0..height {
        let from = y * width;
        let to = (y + 1) * width;
        let target = (y + 1) * padded_width + 1;
        image[target..target + width].copy_from_slice(&source[from..to]);
    }

    // scikit-image's 2-D Lee path checks the four borders in this order:
    // north, south, east, west. Candidate discovery is parallel per border,
    // followed by sequential rechecking against the mutated image.
    const BORDERS: [(isize, isize); 4] = [(-1, 0), (1, 0), (0, 1), (0, -1)];
    let initial_foreground = source.iter().filter(|&&pixel| pixel).count();
    let mut changing_sweeps = 0usize;
    loop {
        cancel.checkpoint()?;
        let mut changed = false;
        for (dy, dx) in BORDERS {
            let mut candidates = Vec::new();
            for y in 1..=height {
                if y & 63 == 0 {
                    cancel.checkpoint()?;
                }
                for x in 1..=width {
                    let index = y * padded_width + x;
                    if !image[index]
                        || image[((y as isize + dy) as usize) * padded_width
                            + (x as isize + dx) as usize]
                    {
                        continue;
                    }
                    let neighborhood = neighborhood_bits(&image, padded_width, x, y);
                    if !is_endpoint(neighborhood)
                        && euler_invariant(neighborhood)
                        && simple_foreground(neighborhood)
                    {
                        candidates.push(index);
                    }
                }
            }
            for (candidate_index, index) in candidates.into_iter().enumerate() {
                if candidate_index.is_multiple_of(CHECK_INTERVAL) {
                    cancel.checkpoint()?;
                }
                if !image[index] {
                    continue;
                }
                let y = index / padded_width;
                let x = index % padded_width;
                let neighborhood = neighborhood_bits(&image, padded_width, x, y);
                if simple_foreground(neighborhood) {
                    image[index] = false;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
        changing_sweeps = changing_sweeps
            .checked_add(1)
            .ok_or(ImageError::InvalidDimensions)?;
        if changing_sweeps > initial_foreground {
            return centerline_error("Lee thinning did not make bounded progress");
        }
    }

    let mut result = vec![false; width * height];
    for y in 0..height {
        let source_start = (y + 1) * padded_width + 1;
        result[y * width..(y + 1) * width]
            .copy_from_slice(&image[source_start..source_start + width]);
    }
    Ok(result)
}

// Bit order follows the middle plane of scikit-image's 3-D neighborhood:
// NW, W, SW, N, S, NE, E, SE. The unusual order is retained so the
// generated Lee Euler table below is directly auditable against the pinned
// implementation.
fn neighborhood_bits(image: &[bool], stride: usize, x: usize, y: usize) -> u8 {
    let positions = [
        (y - 1, x - 1),
        (y, x - 1),
        (y + 1, x - 1),
        (y - 1, x),
        (y + 1, x),
        (y - 1, x + 1),
        (y, x + 1),
        (y + 1, x + 1),
    ];
    positions
        .into_iter()
        .enumerate()
        .fold(0, |bits, (bit, (row, column))| {
            bits | (u8::from(image[row * stride + column]) << bit)
        })
}

fn is_endpoint(neighborhood: u8) -> bool {
    neighborhood.count_ones() == 1
}

fn simple_foreground(neighborhood: u8) -> bool {
    if neighborhood == 0 {
        return false;
    }
    let coords: [(i32, i32); 8] = [
        (-1, -1),
        (0, -1),
        (1, -1),
        (-1, 0),
        (1, 0),
        (-1, 1),
        (0, 1),
        (1, 1),
    ];
    let first = neighborhood.trailing_zeros() as usize;
    let mut seen = 1u8 << first;
    let mut queue = VecDeque::from([first]);
    while let Some(current) = queue.pop_front() {
        let (cy, cx) = coords[current];
        for (next, &(ny, nx)) in coords.iter().enumerate() {
            let bit = 1u8 << next;
            if neighborhood & bit != 0
                && seen & bit == 0
                && (cy - ny).abs() <= 1
                && (cx - nx).abs() <= 1
            {
                seen |= bit;
                queue.push_back(next);
            }
        }
    }
    seen == neighborhood
}

fn euler_invariant(neighborhood: u8) -> bool {
    // Generated from column delta-G26 of Lee et al. through the exact eight
    // octants used by scikit-image 0.26. Only odd LUT entries can contribute.
    const ALLOWED: [u8; 116] = [
        1, 2, 3, 4, 6, 7, 8, 9, 10, 11, 14, 15, 16, 18, 19, 20, 22, 23, 26, 27, 30, 31, 32, 40, 41,
        42, 43, 46, 47, 58, 59, 62, 63, 64, 72, 73, 74, 75, 78, 79, 80, 82, 83, 84, 86, 87, 88, 89,
        92, 93, 96, 104, 105, 106, 107, 110, 111, 112, 114, 115, 116, 118, 119, 120, 121, 124, 125,
        128, 144, 146, 147, 148, 150, 151, 154, 155, 158, 159, 186, 187, 190, 191, 192, 200, 201,
        202, 203, 206, 207, 208, 210, 211, 212, 214, 215, 216, 217, 220, 221, 224, 232, 233, 234,
        235, 238, 239, 240, 242, 243, 244, 246, 247, 248, 249, 252, 253,
    ];
    ALLOWED.binary_search(&neighborhood).is_ok()
}

#[derive(Debug)]
struct PixelPath {
    points: Vec<[f64; 2]>,
    closed: bool,
}

#[derive(Debug)]
struct PixelGraph {
    paths: Vec<PixelPath>,
    isolated: Vec<[f64; 2]>,
    metrics: CenterlineMetrics,
}

fn extract_graph(
    skeleton: &[bool],
    ink: &[bool],
    width: usize,
    height: usize,
    settings: &CenterlineSettings,
    cancel: &dyn ImageCancellation,
) -> Result<PixelGraph, ImageError> {
    let mut points = Vec::new();
    for (index, &present) in skeleton.iter().enumerate() {
        if index.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        if present {
            points.push(index);
        }
    }
    let mut parent: Vec<usize> = (0..skeleton.len()).collect();
    for (operation, &index) in points.iter().enumerate() {
        if operation.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        let y = index / width;
        let x = index % width;
        if x + 1 < width
            && y + 1 < height
            && skeleton[index + 1]
            && skeleton[index + width]
            && skeleton[index + width + 1]
        {
            union_min(&mut parent, index, index + 1);
            union_min(&mut parent, index, index + width);
            union_min(&mut parent, index, index + width + 1);
        }
    }

    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (operation, &index) in points.iter().enumerate() {
        if operation.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        let root = find_root(&mut parent, index);
        groups.entry(root).or_default().push(index);
    }
    let roots: Vec<usize> = groups.keys().copied().collect();
    let root_to_vertex: BTreeMap<usize, usize> = roots
        .iter()
        .enumerate()
        .map(|(vertex, &root)| (root, vertex))
        .collect();
    let mut positions = Vec::with_capacity(groups.len());
    for members in groups.values() {
        let mut x_sum = 0.0;
        let mut y_sum = 0.0;
        for &index in members {
            x_sum += (index % width) as f64 + 0.5;
            y_sum += (index / width) as f64 + 0.5;
        }
        positions.push([x_sum / members.len() as f64, y_sum / members.len() as f64]);
    }
    let mut adjacency = vec![BTreeSet::new(); groups.len()];
    let mut edges = BTreeSet::new();
    for (operation, &index) in points.iter().enumerate() {
        if operation.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        let y = index / width;
        let x = index % width;
        for (dy, dx) in [(0isize, 1isize), (1, 0), (1, 1), (1, -1)] {
            let ny = y as isize + dy;
            let nx = x as isize + dx;
            if ny < 0 || nx < 0 || ny >= height as isize || nx >= width as isize {
                continue;
            }
            let next = ny as usize * width + nx as usize;
            if !skeleton[next] {
                continue;
            }
            if dx != 0
                && dy != 0
                && (skeleton[y * width + nx as usize] || skeleton[ny as usize * width + x])
            {
                continue;
            }
            let a_root = find_root(&mut parent, index);
            let b_root = find_root(&mut parent, next);
            if a_root == b_root {
                continue;
            }
            let a = root_to_vertex[&a_root];
            let b = root_to_vertex[&b_root];
            let edge = ordered_edge(a, b);
            edges.insert(edge);
            adjacency[a].insert(b);
            adjacency[b].insert(a);
        }
    }

    let mut used = BTreeSet::new();
    let mut raw_paths = Vec::new();
    for vertex in 0..adjacency.len() {
        if adjacency[vertex].len() == 2 {
            continue;
        }
        for &neighbor in &adjacency[vertex] {
            if !used.contains(&ordered_edge(vertex, neighbor)) {
                raw_paths.push(walk(vertex, neighbor, &adjacency, &mut used, cancel)?);
            }
        }
    }
    for vertex in 0..adjacency.len() {
        for &neighbor in &adjacency[vertex] {
            if !used.contains(&ordered_edge(vertex, neighbor)) {
                raw_paths.push(walk(vertex, neighbor, &adjacency, &mut used, cancel)?);
            }
        }
    }
    if used != edges {
        return centerline_error("centerline edge coverage is incomplete or duplicated");
    }

    let mut total_points = 0usize;
    let mut paths = Vec::with_capacity(raw_paths.len());
    for mut vertices in raw_paths {
        cancel.checkpoint()?;
        let closed = vertices.first() == vertices.last();
        if closed {
            vertices.pop();
            canonicalize_loop(&mut vertices, &positions);
        } else {
            canonicalize_open(&mut vertices, &positions);
        }
        if vertices.len() < if closed { 3 } else { 2 } {
            return centerline_error("centerline contains an incomplete path");
        }
        total_points = total_points
            .checked_add(vertices.len())
            .ok_or(ImageError::CommandBudgetExceeded)?;
        if total_points > settings.max_points {
            return Err(ImageError::CommandBudgetExceeded);
        }
        let route: Vec<[f64; 2]> = vertices.iter().map(|&vertex| positions[vertex]).collect();
        validate_route_coverage(&route, closed, ink, width, height, cancel)?;
        paths.push(PixelPath {
            points: route,
            closed,
        });
    }
    paths.sort_by(|a, b| {
        a.closed
            .cmp(&b.closed)
            .then_with(|| compare_points(&a.points, &b.points))
    });
    let mut isolated = Vec::new();
    for (vertex, neighbors) in adjacency.iter().enumerate() {
        if neighbors.is_empty() {
            isolated.push(positions[vertex]);
        }
    }
    isolated.sort_by(point_cmp);
    total_points = total_points
        .checked_add(isolated.len())
        .ok_or(ImageError::CommandBudgetExceeded)?;
    if total_points > settings.max_points {
        return Err(ImageError::CommandBudgetExceeded);
    }
    if paths.len() > settings.max_paths {
        return Err(ImageError::ShapeBudgetExceeded);
    }
    for &point in &isolated {
        if !point_covered(point, ink, width, height) {
            return centerline_error("isolated centerline mark leaves source ink");
        }
    }

    let components = graph_components(&adjacency, cancel)?;
    let cycles = edges
        .len()
        .checked_add(components)
        .and_then(|value| value.checked_sub(adjacency.len()))
        .ok_or_else(|| ImageError::Vectorizer("invalid centerline cycle rank".into()))?;
    Ok(PixelGraph {
        paths,
        isolated,
        metrics: CenterlineMetrics {
            components,
            cycles,
            edges: edges.len(),
            endpoints: adjacency
                .iter()
                .filter(|neighbors| neighbors.len() == 1)
                .count(),
            junctions: adjacency
                .iter()
                .filter(|neighbors| neighbors.len() > 2)
                .count(),
        },
    })
}

fn find_root(parent: &mut [usize], mut item: usize) -> usize {
    let mut root = item;
    while parent[root] != root {
        root = parent[root];
    }
    while parent[item] != item {
        let next = parent[item];
        parent[item] = root;
        item = next;
    }
    root
}

fn union_min(parent: &mut [usize], first: usize, second: usize) {
    let a = find_root(parent, first);
    let b = find_root(parent, second);
    if a != b {
        let root = a.min(b);
        parent[a] = root;
        parent[b] = root;
    }
}

fn ordered_edge(a: usize, b: usize) -> (usize, usize) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

fn walk(
    start: usize,
    next: usize,
    adjacency: &[BTreeSet<usize>],
    used: &mut BTreeSet<(usize, usize)>,
    cancel: &dyn ImageCancellation,
) -> Result<Vec<usize>, ImageError> {
    let mut route = vec![start];
    let mut previous = start;
    let mut current = next;
    used.insert(ordered_edge(start, next));
    loop {
        if route.len().is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        route.push(current);
        if adjacency[current].len() != 2 {
            break;
        }
        let candidate = *adjacency[current]
            .iter()
            .find(|&&vertex| vertex != previous)
            .ok_or_else(|| ImageError::Vectorizer("malformed degree-two vertex".into()))?;
        let edge = ordered_edge(current, candidate);
        if used.contains(&edge) {
            break;
        }
        used.insert(edge);
        previous = current;
        current = candidate;
    }
    Ok(route)
}

fn canonicalize_open(vertices: &mut [usize], positions: &[[f64; 2]]) {
    let reverse = vertices
        .iter()
        .rev()
        .map(|&vertex| positions[vertex])
        .collect::<Vec<_>>();
    let forward = vertices
        .iter()
        .map(|&vertex| positions[vertex])
        .collect::<Vec<_>>();
    if compare_points(&reverse, &forward).is_lt() {
        vertices.reverse();
    }
}

fn canonicalize_loop(vertices: &mut Vec<usize>, positions: &[[f64; 2]]) {
    let minimum = vertices
        .iter()
        .enumerate()
        .min_by(|(_, &a), (_, &b)| point_cmp(&positions[a], &positions[b]))
        .map(|(index, _)| index)
        .unwrap_or(0);
    vertices.rotate_left(minimum);
    let mut reverse = vec![vertices[0]];
    reverse.extend(vertices[1..].iter().rev().copied());
    let forward_points = vertices.iter().map(|&v| positions[v]).collect::<Vec<_>>();
    let reverse_points = reverse.iter().map(|&v| positions[v]).collect::<Vec<_>>();
    if compare_points(&reverse_points, &forward_points).is_lt() {
        *vertices = reverse;
    }
}

fn compare_points(first: &[[f64; 2]], second: &[[f64; 2]]) -> std::cmp::Ordering {
    first
        .iter()
        .zip(second)
        .find_map(|(a, b)| {
            let ordering = point_cmp(a, b);
            (ordering != std::cmp::Ordering::Equal).then_some(ordering)
        })
        .unwrap_or_else(|| first.len().cmp(&second.len()))
}

fn point_cmp(a: &[f64; 2], b: &[f64; 2]) -> std::cmp::Ordering {
    a[0].total_cmp(&b[0]).then_with(|| a[1].total_cmp(&b[1]))
}

fn graph_components(
    adjacency: &[BTreeSet<usize>],
    cancel: &dyn ImageCancellation,
) -> Result<usize, ImageError> {
    let mut seen = vec![false; adjacency.len()];
    let mut components = 0usize;
    for start in 0..adjacency.len() {
        if seen[start] {
            continue;
        }
        components += 1;
        let mut stack = vec![start];
        while let Some(vertex) = stack.pop() {
            if stack.len().is_multiple_of(CHECK_INTERVAL) {
                cancel.checkpoint()?;
            }
            if std::mem::replace(&mut seen[vertex], true) {
                continue;
            }
            stack.extend(
                adjacency[vertex]
                    .iter()
                    .copied()
                    .filter(|&next| !seen[next]),
            );
        }
    }
    Ok(components)
}

fn raster_topology(
    mask: &[bool],
    width: usize,
    height: usize,
    cancel: &dyn ImageCancellation,
) -> Result<(usize, usize), ImageError> {
    let foreground = component_count(mask, width, height, true, true, cancel)?;
    let padded_width = width + 2;
    let padded_height = height + 2;
    let mut background = vec![true; padded_width * padded_height];
    for y in 0..height {
        for x in 0..width {
            background[(y + 1) * padded_width + x + 1] = !mask[y * width + x];
        }
    }
    let background_components = component_count(
        &background,
        padded_width,
        padded_height,
        true,
        false,
        cancel,
    )?;
    Ok((foreground, background_components.saturating_sub(1)))
}

fn component_count(
    values: &[bool],
    width: usize,
    height: usize,
    target: bool,
    diagonal: bool,
    cancel: &dyn ImageCancellation,
) -> Result<usize, ImageError> {
    let mut seen = vec![false; values.len()];
    let mut count = 0usize;
    let directions: &[(isize, isize)] = if diagonal {
        &[
            (-1, -1),
            (-1, 0),
            (-1, 1),
            (0, -1),
            (0, 1),
            (1, -1),
            (1, 0),
            (1, 1),
        ]
    } else {
        &[(-1, 0), (0, -1), (0, 1), (1, 0)]
    };
    for start in 0..values.len() {
        if seen[start] || values[start] != target {
            continue;
        }
        count += 1;
        let mut queue = VecDeque::from([start]);
        while let Some(index) = queue.pop_front() {
            if index.is_multiple_of(CHECK_INTERVAL) {
                cancel.checkpoint()?;
            }
            if seen[index] {
                continue;
            }
            seen[index] = true;
            let y = index / width;
            let x = index % width;
            for &(dy, dx) in directions {
                let ny = y as isize + dy;
                let nx = x as isize + dx;
                if ny >= 0 && nx >= 0 && ny < height as isize && nx < width as isize {
                    let next = ny as usize * width + nx as usize;
                    if !seen[next] && values[next] == target {
                        queue.push_back(next);
                    }
                }
            }
        }
    }
    Ok(count)
}

fn validate_route_coverage(
    points: &[[f64; 2]],
    closed: bool,
    ink: &[bool],
    width: usize,
    height: usize,
    cancel: &dyn ImageCancellation,
) -> Result<(), ImageError> {
    let segments = points.len() - usize::from(!closed);
    for index in 0..segments {
        if index.is_multiple_of(CHECK_INTERVAL) {
            cancel.checkpoint()?;
        }
        let a = points[index];
        let b = points[(index + 1) % points.len()];
        if !segment_covered(a, b, ink, width, height) {
            return centerline_error("centerline route leaves source ink");
        }
    }
    Ok(())
}

fn segment_covered(a: [f64; 2], b: [f64; 2], ink: &[bool], width: usize, height: usize) -> bool {
    let mut cuts = vec![0.0, 1.0];
    for axis in 0..2 {
        let delta = b[axis] - a[axis];
        if delta == 0.0 {
            continue;
        }
        let low = a[axis].min(b[axis]).floor() as i64 + 1;
        let high = a[axis].max(b[axis]).ceil() as i64;
        for boundary in low..high {
            let t = (boundary as f64 - a[axis]) / delta;
            if t > 0.0 && t < 1.0 {
                cuts.push(t);
            }
        }
    }
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| (*a - *b).abs() <= f64::EPSILON);
    for &t in &cuts {
        let point = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
        if !point_covered(point, ink, width, height) {
            return false;
        }
    }
    cuts.windows(2).all(|pair| {
        let t = (pair[0] + pair[1]) * 0.5;
        point_covered(
            [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t],
            ink,
            width,
            height,
        )
    })
}

fn point_covered(point: [f64; 2], ink: &[bool], width: usize, height: usize) -> bool {
    let mut xs = vec![point[0].floor() as isize];
    let mut ys = vec![point[1].floor() as isize];
    if point[0].fract().abs() <= f64::EPSILON {
        xs.push(point[0] as isize - 1);
    }
    if point[1].fract().abs() <= f64::EPSILON {
        ys.push(point[1] as isize - 1);
    }
    xs.into_iter().any(|x| {
        ys.iter().copied().any(|y| {
            x >= 0
                && y >= 0
                && x < width as isize
                && y < height as isize
                && ink[y as usize * width + x as usize]
        })
    })
}

fn centerline_error<T>(message: &str) -> Result<T, ImageError> {
    Err(ImageError::Vectorizer(format!("centerline: {message}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn source(rows: &[&str], physical_mm: [f64; 2]) -> ImageSource {
        let height = rows.len() as u32;
        let width = rows[0].len() as u32;
        let mut rgba = Vec::new();
        for row in rows {
            assert_eq!(row.len(), width as usize);
            for pixel in row.bytes() {
                let value = if pixel == b'#' { 0 } else { 255 };
                rgba.extend_from_slice(&[value, value, value, 255]);
            }
        }
        ImageSource::new(width, height, Arc::new(rgba), physical_mm).unwrap()
    }

    fn trace(rows: &[&str]) -> CenterlineResult {
        trace_centerline(
            &source(rows, [rows[0].len() as f64, rows.len() as f64]),
            &CenterlineSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap()
    }

    #[test]
    fn one_pixel_chain_uses_pixel_centres() {
        let result = trace(&[".....", ".###.", "....."]);
        assert_eq!(result.metrics.components, 1);
        assert_eq!(result.metrics.edges, 2);
        assert_eq!(result.metrics.endpoints, 2);
        assert_eq!(result.paths.len(), 1);
        assert_eq!(
            result.paths[0].points_mm,
            vec![[1.5, 1.5], [2.5, 1.5], [3.5, 1.5]]
        );
        assert!(!result.paths[0].closed);
    }

    #[test]
    fn local_y_matches_the_standalone_image_frame() {
        let result = trace(&[".#.", "...", "..."]);
        assert_eq!(result.isolated_mm, vec![[1.5, 0.5]]);
    }

    #[test]
    fn isolated_mark_is_not_a_zero_length_path() {
        let result = trace(&["...", ".#.", "..."]);
        assert!(result.paths.is_empty());
        assert_eq!(result.isolated_mm, vec![[1.5, 1.5]]);
        assert_eq!(result.metrics.components, 1);
        assert_eq!(result.metrics.edges, 0);
    }

    #[test]
    fn ring_is_one_canonical_closed_loop() {
        let result = trace(&[".....", ".###.", ".#.#.", ".###.", "....."]);
        assert_eq!((result.metrics.components, result.metrics.cycles), (1, 1));
        assert_eq!(result.paths.len(), 1);
        assert!(result.paths[0].closed);
        assert_ne!(
            result.paths[0].points_mm.first(),
            result.paths[0].points_mm.last()
        );
    }

    #[test]
    fn lee_matches_pinned_legacy_golden_masks() {
        let token = CancellationToken::default();
        let horizontal = vec![true; 15];
        assert_eq!(
            lee_thin(&horizontal, 5, 3, &token).unwrap(),
            vec![
                false, false, false, false, false, true, true, true, true, true, false, false,
                false, false, false,
            ]
        );

        let square = vec![
            false, false, false, false, false, false, true, true, true, false, false, true, true,
            true, false, false, true, true, true, false, false, false, false, false, false,
        ];
        assert_eq!(
            lee_thin(&square, 5, 5, &token).unwrap(),
            vec![
                false, false, false, false, false, false, false, false, false, false, false, true,
                true, true, false, false, false, false, false, false, false, false, false, false,
                false,
            ]
        );
    }

    #[test]
    fn branch_paths_cover_every_edge_once() {
        // Lee's ordered deletion collapses a one-pixel-arm plus sign to a
        // two-pixel stroke. Two-pixel arms are the smallest pinned fixture
        // that retains the four-way branch in scikit-image 0.26.0.
        let result = trace(&[
            ".......", "...#...", "...#...", ".#####.", "...#...", "...#...", ".......",
        ]);
        assert_eq!(result.metrics.components, 1);
        assert_eq!(result.metrics.cycles, 0);
        assert_eq!(result.metrics.endpoints, 4);
        assert_eq!(result.metrics.junctions, 1);
        assert_eq!(result.paths.len(), 4);
        assert_eq!(
            result
                .paths
                .iter()
                .map(|path| path.points_mm.len() - 1)
                .sum::<usize>(),
            result.metrics.edges
        );
    }

    #[test]
    fn full_two_by_two_junction_is_contracted() {
        let skeleton = vec![true, true, true, true];
        let result = extract_graph(
            &skeleton,
            &skeleton,
            2,
            2,
            &CenterlineSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!(result.metrics.components, 1);
        assert_eq!(result.metrics.edges, 0);
        assert_eq!(result.isolated, vec![[1.0, 1.0]]);
    }

    #[test]
    fn transparent_black_is_background_after_white_composite() {
        let mut source = source(&["#"], [1.0, 1.0]);
        Arc::make_mut(&mut source.rgba)[3] = 0;
        let result = trace_centerline(
            &source,
            &CenterlineSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert!(result.paths.is_empty());
        assert!(result.isolated_mm.is_empty());
    }

    #[test]
    fn cancellation_and_budgets_refuse_without_partial_output() {
        let source = source(&["###", "###", "###"], [3.0, 3.0]);
        let token = CancellationToken::default();
        token.cancel();
        assert_eq!(
            trace_centerline(&source, &CenterlineSettings::default(), &token),
            Err(ImageError::Cancelled)
        );
        let settings = CenterlineSettings {
            max_pixels: 8,
            ..CenterlineSettings::default()
        };
        assert_eq!(
            trace_centerline(&source, &settings, &CancellationToken::default()),
            Err(ImageError::PixelBudgetExceeded)
        );
    }

    #[test]
    fn path_and_point_budgets_are_enforced() {
        let source = source(&["#.#.#"], [5.0, 1.0]);
        let paths = CenterlineSettings {
            max_paths: 1,
            ..CenterlineSettings::default()
        };
        // Isolated marks do not consume machining path budget.
        assert_eq!(
            trace_centerline(&source, &paths, &CancellationToken::default())
                .unwrap()
                .isolated_mm
                .len(),
            3
        );
        let points = CenterlineSettings {
            max_points: 2,
            ..CenterlineSettings::default()
        };
        assert_eq!(
            trace_centerline(&source, &points, &CancellationToken::default()),
            Err(ImageError::CommandBudgetExceeded)
        );
    }

    #[test]
    fn deterministic_across_repeated_runs() {
        let source = source(
            &[".......", ".#####.", ".#.#.#.", ".#####.", "......."],
            [7.0, 5.0],
        );
        let first = trace_centerline(
            &source,
            &CenterlineSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        let second = trace_centerline(
            &source,
            &CenterlineSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!(first, second);
    }

    #[test]
    fn diagonal_is_suppressed_when_an_orthogonal_route_exists() {
        let skeleton = vec![true, true, false, true];
        let result = extract_graph(
            &skeleton,
            &skeleton,
            2,
            2,
            &CenterlineSettings::default(),
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!(result.metrics.edges, 2);
        assert_eq!(result.metrics.cycles, 0);
    }
}
