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
/// The four targets live exclusively in the editor. Apply one rigid world map
/// to the approved objects, never to the page, camera or preview plan.
pub fn register_print(
    doc: &Document,
    ids: &[u64],
    grid: crate::camera::region::Grid,
    model: [Point; 4],
    measured: [Point; 4],
    stop: &Stop,
) -> Result<Review> {
    let fit = crate::camera::registration::register(model, measured)?;
    let source = footprint(doc, ids)?;
    let clear = |[a, b]: Bounds, marks: [Point; 4]| {
        marks
            .iter()
            .all(|p| (0..2).any(|i| p[i] < a[i] - 2. || p[i] > b[i] + 2.))
    };
    if !clear(source, model) {
        return Err(Fault::InvalidTarget);
    }
    let rotated = transform(
        doc,
        ids,
        ArtworkCommand::RotateAbout {
            degrees: fit.degrees,
            pivot: [0., 0.],
        },
        stop,
    )?;
    let result = transform(
        &rotated.document,
        ids,
        ArtworkCommand::Translate { delta: fit.delta },
        stop,
    )?;
    let target = footprint(&result.document, ids)?;
    let [a, b] = grid.bounds([[0, 0], grid.dims])?;
    if !clear(target, measured) || (0..2).any(|i| target[0][i] < a[i] || target[1][i] > b[i]) {
        return Err(Fault::Dimensions);
    }
    Review::build(result, stop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        camera::{contour, region::Grid, Frame},
        document::Geometry,
    };
    #[test]
    fn print_registration_does_not_add_marks_or_scale_the_artwork() {
        let mut d = Document::default();
        d.pages[0].size = [400., 400.];
        let id = d.add("Print", Geometry::Ellipse, [170., 154.], [30., 20.]);
        let model = crate::camera::registration::NOMINAL.map(|p| p.map(|v| v * 400.));
        let ground = crate::camera::registration::Fit {
            degrees: 3.,
            delta: [12., -8.],
            residual: 0.,
            check: 0.,
        };
        let grid = Grid {
            origin: [20.; 2],
            dims: [720, 720],
            step: [0.5; 2],
        };
        let result = register_print(
            &d,
            &[id],
            grid,
            model,
            model.map(|p| ground.map(p)),
            &Stop::default(),
        )
        .unwrap()
        .proposal;
        assert_eq!(result.document.objects.len(), 1);
        let o = &result.document.objects[0];
        assert_eq!(o.size, d.objects[0].size);
        let p = o.bounds().center();
        let [x, y] = ground.map([185., 164.]);
        assert!((x - p.x).hypot(y - p.y) < 0.001);
    }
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
