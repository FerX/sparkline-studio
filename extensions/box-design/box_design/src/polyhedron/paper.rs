use super::{check, overlaps, Design, Error, Mesh, Side, V};
use crate::CancellationToken;

#[derive(Clone, Debug)]
pub struct Tab {
    pub edge: usize,
    pub side: Side,
    pub points: Vec<V>,
}
#[derive(Clone, Debug)]
pub struct Net {
    pub crossing: Option<super::Crossing>,
    pub faces: Vec<Vec<V>>,
    pub hinges: Vec<usize>,
    pub tabs: Vec<Tab>,
    pub cut: Vec<V>,
    pub folds: Vec<[V; 2]>,
    base: usize,
    steps: Vec<(Side, Side, usize)>,
}
fn aligned(mesh: &Mesh, side: Side, at: V, x: V, n: V) -> Vec<V> {
    let p = mesh.face(side.face);
    let a = p[side.index];
    let u = (p[(side.index + 1) % p.len()] - a).unit();
    let v = mesh.normals[side.face].cross(u);
    let y = n.cross(x);
    p.iter()
        .map(|&b| at + x * ((b - a).dot(u)) + y * ((b - a).dot(v)))
        .collect()
}
fn flap([a, b]: [V; 2], width: f64, taper: f64) -> Vec<V> {
    let u = (b - a).unit();
    let d = u.cross(V::Z) * width;
    vec![
        a,
        a + d + u * (width * taper),
        b + d - u * (width * taper),
        b,
    ]
}
impl Net {
    pub fn pose(&self, mesh: &Mesh, fraction: f64) -> Vec<Vec<V>> {
        let mut faces = vec![vec![]; mesh.faces.len()];
        let mut normals = vec![V::Z; mesh.faces.len()];
        faces[self.base] = aligned(
            mesh,
            Side {
                face: self.base,
                index: 0,
            },
            V::default(),
            V::X,
            V::Z,
        );
        for &(from, to, id) in &self.steps {
            let [a, b] = from.ends(&faces);
            let axis = (b - a).unit();
            let n = normals[from.face].rotated(axis, mesh.edges[id].turn * fraction.clamp(0., 1.));
            normals[to.face] = n;
            faces[to.face] = aligned(mesh, to, b, axis * -1., n);
        }
        faces
    }
    pub fn posed_tab(&self, mesh: &Mesh, tab: &Tab, faces: &[Vec<V>], fraction: f64) -> Vec<V> {
        let [a, b] = tab.side.ends(faces);
        let [p, q] = tab.side.ends(&self.faces);
        let f = &faces[tab.side.face];
        let n = (f[1] - f[0]).cross(f[2] - f[0]).unit();
        let u = (b - a).unit();
        let v = u
            .cross(n)
            .rotated(u, mesh.edges[tab.edge].turn * fraction.clamp(0., 1.));
        let x = (q - p).unit();
        let y = x.cross(V::Z);
        tab.points
            .iter()
            .map(|&r| a + u * ((r - p).dot(x)) + v * ((r - p).dot(y)))
            .collect()
    }
    fn tree(mesh: &Mesh, d: &Design, variant: usize) -> Self {
        let mut net = Self {
            crossing: None,
            faces: vec![],
            base: d.base,
            hinges: vec![],
            steps: vec![],
            tabs: vec![],
            cut: vec![],
            folds: vec![],
        };
        let mut placed = vec![false; mesh.faces.len()];
        placed[d.base] = true;
        let mut order = vec![d.base];
        // Always attach a new face. If a requested edge has no placed endpoint yet,
        // the first endpoint to enter the tree immediately brings its partner.
        while !order.is_empty() {
            let i = if variant % 2 == 1 {
                order.len() - 1
            } else if variant == 0 {
                0
            } else {
                (variant * 17 + net.steps.len() * 7) % order.len()
            };
            let parent = order.remove(i);
            let mut ids = mesh.by_face[parent].clone();
            let len = ids.len();
            ids.rotate_left((variant * (parent + 1)) % len);
            for id in ids {
                let edge = &mesh.edges[id];
                let next = edge.other(parent);
                if placed[next.face] {
                    continue;
                }
                if let Some(h) = d.hinge {
                    let forced = &mesh.edges[h];
                    if h != id
                        && forced.sides.iter().any(|s| s.face == next.face)
                        && placed[forced.other(next.face).face]
                    {
                        continue;
                    }
                }
                placed[next.face] = true;
                if variant % 2 == 1 {
                    order.push(parent);
                }
                order.push(next.face);
                net.hinges.push(id);
                net.steps.push((edge.on(parent), next, id));
                if variant % 2 == 1 {
                    break;
                }
            }
        }
        net
    }
    fn outline(&self, mesh: &Mesh, face: usize, entry: Option<usize>, out: &mut Vec<V>) {
        let n = mesh.faces[face].len();
        for j in 0..n - usize::from(entry.is_some()) {
            let i = (entry.map_or(0, |x| x + 1) + j) % n;
            let e = mesh.by_face[face][i];
            if self.hinges.contains(&e) {
                let next = mesh.edges[e].other(face);
                self.outline(mesh, next.face, Some(next.index), out);
            } else {
                out.push(self.faces[face][i]);
                if let Some(t) = self
                    .tabs
                    .iter()
                    .find(|t| t.edge == e && t.side.face == face)
                {
                    out.extend_from_slice(&t.points[1..3]);
                }
            }
        }
    }
    fn add_tabs(&mut self, mesh: &Mesh, d: &Design) -> Result<(), Error> {
        let mut glued: Vec<(usize, Vec<V>)> = vec![];
        for (id, edge) in mesh.edges.iter().enumerate() {
            if self.hinges.contains(&id) {
                self.folds.push(edge.sides[0].ends(&self.faces));
                continue;
            }
            if !d.tabs {
                continue;
            }
            if !(0.1..=mesh.edge / 3.).contains(&d.width)
                || !(0.1..=10.).contains(&d.taper)
                || d.width * d.taper * 2. >= mesh.edge - 1e-8
            {
                return Err(Error::Tab(id));
            }
            let mut choices = vec![];
            for &side in &edge.sides {
                let other = edge.other(side.face);
                let points = flap(side.ends(&self.faces), d.width, d.taper);
                let inner = flap(other.ends(&self.faces), -d.width, -d.taper);
                let dest = &self.faces[other.face];
                if self.faces.iter().any(|f| overlaps(f, &points))
                    || self.tabs.iter().any(|t| overlaps(&t.points, &points))
                    || super::sides(dest)
                        .any(|(a, b)| inner.iter().any(|&p| (b - a).cross(p - a).2 < -1e-7))
                    || glued
                        .iter()
                        .any(|(f, p)| *f == other.face && overlaps(p, &inner))
                {
                    continue;
                }
                choices.push((
                    Tab {
                        edge: id,
                        side,
                        points,
                    },
                    (other.face, inner),
                ));
            }
            let pick = usize::from(d.flip & (1 << id) != 0);
            if pick >= choices.len() {
                return Err(Error::Tab(id));
            }
            let (tab, contact) = choices.swap_remove(pick);
            self.folds.push(tab.side.ends(&self.faces));
            self.tabs.push(tab);
            glued.push(contact);
        }
        Ok(())
    }
    pub(super) fn make(d: &Design, mesh: &Mesh, cancel: &CancellationToken) -> Result<Self, Error> {
        let mut failure = Error::Overlap;
        for offset in 0..32 {
            check(cancel)?;
            let mut net = Self::tree(mesh, d, (d.variant + offset) % 32);
            if net.hinges.len() + 1 != mesh.faces.len()
                || d.hinge.is_some_and(|e| !net.hinges.contains(&e))
            {
                return Err(Error::Topology);
            }
            net.faces = net.pose(mesh, 0.);
            if net
                .faces
                .iter()
                .enumerate()
                .any(|(i, f)| net.faces[..i].iter().any(|g| overlaps(f, g)))
            {
                continue;
            }
            if let Err(e) = net.add_tabs(mesh, d) {
                failure = e;
                if d.flip != 0 {
                    break;
                }
                continue;
            }
            let mut cut = vec![];
            net.outline(mesh, d.base, None, &mut cut);
            // A second visit to a boundary vertex gives a pinched or doubled cut.
            if cut
                .iter()
                .enumerate()
                .any(|(i, &point)| cut[..i].iter().any(|&v| (point - v).len() < 1e-7))
            {
                continue;
            }
            net.cut = cut;
            let closed = net.pose(mesh, 1.);
            if mesh.edges.iter().any(|e| {
                let [a, b] = e.sides[0].ends(&closed);
                let [c, d] = e.sides[1].ends(&closed);
                (a - d).len() > 1e-6 || (b - c).len() > 1e-6
            }) {
                return Err(Error::Topology);
            }
            net.crossing = super::fold_check::first_crossing(&net, mesh, cancel)?;
            return Ok(net);
        }
        Err(failure)
    }
}
