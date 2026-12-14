//! Conservative parallel-line coverage; integer lattice endpoints never move a cut.
use super::*;

#[derive(Clone, Copy)]
struct Retained {
    start: GridPoint,
    end: GridPoint,
    owner: u64,
}

pub(super) fn subtract_near(
    segments: &[Segment],
    owners: &[u64],
    tolerance_um: u32,
    limits: Limits,
    cancel: &AtomicBool,
) -> Result<Coverage, String> {
    if owners.len() != segments.len() || segments.len() > limits.segments || tolerance_um > 1000 {
        return Err("Invalid shared-cut tolerance input or segment budget".into());
    }
    let mut groups = BTreeMap::<(u64, i64, i64), BTreeMap<i128, Vec<Retained>>>::new();
    let mut result = Coverage {
        fragments: Vec::new(),
        comparisons: 0,
    };
    for (source_index, segment) in segments.iter().copied().enumerate() {
        check_cancel(cancel)?;
        let line = key(segment)?;
        let dx = i128::from(line.dx);
        let dy = i128::from(line.dy);
        let norm = dx * dx + dy * dy;
        // L1 bounds the Euclidean norm without floating-point search rounding.
        let radius = i128::from(tolerance_um) * (dx.abs() + dy.abs());
        let squared_limit = i128::from(tolerance_um).pow(2) * norm;
        let reversed = i128::from(segment.end[0]) - i128::from(segment.start[0]) < 0
            || (segment.end[0] == segment.start[0] && segment.end[1] < segment.start[1]);
        let (start, end) = if reversed {
            (segment.end, segment.start)
        } else {
            (segment.start, segment.end)
        };
        let count = gcd(
            i64::from(end[0]) - i64::from(start[0]),
            i64::from(end[1]) - i64::from(start[1]),
        )
        .abs();
        let count = i128::from(count);
        let lines = groups.entry((line.scope, line.dx, line.dy)).or_default();
        let mut covered = Vec::new();
        for (offset, spans) in lines.range(line.offset - radius..=line.offset + radius) {
            let separation = *offset - line.offset;
            if separation * separation > squared_limit {
                continue;
            }
            for span in spans {
                check_cancel(cancel)?;
                result.comparisons += 1;
                if result.comparisons > limits.comparisons {
                    return Err("Shared-cut comparison limit exceeded".into());
                }
                if separation != 0 && span.owner == owners[source_index] {
                    continue;
                }
                let project = |point: GridPoint| {
                    (i128::from(point[0]) - i128::from(start[0])) * dx
                        + (i128::from(point[1]) - i128::from(start[1])) * dy
                };
                let a = project(span.start);
                let b = project(span.end);
                let low = (-(-a.min(b)).div_euclid(norm)).max(0);
                let high = a.max(b).div_euclid(norm).min(count);
                if low < high {
                    covered
                        .try_reserve(1)
                        .map_err(|_| "Not enough memory for shared-cut matches")?;
                    covered.push((low, high));
                }
            }
        }
        covered.sort_unstable();
        let mut cursor = 0;
        let mut remaining = Vec::new();
        remaining
            .try_reserve(covered.len() + 1)
            .map_err(|_| "Not enough memory for shared-cut fragments")?;
        for (low, high) in covered {
            if low > cursor {
                remaining.push((cursor, low));
            }
            cursor = cursor.max(high);
        }
        if cursor < count {
            remaining.push((cursor, count));
        }
        let point = |k: i128| -> Result<GridPoint, String> {
            Ok([
                i32::try_from(i128::from(start[0]) + k * dx)
                    .map_err(|_| "Shared-cut coordinate overflow")?,
                i32::try_from(i128::from(start[1]) + k * dy)
                    .map_err(|_| "Shared-cut coordinate overflow")?,
            ])
        };
        let first = result.fragments.len();
        for (low, high) in remaining {
            let a = point(low)?;
            let b = point(high)?;
            push_fragment(&mut result, limits, source_index, a, b)?;
            let spans = lines.entry(line.offset).or_default();
            spans
                .try_reserve(1)
                .map_err(|_| "Not enough memory for retained shared cuts")?;
            spans.push(Retained {
                start: a,
                end: b,
                owner: owners[source_index],
            });
        }
        if reversed {
            result.fragments[first..].reverse();
            for fragment in &mut result.fragments[first..] {
                std::mem::swap(&mut fragment.start, &mut fragment.end);
            }
        }
    }
    check_cancel(cancel)?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn run(segments: &[Segment], owners: &[u64], tolerance: u32) -> Coverage {
        subtract_near(
            segments,
            owners,
            tolerance,
            Limits::default(),
            &AtomicBool::new(false),
        )
        .unwrap()
    }
    fn line(y: i32) -> Segment {
        Segment {
            start: [0, y],
            end: [10_000, y],
            scope: 0,
        }
    }
    #[test]
    fn threshold_is_inclusive_and_near_matches_never_chain() {
        for (gap, count) in [(24, 1), (25, 1), (26, 2)] {
            assert_eq!(
                run(&[line(0), line(gap)], &[1, 2], 25).fragments.len(),
                count
            );
        }
        let result = run(&[line(0), line(20), line(40)], &[1, 2, 3], 25);
        assert_eq!(
            result
                .fragments
                .iter()
                .map(|f| f.source_index)
                .collect::<Vec<_>>(),
            vec![0, 2]
        );
    }
    #[test]
    fn partial_reverse_preserves_original_grid_and_source_direction() {
        let first = Segment {
            start: [2000, 0],
            end: [8000, 0],
            scope: 0,
        };
        let second = Segment {
            start: [10_000, 25],
            end: [0, 25],
            scope: 0,
        };
        let result = run(&[first, second], &[1, 2], 25);
        assert_eq!(
            result.fragments[1],
            Fragment {
                source_index: 1,
                start: [10_000, 25],
                end: [8000, 25]
            }
        );
        assert_eq!(
            result.fragments[2],
            Fragment {
                source_index: 1,
                start: [2000, 25],
                end: [0, 25]
            }
        );
    }
    #[test]
    fn same_object_slots_angles_and_separate_passes_are_retained() {
        assert_eq!(run(&[line(0), line(20)], &[1, 1], 25).fragments.len(), 2);
        let mut angled = line(20);
        angled.end[1] = 21;
        assert_eq!(run(&[line(0), angled], &[1, 2], 25).fragments.len(), 2);
        let mut pass = line(20);
        pass.scope = 1;
        assert_eq!(run(&[line(0), pass], &[1, 2], 25).fragments.len(), 2);
    }
    #[test]
    fn diagonal_distance_uses_normal_distance_and_inner_lattice_clipping() {
        let a = Segment {
            start: [0, 0],
            end: [1000, 1000],
            scope: 0,
        };
        let b = Segment {
            start: [0, 25],
            end: [1000, 1025],
            scope: 0,
        };
        let result = run(&[a, b], &[1, 2], 25);
        assert_eq!(
            result.fragments[1],
            Fragment {
                source_index: 1,
                start: [987, 1012],
                end: [1000, 1025]
            }
        );
        assert_eq!(run(&[a, b], &[1, 2], 17).fragments.len(), 2);
    }
    #[test]
    fn cancelled_and_budget_exhausted_never_publish_partial_coverage() {
        assert!(subtract_near(
            &[line(0)],
            &[1],
            25,
            Limits::default(),
            &AtomicBool::new(true)
        )
        .is_err());
        let limits = Limits {
            comparisons: 0,
            ..Default::default()
        };
        assert!(subtract_near(
            &[line(0), line(20)],
            &[1, 2],
            25,
            limits,
            &AtomicBool::new(false)
        )
        .is_err());
    }
}
