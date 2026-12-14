//! Atomic multi-owner handle operations over immutable source selections.
use super::SelectedSource;
use crate::nodes::{handles::Operation, NodeError, NodeModel};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, Ordering},
};

pub fn prepare(
    sources: &[SelectedSource],
    operation: Operation,
    cancel: &AtomicBool,
) -> Result<Vec<(u64, NodeModel)>, NodeError> {
    let checkpoint = || {
        if cancel.load(Ordering::Acquire) {
            Err(NodeError::Cancelled)
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    let mut owners = BTreeSet::new();
    let mut count = 0usize;
    let mut selected = 0usize;
    for (owner, model, ids) in sources {
        checkpoint()?;
        if !owners.insert(*owner) {
            return Err(NodeError::InvalidParameter);
        }
        count = count.saturating_add(
            model
                .subpaths()
                .iter()
                .map(|p| p.nodes.len())
                .sum::<usize>(),
        );
        if count > 100_000 {
            return Err(NodeError::TooComplex);
        }
        for (index, id) in ids.iter().enumerate() {
            if index % 256 == 0 {
                checkpoint()?;
            }
            model.node(*id)?;
        }
        selected += ids.len();
    }
    if selected == 0 {
        return Err(NodeError::InsufficientNodes);
    }
    let mut result = Vec::new();
    for (owner, original, ids) in sources {
        checkpoint()?;
        if ids.is_empty() {
            continue;
        }
        let mut model = original.clone();
        for (index, id) in ids.iter().enumerate() {
            if index % 256 == 0 {
                checkpoint()?;
            }
            model.edit_handle(*id, operation)?;
        }
        model.to_path()?;
        if model != *original {
            result.push((*owner, model));
        }
    }
    checkpoint()?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nodes::{HandleSide, NodeId, NodeKind};
    fn source(owner: u64) -> SelectedSource {
        let mut path = kurbo::BezPath::new();
        path.move_to((0., 0.));
        path.line_to((30., 0.));
        path.line_to((30., 30.));
        path.close_path();
        (
            owner,
            NodeModel::from_path(&path).unwrap(),
            BTreeSet::from([NodeId {
                subpath: 0,
                index: 0,
            }]),
        )
    }
    #[test]
    fn invalid_final_target_duplicate_owner_and_cancellation_refuse_the_entire_batch() {
        let good = vec![source(1), source(2)];
        let before = good.clone();
        let operation = Operation::Add(HandleSide::Outgoing);
        assert!(prepare(&good, operation, &AtomicBool::new(true)).is_err());
        let mut invalid = good.clone();
        invalid[1].2.insert(NodeId {
            subpath: 99,
            index: 0,
        });
        assert!(prepare(&invalid, operation, &AtomicBool::new(false)).is_err());
        let duplicate = vec![source(1), source(1)];
        assert!(prepare(&duplicate, operation, &AtomicBool::new(false)).is_err());
        let mut endpoint = good.clone();
        let mut path = kurbo::BezPath::new();
        path.move_to((0., 0.));
        path.line_to((10., 0.));
        endpoint[1].1 = NodeModel::from_path(&path).unwrap();
        assert!(prepare(
            &endpoint,
            Operation::Add(HandleSide::Incoming),
            &AtomicBool::new(false)
        )
        .is_err());
        assert_eq!(good, before);
    }
    #[test]
    fn no_op_does_not_include_unchanged_owners_and_policy_only_break_is_durable() {
        let input = vec![source(1), source(2)];
        let cancel = AtomicBool::new(false);
        assert!(
            prepare(&input, Operation::Coupling(NodeKind::Corner), &cancel)
                .unwrap()
                .is_empty()
        );
        let linked = prepare(&input, Operation::Coupling(NodeKind::Symmetric), &cancel).unwrap();
        let selected: Vec<_> = linked
            .into_iter()
            .map(|(owner, model)| (owner, model, input[0].2.clone()))
            .collect();
        let broken = prepare(&selected, Operation::Coupling(NodeKind::Corner), &cancel).unwrap();
        for ((owner, model), (expected_owner, before, _)) in broken.iter().zip(&selected) {
            assert_eq!(owner, expected_owner);
            assert_eq!(model.to_path().unwrap(), before.to_path().unwrap());
            assert_eq!(
                model.node(*input[0].2.first().unwrap()).unwrap().kind,
                NodeKind::Corner
            );
        }
    }
}
