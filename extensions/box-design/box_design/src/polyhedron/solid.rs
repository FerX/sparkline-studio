use super::Error;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Add, Mul, Sub};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct V(pub f64, pub f64, pub f64);
impl Add for V {
    type Output = Self;
    fn add(self, r: Self) -> Self {
        Self(self.0 + r.0, self.1 + r.1, self.2 + r.2)
    }
}
impl Sub for V {
    type Output = Self;
    fn sub(self, r: Self) -> Self {
        Self(self.0 - r.0, self.1 - r.1, self.2 - r.2)
    }
}
impl Mul<f64> for V {
    type Output = Self;
    fn mul(self, r: f64) -> Self {
        Self(self.0 * r, self.1 * r, self.2 * r)
    }
}
impl V {
    pub const X: Self = Self(1., 0., 0.);
    pub const Z: Self = Self(0., 0., 1.);
    pub fn dot(self, r: Self) -> f64 {
        self.0 * r.0 + self.1 * r.1 + self.2 * r.2
    }
    pub fn cross(self, r: Self) -> Self {
        Self(
            self.1 * r.2 - self.2 * r.1,
            self.2 * r.0 - self.0 * r.2,
            self.0 * r.1 - self.1 * r.0,
        )
    }
    pub fn len(self) -> f64 {
        self.dot(self).sqrt()
    }
    pub fn unit(self) -> Self {
        self * (1. / self.len())
    }
    pub fn rotated(self, axis: Self, angle: f64) -> Self {
        let (s, c) = angle.sin_cos();
        self * c + axis.cross(self) * s + axis * (axis.dot(self) * (1. - c))
    }
    pub fn mean(p: &[Self]) -> Self {
        p.iter().copied().fold(Self::default(), Add::add) * (1. / p.len() as f64)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Solid {
    Cube,
    Tetrahedron,
    Octahedron,
    Dodecahedron,
    Icosahedron,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dim {
    Edge,
    Height,
    Diameter,
}
impl Solid {
    pub const ALL: [Self; 5] = [
        Self::Cube,
        Self::Tetrahedron,
        Self::Octahedron,
        Self::Dodecahedron,
        Self::Icosahedron,
    ];
    fn points(self) -> Vec<V> {
        let mut out = vec![];
        let phi = (1. + 5f64.sqrt()) / 2.;
        for a in [-1., 1.] {
            if self == Self::Octahedron {
                out.extend([V(a, 0., 0.), V(0., a, 0.), V(0., 0., a)]);
                continue;
            }
            for b in [-1., 1.] {
                match self {
                    Self::Tetrahedron => out.push(V(a, b, a * b)),
                    Self::Cube | Self::Dodecahedron => out.extend([V(a, b, 1.), V(a, b, -1.)]),
                    _ => {}
                }
                if matches!(self, Self::Dodecahedron | Self::Icosahedron) {
                    let x = if self == Self::Dodecahedron {
                        a / phi
                    } else {
                        a
                    };
                    let y = b * phi;
                    out.extend([V(0., x, y), V(y, 0., x), V(x, y, 0.)]);
                }
            }
        }
        out
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Side {
    pub face: usize,
    pub index: usize,
}
impl Side {
    pub fn ends(self, faces: &[Vec<V>]) -> [V; 2] {
        let f = &faces[self.face];
        [f[self.index], f[(self.index + 1) % f.len()]]
    }
}
#[derive(Clone, Debug)]
pub struct Edge {
    pub sides: [Side; 2],
    pub turn: f64,
}
impl Edge {
    pub fn on(&self, face: usize) -> Side {
        if self.sides[0].face == face {
            self.sides[0]
        } else {
            self.sides[1]
        }
    }
    pub fn other(&self, face: usize) -> Side {
        if self.sides[0].face == face {
            self.sides[1]
        } else {
            self.sides[0]
        }
    }
}
#[derive(Clone, Debug)]
pub struct Mesh {
    pub vertices: Vec<V>,
    pub faces: Vec<Vec<usize>>,
    pub normals: Vec<V>,
    pub edges: Vec<Edge>,
    pub by_face: Vec<Vec<usize>>,
    pub edge: f64,
}
impl Mesh {
    pub fn new(kind: Solid, edge: f64) -> Result<Self, Error> {
        if !(1.0..=10000.).contains(&edge) {
            return Err(Error::Size);
        }
        let mut v = kind.points();
        let size = v
            .iter()
            .skip(1)
            .map(|&p| (p - v[0]).len())
            .fold(f64::INFINITY, f64::min);
        // Support planes are discovered at unit scale so the topology is size-independent.
        let mut sets = BTreeSet::new();
        for i in 0..v.len() {
            for j in i + 1..v.len() {
                for k in j + 1..v.len() {
                    let n = (v[j] - v[i]).cross(v[k] - v[i]).unit();
                    let n = if n.dot(v[i]) < 0. { n * -1. } else { n };
                    let distance = |p: V| n.dot(p - v[i]);
                    if v.iter().any(|&p| distance(p) > 1e-9) {
                        continue;
                    }
                    sets.insert(
                        (0..v.len())
                            .filter(|&x| distance(v[x]).abs() < 1e-9)
                            .collect::<Vec<_>>(),
                    );
                }
            }
        }
        let mut faces = vec![];
        let mut normals = vec![];
        let mut links = BTreeMap::new();
        for mut f in sets {
            let center = V::mean(&f.iter().map(|&x| v[x]).collect::<Vec<_>>());
            let n = center.unit();
            let x = (v[f[0]] - center).unit();
            let y = n.cross(x);
            let angle = |i: usize| v[i].dot(y).atan2(v[i].dot(x));
            f.sort_by(|&a, &b| angle(a).total_cmp(&angle(b)));
            let start = f.iter().enumerate().min_by_key(|(_, a)| *a).unwrap().0;
            f.rotate_left(start);
            for i in 0..f.len() {
                let a = f[i];
                let b = f[(i + 1) % f.len()];
                if ((v[a] - v[b]).len() - size).abs() > 1e-9 {
                    return Err(Error::Topology);
                }
                links
                    .entry((a.min(b), a.max(b)))
                    .or_insert_with(Vec::new)
                    .push((
                        Side {
                            face: faces.len(),
                            index: i,
                        },
                        a < b,
                    ));
            }
            normals.push(n);
            faces.push(f);
        }
        if v.len() + faces.len() != links.len() + 2 {
            return Err(Error::Topology);
        }
        let mut by_face: Vec<_> = faces.iter().map(|f| vec![0; f.len()]).collect();
        let mut edges = vec![];
        for pair in links.values() {
            let [(a, p), (b, q)] = pair[..] else {
                return Err(Error::Topology);
            };
            if p == q {
                return Err(Error::Topology);
            }
            for s in [a, b] {
                by_face[s.face][s.index] = edges.len();
            }
            edges.push(Edge {
                sides: [a, b],
                turn: normals[a.face].dot(normals[b.face]).clamp(-1., 1.).acos(),
            });
        }
        for p in &mut v {
            *p = *p * (edge / size);
        }
        Ok(Self {
            vertices: v,
            faces,
            normals,
            edges,
            by_face,
            edge,
        })
    }
    pub fn measure(&self, dim: Dim, base: usize) -> f64 {
        match dim {
            Dim::Edge => self.edge,
            Dim::Diameter => 2. * self.vertices[0].len(),
            Dim::Height => {
                let n = self.normals[base];
                let origin = self.vertices[self.faces[base][0]];
                self.vertices
                    .iter()
                    .map(|&p| (origin - p).dot(n))
                    .fold(0., f64::max)
            }
        }
    }
    pub fn face(&self, f: usize) -> Vec<V> {
        self.faces[f].iter().map(|&i| self.vertices[i]).collect()
    }
    pub fn dihedral(&self) -> f64 {
        std::f64::consts::PI - self.edges[0].turn
    }
}
