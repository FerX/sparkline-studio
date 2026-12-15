//! Open seats and a transverse key cut from the same stock as the panels.
use super::{sides, Design, Error, V};

#[derive(Clone, Copy, Debug)]
pub struct Key {
    pub slot_width: f64,
    pub slot_depth: f64,
    pub tongue_start: f64,
    pub tongue_end: f64,
    pub reach: f64,
    pub thickness: f64,
}
impl Key {
    pub(super) fn new(d: &Design) -> Self {
        let t = d.thickness;
        Self {
            slot_width: t + d.gap,
            slot_depth: 2. * t,
            tongue_start: t * 0.5 + d.gap * 0.5,
            tongue_end: 2. * t,
            reach: 3. * t + d.gap * 0.5,
            thickness: t,
        }
    }

    /// The two tongues are extruded normal to the respective faces. This
    /// order is also the boundary order for the compensated cutting path.
    pub fn outline(self, u: V, v: V, out_u: V, out_v: V) -> Vec<V> {
        let arm = |dir: V, outward: V| {
            let a = dir * self.tongue_start;
            let b = dir * self.tongue_end;
            [
                a,
                a + outward * self.thickness,
                b + outward * self.thickness,
                b,
            ]
        };
        let mut path = vec![V::default()];
        path.extend(arm(u, out_u));
        path.extend([u * self.reach, v * self.reach]);
        path.extend(arm(v, out_v).into_iter().rev());
        path
    }

    pub(super) fn volumes(ring: &[V]) -> [Vec<V>; 3] {
        [
            vec![ring[0], ring[5], ring[6]],
            ring[1..5].to_vec(),
            ring[7..11].to_vec(),
        ]
    }

    /// Split each centre-to-edge triangle into convex pieces around its seat.
    pub(super) fn panel(
        self,
        base: &[V],
        edges: &[usize],
        joints: &[usize],
        pieces: &mut Vec<Vec<V>>,
    ) -> Result<Vec<V>, Error> {
        let mut path = Vec::new();
        let c = V::mean(base);
        for ((a, b), &id) in sides(base).zip(edges) {
            path.push(a);
            if !joints.contains(&id) {
                pieces.push(vec![a, b, c]);
                continue;
            }
            let mid = (a + b) * 0.5;
            let radius = (c - mid).len();
            let along = (b - a).unit();
            let inward = (c - mid).unit();
            let back = mid + inward * self.slot_depth;
            let half = self.slot_width * 0.5;
            let room = (b - a).len() * 0.5 * (1. - self.slot_depth / radius);
            if room - half < self.thickness || radius <= self.reach {
                return Err(Error::Seat(id));
            }
            let l = mid - along * half;
            let r = mid + along * half;
            let bl = back - along * half;
            let br = back + along * half;
            let p = back - along * room;
            let q = back + along * room;
            path.extend([l, bl, br, r]);
            pieces.extend([vec![a, l, bl, p], vec![r, b, q, br], vec![p, q, c]]);
        }
        Ok(path)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        polyhedron::{area, Joint, Sample, Solid},
        CancellationToken,
    };
    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-6, "{a} != {b}");
    }

    #[test]
    fn tenons_center_in_both_open_seats_and_finish_on_the_outer_plane() {
        for solid in [
            Solid::Tetrahedron,
            Solid::Cube,
            Solid::Octahedron,
            Solid::Dodecahedron,
            Solid::Icosahedron,
        ] {
            for (thickness, gap, kerf) in [
                (2., 0., 0.),
                (2., 0.10, 0.12),
                (3., 0., 0.),
                (3., 0.10, 0.12),
            ] {
                for sample in [Sample::Pair, Sample::Vertex, Sample::Full] {
                    let d = Design {
                        solid,
                        thickness,
                        gap,
                        kerf,
                        wood: true,
                        keyed: true,
                        sample,
                        edge: 100.,
                        ..Design::default()
                    };
                    let model = d
                        .build(&CancellationToken::new())
                        .unwrap_or_else(|e| panic!("{d:?} {e:?}"));
                    let mesh = &model.mesh;
                    let p = model.panels.unwrap();
                    assert_eq!(p.parts.len(), p.order.len() + p.joints.len());
                    let k = p.key.unwrap();
                    for panel in p.parts.iter().filter(|q| q.face.is_some()) {
                        let f = panel.face.unwrap();
                        let base = panel
                            .corners
                            .iter()
                            .map(|&i| panel.flat[i])
                            .collect::<Vec<_>>();
                        let mut pieces = Vec::new();
                        let path = k
                            .panel(&base, &mesh.by_face[f], &p.joints, &mut pieces)
                            .unwrap();
                        close(area(&path), pieces.iter().map(|q| area(q)).sum());
                        assert!(pieces.iter().all(|q| area(q) > 0.));
                        for (i, &e) in mesh.by_face[f].iter().enumerate() {
                            let j = panel.corners[i];
                            let end = panel.corners.get(i + 1).copied().unwrap_or(path.len());
                            if !p.joints.contains(&e) {
                                assert_eq!(end - j, 1);
                                continue;
                            }
                            assert_eq!(end - j, 5);
                            let [a, b, c, h] = [path[j + 1], path[j + 2], path[j + 3], path[j + 4]];
                            close((a - b).len(), 2. * thickness);
                            close((h - c).len(), 2. * thickness);
                            close((b - c).len(), thickness + gap);
                            close(
                                (panel.cut[j + 2] - panel.cut[j + 3]).len(),
                                thickness + gap - kerf,
                            );
                            let connector = p.parts.iter().find(|q| q.brace == Some(e)).unwrap();
                            let s = if mesh.edges[e].sides[0].face == f {
                                1
                            } else {
                                7
                            };
                            let axis = connector.depth.unit();
                            let normal = mesh.normals[f];
                            let wall = panel.mounted[j + 1];
                            let floor = panel.mounted[j + 2];
                            let direction = (floor - wall).unit();
                            let mid = (wall + panel.mounted[j + 4]) * 0.5;
                            let outer = &connector.mounted[s + 1..s + 3];
                            for &v in outer {
                                close((v - wall).dot(normal), 0.);
                                close((v + connector.depth * 0.5 - mid).dot(axis), 0.);
                                close(
                                    (v - wall)
                                        .dot(axis)
                                        .abs()
                                        .min((v + connector.depth - wall).dot(axis).abs()),
                                    gap / 2.,
                                );
                            }
                            let (rear, front) = if s == 1 {
                                (outer[0], outer[1])
                            } else {
                                (outer[1], outer[0])
                            };
                            close((floor - front).dot(direction), gap / 2.);
                            close((floor - rear).dot(direction), 1.5 * thickness);
                            close((connector.mounted[s] - wall).dot(normal), -thickness);
                            let arm_end = if s == 1 { 5 } else { 6 };
                            close(
                                (connector.mounted[arm_end] - floor).dot(direction),
                                thickness,
                            );
                        }
                    }
                    for q in &p.parts {
                        for i in 0..q.flat.len() {
                            let j = (i + 1) % q.flat.len();
                            close(
                                (q.flat[j] - q.flat[i]).len(),
                                (q.mounted[j] - q.mounted[i]).len(),
                            );
                        }
                        if q.brace.is_some() {
                            close(
                                area(&q.flat),
                                Key::volumes(&q.flat).iter().map(|v| area(v)).sum(),
                            );
                        }
                        assert!(area(&q.cut) >= area(&q.flat));
                    }
                }
            }
        }
    }

    #[test]
    fn short_seats_are_rejected_and_old_joint_choices_survive_round_trip() {
        let mut d = Design {
            solid: Solid::Tetrahedron,
            wood: true,
            edge: 36.,
            ..Design::default()
        };
        let legacy = serde_json::to_value(&d).unwrap();
        assert!(legacy.get("keyed").is_none());
        let from: Design = serde_json::from_value(legacy).unwrap();
        assert_eq!(from.joint(), Joint::Brace);
        d.set_joint(Joint::Key);
        assert!(matches!(
            d.build(&CancellationToken::new()),
            Err(Error::Seat(_))
        ));
        d.set_joint(Joint::Fingers);
        assert!(!d.keyed && d.angled_fingers);
        d.set_joint(Joint::Brace);
        assert!(!d.keyed && !d.angled_fingers);
    }
}
