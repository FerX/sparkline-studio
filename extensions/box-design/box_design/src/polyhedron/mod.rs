//! Regular convex solids, with directed edge identities independent of sheet layout.
mod fold_check;
pub use fold_check::{Crossing, Panel};
mod interference;
mod key;
pub use key::Key;
mod paper;
mod solid;
#[cfg(test)]
mod tests;
mod wood;

use crate::CancellationToken;
pub use paper::{Net, Tab};
use serde::{Deserialize, Serialize};
pub use solid::{Dim, Edge, Mesh, Side, Solid, V};
pub use wood::{Panels, Sample};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Design {
    pub solid: Solid,
    pub edge: f64,
    pub base: usize,
    pub variant: usize,
    pub hinge: Option<usize>,
    pub tabs: bool,
    pub width: f64,
    #[serde(default)]
    pub correction: f64,
    pub taper: f64,
    pub flip: u32,
    pub wood: bool,
    pub thickness: f64,
    pub gap: f64,
    pub kerf: f64,
    pub grain: bool,
    pub fingers: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub angled_fingers: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keyed: bool,
    pub sample: Sample,
}
impl Default for Design {
    fn default() -> Self {
        Self {
            solid: Solid::Cube,
            edge: 50.,
            base: 0,
            variant: 0,
            hinge: None,
            tabs: true,
            width: 4.,
            correction: 0.,
            taper: 2.,
            flip: 0,
            wood: false,
            thickness: 3.,
            gap: 0.1,
            kerf: 0.,
            grain: false,
            fingers: true,
            angled_fingers: false,
            keyed: false,
            sample: Sample::Full,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    Cancelled,
    Size,
    Topology,
    Overlap,
    Tab(usize),
    Joint,
    Seat(usize),
    Thickness,
    Kerf,
    Pitch,
    Collision(usize, usize),
}
#[derive(Clone, Debug)]
pub struct Model {
    pub design: Design,
    pub mesh: Mesh,
    pub net: Option<Net>,
    pub panels: Option<Panels>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Joint {
    Fingers,
    Brace,
    Key,
}

impl Design {
    pub fn joint(&self) -> Joint {
        let fingers = if self.solid == Solid::Cube {
            self.fingers
        } else {
            self.angled_fingers
        };
        if self.keyed {
            Joint::Key
        } else if fingers {
            Joint::Fingers
        } else {
            Joint::Brace
        }
    }
    pub fn set_joint(&mut self, joint: Joint) {
        self.keyed = joint == Joint::Key;
        if !self.keyed {
            let flag = if self.solid == Solid::Cube {
                &mut self.fingers
            } else {
                &mut self.angled_fingers
            };
            *flag = joint == Joint::Fingers;
        }
    }
    /// Constant-time wire validation. Geometry is only rebuilt on explicit request.
    pub fn valid_parameters(&self) -> bool {
        let (faces, edges) = match self.solid {
            Solid::Cube => (6, 12),
            Solid::Tetrahedron => (4, 6),
            Solid::Octahedron => (8, 12),
            Solid::Dodecahedron => (12, 30),
            Solid::Icosahedron => (20, 30),
        };
        (1.0..=10000.).contains(&self.edge)
            && self.correction.is_finite()
            && self.correction.abs() <= 1000.
            && self.base < faces
            && self.variant < 32
            && self.hinge.is_none_or(|i| i < edges)
            && (self.flip >> edges) == 0
            && (0.1..=10000.).contains(&self.width)
            && (0.1..=10.).contains(&self.taper)
            && (0.1..=10000.).contains(&self.thickness)
            && (0.0..=10000.).contains(&self.gap)
            && (0.0..=10000.).contains(&self.kerf)
    }
    pub fn build(&self, cancel: &CancellationToken) -> Result<Model, Error> {
        check(cancel)?;
        if !(1.0..=10000.).contains(&self.edge) {
            return Err(Error::Size);
        }
        let pitch = if self.wood {
            self.edge
        } else {
            self.edge + self.correction
        };
        if !self.wood
            && (self.correction.abs() > self.edge * 0.1 || !(1.0..=10000.).contains(&pitch))
        {
            return Err(Error::Pitch);
        }
        let mesh = Mesh::new(self.solid, pitch)?;
        if self.base >= mesh.faces.len()
            || self.variant >= 32
            || self.hinge.is_some_and(|e| e >= mesh.edges.len())
        {
            return Err(Error::Topology);
        }
        let mut model = Model {
            design: self.clone(),
            mesh,
            net: None,
            panels: None,
        };
        if self.wood {
            model.panels = Some(Panels::make(self, &model.mesh, cancel)?);
        } else {
            model.net = Some(Net::make(self, &model.mesh, cancel)?);
        }
        check(cancel)?;
        Ok(model)
    }
}
fn check(c: &CancellationToken) -> Result<(), Error> {
    if c.is_cancelled() {
        Err(Error::Cancelled)
    } else {
        Ok(())
    }
}
pub fn bounds(pt: impl IntoIterator<Item = V>) -> [V; 2] {
    let mut lo = V(f64::INFINITY, f64::INFINITY, f64::INFINITY);
    let mut hi = lo * -1.;
    for p in pt {
        lo = V(lo.0.min(p.0), lo.1.min(p.1), lo.2.min(p.2));
        hi = V(hi.0.max(p.0), hi.1.max(p.1), hi.2.max(p.2));
    }
    [lo, hi]
}
pub fn area(p: &[V]) -> f64 {
    sides(p).map(|(a, b)| a.cross(b).2).sum::<f64>() * 0.5
}
fn sides(p: &[V]) -> impl Iterator<Item = (V, V)> + '_ {
    p.iter().copied().zip(p.iter().copied().cycle().skip(1))
}
fn overlaps(a: &[V], b: &[V]) -> bool {
    sides(a).chain(sides(b)).all(|(p, q)| {
        let n = V::Z.cross(q - p).unit();
        let extent = |f: &[V]| {
            f.iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
                    let x = n.dot(*v);
                    (lo.min(x), hi.max(x))
                })
        };
        let (l, r) = extent(a);
        let (x, y) = extent(b);
        r.min(y) - l.max(x) > 1e-8
    })
}
