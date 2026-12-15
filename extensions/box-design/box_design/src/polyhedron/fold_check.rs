//! Intersections of the interiors of convex paper faces at intermediate poses.
use super::{check, sides, Error, Mesh, Net, V};
use crate::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Panel {
    Face(usize),
    Tab(usize),
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crossing {
    pub first: Panel,
    pub second: Panel,
    pub percent: u8,
}

fn normal(p: &[V]) -> V {
    (p[1] - p[0]).cross(p[2] - p[0]).unit()
}
fn interval(poly: &[V], root: V, n: V, axis: V) -> Option<(f64, f64)> {
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for &p in poly {
        let x = (p - root).dot(n);
        low = low.min(x);
        high = high.max(x);
    }
    if low >= -1e-7 || high <= 1e-7 {
        return None;
    }
    let mut l = f64::INFINITY;
    let mut r = f64::NEG_INFINITY;
    for (a, b) in sides(poly) {
        let x = (a - root).dot(n);
        let y = (b - root).dot(n);
        if (x >= 0. && y < 0.) || (y >= 0. && x < 0.) {
            let v = (a + (b - a) * (x / (x - y))).dot(axis);
            l = l.min(v);
            r = r.max(v);
        }
    }
    Some((l, r))
}
fn crosses(a: &[V], b: &[V]) -> bool {
    let n = normal(a);
    let m = normal(b);
    let axis = n.cross(m);
    if axis.len() < 1e-9 {
        if (a[0] - b[0]).dot(n).abs() > 1e-7 {
            return false;
        }
        let u = (a[1] - a[0]).unit();
        let v = n.cross(u);
        let flat = |p: &[V]| {
            p.iter()
                .map(|x| V(x.dot(u), x.dot(v), 0.))
                .collect::<Vec<_>>()
        };
        return super::overlaps(&flat(a), &flat(b));
    }
    let axis = axis.unit();
    let Some((l, r)) = interval(a, b[0], m, axis) else {
        return false;
    };
    let Some((x, y)) = interval(b, a[0], n, axis) else {
        return false;
    };
    r.min(y) - l.max(x) > 1e-7
}
pub(super) fn first_crossing(
    net: &Net,
    m: &Mesh,
    token: &CancellationToken,
) -> Result<Option<Crossing>, Error> {
    for i in 1..20 {
        check(token)?;
        let t = i as f64 / 20.;
        let faces = net.pose(m, t);
        let mut panels = faces
            .iter()
            .enumerate()
            .map(|(i, f)| (Panel::Face(i), f.clone()))
            .collect::<Vec<_>>();
        for tab in &net.tabs {
            panels.push((Panel::Tab(tab.edge), net.posed_tab(m, tab, &faces, t)));
        }
        for (j, (first, p)) in panels.iter().enumerate() {
            for (second, q) in &panels[..j] {
                if crosses(p, q) {
                    return Ok(Some(Crossing {
                        first: *first,
                        second: *second,
                        percent: i * 5,
                    }));
                }
            }
        }
    }
    Ok(None)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interior_crossing_is_distinct_from_a_hinge() {
        let a = [V(0., 0., 0.), V(2., 0., 0.), V(0., 2., 0.)];
        let b = [V(0., 0., 0.), V(2., 0., 0.), V(0., 0., 2.)];
        assert!(!crosses(&a, &b));
        assert!(crosses(&a, &b.map(|p| p + V(0., 0.4, -0.5))));
        assert!(!crosses(&a, &b.map(|p| p + V(3., 0.4, -0.5))));
        assert!(crosses(&a, &a.map(|p| p + V(0.1, 0., 0.))));
    }
}
