//! Source-record permutations with explicit selected-node identity remapping.
use super::SelectedSource;
use crate::nodes::{NodeError, NodeId, NodeModel};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::atomic::{AtomicBool, Ordering},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Reverse,
    SetStart,
}
pub struct Prepared {
    pub models: Vec<(u64, NodeModel)>,
    pub selections: BTreeMap<u64, BTreeSet<NodeId>>,
}
pub fn prepare(
    sources: &[SelectedSource],
    operation: Operation,
    cancel: &AtomicBool,
) -> Result<Prepared, NodeError> {
    let checkpoint = || {
        if cancel.load(Ordering::Acquire) {
            Err(NodeError::Cancelled)
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    let mut owners = BTreeSet::new();
    let mut nodes = 0;
    let mut selected = 0;
    for (owner, model, ids) in sources {
        checkpoint()?;
        if !owners.insert(*owner) {
            return Err(NodeError::InvalidParameter);
        }
        nodes += model
            .subpaths()
            .iter()
            .map(|p| p.nodes.len())
            .sum::<usize>();
        if nodes > 100_000 {
            return Err(NodeError::TooComplex);
        }
        for id in ids {
            model.node(*id)?;
        }
        selected += ids.len();
    }
    if selected == 0 || (operation == Operation::SetStart && selected != 1) {
        return Err(NodeError::InsufficientNodes);
    }
    let mut output = Prepared {
        models: Vec::new(),
        selections: BTreeMap::new(),
    };
    for (owner, before, ids) in sources {
        checkpoint()?;
        if ids.is_empty() {
            continue;
        }
        let mut model = before.clone();
        let mut selection = ids.clone();
        match operation {
            Operation::Reverse => {
                for contour in ids.iter().map(|id| id.subpath).collect::<BTreeSet<_>>() {
                    checkpoint()?;
                    model.reverse_contour(contour)?;
                }
                selection = ids
                    .iter()
                    .map(|id| {
                        let p = &before.subpaths()[id.subpath];
                        let n = p.nodes.len();
                        NodeId {
                            subpath: id.subpath,
                            index: if p.closed {
                                (n - id.index) % n
                            } else {
                                n - 1 - id.index
                            },
                        }
                    })
                    .collect();
            }
            Operation::SetStart => {
                let id = *ids.first().ok_or(NodeError::InsufficientNodes)?;
                model.set_contour_start(id)?;
                selection.clear();
                selection.insert(NodeId {
                    subpath: id.subpath,
                    index: 0,
                });
            }
        }
        model.to_path()?;
        if model != *before {
            output.models.push((*owner, model));
        }
        if selection != *ids {
            output.selections.insert(*owner, selection);
        }
    }
    checkpoint()?;
    Ok(output)
}
#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{ParamCurve, Shape};
    fn source(owner: u64, closed: bool) -> SelectedSource {
        let mut p = kurbo::BezPath::new();
        p.move_to((1., 2.));
        p.curve_to((3., 9.), (11., -5.), (20., 4.));
        p.line_to((22., 17.));
        if closed {
            p.close_path();
        }
        p.move_to((30., 30.));
        p.line_to((40., 31.));
        (
            owner,
            NodeModel::from_path(&p).unwrap(),
            BTreeSet::from([NodeId {
                subpath: 0,
                index: 1,
            }]),
        )
    }
    #[test]
    fn reverse_preserves_locus_seam_and_kinds_and_is_an_exact_involution() {
        for closed in [false, true] {
            let s = source(1, closed);
            let mut model = s.1.clone();
            let n = model.subpaths()[0].nodes.len();
            let spans = if closed { n } else { n - 1 };
            model.reverse_contour(0).unwrap();
            if closed {
                assert_eq!(
                    model.subpaths()[0].nodes[0].anchor,
                    s.1.subpaths()[0].nodes[0].anchor
                );
            }
            for i in 0..spans {
                let original =
                    s.1.segment(NodeId {
                        subpath: 0,
                        index: i,
                    })
                    .unwrap();
                let reversed = model
                    .segment(NodeId {
                        subpath: 0,
                        index: spans - 1 - i,
                    })
                    .unwrap();
                for t in [0., 0.123, 0.5, 0.873, 1.] {
                    assert!(original.eval(t).distance(reversed.eval(1. - t)) < 1e-11);
                }
            }
            assert_eq!(model.subpaths()[1], s.1.subpaths()[1]);
            assert!(
                (model.to_path().unwrap().area() + s.1.to_path().unwrap().area()
                    - 2. * {
                        let mut p = kurbo::BezPath::new();
                        p.move_to((30., 30.));
                        p.line_to((40., 31.));
                        p.area()
                    })
                .abs()
                    < 1e-9
            );
            model.reverse_contour(0).unwrap();
            assert_eq!(model, s.1);
        }
    }
    #[test]
    fn chosen_start_is_cyclic_and_never_adds_a_span_or_changes_controls() {
        let s = source(1, true);
        let mut model = s.1.clone();
        let count = model.subpaths()[0].nodes.len();
        model
            .set_contour_start(NodeId {
                subpath: 0,
                index: 1,
            })
            .unwrap();
        assert_eq!(model.subpaths()[0].nodes.len(), count);
        for i in 0..count {
            assert_eq!(
                model.subpaths()[0].nodes[i],
                s.1.subpaths()[0].nodes[(i + 1) % count]
            );
        }
        assert_eq!(model.subpaths()[1], s.1.subpaths()[1]);
        model
            .set_contour_start(NodeId {
                subpath: 0,
                index: count - 1,
            })
            .unwrap();
        assert_eq!(model, s.1);
    }
    #[test]
    fn explicit_id_mapping_survives_coincident_anchors_and_multiple_owners() {
        let mut a = source(1, true);
        let anchor =
            a.1.node(NodeId {
                subpath: 0,
                index: 0,
            })
            .unwrap()
            .anchor;
        a.1.move_anchor(
            NodeId {
                subpath: 0,
                index: 1,
            },
            anchor,
        )
        .unwrap();
        let b = source(2, false);
        let result = prepare(
            &[a.clone(), b.clone()],
            Operation::Reverse,
            &AtomicBool::new(false),
        )
        .unwrap();
        for s in [&a, &b] {
            let model = &result.models.iter().find(|(o, _)| *o == s.0).unwrap().1;
            let ids = result.selections.get(&s.0).unwrap_or(&s.2);
            assert_eq!(
                model.node(*ids.first().unwrap()).unwrap().anchor,
                s.1.node(*s.2.first().unwrap()).unwrap().anchor
            );
        }
        assert_eq!(
            *result.selections[&1].first().unwrap(),
            NodeId {
                subpath: 0,
                index: 2
            }
        );
    }
    #[test]
    fn invalid_last_source_open_start_duplicate_and_cancel_refuse_everything() {
        let a = source(1, true);
        let mut b = source(2, true);
        b.2.insert(NodeId {
            subpath: 0,
            index: 99,
        });
        assert!(prepare(&[a.clone(), b], Operation::Reverse, &AtomicBool::new(false)).is_err());
        assert!(prepare(
            &[source(1, false)],
            Operation::SetStart,
            &AtomicBool::new(false)
        )
        .is_err());
        assert!(prepare(
            &[a.clone(), a.clone()],
            Operation::Reverse,
            &AtomicBool::new(false)
        )
        .is_err());
        assert!(matches!(
            prepare(&[a], Operation::Reverse, &AtomicBool::new(true)),
            Err(NodeError::Cancelled)
        ));
    }
    #[test]
    fn current_start_is_no_op_and_invalid_model_mutations_are_atomic() {
        let mut a = source(1, true);
        a.2 = BTreeSet::from([NodeId {
            subpath: 0,
            index: 0,
        }]);
        let r = prepare(&[a], Operation::SetStart, &AtomicBool::new(false)).unwrap();
        assert!(r.models.is_empty() && r.selections.is_empty());
        let mut m = source(1, false).1;
        let before = m.clone();
        assert!(m
            .set_contour_start(NodeId {
                subpath: 0,
                index: 1
            })
            .is_err());
        assert_eq!(m, before);
        assert!(m.reverse_contour(99).is_err());
        assert_eq!(m, before);
    }
}
