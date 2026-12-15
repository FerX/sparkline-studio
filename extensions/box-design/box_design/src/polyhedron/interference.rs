//! Swept separating axes for rigid convex prisms. A contact, including the
//! mating surface of a glued brace, is not a volumetric intersection.
use super::{check, sides, Error, V};
use crate::CancellationToken;

const CONTACT: f64 = 1e-6;
pub(super) struct Prism {
    pub ring: Vec<V>,
    pub depth: V,
    pub step: usize,
    pub direction: V,
}
impl Prism {
    fn extent(&self, n: V) -> (f64, f64) {
        let h = self.depth.dot(n);
        let (lo, hi) = self
            .ring
            .iter()
            .map(|p| p.dot(n))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, r), v| {
                (l.min(v), r.max(v))
            });
        (lo + h.min(0.), hi + h.max(0.))
    }
    fn edges(&self) -> impl Iterator<Item = V> + '_ {
        sides(&self.ring)
            .map(|(a, b)| (b - a).unit())
            .chain(std::iter::once(self.depth.unit()))
    }
    fn normals(&self) -> impl Iterator<Item = V> + '_ {
        self.edges()
            .map(|v| v.cross(self.depth.unit()))
            .chain(std::iter::once(self.depth.unit()))
    }
    fn hits(&self, other: &Self, travel: V) -> bool {
        // Time 0 is the seated pose. Moving outwards in reverse sweeps the same interval.
        let mut lo = 0.0f64;
        let mut hi = 1.0f64;
        let cross = self
            .edges()
            .flat_map(|u| other.edges().map(move |v| u.cross(v)));
        for axis in self.normals().chain(other.normals()).chain(cross) {
            if axis.len() < 1e-10 {
                continue;
            }
            let n = axis.unit();
            let (a, b) = self.extent(n);
            let (c, d) = other.extent(n);
            let lower = c - b + CONTACT;
            let upper = d - a - CONTACT;
            let v = travel.dot(n);
            if v.abs() < 1e-10 {
                if lower >= 0. || upper <= 0. {
                    return false;
                }
                continue;
            }
            lo = lo.max((lower / v).min(upper / v));
            hi = hi.min((lower / v).max(upper / v));
            if lo >= hi {
                return false;
            }
        }
        true
    }
}
pub(super) fn check_order(
    parts: &[Prism],
    distance: f64,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    // Reject pairs outside the swept bounding box before testing the exact time interval.
    let boxes: Vec<_> = parts
        .iter()
        .map(|p| {
            let [lo, hi] = super::bounds(p.ring.iter().flat_map(|&v| [v, v + p.depth]));
            let d = p.direction * distance;
            let sweep = super::bounds([lo, hi, lo + d, hi + d]);
            ([lo, hi], sweep)
        })
        .collect();
    for (i, p) in parts.iter().enumerate() {
        check(cancel)?;
        for (j, q) in parts[..i].iter().enumerate() {
            let (a, b) = if p.step >= q.step { (i, j) } else { (j, i) };
            let (new, old) = (&parts[a], &parts[b]);
            let [l, h] = if new.step == old.step {
                boxes[a].0
            } else {
                boxes[a].1
            };
            let [u, v] = boxes[b].0;
            if l.0 > v.0 || l.1 > v.1 || l.2 > v.2 || u.0 > h.0 || u.1 > h.1 || u.2 > h.2 {
                continue;
            }
            let travel = if new.step == old.step {
                V::default()
            } else {
                new.direction * distance
            };
            if new.hits(old, travel) {
                return Err(Error::Collision(new.step, old.step));
            }
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_thin_obstacle_between_two_clear_poses_is_detected() {
        let part = |z| Prism {
            ring: vec![V(0., 0., z), V(1., 0., z), V(0., 1., z)],
            depth: V::Z * 0.01,
            direction: V::Z,
            step: 0,
        };
        let a = part(0.);
        let obstacle = part(0.517);
        assert!(!a.hits(&obstacle, V::default()));
        assert!(!part(1.).hits(&obstacle, V::default()));
        assert!(a.hits(&obstacle, V::Z));
        assert!(!a.hits(&part(0.01), V::X));
    }
}
