//! Immutable selected-node edits with final source-index selection mapping.
use super::{topology::Prepared, SelectedSource};
use crate::nodes::{NodeError, NodeId};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    InsertMidpoints,
    Delete,
    Split,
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
    let mut owners = BTreeSet::new();
    let mut count = 0usize;
    let mut selected = 0usize;
    for (owner, model, ids) in sources {
        checkpoint()?;
        if !owners.insert(*owner) {
            return Err(NodeError::InvalidNode);
        }
        count += model
            .subpaths()
            .iter()
            .map(|p| p.nodes.len())
            .sum::<usize>();
        if count > 100_000 {
            return Err(NodeError::TooComplex);
        }
        for id in ids {
            checkpoint()?;
            model.node(*id)?;
        }
        selected += ids.len();
    }
    if selected == 0 || (operation == Operation::Split && selected != 1) {
        return Err(NodeError::InsufficientNodes);
    }
    if operation == Operation::InsertMidpoints && count + selected > 100_000 {
        return Err(NodeError::TooComplex);
    }
    let mut output = Prepared {
        models: Vec::new(),
        selections: Default::default(),
    };
    for (owner, before, ids) in sources {
        checkpoint()?;
        if ids.is_empty() {
            continue;
        }
        let mut model = before.clone();
        let mut selection = BTreeSet::new();
        match operation {
            Operation::InsertMidpoints => {
                let mut contour = None;
                let mut preceding = 0;
                for id in ids {
                    checkpoint()?;
                    if contour != Some(id.subpath) {
                        contour = Some(id.subpath);
                        preceding = 0;
                    }
                    selection.insert(NodeId {
                        subpath: id.subpath,
                        index: id.index + 1 + preceding,
                    });
                    preceding += 1;
                }
                for id in ids.iter().rev() {
                    checkpoint()?;
                    model.insert_on_segment(*id, 0.5)?;
                }
            }
            Operation::Delete => {
                for id in ids.iter().rev() {
                    checkpoint()?;
                    model.delete_node(*id)?;
                }
            }
            Operation::Split => {
                model.split_at(*ids.first().ok_or(NodeError::InvalidNode)?)?;
            }
        }
        checkpoint()?;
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
    use crate::nodes::NodeModel;
    fn source(owner: u64) -> SelectedSource {
        let mut p = kurbo::BezPath::new();
        for y in [0., 30.] {
            p.move_to((0., y));
            p.line_to((20., y));
            p.line_to((20., y + 20.));
            p.line_to((0., y + 20.));
            p.close_path();
        }
        (
            owner,
            NodeModel::from_path(&p).unwrap(),
            BTreeSet::from([
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                NodeId {
                    subpath: 0,
                    index: 2,
                },
                NodeId {
                    subpath: 1,
                    index: 3,
                },
            ]),
        )
    }
    #[test]
    fn multiple_contours_and_owners_select_exact_new_midpoints_after_all_shifts() {
        let sources = vec![source(1), source(2)];
        let out = prepare(
            &sources,
            Operation::InsertMidpoints,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(out.models.len(), 2);
        for (owner, model) in out.models {
            let actual: Vec<_> = out.selections[&owner]
                .iter()
                .map(|id| model.node(*id).unwrap().anchor)
                .collect();
            assert_eq!(
                actual,
                vec![
                    kurbo::Point::new(10., 0.),
                    kurbo::Point::new(10., 20.),
                    kurbo::Point::new(0., 40.)
                ]
            );
            assert_eq!(model.subpaths()[0].nodes.len(), 6);
            assert_eq!(model.subpaths()[1].nodes.len(), 5);
        }
        assert!(sources
            .iter()
            .all(|(_, m, _)| m.subpaths()[0].nodes.len() == 4));
    }
    #[test]
    fn invalid_last_owner_duplicate_owner_and_cancel_reject_without_changing_inputs() {
        let mut sources = vec![source(1), source(2)];
        sources[1].2.insert(NodeId {
            subpath: 8,
            index: 0,
        });
        let before = sources.clone();
        assert!(prepare(
            &sources,
            Operation::InsertMidpoints,
            &AtomicBool::new(false)
        )
        .is_err());
        assert_eq!(sources, before);
        assert!(matches!(
            prepare(
                &[source(1), source(1)],
                Operation::Delete,
                &AtomicBool::new(false)
            ),
            Err(NodeError::InvalidNode)
        ));
        assert!(matches!(
            prepare(&[source(1)], Operation::Delete, &AtomicBool::new(true)),
            Err(NodeError::Cancelled)
        ));
        let mut p = kurbo::BezPath::new();
        p.move_to((0., 0.));
        p.line_to((1., 0.));
        sources[1] = (
            2,
            NodeModel::from_path(&p).unwrap(),
            BTreeSet::from([NodeId {
                subpath: 0,
                index: 0,
            }]),
        );
        assert!(matches!(
            prepare(&sources, Operation::Delete, &AtomicBool::new(false)),
            Err(NodeError::InsufficientNodes)
        ));
    }
    #[test]
    fn insert_admission_counts_unselected_retained_owners_before_growth() {
        let mut p = kurbo::BezPath::new();
        p.move_to((0., 0.));
        for i in 1..50_000 {
            p.line_to((i as f64, 0.));
        }
        let model = NodeModel::from_path(&p).unwrap();
        let sources = vec![
            (
                1,
                model.clone(),
                BTreeSet::from([NodeId {
                    subpath: 0,
                    index: 0,
                }]),
            ),
            (2, model, BTreeSet::new()),
        ];
        assert!(matches!(
            prepare(
                &sources,
                Operation::InsertMidpoints,
                &AtomicBool::new(false)
            ),
            Err(NodeError::TooComplex)
        ));
    }
}
