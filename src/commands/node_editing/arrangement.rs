//! Bounded source-anchor arrangement, independent of document/widget ownership.
use crate::{
    commands::{Alignment, Axis},
    nodes::NodeId,
};
use kurbo::Point;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    pub owner: u64,
    pub id: NodeId,
    pub point: Point,
}
#[derive(Clone, Copy, Debug)]
pub enum Operation {
    Align(Axis, Alignment),
    Centers,
    Distribute(Axis),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    NeedTwo,
    NeedThree,
    InvalidTarget,
    TooComplex,
    Cancelled,
}

/// Returns an all-or-nothing target set. Distribution always fixes the extremes.
pub fn targets(
    mut anchors: Vec<Anchor>,
    operation: Operation,
    reference: Option<Point>,
    cancel: &AtomicBool,
) -> Result<Vec<Anchor>, Error> {
    let checkpoint = || {
        if cancel.load(Ordering::Relaxed) {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    };
    checkpoint()?;
    let distributing = matches!(operation, Operation::Distribute(_));
    if anchors.len() < if distributing { 3 } else { 2 } {
        return Err(if distributing {
            Error::NeedThree
        } else {
            Error::NeedTwo
        });
    }
    if anchors.len() > 100_000 {
        return Err(Error::TooComplex);
    }
    if reference.is_some_and(|p| !p.is_finite()) || anchors.iter().any(|a| !a.point.is_finite()) {
        return Err(Error::InvalidTarget);
    }
    anchors.sort_unstable_by_key(|a| (a.owner, a.id));
    if anchors
        .windows(2)
        .any(|pair| (pair[0].owner, pair[0].id) == (pair[1].owner, pair[1].id))
    {
        return Err(Error::InvalidTarget);
    }
    checkpoint()?;
    let x = |p: Point| p.x;
    let y = |p: Point| p.y;
    let coordinate = |axis: Axis| -> fn(Point) -> f64 {
        match axis {
            Axis::Horizontal => x,
            Axis::Vertical => y,
        }
    };
    let set = |p: &mut Point, axis: Axis, value| match axis {
        Axis::Horizontal => p.x = value,
        Axis::Vertical => p.y = value,
    };
    if let Operation::Distribute(axis) = operation {
        let get = coordinate(axis);
        anchors.sort_unstable_by(|a, b| {
            get(a.point)
                .total_cmp(&get(b.point))
                .then_with(|| (a.owner, a.id).cmp(&(b.owner, b.id)))
        });
        let first = get(anchors[0].point);
        let last = get(anchors[anchors.len() - 1].point);
        let intervals = (anchors.len() - 1) as f64;
        for index in 1..anchors.len() - 1 {
            if index % 256 == 0 {
                checkpoint()?;
            }
            let t = index as f64 / intervals;
            set(&mut anchors[index].point, axis, first * (1. - t) + last * t);
        }
    } else {
        let min = anchors
            .iter()
            .fold(Point::new(f64::INFINITY, f64::INFINITY), |p, a| {
                Point::new(p.x.min(a.point.x), p.y.min(a.point.y))
            });
        let max = anchors
            .iter()
            .fold(Point::new(f64::NEG_INFINITY, f64::NEG_INFINITY), |p, a| {
                Point::new(p.x.max(a.point.x), p.y.max(a.point.y))
            });
        let center = Point::new(min.x * 0.5 + max.x * 0.5, min.y * 0.5 + max.y * 0.5);
        for (index, anchor) in anchors.iter_mut().enumerate() {
            if index % 256 == 0 {
                checkpoint()?;
            }
            match operation {
                Operation::Align(axis, alignment) => {
                    let get = coordinate(axis);
                    let target = reference.unwrap_or(match alignment {
                        Alignment::Start => min,
                        Alignment::Center => center,
                        Alignment::End => max,
                    });
                    set(&mut anchor.point, axis, get(target));
                }
                Operation::Centers => anchor.point = reference.unwrap_or(center),
                Operation::Distribute(_) => unreachable!(),
            }
        }
    }
    checkpoint()?;
    if anchors.iter().any(|a| !a.point.is_finite()) {
        return Err(Error::InvalidTarget);
    }
    Ok(anchors)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input() -> Vec<Anchor> {
        [
            (8, 0, (10., 5.)),
            (3, 2, (50., 25.)),
            (8, 1, (12., 40.)),
            (1, 0, (35., 9.)),
        ]
        .into_iter()
        .map(|(owner, index, p)| Anchor {
            owner,
            id: NodeId { subpath: 0, index },
            point: p.into(),
        })
        .collect()
    }
    #[test]
    fn source_alignment_changes_only_requested_coordinate_and_uses_explicit_reference() {
        for axis in [Axis::Horizontal, Axis::Vertical] {
            for alignment in [Alignment::Start, Alignment::Center, Alignment::End] {
                for reference in [None, Some(Point::new(7., 11.))] {
                    let result = targets(
                        input(),
                        Operation::Align(axis, alignment),
                        reference,
                        &AtomicBool::new(false),
                    )
                    .unwrap();
                    for a in result {
                        let original = input()
                            .into_iter()
                            .find(|p| (p.owner, p.id) == (a.owner, a.id))
                            .unwrap();
                        let expected = reference.unwrap_or(match alignment {
                            Alignment::Start => (10., 5.).into(),
                            Alignment::Center => (30., 22.5).into(),
                            Alignment::End => (50., 40.).into(),
                        });
                        match axis {
                            Axis::Horizontal => {
                                assert_eq!(a.point, Point::new(expected.x, original.point.y))
                            }
                            Axis::Vertical => {
                                assert_eq!(a.point, Point::new(original.point.x, expected.y))
                            }
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn distribution_fixes_extremes_and_is_stable_across_owners_and_ties() {
        let result = targets(
            input(),
            Operation::Distribute(Axis::Horizontal),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        for (anchor, expected) in result
            .iter()
            .zip([10., 10. + 40. / 3., 10. + 80. / 3., 50.])
        {
            assert!((anchor.point.x - expected).abs() < 1e-12);
        }
        assert_eq!(result[0].point, input()[0].point);
        assert_eq!(result[3].point, input()[1].point);
        let again = targets(
            result.clone(),
            Operation::Distribute(Axis::Horizontal),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(again, result);
        let mut tie = input();
        tie[2].point.x = 10.;
        let result = targets(
            tie,
            Operation::Distribute(Axis::Horizontal),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!((result[0].owner, result[0].id.index), (8, 0));
        assert_eq!((result[1].owner, result[1].id.index), (8, 1));
    }
    #[test]
    fn invalid_duplicate_cancelled_and_extreme_inputs_are_atomic() {
        assert_eq!(
            targets(vec![], Operation::Centers, None, &AtomicBool::new(false)),
            Err(Error::NeedTwo)
        );
        assert_eq!(
            targets(
                input()[..2].to_vec(),
                Operation::Distribute(Axis::Vertical),
                None,
                &AtomicBool::new(false)
            ),
            Err(Error::NeedThree)
        );
        let mut duplicate = input();
        duplicate.push(duplicate[0]);
        assert_eq!(
            targets(duplicate, Operation::Centers, None, &AtomicBool::new(false)),
            Err(Error::InvalidTarget)
        );
        assert_eq!(
            targets(
                input(),
                Operation::Centers,
                Some((f64::NAN, 0.).into()),
                &AtomicBool::new(false)
            ),
            Err(Error::InvalidTarget)
        );
        assert_eq!(
            targets(input(), Operation::Centers, None, &AtomicBool::new(true)),
            Err(Error::Cancelled)
        );
        let mut large = input();
        large[0].point.x = -1e308;
        large[1].point.x = 1e308;
        assert!(targets(
            large,
            Operation::Distribute(Axis::Horizontal),
            None,
            &AtomicBool::new(false)
        )
        .unwrap()
        .iter()
        .all(|a| a.point.is_finite()));
    }
    #[test]
    fn hundred_thousand_source_anchors_remain_bounded_and_noop_repeatable() {
        let input: Vec<_> = (0..100_000)
            .map(|index| Anchor {
                owner: 1,
                id: NodeId { subpath: 0, index },
                point: Point::new(((index * 7919) % 100_000) as f64, index as f64),
            })
            .collect();
        let started = std::time::Instant::now();
        let result = targets(
            input,
            Operation::Distribute(Axis::Horizontal),
            None,
            &AtomicBool::new(false),
        )
        .unwrap();
        eprintln!(
            "node arrangement100k target computation: {:?}",
            started.elapsed()
        );
        assert_eq!(result.len(), 100_000);
        assert_eq!(result.first().unwrap().point.x, 0.);
        assert_eq!(result.last().unwrap().point.x, 99_999.);
    }
}
