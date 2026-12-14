//! Source-indexed node corner rounding. No document or display-coordinate mutation.
use crate::{
    corner_rounding::{self, CornerError, CornerId, CornerSupport},
    nodes::{NodeError, NodeId, NodeModel},
};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, Ordering},
};

pub type Input = (NodeModel, BTreeSet<NodeId>);

pub fn prepare(
    inputs: &[Input],
    radius_mm: f64,
    tolerance_mm: f64,
    cancel: &AtomicBool,
) -> Result<Vec<NodeModel>, CornerError> {
    if cancel.load(Ordering::Acquire) {
        return Err(CornerError::Cancelled);
    }
    let selected_count: usize = inputs.iter().map(|(_, ids)| ids.len()).sum();
    if selected_count == 0 {
        return Err(CornerError::EmptySelection);
    }
    if selected_count > 256 {
        return Err(CornerError::TooManySelected);
    }
    let mut paths = Vec::new();
    let mut targets = BTreeSet::new();
    for (source_index, (model, selected)) in inputs.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Err(CornerError::Cancelled);
        }
        let invalid = || CornerError::InvalidPath {
            source: source_index,
            element: 0,
            reason: "Selected node no longer exists",
        };
        for id in selected {
            model.node(*id).map_err(|_| invalid())?;
        }
        paths.push(model.to_path().map_err(|_| invalid())?);
        let mut offset = 0;
        for (subpath_index, subpath) in model.subpaths().iter().enumerate() {
            for id in selected.range(
                NodeId {
                    subpath: subpath_index,
                    index: 0,
                }..=NodeId {
                    subpath: subpath_index,
                    index: usize::MAX,
                },
            ) {
                let incoming = if id.index == 0 {
                    offset + subpath.nodes.len()
                } else {
                    offset + id.index
                };
                let outgoing = offset + id.index + 1;
                let target = CornerId {
                    source_index,
                    subpath_index,
                    incoming_element: incoming,
                    outgoing_element: outgoing,
                };
                if !subpath.closed && (id.index == 0 || id.index + 1 == subpath.nodes.len()) {
                    return Err(CornerError::UnsupportedCorner(
                        target,
                        CornerSupport::OpenEndpoint,
                    ));
                }
                targets.insert(target);
            }
            offset += subpath.nodes.len()
                + if subpath.closed {
                    let last = subpath.nodes.last().expect("validated source");
                    if last.outgoing.is_some() || subpath.nodes[0].incoming.is_some() {
                        2
                    } else {
                        1
                    }
                } else {
                    0
                };
        }
    }
    let proposal = corner_rounding::propose(&paths, &targets, radius_mm, tolerance_mm, cancel)?;
    let mut models: Vec<_> = proposal
        .paths
        .iter()
        .enumerate()
        .map(|(source, path)| {
            NodeModel::from_path_cancel(path, cancel).map_err(|error| match error {
                NodeError::Cancelled => CornerError::Cancelled,
                NodeError::TooComplex => {
                    CornerError::WorkLimit("Rounded node count exceeds interactive admission")
                }
                _ => CornerError::InvalidPath {
                    source,
                    element: 0,
                    reason: "Rounded source is invalid",
                },
            })
        })
        .collect::<Result<_, _>>()?;
    for (source, subpath, original, output) in proposal.retained_anchors {
        if cancel.load(Ordering::Acquire) {
            return Err(CornerError::Cancelled);
        }
        let kind = inputs[source]
            .0
            .node(NodeId {
                subpath,
                index: original,
            })
            .map_err(|_| CornerError::Topology("Rounded source anchor mapping is invalid".into()))?
            .kind;
        models[source]
            .set_coupling(
                NodeId {
                    subpath,
                    index: output,
                },
                kind,
            )
            .map_err(|_| {
                CornerError::Topology("Rounded output anchor mapping is invalid".into())
            })?;
    }
    Ok(models)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{BezPath, ParamCurve, PathEl, Shape};
    fn square(x: f64) -> NodeModel {
        let mut p = BezPath::new();
        p.move_to((x, 0.));
        p.line_to((x + 20., 0.));
        p.line_to((x + 20., 20.));
        p.line_to((x, 20.));
        p.close_path();
        NodeModel::from_path(&p).unwrap()
    }
    fn one(subpath: usize, index: usize) -> BTreeSet<NodeId> {
        BTreeSet::from([NodeId { subpath, index }])
    }
    #[test]
    fn selected_corner_has_independent_radius_area_and_preserves_other_vertices() {
        let model = square(0.);
        let before = model.clone();
        let rounded = prepare(
            &[(model.clone(), one(0, 0))],
            2.,
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(model, before);
        let p = rounded[0].to_path().unwrap();
        assert!((p.area().abs() - (400. - 4. + std::f64::consts::PI)).abs() < 0.01);
        for vertex in [(20., 0.), (20., 20.), (0., 20.)] {
            assert!(p
                .elements()
                .iter()
                .any(|e| matches!(e,PathEl::LineTo(point) if *point==vertex.into())));
        }
        let mut curves = 0;
        for segment in p.segments() {
            if let kurbo::PathSeg::Cubic(c) = segment {
                curves += 1;
                for t in [0., 0.25, 0.5, 0.75, 1.] {
                    assert!((c.eval(t).distance((2., 2.).into()) - 2.).abs() < 0.001);
                }
            }
        }
        assert!(curves > 0);
    }
    #[test]
    fn object_and_coincident_contour_indices_are_not_position_guesses() {
        let a = square(0.);
        let mut compound = a.to_path().unwrap();
        compound.extend(square(40.).to_path().unwrap());
        let model = NodeModel::from_path(&compound).unwrap();
        let rounded = prepare(
            &[(model, one(1, 0)), (a.clone(), one(0, 1))],
            2.,
            0.001,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(rounded[0].subpaths()[0], a.subpaths()[0]);
        assert_ne!(rounded[0].subpaths()[1], square(40.).subpaths()[0]);
        assert_eq!(
            rounded[1].subpaths()[0].nodes[0].anchor,
            kurbo::Point::new(0., 0.)
        );
    }
    #[test]
    fn overlapping_contours_are_rejected_instead_of_guessing_or_repairing() {
        let a = square(0.);
        let mut compound = a.to_path().unwrap();
        compound.extend(a.to_path().unwrap());
        let model = NodeModel::from_path(&compound).unwrap();
        assert!(matches!(
            prepare(&[(model, one(1, 0))], 2., 0.001, &AtomicBool::new(false)),
            Err(CornerError::SourceTopology(_))
        ));
    }
    #[test]
    fn impossible_adjacent_radius_open_end_invalid_id_and_cancel_are_atomic() {
        let inputs = vec![(
            square(0.),
            BTreeSet::from([
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                NodeId {
                    subpath: 0,
                    index: 1,
                },
            ]),
        )];
        let before = inputs.clone();
        assert!(prepare(&inputs, 11., 0.001, &AtomicBool::new(false)).is_err());
        assert_eq!(inputs, before);
        let mut line = BezPath::new();
        line.move_to((0., 0.));
        line.line_to((20., 0.));
        line.line_to((20., 20.));
        let open = NodeModel::from_path(&line).unwrap();
        assert!(matches!(
            prepare(&[(open, one(0, 0))], 2., 0.001, &AtomicBool::new(false)),
            Err(CornerError::UnsupportedCorner(
                _,
                CornerSupport::OpenEndpoint
            ))
        ));
        assert!(prepare(
            &[(square(0.), one(0, 99))],
            2.,
            0.001,
            &AtomicBool::new(false)
        )
        .is_err());
        assert!(matches!(
            prepare(&inputs, 2., 0.001, &AtomicBool::new(true)),
            Err(CornerError::Cancelled)
        ));
        assert!(matches!(
            prepare(
                &[(square(0.), BTreeSet::new())],
                2.,
                0.001,
                &AtomicBool::new(false)
            ),
            Err(CornerError::EmptySelection)
        ));
        assert!(prepare(&inputs, f64::NAN, 0.001, &AtomicBool::new(false)).is_err());
    }
}
