//! Traverse directed edges around bounded regions. Dangling branches and bridges
//! remain traceable but are excluded from both sides of a filled boundary.
use super::*;
use kurbo::Shape;

struct Ring {
    path: BezPath,
    area: f64,
    sample: Point,
    ambiguous: bool,
}

pub struct Graph {
    pub spans: Vec<Primitive>,
    rings: Vec<Ring>,
}

fn cycles(fans: &[Vec<usize>], count: usize, cancel: &AtomicBool) -> Result<Vec<Vec<usize>>> {
    let mut next = vec![None; count];
    for fan in fans {
        for (i, &id) in fan.iter().enumerate() {
            next[id ^ 1] = Some(fan[(i + fan.len() - 1) % fan.len()]);
        }
    }
    let mut out = Vec::new();
    for start in 0..count {
        if cancel.load(Ordering::Relaxed) {
            return Err(Error::Cancelled);
        }
        if next[start].is_none() {
            continue;
        }
        let mut ring = Vec::new();
        let mut id = start;
        loop {
            ring.push(id);
            id = next[id].take().ok_or(Error::Boundary)?;
            if id == start {
                break;
            }
        }
        out.push(ring)
    }
    Ok(out)
}

impl Graph {
    pub fn build(input: &[Primitive], cancel: &AtomicBool) -> Result<Self> {
        let spans = split(input, cancel)?;
        let edge = |i: usize| {
            if i.is_multiple_of(2) {
                spans[i / 2]
            } else {
                spans[i / 2].reversed()
            }
        };
        let mut nodes: Vec<Point> = Vec::new();
        let mut fans: Vec<Vec<usize>> = Vec::new();
        let mut vertex = Vec::new();
        for id in 0..2 * spans.len() {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let p = edge(id).at(0.);
            let index = nodes
                .iter()
                .position(|q| p.distance(*q) <= EPS)
                .unwrap_or_else(|| {
                    nodes.push(p);
                    fans.push(vec![]);
                    nodes.len() - 1
                });
            fans[index].push(id);
            vertex.push(index);
        }
        // Curvature disambiguates equal tangent directions at a contact.
        let key = |i: usize| {
            let e = edge(i);
            let d = e.direction();
            let angle = (d.angle() * 1e11).round() as i64;
            let curvature = match e {
                Primitive::Line(_) => 0.,
                Primitive::Round(c) => c.sweep.signum() / c.radius,
            };
            let pi = (std::f64::consts::PI * 1e11).round() as i64;
            (if angle == pi { -pi } else { angle }, curvature)
        };
        for fan in &mut fans {
            fan.sort_by(|&a, &b| {
                let (u, s) = key(a);
                let (v, t) = key(b);
                u.cmp(&v).then(s.total_cmp(&t))
            });
        }
        let count = 2 * spans.len();
        let mut face = vec![0; count];
        for (i, ring) in cycles(&fans, count, cancel)?.iter().enumerate() {
            for &id in ring {
                face[id] = i
            }
        }
        for fan in &mut fans {
            fan.retain(|&id| face[id] != face[id ^ 1])
        }
        let mut rings = Vec::new();
        let mut budget = 100_000usize;
        for ring in cycles(&fans, count, cancel)? {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            let mut seen = std::collections::BTreeSet::new();
            let ambiguous = ring.iter().any(|&id| !seen.insert(vertex[id]));
            let edges = ring.iter().map(|&id| edge(id)).collect::<Vec<_>>();
            let path = path(&edges, true)?;
            budget = budget
                .checked_sub(path.elements().len())
                .ok_or(Error::TooComplex)?;
            let area = path.area();
            if area.abs() > EPS * EPS {
                rings.push(Ring {
                    sample: edges[0].at(0.5),
                    area,
                    path,
                    ambiguous,
                })
            }
        }
        // The negative cycle of each disjoint component belongs to its smallest
        // enclosing positive face. A component with subdivisions is one hole.
        rings.sort_by(|a, b| a.area.abs().total_cmp(&b.area.abs()));
        let mut regions: Vec<_> = rings
            .iter_mut()
            .filter(|r| r.area > 0.)
            .map(|r| Ring {
                sample: r.sample,
                area: r.area,
                path: std::mem::take(&mut r.path),
                ambiguous: r.ambiguous,
            })
            .collect();
        let mut holes = Vec::new();
        for hole in rings.into_iter().filter(|r| r.area < 0.) {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            if let Some(i) = regions.iter().position(|r| {
                r.area > hole.area.abs() + EPS * EPS && r.path.winding(hole.sample) != 0
            }) {
                holes.push((i, hole));
            }
        }
        for (i, hole) in holes {
            regions[i].ambiguous |= hole.ambiguous;
            for el in hole.path.into_elements() {
                regions[i].path.push(el)
            }
        }
        Ok(Self {
            spans,
            rings: regions,
        })
    }
    pub fn region(&self, point: Point) -> Result<&BezPath> {
        if self.spans.iter().any(|s| s.distance(point) <= EPS) {
            return Err(Error::Boundary);
        }
        let r = self
            .rings
            .iter()
            .find(|r| r.path.winding(point) != 0)
            .ok_or(Error::NoRegion)?;
        if r.ambiguous {
            return Err(Error::Boundary);
        }
        Ok(&r.path)
    }
}
