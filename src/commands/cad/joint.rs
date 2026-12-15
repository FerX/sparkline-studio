//! Capture only chosen page contours. Verify topology off the UI thread.
use super::*;
use crate::cad::joints::{self, Edge, Settings};
use crate::document::ArtworkProcessingPolicy;
use kurbo::{BezPath, PathEl};
use std::sync::atomic::{AtomicBool, Ordering};

fn allow(doc: &Document, o: &Object) -> Result<()> {
    let drawing = matches!(o.content_source, None | Some(ContentSource::Drawing(_)));
    if !drawing
        || !o.manual_bridge_anchors.is_empty()
        || o.node_coupling.is_some()
        || o.processing_policy == ArtworkProcessingPolicy::ReferenceOnly
        || o.is_no_go()
        || doc
            .layer(o.layer_id)
            .is_none_or(|l| l.palette_key.is_some_and(PaletteKey::is_tool))
        || doc.linked_artwork.iter().any(|l| {
            l.output_id == o.id || l.source_id == o.id || l.additional_source_ids.contains(&o.id)
        })
    {
        return Err(Error::Protected);
    }
    Ok(())
}

pub fn pick_edge(doc: &Document, point: Point, tolerance: f64) -> Result<Edge> {
    let mut limit = tolerance;
    let mut target = None;
    let mut budget = 16384usize;
    for o in doc
        .objects_at(doc.active_page.into())
        .rev()
        .filter(|o| doc.artwork_visible(o) && !o.is_no_go())
    {
        if doc
            .layer(o.layer_id)
            .is_some_and(|l| l.palette_key.is_some_and(PaletteKey::is_tool))
        {
            continue;
        }
        let length = match &o.geometry {
            Geometry::Rectangle => 5,
            Geometry::Path { ops } => ops.len(),
            _ => continue,
        };
        budget = budget.checked_sub(length).ok_or(Error::TooComplex)?;
        let path = o.path();
        let mut start = 0;
        let mut part = 0;
        for (i, &el) in path.elements().iter().enumerate() {
            if i + 1 != path.elements().len() && !matches!(el, PathEl::ClosePath) {
                continue;
            }
            let section = BezPath::from_vec(path.elements()[start..=i].to_vec());
            for (index, seg) in section.segments().enumerate() {
                let PathSeg::Line(line) = seg else { continue };
                let distance = line.nearest(point, EPS).distance_sq.sqrt();
                if distance < limit {
                    limit = distance;
                    target = Some((
                        o,
                        Edge {
                            id: o.id,
                            part,
                            index,
                            line,
                        },
                    ));
                }
            }
            start = i + 1;
            part += 1;
        }
    }
    let (obj, edge) = target.ok_or(Error::NeedLine)?;
    allow(doc, obj)?;
    joints::contours(&obj.path())?;
    Ok(edge)
}

#[derive(Clone)]
pub struct Edit {
    pub id: u64,
    pub before: BezPath,
    pub after: BezPath,
}
#[derive(Clone)]
pub struct Draft {
    pub edits: Vec<Edit>,
    pub count: usize,
    pub converts: bool,
}
pub fn draft(doc: &Document, mode: Mode, edges: &[Edge], s: Settings) -> Result<Draft> {
    let pair = mode == Mode::Fingers;
    if edges.len() != if pair { 2 } else { 1 } {
        return Err(Error::NeedLine);
    }
    if pair && edges[0].id == edges[1].id {
        return Err(Error::DifferentParts);
    }
    let span = edges
        .iter()
        .map(|e| e.line.p0.distance(e.line.p1))
        .fold(f64::INFINITY, f64::min);
    let mut result = Draft {
        edits: vec![],
        count: s.count,
        converts: false,
    };
    for (i, &edge) in edges.iter().enumerate() {
        let o = doc
            .objects_at(doc.active_page.into())
            .find(|o| o.id == edge.id && doc.artwork_visible(o))
            .ok_or(Error::Cancelled)?;
        allow(doc, o)?;
        let before = o.path();
        let after = if pair {
            joints::fingers(&before, edge, span, (i == 0) != s.swap, s)?
        } else {
            let (path, n) = joints::resize(&before, mode == Mode::ResizeTabs, s)?;
            result.count = n;
            path
        };
        result.converts |= o.content_source.is_some();
        result.edits.push(Edit {
            id: o.id,
            before,
            after,
        });
    }
    Ok(result)
}

pub fn validate(draft: &Draft, cancel: &AtomicBool) -> Result<()> {
    for edit in &draft.edits {
        crate::path_contacts::validate_equivalent_compound(
            std::slice::from_ref(&edit.before),
            std::slice::from_ref(&edit.after),
            1e-7,
            cancel,
        )
        .map_err(|_| {
            if cancel.load(Ordering::Acquire) {
                Error::Cancelled
            } else {
                Error::Incompatible
            }
        })?;
    }
    Ok(())
}

/// The same validated output shown in the overlay is transformed back to the
/// original placement. Object IDs, groups, layers and import provenance survive.
pub fn adopt(source: &Document, draft: &Draft) -> Result<Proposal> {
    let mut doc = source.clone();
    let mut selection = Vec::new();
    for edit in &draft.edits {
        let o = doc
            .objects
            .iter_mut()
            .find(|o| o.id == edit.id)
            .ok_or(Error::Cancelled)?;
        if o.path() != edit.before || o.location != doc.active_page.into() {
            return Err(Error::Cancelled);
        }
        let local = o
            .placement
            .inverse()
            .map_err(|_| Error::Invalid)?
            .map_path(edit.after.clone());
        crate::commands::replace_local_path(o, local).map_err(|_| Error::Invalid)?;
        o.content_source = None;
        o.snap_centers = None;
        selection.push(o.id);
    }
    doc.validate().map_err(|_| Error::Invalid)?;
    Ok(Proposal {
        document: doc,
        selection,
    })
}
