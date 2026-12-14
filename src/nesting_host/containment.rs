//! Temporary nesting ownership, independent of document groups and usable waste.
use super::*;
use sparkline_nesting::{
    rigid::{CaptureWork, OuterEnvelope},
    service::NestError,
};

pub(super) fn expand(
    document: &Document,
    selected: &BTreeSet<u64>,
    tolerance: f64,
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<(BTreeSet<u64>, Vec<[u64; 2]>), String> {
    let check = || checkpoint().map_err(|_| NestError::Cancelled);
    let objects: Vec<_> = document
        .objects
        .iter()
        .filter(|o| {
            o.visible
                && !o.is_no_go()
                && document.location_job(o.location) == Some(document.active_job)
        })
        .collect();
    let bounds: BTreeMap<_, _> = objects.iter().map(|o| (o.id, o.bounds())).collect();
    let mut envelopes = BTreeMap::new();
    let mut material: BTreeMap<u64, Option<Vec<Region>>> = BTreeMap::new();
    let mut closure = selected.clone();
    let mut tested = BTreeSet::new();
    let mut scans = 0usize;
    let mut edges = Vec::new();
    let mut work = CaptureWork::new(&check);
    loop {
        let before = closure.len();
        for parent in objects
            .iter()
            .filter(|o| closure.contains(&o.id))
            .copied()
            .collect::<Vec<_>>()
        {
            if parent.nesting_role == ArtworkNestingRole::Follower
                || matches!(parent.geometry, Geometry::Image { .. })
            {
                continue;
            }
            for child in &objects {
                scans += 1;
                if scans.is_multiple_of(128) {
                    checkpoint()?;
                }
                if scans > 2_000_000 {
                    return Err("Internal artwork discovery exceeds its scan budget; disable Keep internal objects together for this selection".into());
                }
                let a = bounds[&parent.id];
                let b = bounds[&child.id];
                if parent.id == child.id
                    || parent.location != child.location
                    || !(b.x0 > a.x0 && b.y0 > a.y0 && b.x1 < a.x1 && b.y1 < a.y1)
                    || !tested.insert((parent.id, child.id))
                {
                    continue;
                }
                if tested.len() > 200_000 {
                    return Err("Internal artwork discovery exceeds its pair budget; disable Keep internal objects together for this selection".into());
                }
                // Capture only actual same-owner candidates. Unprovable geometry
                // does not establish ownership; normal source admission still owns
                // explicit/selected artwork and every eventual collision region.
                for object in [parent, *child] {
                    if material.contains_key(&object.id) {
                        continue;
                    }
                    let captured = if object.nesting_role == ArtworkNestingRole::Follower {
                        Ok(Vec::new())
                    } else {
                        capture_material_regions(
                            object,
                            tolerance,
                            format!("internal:{}", object.id),
                            checkpoint,
                        )
                        .and_then(|mut r| {
                            sparkline_nesting::rigid::remove_covered_regions(&mut r, &check)
                                .map_err(|e| e.to_string())?;
                            Ok(r)
                        })
                    };
                    checkpoint()?;
                    material.insert(object.id, captured.ok());
                }
                let (Some(parent_regions), Some(child_regions)) =
                    (&material[&parent.id], &material[&child.id])
                else {
                    continue;
                };
                if parent_regions.is_empty() {
                    continue;
                }
                if let std::collections::btree_map::Entry::Vacant(entry) =
                    envelopes.entry(parent.id)
                {
                    entry.insert(
                        parent_regions
                            .iter()
                            .map(|r| OuterEnvelope::from_region(r, &check))
                            .collect::<Result<Vec<_>, _>>()
                            .map_err(|e| e.to_string())?,
                    );
                }
                let open_bounds;
                let occupied = if child_regions.is_empty() {
                    // A complete native-bounds enclosure is sufficient for an
                    // open/follower path, and never supplies collision material.
                    let e = 1e-9;
                    open_bounds = vec![Region {
                        outer: vec![
                            Point {
                                x: b.x0 - e,
                                y: b.y0 - e,
                            },
                            Point {
                                x: b.x1 + e,
                                y: b.y0 - e,
                            },
                            Point {
                                x: b.x1 + e,
                                y: b.y1 + e,
                            },
                            Point {
                                x: b.x0 - e,
                                y: b.y1 + e,
                            },
                        ],
                        holes: vec![],
                        authority: GeometryAuthority::ExactPolygon,
                    }];
                    &open_bounds
                } else {
                    child_regions
                };
                let mut enclosed = true;
                for region in occupied {
                    let mut found = false;
                    for outer in &envelopes[&parent.id] {
                        if outer
                            .encloses(region, &mut work)
                            .map_err(|e| e.to_string())?
                        {
                            found = true;
                            break;
                        }
                    }
                    if !found {
                        enclosed = false;
                        break;
                    }
                }
                if enclosed
                    && (child_regions.is_empty()
                        || sparkline_nesting::rigid::compatible_regions(
                            parent_regions,
                            child_regions,
                            &check,
                        )
                        .map_err(|e| e.to_string())?)
                {
                    edges.push([parent.id, child.id]);
                    closure.insert(child.id);
                }
            }
        }
        closure = dependency_group_closure(document, &closure, checkpoint)?;
        if closure.len() == before {
            break;
        }
    }
    Ok((closure, edges))
}

pub(super) fn display_lines(
    ids: &[u64],
    objects: &HashMap<u64, &Object>,
    checkpoint: &dyn Fn() -> Result<(), String>,
) -> Result<Vec<Vec<Point>>, String> {
    let mut lines = Vec::new();
    let mut count = 0usize;
    for id in ids {
        checkpoint()?;
        let mut points = Vec::new();
        let mut stopped = false;
        let path = objects[id].path();
        kurbo::flatten(path.elements().iter().copied(), 0.05, |element| {
            if count > 200_000 || stopped {
                return;
            }
            if count.is_multiple_of(128) && checkpoint().is_err() {
                stopped = true;
                return;
            }
            match element {
                PathEl::MoveTo(p) => {
                    if !points.is_empty() {
                        lines.push(std::mem::take(&mut points));
                    }
                    points.push(Point { x: p.x, y: p.y });
                    count += 1;
                }
                PathEl::LineTo(p) => {
                    points.push(Point { x: p.x, y: p.y });
                    count += 1;
                }
                PathEl::ClosePath => {
                    if let Some(first) = points.first().copied() {
                        points.push(first);
                        count += 1;
                    }
                }
                _ => unreachable!("Flatten emits move, line and close elements"),
            }
        });
        checkpoint()?;
        if stopped {
            return Err("Nesting display capture cancelled".into());
        }
        if count > 200_000 {
            return Err("Nesting source preview exceeds its display vertex budget".into());
        }
        if !points.is_empty() {
            lines.push(points);
        }
    }
    Ok(lines)
}
