//! Conservative negative space for the existing solver. No permanent artwork for stock.
use super::{
    layout::{footprint, Review},
    Document, Fault, Proposal, Result, Stop,
};
use crate::{
    camera::{contour::Map, Point},
    nesting_host::{self, NestingDestination, NestingSettings, SearchDuration},
};
use sparkline_nesting::{
    CancellationToken, GeometryAuthority, NestService, Point as Vertex, Region,
};

fn rectangle([x, y]: Point, [r, b]: Point) -> Region {
    Region {
        outer: [[x, y], [r, y], [r, b], [x, b]]
            .map(|[x, y]| Vertex { x, y })
            .to_vec(),
        holes: vec![],
        authority: GeometryAuthority::ExactPolygon,
    }
}

#[derive(Clone, Copy)]
pub struct Stock {
    pub piece: usize,
    pub reserve: f64,
    pub spacing: f64,
    pub error: f64,
}
impl Stock {
    fn exclusions(self, map: &Map, page: Point, stop: &Stop) -> Result<Vec<Region>> {
        let mut obstacles = Vec::<Region>::new();
        const N: usize = 48;
        let edge =
            |x: usize, y: usize| [page[0] * x as f64 / N as f64, page[1] * y as f64 / N as f64];
        let mut any = false;
        for y in 0..N {
            stop.check()?;
            let mut start = None;
            for x in 0..=N {
                let occupied = x < N
                    && !map.contains(
                        self.piece,
                        [edge(x, y), edge(x + 1, y + 1)],
                        self.reserve + self.error,
                    );
                if occupied {
                    start.get_or_insert(x);
                    continue;
                }
                if x < N {
                    any = true
                }
                if let Some(first) = start.take() {
                    let [l, t] = edge(first, y);
                    let [r, b] = edge(x, y + 1);
                    if let Some(last) = obstacles.iter_mut().rev().find(|region| {
                        region.outer[0].x == l && region.outer[1].x == r && region.outer[2].y == t
                    }) {
                        last.outer[2].y = b;
                        last.outer[3].y = b;
                    } else {
                        obstacles.push(rectangle([l, t], [r, b]));
                    }
                }
            }
        }
        if !any || obstacles.len() > 256 {
            return Err(Fault::Dimensions);
        }
        Ok(obstacles)
    }
    pub fn nest(
        self,
        doc: &Document,
        revision: u64,
        ids: &[u64],
        map: &Map,
        stop: &Stop,
    ) -> Result<Review> {
        stop.check()?;
        footprint(doc, ids)?;
        if ![self.error, self.reserve, self.spacing]
            .iter()
            .all(|v| (0. ..=100.).contains(v))
        {
            return Err(Fault::Dimensions);
        }
        let settings = NestingSettings {
            destination: NestingDestination::ActivePage,
            edge_margin_mm: 0.,
            spacing_mm: self.spacing,
            duration: SearchDuration::Custom,
            custom_seconds: 4.,
            memory_mib: 128,
            ..Default::default()
        };
        let mut capture = nesting_host::capture_document_cancellable(
            doc,
            revision,
            ids,
            settings.tolerance_mm,
            true,
            stop.flag(),
        )
        .map_err(|_| Fault::Format)?;
        let captured = capture
            .source_units
            .values()
            .flat_map(|u| u.member_ids.iter().copied())
            .collect::<std::collections::BTreeSet<_>>();
        if captured != ids.iter().copied().collect() {
            return Err(Fault::Stale);
        }
        let current = capture
            .job_pages
            .iter_mut()
            .find(|p| p.page_id == doc.active_page)
            .ok_or(Fault::Stale)?;
        current
            .obstacles
            .extend(self.exclusions(map, doc.page_size(), stop)?);
        // The normal nesting tool can ignore hidden artwork. Here a hidden
        // obstacle or follower still occupies stock.
        for o in doc.objects.iter().filter(|o| {
            o.location.is_page(doc.active_page)
                && !ids.contains(&o.id)
                && (!o.visible || o.nesting_role == crate::document::ArtworkNestingRole::Follower)
        }) {
            let r = o.bounds().inflate(0.01, 0.01);
            current
                .obstacles
                .push(rectangle([r.x0, r.y0], [r.x1, r.y1]));
        }
        let request = capture.request(&settings).map_err(|_| Fault::Format)?;
        stop.check()?;
        let token = CancellationToken::default();
        let solve = std::thread::scope(|scope| {
            let task = scope.spawn(|| NestService.solve(&request, &token, None));
            while !task.is_finished() {
                if stop.check().is_err() {
                    token.cancel();
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
            task.join().map_err(|_| Fault::Unavailable)
        })?;
        stop.check()?;
        let outcome = solve.map_err(|_| Fault::Dimensions)?;
        if !outcome.complete {
            return Err(Fault::Dimensions);
        }
        sparkline_nesting::verify_outcome(&request, &outcome).map_err(|_| Fault::Format)?;
        stop.check()?;
        let published = nesting_host::publish_layout_cancellable(
            doc,
            revision,
            &capture,
            &outcome,
            &settings,
            stop.flag(),
        )
        .map_err(|_| Fault::Format)?;
        if published.selected_ids.is_empty() {
            return Err(Fault::Stale);
        }
        for &id in &published.selected_ids {
            stop.check()?;
            if !map.contains(
                self.piece,
                {
                    let o = published
                        .document
                        .objects
                        .iter()
                        .find(|o| o.id == id && o.location.is_page(doc.active_page))
                        .ok_or(Fault::Stale)?;
                    let r = o.bounds();
                    [[r.x0, r.y0], [r.x1, r.y1]]
                },
                self.error + self.reserve,
            ) {
                return Err(Fault::Dimensions);
            }
        }
        Review::build(
            Proposal {
                document: published.document,
                selection: published.selected_ids,
            },
            stop,
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        camera::{contour::trace, region::Grid, Frame},
        document::Geometry,
    };
    fn setup() -> Map {
        let stop = Stop::default();
        let grid = Grid {
            origin: [0., 0.],
            dims: [300, 220],
            step: [1., 1.],
        };
        let f = Frame::generate(grid.dims, &stop, |[x, y]| {
            let inside = (12. ..270.).contains(&x) && (14. ..200.).contains(&y);
            let void = (55. ..100.).contains(&x) && y < 75.
                || (127. ..131.).contains(&x) && (105. ..109.).contains(&y);
            [if inside && !void { 235 } else { 25 }; 3]
        })
        .unwrap();
        trace(&f, grid, 110, true, &[], &stop).unwrap()
    }
    const STOCK: Stock = Stock {
        piece: 0,
        reserve: 2.,
        spacing: 1.,
        error: 1.,
    };
    #[test]
    fn rejects_a_notch_and_an_enclosed_hole_even_if_all_four_corners_fit() {
        let map = setup();
        for [a, b] in [[[40., 35.], [115., 87.]], [[110., 90.], [160., 140.]]] {
            for x in [a[0], b[0]] {
                for y in [a[1], b[1]] {
                    assert_eq!(map.hit([x as u32, y as u32]), Some(0));
                }
            }
            assert!(!map.contains(0, [a, b], 0.));
        }
        assert!(!map.contains(0, [[14., 80.], [30., 90.]], 3.));
    }
    #[test]
    fn solves_with_temporary_obstacles_and_keeps_hidden_originals() {
        let map = setup();
        let stop = Stop::default();
        let mut d = Document::default();
        let a = d.add("A", Geometry::Rectangle, [2., 2.], [20., 12.]);
        let b = d.add("B", Geometry::Rectangle, [32., 2.], [30., 20.]);
        d.add("Obstacle", Geometry::Rectangle, [0., 0.], [48., 210.]);
        d.objects[2].visible = false;
        let result = STOCK.nest(&d, 45, &[a, b], &map, &stop).unwrap().proposal;
        assert_eq!(result.selection.len(), 2);
        assert_eq!(result.document.objects.len(), 3);
        assert_eq!(result.document.objects[2], d.objects[2]);
        for id in result.selection {
            let rect = footprint(&result.document, &[id]).unwrap();
            assert!(rect[0][0] >= 48.);
            assert!(map.contains(0, rect, 3.))
        }
        stop.cancel();
        assert!(STOCK.nest(&d, 45, &[a, b], &map, &stop).is_err());
    }
}
