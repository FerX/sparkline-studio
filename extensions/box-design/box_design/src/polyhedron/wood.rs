//! Candidate joints. The nominal outline drives assembly, the offset drives the coupon.
use super::interference::{check_order, Prism};
use super::{check, sides, Design, Error, Joint, Key, Mesh, Solid, V};
use crate::CancellationToken;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sample {
    Pair,
    Vertex,
    Full,
}
#[derive(Clone, Debug)]
pub struct Part {
    pub step: usize,
    /// Original face corners in the cut and display contours, in mesh order.
    pub corners: Vec<usize>,
    pub face: Option<usize>,
    pub brace: Option<usize>,
    pub flat: Vec<V>,
    pub cut: Vec<V>,
    pub mounted: Vec<V>,
    pub depth: V,
    pub direction: V,
}
impl Part {
    pub fn pose(&self, progress: f64, distance: f64) -> Vec<V> {
        self.mounted
            .iter()
            .map(|&p| p + self.direction * (distance * (1. - progress.clamp(0., 1.))))
            .collect()
    }
}
#[derive(Clone, Debug)]
pub struct Panels {
    pub parts: Vec<Part>,
    pub order: Vec<usize>,
    pub joints: Vec<usize>,
    pub inset: f64,
    pub fingers: bool,
    pub key: Option<Key>,
    pub tooth_depth: f64,
    pub outer_opening: Option<f64>,
    pub span: [V; 2],
}
fn offset(poly: &[V], amount: f64) -> Vec<V> {
    if amount == 0. {
        return poly.to_vec();
    }
    let normals: Vec<_> = sides(poly)
        .map(|(a, b)| (b - a).unit().cross(V::Z))
        .collect();
    poly.iter()
        .enumerate()
        .map(|(i, &p)| {
            let u = normals[(i + poly.len() - 1) % poly.len()];
            let v = normals[i];
            p + (u + v) * (amount / (1. + u.dot(v)))
        })
        .collect()
}
// Compute a single pattern so both faces keep identical parity even on a pitch boundary.
struct Pattern {
    count: usize,
    pitch: f64,
    depth: f64,
}
impl Pattern {
    fn new(d: &Design, m: &Mesh, inset: f64) -> Result<Self, Error> {
        let t = d.thickness;
        let half_exterior = std::f64::consts::PI / m.faces[0].len() as f64;
        let span = m.edge - 2. * inset * half_exterior.tan() - 2. * t;
        let count = ((span / (2. * t)).floor() as usize).clamp(3, 31) | 1;
        let pitch = span / count as f64;
        if pitch - d.gap < t || pitch - d.gap <= d.kerf {
            return Err(Error::Joint);
        }
        // At an acute corner the tip must also retreat to stay inside the adjacent plane.
        let depth = if m.dihedral() < std::f64::consts::FRAC_PI_2 {
            t / m.dihedral().sin()
        } else {
            inset
        };
        Ok(Self {
            count,
            pitch,
            depth,
        })
    }
}
fn finger_outline(
    pattern: &Pattern,
    d: &Design,
    m: &Mesh,
    face: usize,
    base: &[V],
    pieces: &mut Vec<Vec<V>>,
) -> Vec<V> {
    let mut out = vec![];
    for (i, (a, b)) in sides(base).enumerate() {
        let e = &m.edges[m.by_face[face][i]];
        let u = (b - a).unit();
        let Pattern {
            count,
            pitch,
            depth,
        } = *pattern;
        out.push(a);
        for k in 0..count {
            if (k % 2 == 0) != (e.sides[0].face == face) {
                continue;
            }
            let start = a + u * (d.thickness + pitch * k as f64 + d.gap / 2.);
            let end = start + u * (pitch - d.gap);
            let rise = u.cross(V::Z) * depth;
            let tooth = vec![start, start + rise, end + rise, end];
            out.extend_from_slice(&tooth);
            pieces.push(tooth);
        }
    }
    out
}
impl Panels {
    pub(super) fn make(d: &Design, m: &Mesh, cancel: &CancellationToken) -> Result<Self, Error> {
        let t = d.thickness;
        if !(0.1..=m.edge / 8.).contains(&t) {
            return Err(Error::Thickness);
        }
        if !(0.0..=t / 3.).contains(&d.gap) {
            return Err(Error::Joint);
        }
        if !(0.0..=t / 3.).contains(&d.kerf) {
            return Err(Error::Kerf);
        }
        let fingers = d.joint() == Joint::Fingers;
        let key = d.keyed.then(|| Key::new(d));
        let alpha = m.dihedral();
        let inset = if !fingers {
            t / (alpha / 2.).tan() + d.gap / 2.
        } else if d.solid == Solid::Cube {
            t
        } else if alpha < std::f64::consts::FRAC_PI_2 {
            t / (alpha / 2.).tan()
        } else {
            t * alpha.sin()
        };
        let pattern = fingers.then(|| Pattern::new(d, m, inset)).transpose()?;
        let vertex = m.faces[d.base][0];
        let pair = m.edges[m.by_face[d.base][0]].other(d.base).face;
        let mut ids = vec![d.base];
        ids.extend((0..m.faces.len()).filter(|&f| {
            f != d.base
                && match d.sample {
                    Sample::Full => true,
                    Sample::Pair => f == pair,
                    Sample::Vertex => m.faces[f].contains(&vertex),
                }
        }));
        // Grow the shell from the base. Adjacent faces precede the opposite cap.
        ids.sort_by(|&a, &b| {
            m.normals[d.base]
                .dot(m.normals[b])
                .total_cmp(&m.normals[d.base].dot(m.normals[a]))
        });
        let mut parts = vec![];
        let joints: Vec<usize> = m
            .edges
            .iter()
            .enumerate()
            .filter(|(_, e)| e.sides.iter().all(|side| ids.contains(&side.face)))
            .map(|(i, _)| i)
            .collect();
        let mut volumes = vec![];
        for (step, &f) in ids.iter().enumerate() {
            check(cancel)?;
            let pts = m.face(f);
            let c = V::mean(&pts);
            let n = m.normals[f];
            let x = (pts[1] - pts[0]).unit();
            let y = n.cross(x);
            let r = ((pts[0] + pts[1]) * 0.5 - c).len();
            if r - inset < t {
                return Err(Error::Thickness);
            }
            let base: Vec<_> = pts
                .iter()
                .map(|&p| V(x.dot(p - c), y.dot(p - c), 0.) * (1. - inset / r))
                .collect();
            let mut pieces = Vec::new();
            let flat = if let Some(k) = key {
                k.panel(&base, &m.by_face[f], &joints, &mut pieces)?
            } else {
                pieces.push(base.clone());
                if let Some(pattern) = &pattern {
                    finger_outline(pattern, d, m, f, &base, &mut pieces)
                } else {
                    base.clone()
                }
            };
            let depth = n * (-t);
            for points in pieces {
                volumes.push(Prism {
                    ring: points.into_iter().map(|p| c + x * p.0 + y * p.1).collect(),
                    depth,
                    step,
                    direction: n,
                });
            }
            let mounted = flat.iter().map(|p| c + x * p.0 + y * p.1).collect();
            parts.push(Part {
                step,
                corners: base
                    .iter()
                    .map(|pt| flat.iter().position(|v| v == pt).ok_or(Error::Topology))
                    .collect::<Result<Vec<_>, _>>()?,
                face: Some(f),
                brace: None,
                cut: offset(&flat, d.kerf / 2.),
                flat,
                mounted,
                depth: n * (-t),
                direction: n,
            });
        }
        for &id in &joints {
            if fingers {
                break;
            }
            let [s, q] = m.edges[id].sides;
            let f = m.face(s.face);
            let a = f[s.index];
            let b = f[(s.index + 1) % f.len()];
            let axis = (b - a).unit();
            let mid = (a + b) * 0.5;
            let u = m.normals[s.face].cross(axis);
            let v = axis.cross(m.normals[q.face]);
            let tip = mid - m.normals[s.face] * t + u * (t / (alpha / 2.).tan()) - axis * (t / 2.);
            let second = V(alpha.cos(), alpha.sin(), 0.);
            let (mounted, flat) = if let Some(k) = key {
                let profile = k.outline(u, v, m.normals[s.face], m.normals[q.face]);
                let flat = k.outline(V::X, second, V::X.cross(V::Z), V::Z.cross(second));
                (profile.into_iter().map(|pt| tip + pt).collect(), flat)
            } else {
                let reach = (m.edge * 0.16).min(((V::mean(&f) - mid).len() - inset) * 0.55);
                if reach - d.gap / 2. < t {
                    return Err(Error::Joint);
                }
                (
                    vec![tip, tip + u * reach, tip + v * reach],
                    vec![V::default(), V::X * reach, second * reach],
                )
            };
            let step = ids
                .iter()
                .position(|&f| f == s.face || f == q.face)
                .ok_or(Error::Topology)?;
            let direction = m.normals[ids[step]];
            let mut add_volume = |ring| {
                volumes.push(Prism {
                    ring,
                    depth: axis * t,
                    step,
                    direction,
                })
            };
            if key.is_some() {
                Key::volumes(&mounted).into_iter().for_each(add_volume);
            } else {
                add_volume(mounted.clone());
            }
            parts.push(Part {
                step,
                corners: vec![],
                face: None,
                brace: Some(id),
                cut: offset(&flat, d.kerf / 2.),
                flat,
                mounted,
                depth: axis * t,
                direction,
            });
        }
        check_order(&volumes, 4. * m.vertices[0].len(), cancel)?;
        let span = super::bounds(
            parts
                .iter()
                .flat_map(|p| p.mounted.iter().flat_map(|&v| [v, v + p.depth])),
        );
        Ok(Self {
            order: ids,
            parts,
            joints,
            inset,
            fingers,
            key,
            tooth_depth: pattern.map_or(0., |p| p.depth),
            outer_opening: (!fingers).then(|| 2. * inset * (alpha / 2.).sin()),
            span,
        })
    }
}
