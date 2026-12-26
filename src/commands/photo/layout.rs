//! Transformations remain native document commands. Preview polylines never become geometry.
use super::{inside, Bounds, Document, Fault, Proposal, Result, Stop};
use crate::{
    camera::{contour::Map, Point},
    commands::{propose_cancellable, ArtworkCommand},
};
use kurbo::PathEl;
use std::collections::HashSet;
pub struct Review {
    pub proposal: Proposal,
    pub lines: Vec<Vec<Point>>,
}
pub(super) fn footprint(doc: &Document, ids: &[u64]) -> Result<Bounds> {
    if ids.is_empty() || ids.len() > 1024 {
        return Err(Fault::Dimensions);
    }
    let wanted = ids.iter().copied().collect::<HashSet<_>>();
    doc.group_units(ids).map_err(|_| Fault::Stale)?;
    let mut bounds = None::<kurbo::Rect>;
    let mut n = 0;
    for o in doc.objects.iter().filter(|o| wanted.contains(&o.id)) {
        if !o.location.is_page(doc.active_page)
            || !o.visible
            || !doc.layer(o.layer_id).is_some_and(|l| l.view_enabled)
            || o.nesting_role == crate::document::ArtworkNestingRole::NoGo
        {
            return Err(Fault::Stale);
        }
        n += 1;
        let b = o.bounds();
        bounds = Some(bounds.map_or(b, |r| r.union(b)));
    }
    let b = bounds.ok_or(Fault::Stale)?;
    let result = [[b.x0, b.y0], [b.x1, b.y1]];
    if n != ids.len() || !inside(result, doc.page_size()) {
        return Err(Fault::Dimensions);
    }
    Ok(result)
}
impl Review {
    pub(super) fn build(proposal: Proposal, stop: &Stop) -> Result<Self> {
        let mut lines: Vec<Vec<Point>> = Vec::new();
        let wanted = proposal.selection.iter().copied().collect::<HashSet<_>>();
        let mut count = 0;
        for o in proposal
            .document
            .objects
            .iter()
            .filter(|o| wanted.contains(&o.id))
        {
            stop.check()?;
            kurbo::flatten(o.path().elements().iter().copied(), 0.1, |el| {
                count += 1;
                if count > 50000 {
                    return;
                }
                match el {
                    PathEl::MoveTo(p) => lines.push(vec![[p.x, p.y]]),
                    PathEl::LineTo(p) => {
                        if let Some(line) = lines.last_mut() {
                            line.push([p.x, p.y])
                        }
                    }
                    PathEl::ClosePath => {
                        if let Some(line) = lines.last_mut() {
                            line.push(line[0])
                        }
                    }
                    _ => {}
                }
            });
            if count > 50000 {
                return Err(Fault::Dimensions);
            }
        }
        if lines.is_empty() {
            return Err(Fault::Format);
        }
        Ok(Self { proposal, lines })
    }
}
pub(super) fn transform(
    doc: &Document,
    ids: &[u64],
    cmd: ArtworkCommand,
    stop: &Stop,
) -> Result<Proposal> {
    stop.check()?;
    propose_cancellable(doc, ids, cmd, stop.flag()).map_err(|_| Fault::Format)
}
#[derive(Clone, Copy, Debug, Default)]
pub struct CopyTarget {
    pub index: usize,
    pub angle: f64,
    pub shift: Point,
}
pub fn copies(
    doc: &Document,
    ids: &[u64],
    map: &Map,
    sample: usize,
    targets: &[CopyTarget],
    gap: f64,
    stop: &Stop,
) -> Result<Review> {
    let bounds = footprint(doc, ids)?;
    if !map.contains(sample, bounds, gap)
        || targets.is_empty()
        || targets.len() > 64
        || ids.len() * targets.len() > 1024
    {
        return Err(Fault::Dimensions);
    }
    let base = map.pieces[sample].pose;
    let mut draft = Proposal {
        document: doc.clone(),
        selection: vec![],
    };
    let mut placed = HashSet::new();
    for target in targets {
        let index = target.index;
        if !map.similar(sample, index) || !placed.insert(index) {
            return Err(Fault::Stale);
        }
        let center = map.pieces[index].pose.center;
        let pivot = [0, 1].map(|i| center[i] + target.shift[i]);
        let offset = [0, 1].map(|i| pivot[i] - base.center[i]);
        let mut copy = transform(
            &draft.document,
            ids,
            ArtworkCommand::Duplicate { offset },
            stop,
        )?;
        if target.angle != 0. {
            copy = transform(
                &copy.document,
                &copy.selection,
                ArtworkCommand::RotateAbout {
                    degrees: target.angle,
                    pivot,
                },
                stop,
            )?;
        }
        if !map.contains(index, footprint(&copy.document, &copy.selection)?, gap) {
            return Err(Fault::Dimensions);
        }
        draft.selection.extend(copy.selection);
        draft.document = copy.document;
    }
    Review::build(draft, stop)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        camera::{contour, region::Grid, Frame},
        document::Geometry,
    };
    #[test]
    fn only_approved_copies_are_published_as_a_single_proposal() {
        let stop = Stop::default();
        let grid = Grid {
            origin: [0., 0.],
            step: [1., 1.],
            dims: [200, 150],
        };
        let frame = Frame::generate(grid.dims, &stop, |[x, y]| {
            [if (10. ..60.).contains(&(x % 100.)) && (20. ..60.).contains(&y) {
                220
            } else {
                0
            }; 3]
        })
        .unwrap();
        let map = contour::trace(&frame, grid, 110, true, &[], &stop).unwrap();
        let mut d = Document::default();
        let id = d.add("A", Geometry::Rectangle, [25., 30.], [20., 10.]);
        let target = CopyTarget {
            index: 1,
            angle: 180.,
            shift: [0., 0.],
        };
        let run = |targets: &[CopyTarget]| copies(&d, &[id], &map, 0, targets, 1., &stop);
        let plan = run(&[target]).unwrap();
        assert_eq!(plan.proposal.selection.len(), 1);
        assert_eq!(plan.proposal.document.objects.len(), 2);
        let p = plan.proposal.document.objects[1].bounds();
        assert!((p.x0 - 125.).abs() < 1e-8 && (p.y0 - 40.).abs() < 1e-8);
        assert!(run(&[target, target]).is_err());
        assert!(run(&[CopyTarget { index: 0, ..target }]).is_err());
        assert!(run(&[CopyTarget {
            shift: [15., 0.],
            ..target
        }])
        .is_err());
        assert_eq!(d.objects.len(), 1);
        stop.cancel();
        assert!(run(&[target]).is_err());
    }
}
