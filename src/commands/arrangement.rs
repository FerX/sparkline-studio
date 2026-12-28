//! Explicit arrangement references and physical spacing; source geometry is immutable.
use super::*;
use crate::document::ArtworkLocation;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ArrangementReference {
    #[default]
    Selection,
    Page(u64),
    Object(u64),
}

fn checked_bounds(bounds: Rect) -> Result<Rect, String> {
    if [bounds.x0, bounds.y0, bounds.x1, bounds.y1]
        .iter()
        .all(|v| v.is_finite())
    {
        Ok(bounds)
    } else {
        Err("Arrangement bounds must be finite".into())
    }
}
fn coordinate(bounds: Rect, axis: Axis, alignment: Alignment) -> f64 {
    match (axis, alignment) {
        (Axis::Horizontal, Alignment::Start) => bounds.x0,
        (Axis::Horizontal, Alignment::Center) => bounds.center().x,
        (Axis::Horizontal, Alignment::End) => bounds.x1,
        (Axis::Vertical, Alignment::Start) => bounds.y0,
        (Axis::Vertical, Alignment::Center) => bounds.center().y,
        (Axis::Vertical, Alignment::End) => bounds.y1,
    }
}
fn reference_bounds(
    source: &Document,
    units: &[ArrangementUnit],
    reference: ArrangementReference,
    selection_bounds: Rect,
    scope: Option<GroupId>,
    cancel: Option<&AtomicBool>,
) -> Result<Rect, String> {
    let location = source
        .objects
        .iter()
        .find(|o| o.id == units[0].ids[0])
        .ok_or("Missing selected artwork")?
        .location;
    checked_bounds(match reference {
        ArrangementReference::Selection => selection_bounds,
        ArrangementReference::Page(id) => {
            if location != ArtworkLocation::Page(id) {
                return Err("Page reference must own the selected artwork".into());
            }
            let page = source
                .pages
                .iter()
                .find(|p| p.id == id)
                .ok_or("Reference Page no longer exists")?;
            Rect::new(0., 0., page.size[0], page.size[1])
        }
        ArrangementReference::Object(id) => {
            if scope.is_some_and(|parent| {
                !source
                    .groups
                    .iter()
                    .any(|g| g.id == parent && g.member_ids.contains(&id))
            }) {
                return Err("Reference is outside the edited group".into());
            }
            // Resolve exactly the direct unit listed in the inspector. Use a
            // single pass even if the key represents thousands of objects.
            let members = source
                .group_unit_in(id, scope)
                .map(|g| g.member_ids.iter().copied().collect::<HashSet<_>>());
            let mut bounds: Option<Rect> = None;
            for object in &source.objects {
                check_cancelled(cancel)?;
                if !members
                    .as_ref()
                    .map_or(object.id == id, |m| m.contains(&object.id))
                {
                    continue;
                }

                if object.location != location {
                    return Err(
                        "Reference artwork must have the same Page or Unplaced owner".into(),
                    );
                }
                let next = checked_bounds(object.bounds())?;
                bounds = Some(bounds.map_or(next, |old| old.union(next)));
            }
            bounds.ok_or("Empty reference group")?
        }
    })
}

pub(super) struct AlignmentRequest {
    pub scope: Option<GroupId>,
    pub axis: Option<Axis>,
    pub alignment: Alignment,
    pub reference: ArrangementReference,
    pub as_block: bool,
}
pub(super) fn align(
    source: &Document,
    units: &[ArrangementUnit],
    bounds: Rect,
    request: AlignmentRequest,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<AffinePlacement>, String> {
    let AlignmentRequest {
        scope,
        axis,
        alignment,
        reference,
        as_block,
    } = request;
    if matches!(reference, ArrangementReference::Selection) && (units.len() < 2 || as_block) {
        return Err("Selection alignment requires two units and individual movement".into());
    }
    let reference_bounds = reference_bounds(source, units, reference, bounds, scope, cancel)?;
    if as_block
        && matches!(reference, ArrangementReference::Object(id) if units.iter().any(|u| u.ids.contains(&id)))
    {
        return Err(
            "Choose a reference outside the selection to move the selection as a block".into(),
        );
    }
    units
        .iter()
        .map(|unit| {
            check_cancelled(cancel)?;
            checked_bounds(unit.bounds)?;
            if matches!(reference, ArrangementReference::Object(id) if unit.ids.contains(&id)) {
                return Ok(AffinePlacement::identity());
            }
            let moving = if as_block { bounds } else { unit.bounds };
            let mut delta = [0., 0.];
            for direction in [Axis::Horizontal, Axis::Vertical] {
                if axis.is_none_or(|axis| axis_index(axis) == axis_index(direction)) {
                    delta[axis_index(direction)] =
                        coordinate(reference_bounds, direction, alignment)
                            - coordinate(moving, direction, alignment);
                }
            }
            AffinePlacement::new([1., 0., 0., 1., delta[0], delta[1]])
        })
        .collect()
}

/// Partition unit indices into rows (horizontal axis) or columns (vertical axis).
///
/// A unit joins the line it overlaps most on the cross axis when that overlap is
/// at least half of the smaller cross extent; a line's extent is its members' union.
fn lines(
    units: &[ArrangementUnit],
    axis: Axis,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<Vec<usize>>, String> {
    let cross = match axis {
        Axis::Horizontal => Axis::Vertical,
        Axis::Vertical => Axis::Horizontal,
    };
    let extent = |b: Rect| {
        (
            coordinate(b, cross, Alignment::Start),
            coordinate(b, cross, Alignment::End),
        )
    };
    let mut order: Vec<usize> = (0..units.len()).collect();
    order.sort_by(|a, b| {
        extent(units[*a].bounds)
            .0
            .total_cmp(&extent(units[*b].bounds).0)
            .then_with(|| units[*a].ids.iter().min().cmp(&units[*b].ids.iter().min()))
    });
    let mut found: Vec<((f64, f64), Vec<usize>)> = Vec::new();
    for index in order {
        check_cancelled(cancel)?;
        let (start, end) = extent(units[index].bounds);
        let mut best: Option<(usize, f64)> = None;
        for (line, ((line_start, line_end), _)) in found.iter().enumerate() {
            let overlap = end.min(*line_end) - start.max(*line_start);
            let smaller = (end - start).min(line_end - line_start);
            if overlap >= 0. && overlap >= smaller / 2. && best.is_none_or(|(_, old)| overlap > old)
            {
                best = Some((line, overlap));
            }
        }
        match best {
            Some((line, _)) => {
                let (range, members) = &mut found[line];
                *range = (range.0.min(start), range.1.max(end));
                members.push(index);
            }
            None => found.push(((start, end), vec![index])),
        }
    }
    Ok(found.into_iter().map(|(_, members)| members).collect())
}

/// Physical spacing along one axis. `single_line` queues every unit together;
/// otherwise an exact gap is applied separately inside each row or column.
pub(super) fn gaps(
    units: &[ArrangementUnit],
    axis: Axis,
    gap_mm: Option<f64>,
    single_line: bool,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<AffinePlacement>, String> {
    if units.len() < if gap_mm.is_some() { 2 } else { 3 } {
        return Err("Select more complete units for physical spacing".into());
    }
    if gap_mm.is_some_and(|v| !v.is_finite() || v < 0.) {
        return Err("Gap must be finite and nonnegative".into());
    }
    if gap_mm.is_none() && !single_line {
        return Err("Equal gaps between fixed extremes use a single line".into());
    }
    for unit in units.iter() {
        check_cancelled(cancel)?;
        checked_bounds(unit.bounds)?;
    }
    let start = |b: Rect| coordinate(b, axis, Alignment::Start);
    let end = |b: Rect| coordinate(b, axis, Alignment::End);
    let mut queues = if single_line {
        vec![(0..units.len()).collect::<Vec<_>>()]
    } else {
        lines(units, axis, cancel)?
    };
    if queues.iter().all(|queue| queue.len() < 2) {
        return Err(
            "No selected objects share a row or column; turn on Single line to queue them all"
                .into(),
        );
    }
    let mut deltas = vec![0.; units.len()];
    for queue in &mut queues {
        check_cancelled(cancel)?;
        queue.sort_by(|a, b| {
            start(units[*a].bounds)
                .total_cmp(&start(units[*b].bounds))
                .then_with(|| units[*a].ids.iter().min().cmp(&units[*b].ids.iter().min()))
        });
        let first = start(units[queue[0]].bounds);
        let gap = match gap_mm {
            Some(gap) => gap,
            None => {
                let span = end(units[*queue.last().unwrap()].bounds) - first;
                let occupied: f64 = queue
                    .iter()
                    .map(|index| end(units[*index].bounds) - start(units[*index].bounds))
                    .sum();
                let free = span - occupied;
                if free < 0. {
                    return Err(
                        "Not enough space between fixed extremes for nonnegative equal gaps".into(),
                    );
                }
                free / (queue.len() - 1) as f64
            }
        };
        let mut cursor = first;
        let last = queue.len() - 1;
        for (position, index) in queue.iter().enumerate() {
            check_cancelled(cancel)?;
            let bounds = units[*index].bounds;
            // Preserve the exact original extreme placements for equal spacing.
            if position != 0 && !(gap_mm.is_none() && position == last) {
                deltas[*index] = cursor - start(bounds);
            }
            cursor += end(bounds) - start(bounds) + gap;
        }
    }
    deltas
        .into_iter()
        .map(|value| {
            let mut delta = [0., 0.];
            delta[axis_index(axis)] = value;
            AffinePlacement::new([1., 0., 0., 1., delta[0], delta[1]])
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> Document {
        let mut d = Document::default();
        d.add("A", Geometry::Rectangle, [10., 20.], [10., 10.]);
        d.add("B", Geometry::Rectangle, [35., 45.], [20., 15.]);
        d.add("C", Geometry::Rectangle, [100., 80.], [30., 20.]);
        d
    }
    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }
    fn align_to(
        reference: ArrangementReference,
        axis: Option<Axis>,
        alignment: Alignment,
        as_block: bool,
    ) -> ArtworkCommand {
        ArtworkCommand::AlignTo {
            reference,
            axis,
            alignment,
            as_block,
        }
    }
    #[test]
    fn page_single_unit_uses_local_coordinates_not_page_origin() {
        let mut d = fixture();
        d.pages[0].origin = [300., 500.];
        let p = propose(
            &d,
            &[1],
            align_to(
                ArrangementReference::Page(d.active_page),
                None,
                Alignment::Center,
                false,
            ),
        )
        .unwrap();
        let b = p.document.objects[0].bounds();
        close(b.center().x, d.page_size()[0] / 2.);
        close(b.center().y, d.page_size()[1] / 2.);
        assert_eq!(d.objects[0].geometry, p.document.objects[0].geometry);
        assert_eq!(d.objects[1], p.document.objects[1]);
    }
    #[test]
    fn equal_physical_gaps_keep_extremes_and_differ_from_center_distribution() {
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let d = fixture();
            let p = propose(
                &d,
                &[3, 1, 2],
                ArtworkCommand::DistributeGaps {
                    axis,
                    gap_mm: None,
                    single_line: true,
                },
            )
            .unwrap();
            assert_eq!(d.objects[0], p.document.objects[0]);
            assert_eq!(d.objects[2], p.document.objects[2]);
            let b: Vec<_> = p.document.objects.iter().map(|o| o.bounds()).collect();
            close(
                coordinate(b[1], axis, Alignment::Start) - coordinate(b[0], axis, Alignment::End),
                coordinate(b[2], axis, Alignment::Start) - coordinate(b[1], axis, Alignment::End),
            );
            for (old, new) in d.objects.iter().zip(&p.document.objects) {
                assert_eq!(old.geometry, new.geometry);
                assert_eq!(old.size, new.size);
            }
        }
    }
    #[test]
    fn exact_gap_is_measured_between_bounds_with_stable_spatial_order() {
        for axis in [Axis::Horizontal, Axis::Vertical] {
            for gap in [0., 0.000_123_456, 5.25] {
                let d = fixture();
                let a = propose(
                    &d,
                    &[3, 2, 1],
                    ArtworkCommand::DistributeGaps {
                        axis,
                        gap_mm: Some(gap),
                        single_line: true,
                    },
                )
                .unwrap();
                let b = propose(
                    &d,
                    &[1, 3, 2],
                    ArtworkCommand::DistributeGaps {
                        axis,
                        gap_mm: Some(gap),
                        single_line: true,
                    },
                )
                .unwrap();
                assert_eq!(a.document, b.document);
                assert_eq!(d.objects[0], a.document.objects[0]);
                for pair in a.document.objects.windows(2) {
                    close(
                        coordinate(pair[1].bounds(), axis, Alignment::Start)
                            - coordinate(pair[0].bounds(), axis, Alignment::End),
                        gap,
                    );
                }
            }
        }
    }
    #[test]
    fn key_group_is_fixed_selected_or_external_and_complete_groups_move_together() {
        let mut d = fixture();
        let owner = d.objects[0].location;
        d.create_group(owner, "Anchor", &[1, 2]).unwrap();
        let p = propose(
            &d,
            &[3],
            align_to(
                ArrangementReference::Object(2),
                Some(Axis::Horizontal),
                Alignment::Start,
                false,
            ),
        )
        .unwrap();
        assert_eq!(d.objects[0], p.document.objects[0]);
        assert_eq!(d.objects[1], p.document.objects[1]);
        close(p.document.objects[2].bounds().x0, 10.);
        let p = propose(
            &d,
            &[1, 2, 3],
            align_to(
                ArrangementReference::Object(2),
                None,
                Alignment::Center,
                false,
            ),
        )
        .unwrap();
        assert_eq!(d.objects[0], p.document.objects[0]);
        assert_eq!(d.objects[1], p.document.objects[1]);
        let p = propose(
            &d,
            &[1, 2],
            align_to(
                ArrangementReference::Object(3),
                None,
                Alignment::Center,
                true,
            ),
        )
        .unwrap();
        let delta = p.document.objects[0].bounds().center() - d.objects[0].bounds().center();
        assert_eq!(
            p.document.objects[1].bounds().center() - d.objects[1].bounds().center(),
            delta
        );
        assert_eq!(d.objects[2], p.document.objects[2]);
        assert_eq!(d.groups, p.document.groups);
    }
    #[test]
    fn block_page_alignment_preserves_internal_offsets_and_rotated_source() {
        let mut d = fixture();
        d.objects[1].placement = AffinePlacement::new([0., 1., -1., 0., 120., 0.]).unwrap();
        let p = propose(
            &d,
            &[1, 2, 3],
            align_to(
                ArrangementReference::Page(d.active_page),
                None,
                Alignment::Center,
                true,
            ),
        )
        .unwrap();
        let delta = p.document.objects[0].bounds().center() - d.objects[0].bounds().center();
        let mut all = None;
        for (old, new) in d.objects.iter().zip(&p.document.objects) {
            assert_eq!(old.geometry, new.geometry);
            assert_eq!(old.size, new.size);
            let shift = new.bounds().center() - old.bounds().center();
            close(shift.x, delta.x);
            close(shift.y, delta.y);
            all = Some(all.map_or(new.bounds(), |b: Rect| b.union(new.bounds())));
        }
        close(all.unwrap().center().x, d.page_size()[0] / 2.);
        close(all.unwrap().center().y, d.page_size()[1] / 2.);
    }
    #[test]
    fn invalid_reference_partial_group_gap_and_cancel_refuse_without_source_changes() {
        let mut d = fixture();
        d.create_group(d.objects[0].location, "Pair", &[1, 2])
            .unwrap();
        let before = d.clone();
        for cmd in [
            align_to(
                ArrangementReference::Object(999),
                None,
                Alignment::Center,
                false,
            ),
            align_to(
                ArrangementReference::Page(999),
                None,
                Alignment::Center,
                false,
            ),
            align_to(
                ArrangementReference::Object(1),
                None,
                Alignment::Center,
                true,
            ),
            align_to(
                ArrangementReference::Selection,
                None,
                Alignment::Center,
                true,
            ),
        ] {
            assert!(propose(&d, &[1, 2, 3], cmd).is_err());
            assert_eq!(d, before);
        }
        assert!(propose(
            &d,
            &[1, 3],
            ArtworkCommand::DistributeGaps {
                axis: Axis::Horizontal,
                gap_mm: Some(5.),
                single_line: true,
            }
        )
        .is_err());
        for gap in [-1., f64::NAN, f64::INFINITY] {
            assert!(propose(
                &d,
                &[1, 2, 3],
                ArtworkCommand::DistributeGaps {
                    axis: Axis::Horizontal,
                    gap_mm: Some(gap),
                    single_line: true,
                }
            )
            .is_err());
        }
        assert!(propose_cancellable(
            &d,
            &[1, 2, 3],
            align_to(
                ArrangementReference::Page(d.active_page),
                None,
                Alignment::Center,
                true
            ),
            &AtomicBool::new(true)
        )
        .is_err());
        assert_eq!(d, before);
    }
    /// Two text-like rows, or two columns when `transpose` swaps the axes.
    fn two_lines(transpose: bool) -> Document {
        let mut d = Document::default();
        for (name, along, cross, length) in [
            ("A", 0., 10., 8.),
            ("B", 20., 10., 5.),
            ("C", 40., 10., 12.),
            ("D", 1., 30., 6.),
            ("E", 21., 30., 9.),
            ("F", 45., 30., 4.),
        ] {
            let (origin, size) = if transpose {
                ([cross, along], [10., length])
            } else {
                ([along, cross], [length, 10.])
            };
            d.add(name, Geometry::Rectangle, origin, size);
        }
        d
    }
    fn exact(axis: Axis, gap: f64, single_line: bool) -> ArtworkCommand {
        ArtworkCommand::DistributeGaps {
            axis,
            gap_mm: Some(gap),
            single_line,
        }
    }
    #[test]
    fn exact_gap_spaces_each_row_or_column_apart_742() {
        for (axis, transpose) in [(Axis::Horizontal, false), (Axis::Vertical, true)] {
            for gap in [0., 1.] {
                let d = two_lines(transpose);
                let ids = [6, 2, 4, 1, 5, 3];
                let p = propose(&d, &ids, exact(axis, gap, false)).unwrap();
                let start = |index: usize| {
                    coordinate(p.document.objects[index].bounds(), axis, Alignment::Start)
                };
                for (index, expected) in [
                    (0, 0.),
                    (1, 8. + gap),
                    (2, 13. + 2. * gap),
                    (3, 1.),
                    (4, 7. + gap),
                    (5, 16. + 2. * gap),
                ] {
                    close(start(index), expected);
                }
                let cross = if transpose {
                    Axis::Horizontal
                } else {
                    Axis::Vertical
                };
                for (old, new) in d.objects.iter().zip(&p.document.objects) {
                    assert_eq!(old.geometry, new.geometry);
                    close(
                        coordinate(old.bounds(), cross, Alignment::Start),
                        coordinate(new.bounds(), cross, Alignment::Start),
                    );
                }
                assert_eq!(d.objects[0], p.document.objects[0]);
                assert_eq!(d.objects[3], p.document.objects[3]);
                // The explicit single queue still interleaves both lines.
                let queued = propose(&d, &ids, exact(axis, gap, true)).unwrap();
                close(
                    coordinate(queued.document.objects[1].bounds(), axis, Alignment::Start),
                    8. + 6. + 2. * gap,
                );
            }
        }
    }
    #[test]
    fn touching_descender_keeps_rows_apart_and_small_marks_stay_in_their_row_742() {
        let mut d = Document::default();
        d.add("g", Geometry::Rectangle, [0., 10.], [6., 13.]);
        d.add("a", Geometry::Rectangle, [20., 10.], [6., 10.]);
        d.add("comma", Geometry::Rectangle, [40., 18.], [2., 3.]);
        d.add("H", Geometry::Rectangle, [2., 22.], [7., 10.]);
        d.add("I", Geometry::Rectangle, [30., 22.], [3., 10.]);
        let p = propose(&d, &[1, 2, 3, 4, 5], exact(Axis::Horizontal, 1., false)).unwrap();
        let x0 = |index: usize| p.document.objects[index].bounds().x0;
        for (index, expected) in [(0, 0.), (1, 7.), (2, 14.), (3, 2.), (4, 10.)] {
            close(x0(index), expected);
        }
    }
    #[test]
    fn rows_without_companions_equal_gaps_by_row_and_cancel_refuse_unchanged_742() {
        let d = fixture();
        let before = d.clone();
        let error = propose(&d, &[1, 2, 3], exact(Axis::Horizontal, 1., false))
            .err()
            .unwrap();
        assert!(error.contains("Single line"), "{error}");
        assert!(propose(
            &two_lines(false),
            &[1, 2, 3, 4, 5, 6],
            ArtworkCommand::DistributeGaps {
                axis: Axis::Horizontal,
                gap_mm: None,
                single_line: false,
            },
        )
        .is_err());
        assert!(propose_cancellable(
            &two_lines(false),
            &[1, 2, 3, 4, 5, 6],
            exact(Axis::Horizontal, 1., false),
            &AtomicBool::new(true),
        )
        .is_err());
        assert_eq!(d, before);
    }
    #[test]
    fn insufficient_free_space_and_cross_owner_key_are_explicit_errors() {
        let mut d = fixture();
        d.objects[1].origin = [12., 20.];
        d.objects[2].origin = [14., 20.];
        let error = propose(
            &d,
            &[1, 2, 3],
            ArtworkCommand::DistributeGaps {
                axis: Axis::Horizontal,
                gap_mm: None,
                single_line: true,
            },
        )
        .err()
        .unwrap();
        assert!(error.contains("space"));
        d.objects[2].location = ArtworkLocation::Unplaced {
            unplaced_job: d.jobs[0].id,
        };
        assert!(propose(
            &d,
            &[1, 2],
            align_to(
                ArrangementReference::Object(3),
                None,
                Alignment::Center,
                false
            )
        )
        .is_err());
    }
}
