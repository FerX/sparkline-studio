//! Pure, bounded path-editing proposals over source Bézier geometry.
mod contacts;
mod crossings;
pub mod endpoint;
#[cfg(test)]
mod endpoint_tests;

use kurbo::{
    BezPath, Line, ParamCurve, ParamCurveNearest, PathEl, PathSeg, Point, Rect, Shape, Vec2,
};
use std::sync::atomic::{AtomicBool, Ordering};

pub use crossings::{span_crossings, SpanCrossings};

const MAX_SEGMENTS: usize = 4_096;
const MAX_INTERSECTION_WORK: usize = 1_000_000;
const MAX_INTERSECTION_DEPTH: u8 = 32;

#[derive(Clone, Debug)]
pub struct PathSource {
    pub object_id: u64,
    pub path: BezPath,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SegmentLocation {
    pub subpath: usize,
    pub segment: usize,
    pub t: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Endpoint {
    Start,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BridgeEdit {
    Keep,
    Add(Point),
    RemoveNearest { point: Point, max_distance_mm: f64 },
    Clear,
}

#[derive(Clone, Debug)]
pub enum PathEditRequest {
    Join {
        sources: Vec<PathSource>,
        tolerance_mm: f64,
    },
    Split {
        source: PathSource,
        location: SegmentLocation,
        tolerance_mm: f64,
    },
    Stretch {
        source: PathSource,
        selection: Rect,
        delta: Vec2,
        tolerance_mm: f64,
    },
    Trim {
        target: PathSource,
        cutters: Vec<PathSource>,
        picked: Point,
        tolerance_mm: f64,
    },
    TrimExtend {
        target: PathSource,
        endpoint: Endpoint,
        boundary: PathSource,
        tolerance_mm: f64,
    },
    ManualBridges {
        source: PathSource,
        existing: Vec<Point>,
        edit: BridgeEdit,
        tolerance_mm: f64,
    },
}

pub fn evaluate(
    request: &PathEditRequest,
    cancel: &AtomicBool,
) -> Result<PathEditProposal, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Path edit cancelled".into());
    }
    let result = match request {
        PathEditRequest::Join {
            sources,
            tolerance_mm,
        } => join_paths(sources, *tolerance_mm),
        PathEditRequest::Split {
            source,
            location,
            tolerance_mm,
        } => split_path(source, *location, *tolerance_mm),
        PathEditRequest::Stretch {
            source,
            selection,
            delta,
            tolerance_mm,
        } => stretch_path(source, *selection, *delta, *tolerance_mm),
        PathEditRequest::Trim {
            target,
            cutters,
            picked,
            tolerance_mm,
        } => trim_span_impl(target, cutters, *picked, *tolerance_mm, cancel),
        PathEditRequest::TrimExtend {
            target,
            endpoint,
            boundary,
            tolerance_mm,
        } => trim_or_extend_impl(target, *endpoint, boundary, *tolerance_mm, cancel),
        PathEditRequest::ManualBridges {
            source,
            existing,
            edit,
            tolerance_mm,
        } => manual_bridges(source, existing, *edit, *tolerance_mm),
    }?;
    if cancel.load(Ordering::Relaxed) {
        Err("Path edit cancelled".into())
    } else {
        Ok(result)
    }
}

#[derive(Clone, Debug)]
pub struct PathEditProposal {
    pub source_ids: Vec<u64>,
    pub replacements: Vec<BezPath>,
    pub removed: Vec<BezPath>,
    pub bridge_anchors: Vec<Point>,
    pub tolerance_mm: f64,
    pub diagnostics: Vec<String>,
}

pub fn nearest_location(
    path: &BezPath,
    point: Point,
    tolerance_mm: f64,
) -> Result<SegmentLocation, String> {
    validate_tolerance(tolerance_mm)?;
    let paths = parse_path(path)?;
    paths
        .iter()
        .enumerate()
        .flat_map(|(subpath, path)| {
            path.segments
                .iter()
                .enumerate()
                .map(move |(segment, curve)| {
                    let nearest = curve.nearest(point, tolerance_mm * 0.1);
                    (subpath, segment, nearest.t, nearest.distance_sq)
                })
        })
        .min_by(|a, b| a.3.total_cmp(&b.3))
        .filter(|row| row.3.sqrt() <= tolerance_mm)
        .map(|(subpath, segment, t, _)| SegmentLocation {
            subpath,
            segment,
            t: t.clamp(1e-9, 1.0 - 1e-9),
        })
        .ok_or_else(|| "No source segment is near the selected point".into())
}

/// Return the unique source subpath near `point` without changing its geometry.
///
/// Scissors uses this identity as part of its immutable preparation cache. A
/// point that is equally close to two contours is rejected instead of choosing
/// whichever contour happens to be stored first.
pub fn nearest_scissors_subpath(
    path: &BezPath,
    point: Point,
    hit_radius_mm: f64,
) -> Result<Option<(usize, f64)>, String> {
    if !hit_radius_mm.is_finite() || hit_radius_mm <= 0.0 {
        return Err("Scissors hit radius must be finite and positive".into());
    }
    if !point.x.is_finite() || !point.y.is_finite() {
        return Err("Scissors hit position must be finite".into());
    }
    require_finite_scissors_path(path)?;
    let paths = parse_path(path)?;
    let nearest_accuracy = (hit_radius_mm * 0.1).clamp(1e-12, 0.001);
    let mut distances = paths
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let distance_sq = path
                .segments
                .iter()
                .map(|segment| segment.nearest(point, nearest_accuracy).distance_sq)
                .fold(f64::INFINITY, f64::min);
            (index, distance_sq.sqrt())
        })
        .filter(|(_, distance)| *distance <= hit_radius_mm)
        .collect::<Vec<_>>();
    distances.sort_by(|a, b| a.1.total_cmp(&b.1));
    let Some(&(selected, nearest)) = distances.first() else {
        return Ok(None);
    };
    if distances
        .get(1)
        .is_some_and(|(_, distance)| (*distance - nearest).abs() <= hit_radius_mm * 1e-3)
    {
        return Err("Scissors hit is ambiguous between overlapping subpaths".into());
    }
    Ok(Some((selected, nearest)))
}

fn require_finite_scissors_path(path: &BezPath) -> Result<(), String> {
    if path.elements().len() > MAX_SEGMENTS + 1 {
        return Err("Path editing supports at most 4,096 segments per request".into());
    }
    if path.elements().iter().any(|element| match *element {
        PathEl::MoveTo(point) | PathEl::LineTo(point) => !point_is_finite(point),
        PathEl::QuadTo(control, point) => !point_is_finite(control) || !point_is_finite(point),
        PathEl::CurveTo(first, second, point) => {
            !point_is_finite(first) || !point_is_finite(second) || !point_is_finite(point)
        }
        PathEl::ClosePath => false,
    }) {
        return Err("Scissors source coordinates must be finite".into());
    }
    Ok(())
}

fn point_is_finite(point: Point) -> bool {
    point.x.is_finite() && point.y.is_finite()
}

#[derive(Clone)]
struct Subpath {
    segments: Vec<PathSeg>,
    closed: bool,
}

pub fn join_paths(sources: &[PathSource], tolerance_mm: f64) -> Result<PathEditProposal, String> {
    validate_tolerance(tolerance_mm)?;
    if sources.len() < 2 || sources.len() > 1_000 {
        return Err("Join requires between 2 and 1,000 paths".into());
    }
    let mut parts = Vec::with_capacity(sources.len());
    for source in sources {
        let subpaths = parse_path(&source.path)?;
        if subpaths.len() != 1 || subpaths[0].closed {
            return Err("Join requires one open subpath per selected object".into());
        }
        parts.push(subpaths[0].clone());
    }
    let mut used = vec![false; parts.len()];
    let mut output = Vec::new();
    while let Some(seed) = used.iter().position(|used| !used) {
        used[seed] = true;
        let mut chain = parts[seed].segments.clone();
        loop {
            let start = chain.first().unwrap().start();
            let end = chain.last().unwrap().end();
            let mut matches = Vec::new();
            for (index, part) in parts.iter().enumerate().filter(|(i, _)| !used[*i]) {
                let a = part.segments.first().unwrap().start();
                let b = part.segments.last().unwrap().end();
                for (side, distance) in [
                    (0, end.distance(a)),
                    (1, end.distance(b)),
                    (2, start.distance(b)),
                    (3, start.distance(a)),
                ] {
                    if distance <= tolerance_mm {
                        matches.push((index, side, distance));
                    }
                }
            }
            if matches.is_empty() {
                break;
            }
            matches.sort_by(|a, b| a.2.total_cmp(&b.2));
            if matches.len() > 1 && (matches[1].2 - matches[0].2).abs() <= tolerance_mm * 1e-3 {
                return Err("Join has an ambiguous endpoint branch".into());
            }
            let (index, side, _) = matches[0];
            used[index] = true;
            let mut addition = parts[index].segments.clone();
            match side {
                0 => chain.extend(addition),
                1 => {
                    addition = reverse_segments(&addition);
                    chain.extend(addition);
                }
                2 => {
                    addition.extend(chain);
                    chain = addition;
                }
                3 => {
                    addition = reverse_segments(&addition);
                    addition.extend(chain);
                    chain = addition;
                }
                _ => unreachable!(),
            }
        }
        output.push(build_subpath(&Subpath {
            segments: chain,
            closed: false,
        })?);
    }
    Ok(proposal(sources, output, vec![], vec![], tolerance_mm))
}

pub fn split_path(
    source: &PathSource,
    location: SegmentLocation,
    tolerance_mm: f64,
) -> Result<PathEditProposal, String> {
    validate_tolerance(tolerance_mm)?;
    validate_parameter(location.t)?;
    let paths = parse_path(&source.path)?;
    let subpath = paths
        .get(location.subpath)
        .ok_or("Split subpath no longer exists")?;
    if location.segment >= subpath.segments.len() {
        return Err("Split segment no longer exists".into());
    }
    let segment = subpath.segments[location.segment];
    let before = segment.subsegment(0.0..location.t);
    let after = segment.subsegment(location.t..1.0);
    let mut replacements = Vec::new();
    if subpath.closed {
        let mut segments = vec![after];
        segments.extend_from_slice(&subpath.segments[location.segment + 1..]);
        segments.extend_from_slice(&subpath.segments[..location.segment]);
        segments.push(before);
        replacements.push(build_subpath(&Subpath {
            segments,
            closed: false,
        })?);
    } else {
        let mut first = subpath.segments[..location.segment].to_vec();
        first.push(before);
        let mut second = vec![after];
        second.extend_from_slice(&subpath.segments[location.segment + 1..]);
        replacements.push(build_subpath(&Subpath {
            segments: first,
            closed: false,
        })?);
        replacements.push(build_subpath(&Subpath {
            segments: second,
            closed: false,
        })?);
    }
    for (index, untouched) in paths.iter().enumerate() {
        if index != location.subpath {
            replacements.push(build_subpath(untouched)?);
        }
    }
    Ok(proposal(
        std::slice::from_ref(source),
        replacements,
        vec![],
        vec![],
        tolerance_mm,
    ))
}

pub fn stretch_path(
    source: &PathSource,
    selection: Rect,
    delta: Vec2,
    tolerance_mm: f64,
) -> Result<PathEditProposal, String> {
    validate_tolerance(tolerance_mm)?;
    if !finite_rect(selection) || !delta.x.is_finite() || !delta.y.is_finite() {
        return Err("Stretch selection and delta must be finite".into());
    }
    let mut changed = false;
    let move_point = |point: Point, changed: &mut bool| {
        if selection.contains(point) {
            *changed = true;
            point + delta
        } else {
            point
        }
    };
    let mut result = BezPath::new();
    for element in source.path.elements() {
        result.push(match *element {
            PathEl::MoveTo(a) => PathEl::MoveTo(move_point(a, &mut changed)),
            PathEl::LineTo(a) => PathEl::LineTo(move_point(a, &mut changed)),
            PathEl::QuadTo(a, b) => {
                PathEl::QuadTo(move_point(a, &mut changed), move_point(b, &mut changed))
            }
            PathEl::CurveTo(a, b, c) => PathEl::CurveTo(
                move_point(a, &mut changed),
                move_point(b, &mut changed),
                move_point(c, &mut changed),
            ),
            PathEl::ClosePath => PathEl::ClosePath,
        });
    }
    if !changed {
        return Err("Stretch selection contains no path nodes or controls".into());
    }
    parse_path(&result)?;
    Ok(proposal(
        std::slice::from_ref(source),
        vec![result],
        vec![],
        vec![],
        tolerance_mm,
    ))
}

pub fn trim_span(
    target: &PathSource,
    cutters: &[PathSource],
    picked: Point,
    tolerance_mm: f64,
) -> Result<PathEditProposal, String> {
    trim_span_impl(
        target,
        cutters,
        picked,
        tolerance_mm,
        &AtomicBool::new(false),
    )
}

pub fn prepare_trim(
    target: &PathSource,
    cutters: &[PathSource],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<TrimPartition, String> {
    if cutters.is_empty() {
        return Err("Trim requires between 1 and 100 cutter objects".into());
    }
    let partition = prepare_scissors(target, cutters, tolerance_mm, cancel)?;
    if partition.removes_whole_target() {
        return Err("The target has no separating intersections with the selected cutters".into());
    }
    Ok(partition)
}

/// Prepare explicit scissors geometry, including intentional isolated-target removal.
pub fn prepare_scissors(
    target: &PathSource,
    cutters: &[PathSource],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<TrimPartition, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Path edit cancelled".into());
    }
    let target_paths = parse_path(&target.path)?;
    if target_paths.len() != 1 {
        return Err("Trim requires one connected target path".into());
    }
    prepare_scissors_impl(target, 0, cutters, tolerance_mm, cancel, false)
}

/// Prepare scissors for one explicitly selected contour of a compound object.
///
/// The returned proposal retains untouched source `PathEl`s verbatim and in
/// source order. Only the selected contour is rebuilt from exact curve pieces.
pub fn prepare_scissors_subpath(
    target: &PathSource,
    target_subpath: usize,
    cutters: &[PathSource],
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<TrimPartition, String> {
    prepare_scissors_impl(target, target_subpath, cutters, tolerance_mm, cancel, true)
}

fn prepare_scissors_impl(
    target: &PathSource,
    target_subpath: usize,
    cutters: &[PathSource],
    tolerance_mm: f64,
    cancel: &AtomicBool,
    compound_output: bool,
) -> Result<TrimPartition, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Path edit cancelled".into());
    }
    validate_tolerance(tolerance_mm)?;
    if cutters.len() > 100 {
        return Err("Trim requires between 1 and 100 cutter objects".into());
    }
    require_finite_scissors_path(&target.path)?;
    let mut segment_count = target.path.segments().count();
    for source in cutters {
        require_finite_scissors_path(&source.path)?;
        segment_count = segment_count.saturating_add(source.path.segments().count());
        if segment_count > MAX_SEGMENTS {
            return Err("Path editing supports at most 4,096 segments per request".into());
        }
    }
    let target_paths = parse_path(&target.path)?;
    let selected = target_paths
        .get(target_subpath)
        .ok_or("Selected scissors subpath no longer exists")?;
    let raw_subpaths = raw_subpaths(&target.path)?;
    if raw_subpaths.len() != target_paths.len() {
        return Err("Scissors could not preserve the selected source subpath".into());
    }
    let cutter_segments = cutters
        .iter()
        .map(|source| parse_path(&source.path))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .flat_map(|path| path.segments)
        .collect::<Vec<_>>();
    let partition = split_at_intersections(selected, &cutter_segments, tolerance_mm, cancel)?;
    let spans = partition.spans;
    let selected_isolated = spans.len() < 2;
    if selected_isolated && partition.had_contact {
        return Err(
            "The cutter touches the target but does not form a separating trim interval".into(),
        );
    }
    let whole_target = selected_isolated && target_paths.len() == 1;
    Ok(TrimPartition {
        target: target.clone(),
        whole_target,
        selected_isolated,
        target_subpath,
        raw_subpaths,
        compound_output,
        spans,
        closed: selected.closed,
        tolerance_mm,
    })
}

#[derive(Clone, Debug)]
pub struct TrimPartition {
    target: PathSource,
    whole_target: bool,
    selected_isolated: bool,
    target_subpath: usize,
    raw_subpaths: Vec<Vec<PathEl>>,
    compound_output: bool,
    spans: Vec<Vec<PathSeg>>,
    closed: bool,
    tolerance_mm: f64,
}
impl TrimPartition {
    pub fn removes_whole_target(&self) -> bool {
        self.whole_target
    }
    pub fn target_subpath(&self) -> usize {
        self.target_subpath
    }
    /// Opt into source-defined polygon sides only for isolated straight contours.
    /// Intersection-delimited spans and smooth curves keep their existing policy.
    pub fn with_source_sides(mut self, cancel: &AtomicBool) -> Result<Self, String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("Path edit cancelled".into());
        }
        if !self.selected_isolated {
            return Ok(self);
        }
        let paths = parse_path(&self.target.path)?;
        let selected = &paths[self.target_subpath];
        if selected.segments.len() < 2
            || selected.segments.iter().any(|segment| {
                !matches!(segment, PathSeg::Line(_))
                    || segment.start().distance(segment.end()) <= 1e-12
            })
        {
            return Ok(self);
        }
        let same_direction = |a: &PathSeg, b: &PathSeg| {
            let a = (a.end() - a.start()).normalize();
            let b = (b.end() - b.start()).normalize();
            a.dot(b) > 0. && a.cross(b).abs() <= 1e-10
        };
        let mut sides: Vec<Vec<PathSeg>> = Vec::new();
        for segment in &selected.segments {
            if cancel.load(Ordering::Relaxed) {
                return Err("Path edit cancelled".into());
            }
            if sides
                .last()
                .is_some_and(|side| same_direction(side.last().unwrap(), segment))
            {
                sides.last_mut().unwrap().push(*segment);
            } else {
                sides.push(vec![*segment]);
            }
        }
        if selected.closed
            && sides.len() > 1
            && same_direction(sides.last().unwrap().last().unwrap(), &sides[0][0])
        {
            let mut seam = sides.pop().unwrap();
            seam.extend(std::mem::take(&mut sides[0]));
            sides[0] = seam;
        }
        if sides.len() >= 2 {
            self.spans = sides;
            self.selected_isolated = false;
            self.whole_target = false;
        }
        Ok(self)
    }
    pub fn nearest_span(&self, picked: Point) -> Result<(usize, f64), String> {
        if !picked.x.is_finite() || !picked.y.is_finite() {
            return Err("Trim point must be finite".into());
        }
        self.spans
            .iter()
            .enumerate()
            .map(|(index, span)| {
                let distance = span
                    .iter()
                    .map(|segment| segment.nearest(picked, self.tolerance_mm).distance_sq)
                    .fold(f64::INFINITY, f64::min);
                (index, distance.sqrt())
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .ok_or("Trim target is empty".into())
    }
    /// Conservative bounds of every competing source span and compound contour.
    /// Prepared in the worker, never by pointer callbacks.
    pub fn hover_obstacles(&self, picked: Point, cancel: &AtomicBool) -> Result<Vec<Rect>, String> {
        let selected = self.nearest_span(picked)?.0;
        let mut bounds = Vec::new();
        for (index, span) in self.spans.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Path edit cancelled".into());
            }
            if index != selected {
                if let Some(rect) = span
                    .iter()
                    .map(Shape::bounding_box)
                    .reduce(|a, b| a.union(b))
                {
                    bounds.push(rect);
                }
            }
        }
        for (index, wire) in self.raw_subpaths.iter().enumerate() {
            if index != self.target_subpath {
                bounds.extend(
                    path_from_elements(wire)
                        .segments()
                        .map(|segment| segment.bounding_box()),
                );
            }
        }
        Ok(bounds)
    }
    pub fn proposal_at(
        &self,
        picked: Point,
        cancel: &AtomicBool,
    ) -> Result<PathEditProposal, String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("Path edit cancelled".into());
        }
        let spans = &self.spans;
        let picked_index = self.nearest_span(picked)?.0;
        if self.selected_isolated {
            let removed = path_from_elements(&self.raw_subpaths[self.target_subpath]);
            if self.whole_target {
                return Ok(proposal(
                    std::slice::from_ref(&self.target),
                    vec![],
                    vec![removed],
                    vec![],
                    self.tolerance_mm,
                ));
            }
            let replacement = compound_replacement(&self.raw_subpaths, self.target_subpath, &[])?;
            return Ok(proposal(
                std::slice::from_ref(&self.target),
                vec![replacement],
                vec![removed],
                vec![],
                self.tolerance_mm,
            ));
        }
        let removed = build_subpath(&Subpath {
            segments: spans[picked_index].clone(),
            closed: false,
        })?;
        let kept = if self.closed {
            let segments = spans[picked_index + 1..]
                .iter()
                .chain(&spans[..picked_index])
                .flatten()
                .copied()
                .collect();
            vec![build_subpath(&Subpath {
                segments,
                closed: false,
            })?]
        } else {
            let mut result = Vec::new();
            if picked_index > 0 {
                result.push(build_subpath(&Subpath {
                    segments: spans[..picked_index].iter().flatten().copied().collect(),
                    closed: false,
                })?);
            }
            if picked_index + 1 < spans.len() {
                result.push(build_subpath(&Subpath {
                    segments: spans[picked_index + 1..]
                        .iter()
                        .flatten()
                        .copied()
                        .collect(),
                    closed: false,
                })?);
            }
            result
        };
        if kept.is_empty() {
            return Err("Trim would remove the complete target path".into());
        }
        let kept = if self.compound_output {
            vec![compound_replacement(
                &self.raw_subpaths,
                self.target_subpath,
                &kept,
            )?]
        } else {
            kept
        };
        Ok(proposal(
            std::slice::from_ref(&self.target),
            kept,
            vec![removed],
            vec![],
            self.tolerance_mm,
        ))
    }
}

fn raw_subpaths(path: &BezPath) -> Result<Vec<Vec<PathEl>>, String> {
    let mut result = Vec::new();
    let mut current = Vec::new();
    for &element in path.elements() {
        if matches!(element, PathEl::MoveTo(_)) && !current.is_empty() {
            if current.len() > 1 {
                result.push(std::mem::take(&mut current));
            } else {
                current.clear();
            }
        }
        current.push(element);
    }
    if current.len() > 1 {
        result.push(current);
    }
    if result.is_empty() {
        return Err("Path editing requires nonempty vector paths".into());
    }
    Ok(result)
}

fn path_from_elements(elements: &[PathEl]) -> BezPath {
    let mut result = BezPath::new();
    for &element in elements {
        result.push(element);
    }
    result
}

fn compound_replacement(
    raw_subpaths: &[Vec<PathEl>],
    selected: usize,
    selected_replacements: &[BezPath],
) -> Result<BezPath, String> {
    let mut result = BezPath::new();
    for (index, elements) in raw_subpaths.iter().enumerate() {
        if index == selected {
            for replacement in selected_replacements {
                for &element in replacement.elements() {
                    result.push(element);
                }
            }
        } else {
            for &element in elements {
                result.push(element);
            }
        }
    }
    if result.elements().is_empty() {
        Err("Trim would remove the complete target path".into())
    } else {
        Ok(result)
    }
}

fn trim_span_impl(
    target: &PathSource,
    cutters: &[PathSource],
    picked: Point,
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<PathEditProposal, String> {
    prepare_trim(target, cutters, tolerance_mm, cancel)?.proposal_at(picked, cancel)
}

pub fn trim_or_extend(
    target: &PathSource,
    endpoint: Endpoint,
    boundary: &PathSource,
    tolerance_mm: f64,
) -> Result<PathEditProposal, String> {
    trim_or_extend_impl(
        target,
        endpoint,
        boundary,
        tolerance_mm,
        &AtomicBool::new(false),
    )
}

fn trim_or_extend_impl(
    target: &PathSource,
    endpoint: Endpoint,
    boundary: &PathSource,
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<PathEditProposal, String> {
    let (mut path, boundaries) = endpoint::source_data(target, boundary, tolerance_mm, cancel)?;
    let mut cuts = Vec::new();
    let mut work = 0;
    let mut had_contact = false;
    for (segment_index, segment) in path.segments.iter().enumerate() {
        for boundary_segment in &boundaries {
            let contact = contacts::segment_contacts(
                segment,
                boundary_segment,
                tolerance_mm,
                cancel,
                &mut work,
            )?;
            had_contact |= contact.had_contact;
            for parameter in contact.crossings {
                let position = segment_index as f64 + parameter.clamp(0., 1.);
                if position > 1e-10 && position < path.segments.len() as f64 - 1e-10 {
                    cuts.push(position);
                }
            }
        }
    }
    if !cuts.is_empty() {
        cuts.sort_by(f64::total_cmp);
        cuts.dedup_by(|a, b| (*a - *b).abs() <= 1e-10);
        let position = match endpoint {
            Endpoint::Start => cuts[0],
            Endpoint::End => *cuts.last().unwrap(),
        };
        let cut_index = position.floor() as usize;
        let cut_t = position - cut_index as f64;
        path.segments = match endpoint {
            Endpoint::Start => {
                let mut kept = vec![if cut_t == 0. {
                    path.segments[cut_index]
                } else {
                    path.segments[cut_index].subsegment(cut_t..1.0)
                }];
                kept.extend_from_slice(&path.segments[cut_index + 1..]);
                kept
            }
            Endpoint::End => {
                let mut kept = path.segments[..cut_index].to_vec();
                if cut_t > 0. {
                    kept.push(path.segments[cut_index].subsegment(0.0..cut_t));
                }
                kept
            }
        };
        return Ok(proposal(
            std::slice::from_ref(target),
            vec![build_subpath(&path)?],
            vec![],
            vec![],
            tolerance_mm,
        ));
    }
    if had_contact {
        return Err("The boundary touches the target without a separating endpoint trim".into());
    }
    let endpoint_point = match endpoint {
        Endpoint::Start => path.segments[0].start(),
        Endpoint::End => path.segments.last().expect("nonempty parsed path").end(),
    };
    let hit = endpoint::hit(
        &path,
        endpoint,
        &boundaries,
        combined_bounds(&target.path, &boundary.path),
        tolerance_mm,
        cancel,
        &mut work,
    )?;
    let extension = match endpoint {
        Endpoint::Start => PathSeg::Line(Line::new(hit, endpoint_point)),
        Endpoint::End => PathSeg::Line(Line::new(endpoint_point, hit)),
    };
    match endpoint {
        Endpoint::Start => path.segments.insert(0, extension),
        Endpoint::End => path.segments.push(extension),
    }
    Ok(proposal(
        std::slice::from_ref(target),
        vec![build_subpath(&path)?],
        vec![],
        vec![],
        tolerance_mm,
    ))
}

pub fn manual_bridges(
    source: &PathSource,
    existing: &[Point],
    edit: BridgeEdit,
    tolerance_mm: f64,
) -> Result<PathEditProposal, String> {
    validate_tolerance(tolerance_mm)?;
    let subpaths = parse_path(&source.path)?;
    if subpaths.is_empty() || subpaths.iter().any(|path| !path.closed) {
        return Err("Manual bridges require closed vector contours".into());
    }
    if existing.len() > 100 {
        return Err("Manual bridges support at most 100 anchors per object".into());
    }
    let mut anchors = existing.to_vec();
    match edit {
        BridgeEdit::Keep => {}
        BridgeEdit::Clear => anchors.clear(),
        BridgeEdit::Add(point) => {
            let projected = nearest_unique_projection(&subpaths, point, tolerance_mm)?;
            if !anchors
                .iter()
                .any(|old| old.distance(projected) <= tolerance_mm)
            {
                if anchors.len() == 100 {
                    return Err("Manual bridges support at most 100 anchors per object".into());
                }
                anchors.push(projected);
            }
        }
        BridgeEdit::RemoveNearest {
            point,
            max_distance_mm,
        } => {
            if !max_distance_mm.is_finite() || max_distance_mm <= 0.0 || max_distance_mm > 10.0 {
                return Err("Bridge pick radius must be in (0, 10] mm".into());
            }
            let Some((index, distance)) = anchors
                .iter()
                .enumerate()
                .map(|(index, anchor)| (index, anchor.distance(point)))
                .min_by(|a, b| a.1.total_cmp(&b.1))
            else {
                return Err("There are no manual bridge anchors to remove".into());
            };
            if distance > max_distance_mm {
                return Err("No manual bridge anchor is near the selected point".into());
            }
            anchors.remove(index);
        }
    }
    anchors.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    Ok(proposal(
        std::slice::from_ref(source),
        vec![source.path.clone()],
        vec![],
        anchors,
        tolerance_mm,
    ))
}

fn validate_tolerance(value: f64) -> Result<(), String> {
    if value.is_finite() && (1e-9..=1.0).contains(&value) {
        Ok(())
    } else {
        Err("Path editing tolerance must be between 0.000000001 and 1 mm".into())
    }
}

fn validate_parameter(value: f64) -> Result<(), String> {
    if value.is_finite() && value > 0.0 && value < 1.0 {
        Ok(())
    } else {
        Err("Segment parameter must be strictly between 0 and 1".into())
    }
}

fn parse_path(path: &BezPath) -> Result<Vec<Subpath>, String> {
    if path.elements().len() > MAX_SEGMENTS + 1 {
        return Err("Path editing supports at most 4,096 segments per request".into());
    }
    let mut result = Vec::new();
    let mut current: Option<Subpath> = None;
    let mut first = Point::ZERO;
    let mut last = Point::ZERO;
    for element in path.elements() {
        match *element {
            PathEl::MoveTo(point) => {
                if let Some(value) = current.take() {
                    if !value.segments.is_empty() {
                        result.push(value);
                    }
                }
                first = point;
                last = point;
                current = Some(Subpath {
                    segments: Vec::new(),
                    closed: false,
                });
            }
            PathEl::LineTo(point) => {
                current
                    .as_mut()
                    .ok_or("Path must begin with MoveTo")?
                    .segments
                    .push(PathSeg::Line(Line::new(last, point)));
                last = point;
            }
            PathEl::QuadTo(control, point) => {
                current
                    .as_mut()
                    .ok_or("Path must begin with MoveTo")?
                    .segments
                    .push(PathSeg::Quad(kurbo::QuadBez::new(last, control, point)));
                last = point;
            }
            PathEl::CurveTo(a, b, point) => {
                current
                    .as_mut()
                    .ok_or("Path must begin with MoveTo")?
                    .segments
                    .push(PathSeg::Cubic(kurbo::CubicBez::new(last, a, b, point)));
                last = point;
            }
            PathEl::ClosePath => {
                let current = current.as_mut().ok_or("ClosePath has no open subpath")?;
                if last.distance(first) > 1e-12 {
                    current.segments.push(PathSeg::Line(Line::new(last, first)));
                }
                current.closed = true;
                last = first;
            }
        }
    }
    if let Some(value) = current {
        if !value.segments.is_empty() {
            result.push(value);
        }
    }
    if result.is_empty() || result.iter().any(|path| path.segments.is_empty()) {
        return Err("Path editing requires nonempty vector paths".into());
    }
    Ok(result)
}

fn build_subpath(path: &Subpath) -> Result<BezPath, String> {
    let first = path.segments.first().ok_or("Resulting path is empty")?;
    let mut result = BezPath::new();
    result.move_to(first.start());
    for segment in &path.segments {
        result.push(segment.as_path_el());
    }
    if path.closed {
        result.close_path();
    }
    Ok(result)
}

fn reverse_segments(segments: &[PathSeg]) -> Vec<PathSeg> {
    segments.iter().rev().map(PathSeg::reverse).collect()
}

fn split_at_intersections(
    target: &Subpath,
    cutters: &[PathSeg],
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<IntersectionPartition, String> {
    let mut spans = Vec::new();
    let mut current = Vec::new();
    let mut work = 0;
    let mut had_contact = false;
    for target_segment in &target.segments {
        let mut hits = Vec::new();
        for cutter in cutters {
            let contact =
                contacts::segment_contacts(target_segment, cutter, tolerance, cancel, &mut work)?;
            had_contact |= contact.had_contact;
            hits.extend(contact.crossings);
        }
        let mut cuts = vec![0., 1.];
        cuts.extend(hits.iter().copied());
        cuts.sort_by(f64::total_cmp);
        cuts.dedup_by(|a, b| (*a - *b).abs() <= 1e-10);
        for pair in cuts.windows(2) {
            if pair[1] - pair[0] <= 1e-12 {
                continue;
            }
            current.push(target_segment.subsegment(pair[0]..pair[1]));
            if hits.iter().any(|hit| (*hit - pair[1]).abs() <= 1e-10) {
                spans.push(std::mem::take(&mut current));
            }
        }
    }
    if !current.is_empty() {
        if target.closed && !spans.is_empty() {
            current.extend(std::mem::take(&mut spans[0]));
            spans[0] = current;
        } else {
            spans.push(current);
        }
    }
    Ok(IntersectionPartition { spans, had_contact })
}

struct IntersectionPartition {
    spans: Vec<Vec<PathSeg>>,
    had_contact: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ContactClass {
    SeparatingCrossing,
    Touch,
}

fn refine_contact(
    target: PathSeg,
    cutter: PathSeg,
    target_t: f64,
    cutter_t: f64,
    tolerance: f64,
) -> Result<(f64, f64), String> {
    let window = 0.01;
    let target_start = (target_t - window).max(0.0);
    let target_end = (target_t + window).min(1.0);
    let cutter_start = (cutter_t - window).max(0.0);
    let cutter_end = (cutter_t + window).min(1.0);
    let accuracy = (tolerance * 0.1).clamp(1e-12, 0.001);
    let mut target_t = target_t.clamp(target_start, target_end);
    let mut cutter_t = cutter_t.clamp(cutter_start, cutter_end);
    for _ in 0..6 {
        target_t = target
            .nearest(cutter.eval(cutter_t), accuracy)
            .t
            .clamp(target_start, target_end);
        cutter_t = cutter
            .nearest(target.eval(target_t), accuracy)
            .t
            .clamp(cutter_start, cutter_end);
    }
    if target.eval(target_t).distance(cutter.eval(cutter_t)) > tolerance * 2.0 {
        return Err("Path contact is numerically ambiguous at the selected tolerance".into());
    }
    Ok((target_t, cutter_t))
}

fn coalesce_candidates(
    target: PathSeg,
    mut candidates: Vec<(f64, f64)>,
    tolerance: f64,
) -> Vec<(f64, f64)> {
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut result: Vec<(f64, f64, usize)> = Vec::new();
    for (target_t, cutter_t) in candidates {
        if let Some(last) = result.last_mut() {
            let last_point = target.eval(last.0 / last.2 as f64);
            if last_point.distance(target.eval(target_t)) <= tolerance {
                last.0 += target_t;
                last.1 += cutter_t;
                last.2 += 1;
                continue;
            }
        }
        result.push((target_t, cutter_t, 1));
    }
    result
        .into_iter()
        .map(|(target_t, cutter_t, count)| (target_t / count as f64, cutter_t / count as f64))
        .collect()
}

fn classify_contact(
    target: PathSeg,
    cutter: PathSeg,
    target_t: f64,
    cutter_t: f64,
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<ContactClass, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Path edit cancelled".into());
    }
    let target_point = target.eval(target_t);
    let cutter_point = cutter.eval(cutter_t);
    if target_point.distance(cutter_point) > tolerance * 2.0 {
        return Err("Path contact is numerically ambiguous at the selected tolerance".into());
    }
    let target_tangent = contact_tangent(target, target_t)?;
    let cutter_tangent = contact_tangent(cutter, cutter_t)?;
    let determinant = cross(target_tangent, cutter_tangent).abs();
    // A clearly transverse contact is cheap to classify. Shallow angles continue
    // through the side test so tolerance-sized recursive leaves cannot turn a
    // tangent into a crossing merely because their midpoint is slightly displaced.
    if determinant > 1e-3 {
        return Ok(ContactClass::SeparatingCrossing);
    }

    let side_band = tolerance * 0.25;
    for step in [1e-6, 1e-5, 1e-4, 1e-3, 1e-2, 0.05, 0.1] {
        if target_t < step || target_t + step > 1.0 {
            continue;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err("Path edit cancelled".into());
        }
        let before = signed_side(cutter, target.eval(target_t - step), tolerance)?;
        let after = signed_side(cutter, target.eval(target_t + step), tolerance)?;
        if before.abs() <= side_band || after.abs() <= side_band {
            continue;
        }
        return Ok(if before.is_sign_positive() != after.is_sign_positive() {
            ContactClass::SeparatingCrossing
        } else {
            ContactClass::Touch
        });
    }

    // A parallel contact at a segment endpoint has only one local side available.
    // Adjacent path segments may turn it into either a touch or a genuine crossing,
    // so this segment alone must fail closed rather than guess.
    if target_t <= 1e-10 || target_t >= 1.0 - 1e-10 {
        return Err("Path endpoint contact is ambiguous at the selected tolerance".into());
    }
    Err("Path contact is numerically ambiguous at the selected tolerance".into())
}

fn signed_side(cutter: PathSeg, point: Point, tolerance: f64) -> Result<f64, String> {
    let nearest = cutter.nearest(point, (tolerance * 0.1).clamp(1e-12, 0.001));
    let parameter = nearest.t.clamp(0.0, 1.0);
    let tangent = contact_tangent(cutter, parameter)?;
    Ok(cross(tangent, point - cutter.eval(parameter)))
}

fn contact_tangent(segment: PathSeg, parameter: f64) -> Result<Vec2, String> {
    for step in [1e-7, 1e-6, 1e-5, 1e-4, 1e-3] {
        let low = (parameter - step).max(0.0);
        let high = (parameter + step).min(1.0);
        if high <= low {
            continue;
        }
        let tangent = segment.eval(high) - segment.eval(low);
        let length = tangent.hypot();
        if length.is_finite() && length > 1e-15 {
            return Ok(tangent / length);
        }
    }
    Err("Path contact has no stable tangent at the selected tolerance".into())
}

fn cross(a: Vec2, b: Vec2) -> f64 {
    a.x * b.y - a.y * b.x
}

#[allow(clippy::too_many_arguments)]
fn intersect_recursive(
    a: PathSeg,
    b: PathSeg,
    a0: f64,
    a1: f64,
    b0: f64,
    b1: f64,
    tolerance: f64,
    depth: u8,
    work: &mut usize,
    out: &mut Vec<(f64, f64)>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        return Err("Path edit cancelled".into());
    }
    *work += 1;
    if *work > MAX_INTERSECTION_WORK {
        return Err("Path intersection exceeds the complete comparison budget".into());
    }
    let ab = a.bounding_box().inset(tolerance);
    let bb = b.bounding_box().inset(tolerance);
    if ab.intersect(bb).area() <= 0.0 {
        return Ok(());
    }
    let scale = ab.width().max(ab.height()).max(bb.width()).max(bb.height());
    if scale <= tolerance || depth >= MAX_INTERSECTION_DEPTH {
        out.push(((a0 + a1) * 0.5, (b0 + b1) * 0.5));
        return Ok(());
    }
    if ab.width().max(ab.height()) >= bb.width().max(bb.height()) {
        let mid = (a0 + a1) * 0.5;
        intersect_recursive(
            a.subsegment(0.0..0.5),
            b,
            a0,
            mid,
            b0,
            b1,
            tolerance,
            depth + 1,
            work,
            out,
            cancel,
        )?;
        intersect_recursive(
            a.subsegment(0.5..1.0),
            b,
            mid,
            a1,
            b0,
            b1,
            tolerance,
            depth + 1,
            work,
            out,
            cancel,
        )?;
    } else {
        let mid = (b0 + b1) * 0.5;
        intersect_recursive(
            a,
            b.subsegment(0.0..0.5),
            a0,
            a1,
            b0,
            mid,
            tolerance,
            depth + 1,
            work,
            out,
            cancel,
        )?;
        intersect_recursive(
            a,
            b.subsegment(0.5..1.0),
            a0,
            a1,
            mid,
            b1,
            tolerance,
            depth + 1,
            work,
            out,
            cancel,
        )?;
    }
    Ok(())
}

fn coincident(a: &PathSeg, b: &PathSeg, tolerance: f64) -> bool {
    [0.0, 0.25, 0.5, 0.75, 1.0]
        .into_iter()
        .all(|t| a.eval(t).distance(b.eval(t)) <= tolerance)
        || [0.0, 0.25, 0.5, 0.75, 1.0]
            .into_iter()
            .all(|t| a.eval(t).distance(b.eval(1.0 - t)) <= tolerance)
}

fn overlapping(a: &PathSeg, b: &PathSeg, tolerance: f64) -> bool {
    if let (PathSeg::Line(a), PathSeg::Line(b)) = (a, b) {
        let av = a.p1 - a.p0;
        let bv = b.p1 - b.p0;
        let length = av.hypot();
        if length > 0.0
            && bv.hypot() > 0.0
            && cross(av / length, bv / bv.hypot()).abs() <= 1e-7
            && cross(av / length, b.p0 - a.p0).abs() <= tolerance
        {
            let denominator = av.dot(av);
            let first = (b.p0 - a.p0).dot(av) / denominator;
            let second = (b.p1 - a.p0).dot(av) / denominator;
            let overlap = 1.0_f64.min(first.max(second)) - 0.0_f64.max(first.min(second));
            if overlap * length > tolerance {
                return true;
            }
        }
    }
    if coincident(a, b, tolerance) {
        return true;
    }
    false
}

fn nearest_unique_projection(
    paths: &[Subpath],
    point: Point,
    tolerance: f64,
) -> Result<Point, String> {
    let mut candidates = Vec::new();
    for (path_index, path) in paths.iter().enumerate() {
        for (segment_index, segment) in path.segments.iter().enumerate() {
            let nearest = segment.nearest(point, tolerance * 0.1);
            candidates.push((
                nearest.distance_sq.sqrt(),
                path_index,
                segment_index,
                segment.eval(nearest.t),
            ));
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let best = candidates.first().ok_or("Contour has no segments")?;
    if best.0 > tolerance {
        return Err("The selected bridge point is not on the contour".into());
    }
    if candidates.get(1).is_some_and(|other| {
        (other.0 - best.0).abs() <= tolerance * 1e-3 && other.3.distance(best.3) > tolerance
    }) {
        return Err("The bridge point has an ambiguous contour projection".into());
    }
    Ok(best.3)
}

fn combined_bounds(a: &BezPath, b: &BezPath) -> Rect {
    a.bounding_box().union(b.bounding_box())
}

fn finite_rect(rect: Rect) -> bool {
    [rect.x0, rect.y0, rect.x1, rect.y1]
        .iter()
        .all(|value| value.is_finite())
}

fn proposal(
    sources: &[PathSource],
    replacements: Vec<BezPath>,
    removed: Vec<BezPath>,
    bridge_anchors: Vec<Point>,
    tolerance_mm: f64,
) -> PathEditProposal {
    PathEditProposal {
        source_ids: sources.iter().map(|source| source.object_id).collect(),
        replacements,
        removed,
        bridge_anchors,
        tolerance_mm,
        diagnostics: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(id: u64, path: BezPath) -> PathSource {
        PathSource {
            object_id: id,
            path,
        }
    }

    fn line(a: (f64, f64), b: (f64, f64)) -> BezPath {
        let mut path = BezPath::new();
        path.move_to(a);
        path.line_to(b);
        path
    }

    #[test]
    fn cubic_split_reconstructs_the_source_exactly_at_parameter_boundary() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.curve_to((10., 20.), (20., -20.), (30., 0.));
        let result = split_path(
            &source(1, path.clone()),
            SegmentLocation {
                subpath: 0,
                segment: 0,
                t: 0.37,
            },
            1e-6,
        )
        .unwrap();
        assert_eq!(result.replacements.len(), 2);
        let expected = path.segments().next().unwrap().eval(0.37);
        assert_eq!(
            result.replacements[0].segments().last().unwrap().end(),
            expected
        );
        assert_eq!(
            result.replacements[1].segments().next().unwrap().start(),
            expected
        );
    }

    #[test]
    fn join_reverses_an_endpoint_without_flattening_the_curve() {
        let mut curve = BezPath::new();
        curve.move_to((20., 0.));
        curve.quad_to((15., 10.), (10., 0.));
        let result = join_paths(
            &[source(1, line((0., 0.), (10., 0.))), source(2, curve)],
            1e-6,
        )
        .unwrap();
        assert_eq!(result.replacements.len(), 1);
        assert_eq!(result.replacements[0].segments().count(), 2);
        assert!(matches!(
            result.replacements[0].elements()[2],
            PathEl::QuadTo(..)
        ));
    }

    #[test]
    fn scissors_removes_the_picked_span_between_intersections() {
        let result = trim_span(
            &source(1, line((0., 0.), (10., 0.))),
            &[
                source(2, line((2., -2.), (2., 2.))),
                source(3, line((8., -2.), (8., 2.))),
            ],
            Point::new(5., 0.),
            1e-5,
        )
        .unwrap();
        assert_eq!(result.removed.len(), 1);
        assert_eq!(result.replacements.len(), 2);
        let removed = result.removed[0].bounding_box();
        assert!((removed.x0 - 2.).abs() < 1e-3 && (removed.x1 - 8.).abs() < 1e-3);
    }

    #[test]
    fn scissors_span_crosses_original_vertices_and_recognizes_vertex_cuts() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.line_to((5., 0.));
        path.line_to((10., 0.));
        let original = source(1, path.clone());
        for (left, expected_segments) in [(2., 2), (5., 1)] {
            let result = trim_span(
                &original,
                &[
                    source(2, line((left, -2.), (left, 2.))),
                    source(3, line((8., -2.), (8., 2.))),
                ],
                Point::new(6., 0.),
                1e-5,
            )
            .unwrap();
            let removed = &result.removed[0];
            assert_eq!(removed.segments().count(), expected_segments);
            assert!((removed.bounding_box().x0 - left).abs() < 1e-3);
            assert!((removed.bounding_box().x1 - 8.).abs() < 1e-3);
            assert_eq!(result.replacements.len(), 2);
            assert_eq!(original.path, path);
        }
    }

    #[test]
    fn scissors_closed_span_wraps_origin_without_cutting_at_corners() {
        let path = kurbo::Rect::new(0., 0., 10., 10.).to_path(1e-5);
        let original = source(1, path.clone());
        let result = trim_span(
            &original,
            &[
                source(2, line((2., -2.), (2., 12.))),
                source(3, line((8., -2.), (8., 12.))),
            ],
            Point::new(0., 5.),
            1e-5,
        )
        .unwrap();
        let removed = &result.removed[0];
        assert_eq!(removed.segments().count(), 3);
        assert!((removed.bounding_box().width() - 2.).abs() < 1e-3);
        assert!((removed.bounding_box().height() - 10.).abs() < 1e-3);
        assert_eq!(result.replacements.len(), 1);
        assert_eq!(original.path, path);
    }

    #[test]
    fn scissors_span_keeps_quadratic_and_cubic_source_pieces() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.quad_to((2., 3.), (5., 0.));
        path.curve_to((6., -2.), (9., -2.), (10., 0.));
        let result = trim_span(
            &source(1, path.clone()),
            &[
                source(2, line((1., -5.), (1., 5.))),
                source(3, line((9., -5.), (9., 5.))),
            ],
            Point::new(5., 0.),
            1e-5,
        )
        .unwrap();
        assert!(result.removed[0]
            .elements()
            .iter()
            .any(|e| matches!(e, PathEl::QuadTo(..))));
        assert!(result.removed[0]
            .elements()
            .iter()
            .any(|e| matches!(e, PathEl::CurveTo(..))));
        assert_eq!(result.removed[0].segments().count(), 2);
        assert_eq!(result.replacements.len(), 2);
    }

    #[test]
    fn prepared_scissors_reuses_exact_partition_and_checks_cancel_and_finite_pick() {
        let target = source(1, line((0., 0.), (10., 0.)));
        let cutters = [
            source(2, line((2., -2.), (2., 2.))),
            source(3, line((8., -2.), (8., 2.))),
        ];
        let cancel = AtomicBool::new(false);
        let partition = prepare_trim(&target, &cutters, 1e-5, &cancel).unwrap();
        for point in [Point::new(1., 0.), Point::new(5., 0.), Point::new(9., 0.)] {
            let cached = partition.proposal_at(point, &cancel).unwrap();
            let fresh = trim_span(&target, &cutters, point, 1e-5).unwrap();
            assert_eq!(cached.replacements, fresh.replacements);
            assert_eq!(cached.removed, fresh.removed);
            assert!(partition.nearest_span(point).unwrap().1 < 1e-10);
        }
        assert!(partition
            .proposal_at(Point::new(f64::NAN, 0.), &cancel)
            .is_err());
        cancel.store(true, Ordering::Relaxed);
        assert!(partition.proposal_at(Point::ZERO, &cancel).is_err());
    }

    #[test]
    fn straight_scissors_partition_has_one_cut_per_crossing_at_editor_tolerance() {
        let target = source(1, line((0., 0.), (10., 0.)));
        let cutters = [
            source(2, line((2., -2.), (2., 2.))),
            source(3, line((8., -2.), (8., 2.))),
        ];
        let partition = prepare_trim(&target, &cutters, 0.001, &AtomicBool::new(false)).unwrap();
        assert_eq!(partition.spans.len(), 3);
        let proposal = partition
            .proposal_at(Point::new(5., 0.), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(
            proposal.removed[0].bounding_box(),
            Rect::new(2., 0., 8., 0.)
        );
    }

    #[test]
    fn isolated_scissors_requires_explicit_preparation_and_never_confuses_failure_with_delete() {
        let target = source(1, line((0., 0.), (10., 0.)));
        let cancel = AtomicBool::new(false);
        assert!(prepare_trim(&target, &[], 0.001, &cancel).is_err());
        for cutters in [vec![], vec![source(2, line((20., -2.), (20., 2.)))]] {
            let partition = prepare_scissors(&target, &cutters, 0.001, &cancel).unwrap();
            assert!(partition.removes_whole_target());
            let result = partition.proposal_at(Point::new(5., 0.), &cancel).unwrap();
            assert!(result.replacements.is_empty());
            assert_eq!(result.removed, vec![target.path.clone()]);
            assert_eq!(result.source_ids, vec![1]);
        }
        assert!(
            prepare_scissors(&target, &[source(2, target.path.clone())], 0.001, &cancel).is_err()
        );
        cancel.store(true, Ordering::Relaxed);
        assert!(prepare_scissors(&target, &[], 0.001, &cancel).is_err());
    }

    fn circle(radius: f64) -> BezPath {
        kurbo::Circle::new(Point::ZERO, radius).to_path(1e-9)
    }

    #[test]
    fn tangent_contact_never_authorizes_whole_target_removal() {
        let target = source(1, circle(10.));
        let tangent = source(2, line((-15., 10.), (15., 10.)));
        let error =
            prepare_scissors(&target, &[tangent], 0.001, &AtomicBool::new(false)).unwrap_err();
        assert!(error.contains("touches") || error.contains("ambiguous"));

        let outside = prepare_scissors(
            &target,
            &[source(3, line((-15., 10.004), (15., 10.004)))],
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(outside.removes_whole_target());

        let inside = prepare_scissors(
            &target,
            &[source(4, line((-15., 9.996), (15., 9.996)))],
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(!inside.removes_whole_target());
        assert!(inside.spans.len() >= 2);
    }

    #[test]
    fn tangent_policy_is_symmetric_for_recursive_curve_contacts_and_orientation() {
        for (start_x, end_x) in [(-15., 15.), (15., -15.)] {
            let target_path = line((start_x, 10.), (end_x, 10.));
            let target = source(1, target_path.clone());
            let error = prepare_scissors(
                &target,
                &[source(2, circle(10.))],
                0.001,
                &AtomicBool::new(false),
            )
            .unwrap_err();
            assert!(error.contains("touches") || error.contains("ambiguous"));
            assert_eq!(target.path, target_path);

            let outside = prepare_scissors(
                &source(3, line((start_x, 10.004), (end_x, 10.004))),
                &[source(2, circle(10.))],
                0.001,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert!(outside.removes_whole_target());
            let inside = prepare_scissors(
                &source(4, line((start_x, 9.996), (end_x, 9.996))),
                &[source(2, circle(10.))],
                0.001,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert!(!inside.removes_whole_target());
        }
    }

    #[test]
    fn parallel_tangent_cubic_can_still_be_a_separating_crossing() {
        let mut cubic = BezPath::new();
        cubic.move_to((-1., -1.));
        cubic.curve_to((-1. / 3., 1.), (1. / 3., -1.), (1., 1.));
        let partition = prepare_scissors(
            &source(1, cubic.clone()),
            &[source(2, line((-2., 0.), (2., 0.)))],
            0.000_001,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(!partition.removes_whole_target());
        assert_eq!(partition.spans.len(), 2);
        assert_eq!(source(1, cubic.clone()).path, cubic);

        let mut quadratic = BezPath::new();
        quadratic.move_to((-1., 1.));
        quadratic.quad_to((0., -1.), (1., 1.));
        let error = prepare_scissors(
            &source(3, quadratic),
            &[source(4, line((-2., 0.), (2., 0.)))],
            0.000_001,
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(error.contains("touches") || error.contains("ambiguous"));
    }

    #[test]
    fn near_tangent_uncertainty_and_cancel_fail_without_delete_proposal() {
        let target = source(1, circle(10.));
        for y in [10.00025, 9.99975] {
            let result = prepare_scissors(
                &target,
                &[source(2, line((-15., y), (15., y)))],
                0.001,
                &AtomicBool::new(false),
            );
            if let Ok(partition) = result {
                assert!(y > 10. || !partition.removes_whole_target());
            }
        }
        let cancel = AtomicBool::new(true);
        assert!(prepare_scissors(
            &target,
            &[source(2, line((-15., 10.), (15., 10.)))],
            0.001,
            &cancel,
        )
        .unwrap_err()
        .contains("cancelled"));
    }

    #[test]
    fn partial_and_reversed_overlaps_are_ambiguous_not_deletions() {
        let target = source(1, line((0., 0.), (10., 0.)));
        for cutter in [line((5., 0.), (15., 0.)), line((8., 0.), (2., 0.))] {
            let error = prepare_scissors(
                &target,
                &[source(2, cutter)],
                0.001,
                &AtomicBool::new(false),
            )
            .unwrap_err();
            assert!(error.contains("overlapping"));
        }
    }

    #[test]
    fn coincident_scissors_is_rejected_atomically() {
        let original = source(1, line((0., 0.), (10., 0.)));
        assert!(trim_span(
            &original,
            &[source(2, line((0., 0.), (10., 0.)))],
            Point::new(5., 0.),
            1e-6
        )
        .is_err());
        assert_eq!(original.path, line((0., 0.), (10., 0.)));
    }

    fn three_open_subpaths() -> BezPath {
        let mut path = BezPath::new();
        for y in [0., 10., 20.] {
            path.move_to((0., y));
            path.line_to((10., y));
        }
        path
    }

    #[test]
    fn compound_scissors_preserves_raw_first_middle_and_last_subpaths_in_order() {
        let path = three_open_subpaths();
        let raw = raw_subpaths(&path).unwrap();
        let target = source(1, path);
        let cutters = [
            source(2, line((2., -5.), (2., 25.))),
            source(3, line((8., -5.), (8., 25.))),
        ];
        for selected in 0..3 {
            let partition = prepare_scissors_subpath(
                &target,
                selected,
                &cutters,
                1e-5,
                &AtomicBool::new(false),
            )
            .unwrap();
            assert_eq!(partition.target_subpath(), selected);
            assert!(!partition.removes_whole_target());
            let proposal = partition
                .proposal_at(
                    Point::new(5., selected as f64 * 10.),
                    &AtomicBool::new(false),
                )
                .unwrap();
            assert_eq!(proposal.replacements.len(), 1);
            let output = raw_subpaths(&proposal.replacements[0]).unwrap();
            assert_eq!(output.len(), 4);
            match selected {
                0 => assert_eq!(&output[2..], &raw[1..]),
                1 => {
                    assert_eq!(output[0], raw[0]);
                    assert_eq!(output[3], raw[2]);
                }
                2 => assert_eq!(&output[..2], &raw[..2]),
                _ => unreachable!(),
            }
            assert!((proposal.removed[0].bounding_box().x0 - 2.).abs() < 1e-3);
            assert!((proposal.removed[0].bounding_box().x1 - 8.).abs() < 1e-3);
        }
    }

    #[test]
    fn isolated_compound_wire_removes_only_that_wire_and_retains_raw_neighbors() {
        let path = three_open_subpaths();
        let raw = raw_subpaths(&path).unwrap();
        let partition =
            prepare_scissors_subpath(&source(1, path), 1, &[], 1e-5, &AtomicBool::new(false))
                .unwrap();
        assert!(!partition.removes_whole_target());
        let proposal = partition
            .proposal_at(Point::new(5., 10.), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(
            raw_subpaths(&proposal.replacements[0]).unwrap(),
            vec![raw[0].clone(), raw[2].clone()]
        );
        assert_eq!(proposal.removed[0].elements(), raw[1].as_slice());
    }

    #[test]
    fn compound_scissors_keeps_exact_untouched_curve_elements_and_selected_curve_kinds() {
        let mut path = BezPath::new();
        path.move_to((20., 0.));
        path.curve_to((21., 3.), (24., 3.), (25., 0.));
        path.move_to((0., 0.));
        path.quad_to((5., 6.), (10., 0.));
        let raw = raw_subpaths(&path).unwrap();
        let partition = prepare_scissors_subpath(
            &source(1, path),
            1,
            &[
                source(2, line((2., -5.), (2., 8.))),
                source(3, line((8., -5.), (8., 8.))),
            ],
            1e-5,
            &AtomicBool::new(false),
        )
        .unwrap();
        let proposal = partition
            .proposal_at(Point::new(5., 3.), &AtomicBool::new(false))
            .unwrap();
        let output = raw_subpaths(&proposal.replacements[0]).unwrap();
        assert_eq!(output[0], raw[0]);
        assert!(proposal.removed[0]
            .elements()
            .iter()
            .any(|element| matches!(element, PathEl::QuadTo(..))));
    }

    #[test]
    fn compound_scissors_rejects_bad_identity_ambiguity_and_cancellation() {
        let path = three_open_subpaths();
        let target = source(1, path.clone());
        assert!(
            prepare_scissors_subpath(&target, 3, &[], 1e-5, &AtomicBool::new(false))
                .unwrap_err()
                .contains("no longer exists")
        );
        assert!(prepare_scissors_subpath(&target, 0, &[], 1e-5, &AtomicBool::new(true)).is_err());
        let mut overlapping = BezPath::new();
        overlapping.extend(path.elements().iter().copied());
        overlapping.move_to((0., 0.));
        overlapping.line_to((10., 0.));
        assert!(
            nearest_scissors_subpath(&overlapping, Point::new(5., 0.), 0.01)
                .unwrap_err()
                .contains("ambiguous")
        );
    }

    #[test]
    fn scissors_hit_radius_is_independent_from_geometry_tolerance() {
        let path = line((0., 0.), (10., 0.));
        let hit = nearest_scissors_subpath(&path, Point::new(5., 2.), 2.34)
            .unwrap()
            .unwrap();
        assert_eq!(hit.0, 0);
        assert!((hit.1 - 2.).abs() < 1e-9);
        for invalid in [0., -1., f64::INFINITY, f64::NAN] {
            assert!(nearest_scissors_subpath(&path, Point::new(5., 0.), invalid).is_err());
        }
        let mut empty_prefix = BezPath::new();
        empty_prefix.move_to((99., 99.));
        empty_prefix.move_to((0., 0.));
        empty_prefix.line_to((10., 0.));
        assert_eq!(
            nearest_scissors_subpath(&empty_prefix, Point::new(5., 0.), 0.1)
                .unwrap()
                .unwrap()
                .0,
            0
        );
        assert_eq!(raw_subpaths(&empty_prefix).unwrap().len(), 1);
        let mut invalid_source = BezPath::new();
        invalid_source.move_to((f64::NAN, 0.));
        invalid_source.line_to((10., 0.));
        assert!(nearest_scissors_subpath(&invalid_source, Point::ZERO, 2.34)
            .unwrap_err()
            .contains("source coordinates"));
    }

    #[test]
    fn stretch_moves_only_points_inside_selection() {
        let mut path = BezPath::new();
        path.move_to((0., 0.));
        path.curve_to((2., 1.), (8., 1.), (10., 0.));
        let result = stretch_path(
            &source(1, path),
            Rect::new(7., -1., 11., 2.),
            Vec2::new(3., 4.),
            1e-6,
        )
        .unwrap();
        assert_eq!(
            result.replacements[0].elements()[1],
            PathEl::CurveTo(Point::new(2., 1.), Point::new(11., 5.), Point::new(13., 4.))
        );
    }

    #[test]
    fn extend_uses_endpoint_tangent_and_nearest_boundary() {
        let result = trim_or_extend(
            &source(1, line((0., 0.), (5., 0.))),
            Endpoint::End,
            &source(2, line((8., -2.), (8., 2.))),
            1e-6,
        )
        .unwrap();
        assert_eq!(result.replacements[0].bounding_box().x1, 8.);
    }

    #[test]
    fn trim_extend_trims_the_selected_endpoint_when_paths_cross() {
        let result = trim_or_extend(
            &source(1, line((0., 0.), (10., 0.))),
            Endpoint::Start,
            &source(2, line((3., -2.), (3., 2.))),
            1e-6,
        )
        .unwrap();
        let bounds = result.replacements[0].bounding_box();
        assert!((bounds.x0 - 3.).abs() < 1e-3);
        assert_eq!(bounds.x1, 10.);
    }

    #[test]
    fn manual_bridge_projection_preserves_source_and_rejects_far_points() {
        let path = Rect::new(0., 0., 10., 10.).to_path(1e-6);
        let source = source(1, path.clone());
        let result =
            manual_bridges(&source, &[], BridgeEdit::Add(Point::new(0.001, 5.)), 0.01).unwrap();
        assert_eq!(result.bridge_anchors, vec![Point::new(0., 5.)]);
        assert_eq!(source.path, path);
        assert!(manual_bridges(&source, &[], BridgeEdit::Add(Point::new(5., 5.)), 0.01).is_err());
    }
    #[test]
    fn nonfinite_scissors_sources_never_authorize_whole_removal() {
        let mut invalid = BezPath::new();
        invalid.move_to((0., 0.));
        invalid.line_to((f64::NAN, 0.));
        let target = source(1, invalid.clone());
        let cancel = AtomicBool::new(false);
        assert!(prepare_scissors(&target, &[], 0.001, &cancel).is_err());
        assert!(prepare_scissors_subpath(&target, 0, &[], 0.001, &cancel).is_err());
        let valid = source(1, line((0., 0.), (10., 0.)));
        assert!(prepare_scissors(&valid, &[source(2, invalid)], 0.001, &cancel).is_err());
    }
    #[test]
    fn scissors_rejects_aggregate_segment_budget_before_intersections() {
        let make = |count: usize, y: f64| {
            let mut p = BezPath::new();
            p.move_to((0., y));
            for i in 1..=count {
                p.line_to((i as f64, y));
            }
            p
        };
        let result = prepare_scissors(
            &source(1, make(2048, 0.)),
            &[source(2, make(2049, 2.))],
            0.001,
            &AtomicBool::new(false),
        );
        assert!(result.unwrap_err().contains("4,096 segments"));
    }
}
