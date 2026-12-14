//! Exact passive deletion proposals; never publishes document or selection state.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Target {
    Anchor(NodeId),
    Segment(NodeId),
}
pub(super) struct Preview {
    pub model: NodeModel,
    pub removed: Vec<kurbo::PathSeg>,
    pub replacement: Option<kurbo::PathSeg>,
}
pub(super) fn prepare(
    source: &NodeModel,
    target: Target,
    cancel: &AtomicBool,
) -> Result<Preview, NodeError> {
    checkpoint(cancel)?;
    let mut model = source.clone();
    let mut removed = Vec::with_capacity(2);
    let replacement = match target {
        Target::Segment(id) => {
            let segment = source.segment(id)?;
            model.delete_segment(id)?;
            removed.push(segment);
            None
        }
        Target::Anchor(id) => {
            model.delete_node(id)?;
            let contour = &source.subpaths()[id.subpath];
            let count = contour.nodes.len();
            let previous = if id.index > 0 {
                Some(id.index - 1)
            } else {
                contour.closed.then_some(count - 1)
            };
            let next = id.index + 1 < count || contour.closed;
            if let Some(index) = previous {
                removed.push(source.segment(NodeId { index, ..id })?);
            }
            if next {
                removed.push(source.segment(id)?);
            }
            if previous.is_some() && next {
                Some(model.segment(NodeId {
                    index: if id.index == 0 {
                        count - 2
                    } else {
                        id.index - 1
                    },
                    ..id
                })?)
            } else {
                None
            }
        }
    };
    checkpoint(cancel)?;
    Ok(Preview {
        model,
        removed,
        replacement,
    })
}
fn checkpoint(cancel: &AtomicBool) -> Result<(), NodeError> {
    if cancel.load(Ordering::Acquire) {
        Err(NodeError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;

pub(super) fn outline(segment: kurbo::PathSeg) -> kurbo::BezPath {
    let mut path = kurbo::BezPath::new();
    match segment {
        kurbo::PathSeg::Line(s) => {
            path.move_to(s.p0);
            path.line_to(s.p1);
        }
        kurbo::PathSeg::Quad(s) => {
            path.move_to(s.p0);
            path.quad_to(s.p1, s.p2);
        }
        kurbo::PathSeg::Cubic(s) => {
            path.move_to(s.p0);
            path.curve_to(s.p1, s.p2, s.p3);
        }
    }
    path
}
