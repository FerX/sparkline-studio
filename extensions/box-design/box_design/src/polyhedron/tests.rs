use super::*;
fn near(actual: f64, expected: f64) {
    assert!((actual - expected).abs() < 1e-6, "{actual} != {expected}");
}
fn evaluate(d: &Design) -> Model {
    d.build(&CancellationToken::new())
        .unwrap_or_else(|e| panic!("{d:?} {e:?}"))
}
#[test]
fn first_paper_oracles() {
    for (solid, a, contour, crease, turn, h, diam) in [
        (Solid::Cube, 15000., 700., 250., 90., 50., 50. * 3f64.sqrt()),
        (
            Solid::Tetrahedron,
            2500. * 3f64.sqrt(),
            300.,
            150.,
            109.471220634,
            50. * (2. / 3f64).sqrt(),
            50. * 1.5f64.sqrt(),
        ),
    ] {
        let m = evaluate(&Design {
            solid,
            tabs: false,
            ..Design::default()
        });
        let n = m.net.unwrap();
        near(area(&n.cut), a);
        near(sides(&n.cut).map(|(a, b)| (b - a).len()).sum(), contour);
        near(n.folds.iter().map(|[a, b]| (*a - *b).len()).sum(), crease);
        near(m.mesh.edges[0].turn.to_degrees(), turn);
        near(m.mesh.measure(Dim::Height, 0), h);
        near(m.mesh.measure(Dim::Diameter, 0), diam);
    }
}
#[test]
fn all_paper_models_keep_rigid_faces_and_join_matching_endpoints() {
    for (solid, (v, e, f, tab_count)) in Solid::ALL.into_iter().zip([
        (8, 12, 6, 7),
        (4, 6, 4, 3),
        (6, 12, 8, 5),
        (20, 30, 12, 19),
        (12, 30, 20, 11),
    ]) {
        let model = evaluate(&Design {
            solid,
            ..Design::default()
        });
        let m = model.mesh;
        let n = model.net.unwrap();
        assert_eq!((m.vertices.len(), m.edges.len(), m.faces.len()), (v, e, f));
        assert_eq!(
            (n.hinges.len(), n.tabs.len(), n.folds.len()),
            (f - 1, tab_count, e)
        );
        near(
            area(&n.cut),
            n.faces.iter().map(|p| area(p)).sum::<f64>()
                + n.tabs.iter().map(|t| area(&t.points)).sum::<f64>(),
        );
        for (i, p) in n.faces.iter().enumerate() {
            assert!(area(p) > 0.);
            assert!(!n.faces[..i].iter().any(|q| overlaps(p, q)));
        }
        for t in [0., 0.33, 0.75, 1.] {
            let pose = n.pose(&m, t);
            for face in &pose {
                for (a, b) in sides(face) {
                    near((b - a).len(), 50.);
                }
            }
            for (i, edge) in m.edges.iter().enumerate() {
                if t == 1. || n.hinges.contains(&i) {
                    let [a, b] = edge.sides[0].ends(&pose);
                    let [c, d] = edge.sides[1].ends(&pose);
                    near((a - d).len(), 0.);
                    near((b - c).len(), 0.);
                }
            }
        }
    }
}
#[test]
fn all_wood_models_preserve_the_thickness_and_the_angle_of_each_coupon() {
    for solid in Solid::ALL {
        for thickness in [2., 3.] {
            for sample in [Sample::Pair, Sample::Vertex, Sample::Full] {
                let m = evaluate(&Design {
                    solid,
                    edge: 100.,
                    wood: true,
                    thickness,
                    sample,
                    kerf: 0.12,
                    ..Design::default()
                });
                let p = m.panels.unwrap();
                let count = p.parts.iter().filter(|x| x.face.is_some()).count();
                if sample == Sample::Pair {
                    assert_eq!((count, p.joints.len()), (2, 1));
                }
                if sample == Sample::Full {
                    assert_eq!(count, m.mesh.faces.len());
                    assert_eq!(p.joints.len(), m.mesh.edges.len());
                }
                assert_eq!(
                    p.parts.len() - count,
                    if solid == Solid::Cube {
                        0
                    } else {
                        p.joints.len()
                    }
                );
                for part in p.parts {
                    near(part.depth.len(), thickness);
                    assert!(area(&part.cut) > area(&part.flat));
                    for ((a, b), (x, y)) in sides(&part.flat).zip(sides(&part.mounted)) {
                        near((a - b).len(), (x - y).len());
                    }
                    if let Some(edge) = part.brace {
                        let [a, b, c] = part.mounted[..] else {
                            panic!()
                        };
                        near((b - a).unit().dot((c - a).unit()), m.mesh.dihedral().cos());
                        for side in m.mesh.edges[edge].sides {
                            let n = m.mesh.normals[side.face];
                            let origin = m.mesh.face(side.face)[0];
                            near((origin - a).dot(n), thickness);
                        }
                    }
                }
            }
        }
    }
}
#[test]
fn explicit_hinges_and_bases_preserve_closure() {
    for solid in Solid::ALL {
        let mesh = Mesh::new(solid, 50.).unwrap();
        for base in 0..mesh.faces.len() {
            let hinge = (base * 7 + 1) % mesh.edges.len();
            let m = evaluate(&Design {
                solid,
                base,
                hinge: Some(hinge),
                tabs: false,
                ..Design::default()
            });
            assert!(m.net.unwrap().hinges.contains(&hinge));
        }
    }
}
#[test]
fn invalid_inputs_and_cancellation_never_return_partial_models() {
    let token = CancellationToken::new();
    for edge in [0., -1., f64::NAN, f64::INFINITY, 10001.] {
        assert_eq!(
            Design {
                edge,
                ..Design::default()
            }
            .build(&token)
            .unwrap_err(),
            Error::Size
        );
    }
    let mut d = Design {
        width: 32.,
        ..Design::default()
    };
    assert!(matches!(d.build(&token), Err(Error::Tab(_))));
    d.wood = true;
    d.thickness = 15.;
    assert_eq!(d.build(&token).unwrap_err(), Error::Thickness);
    token.cancel();
    assert_eq!(d.build(&token).unwrap_err(), Error::Cancelled);
}
#[test]
fn the_next_tetrahedron_net_is_a_chain_and_a_tab_can_change_owner() {
    let mut d = Design {
        solid: Solid::Tetrahedron,
        ..Design::default()
    };
    let star = evaluate(&d).net.unwrap();
    d.variant = 1;
    let chain = evaluate(&d).net.unwrap();
    assert_ne!(
        star.hinges
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>(),
        chain.hinges.iter().copied().collect()
    );
    let t = &chain.tabs[0];
    d.flip = 1 << t.edge;
    let swapped = evaluate(&d).net.unwrap();
    let other = swapped.tabs.iter().find(|f| f.edge == t.edge).unwrap();
    assert_ne!(t.side.face, other.side.face);
    assert_eq!(chain.faces, swapped.faces);
}
#[test]
fn corrected_stock_preserves_the_reference_dimension_on_mode_switch() {
    let mut d = Design {
        correction: 0.25,
        ..Design::default()
    };
    let m = evaluate(&d);
    near(m.mesh.edge, 50.25);
    near(m.design.edge, 50.);
    d.wood = true;
    near(evaluate(&d).mesh.edge, 50.);
    d.wood = false;
    d.correction = 10.;
    assert_eq!(
        d.build(&CancellationToken::new()).unwrap_err(),
        Error::Pitch
    );
}
#[test]
fn the_gluing_surface_ends_in_the_companion_plane() {
    for solid in Solid::ALL {
        let m = evaluate(&Design {
            solid,
            ..Design::default()
        });
        let n = m.net.unwrap();
        let folded = n.pose(&m.mesh, 1.);
        for t in &n.tabs {
            let opposite = m.mesh.edges[t.edge].other(t.side.face);
            let other = &folded[opposite.face];
            let normal = (other[1] - other[0]).cross(other[2] - other[0]).unit();
            for p in n.posed_tab(&m.mesh, t, &folded, 1.) {
                near((p - other[0]).dot(normal), 0.);
                for (a, b) in sides(other) {
                    assert!((b - a).cross(p - a).dot(normal) >= -1e-6);
                }
            }
        }
    }
}
#[test]
fn standard_nets_are_checked_during_folding() {
    for solid in Solid::ALL {
        let m = evaluate(&Design {
            solid,
            ..Design::default()
        });
        assert_eq!(m.net.unwrap().crossing, None, "{solid:?}");
    }
}
#[test]
fn dimensions_and_paired_corner_ids_are_stable_across_all_bases() {
    for solid in Solid::ALL {
        let m = Mesh::new(solid, 100.).unwrap();
        for base in 0..m.faces.len() {
            for dim in [Dim::Edge, Dim::Height, Dim::Diameter] {
                let mut value = 100.;
                let ratio = m.measure(dim, base) / m.edge;
                for _ in 0..100 {
                    value = value * ratio / ratio;
                }
                near(value, 100.);
            }
            let model = evaluate(&Design {
                solid,
                edge: 100.,
                base,
                wood: true,
                sample: Sample::Vertex,
                ..Design::default()
            });
            let panels = model.panels.unwrap();
            assert_eq!(panels.order[0], base);
            for &e in &panels.joints {
                let mut ends = vec![];
                for s in m.edges[e].sides {
                    let part = panels
                        .parts
                        .iter()
                        .find(|p| p.face == Some(s.face))
                        .unwrap();
                    let a = part.mounted[part.corners[s.index]];
                    let b = part.mounted[part.corners[(s.index + 1) % part.corners.len()]];
                    ends.push((b - a).unit());
                }
                near(ends[0].dot(ends[1]), -1.);
            }
        }
    }
}
#[test]
fn every_variant_has_a_simple_boundary_and_unique_cut_segments() {
    for solid in Solid::ALL {
        for variant in 0..32 {
            let d = Design {
                solid,
                variant,
                ..Design::default()
            };
            let m = evaluate(&d);
            let n = m.net.unwrap();
            for (i, (a, b)) in sides(&n.cut).enumerate() {
                assert!((a - b).len() > 1e-7);
                for (c, d) in sides(&n.cut).take(i) {
                    let orientation = |p: V, q: V, s: V| (q - p).cross(s - p).2;
                    assert!(
                        orientation(a, b, c) * orientation(a, b, d) >= -1e-7
                            || orientation(c, d, a) * orientation(c, d, b) >= -1e-7
                    );
                }
            }
        }
    }
}

#[test]
fn square_cut_teeth_are_complementary_in_the_same_edge_frame() {
    for solid in Solid::ALL {
        for (edge, thickness) in [(50., 3.), (100., 2.), (100., 3.), (96., 3.)] {
            for sample in [Sample::Pair, Sample::Vertex, Sample::Full] {
                let d = Design {
                    solid,
                    edge,
                    thickness,
                    sample,
                    wood: true,
                    angled_fingers: true,
                    kerf: 0.12,
                    ..Design::default()
                };
                let m = evaluate(&d);
                let p = m.panels.unwrap();
                assert!(p.fingers && p.outer_opening.is_none());
                assert_eq!(p.parts.len(), p.order.len());
                for part in &p.parts {
                    assert!(area(&part.cut) > area(&part.flat));
                    for &v in &part.mounted {
                        for (i, n) in m.mesh.normals.iter().enumerate() {
                            let a = m.mesh.vertices[m.mesh.faces[i][0]];
                            for point in [v, v + part.depth] {
                                assert!((point - a).dot(*n) <= 1e-6, "{solid:?} {point:?} F{i}");
                            }
                        }
                    }
                }
                for &e in &p.joints {
                    let sides = m.mesh.edges[e].sides;
                    let face = m.mesh.face(sides[0].face);
                    let a = face[sides[0].index];
                    let u = (face[(sides[0].index + 1) % face.len()] - a).unit();
                    let mut spans = Vec::new();
                    for s in sides {
                        let part = p.parts.iter().find(|q| q.face == Some(s.face)).unwrap();
                        let start = part.corners[s.index] + 1;
                        let end = part
                            .corners
                            .get(s.index + 1)
                            .copied()
                            .unwrap_or(part.mounted.len());
                        assert_eq!((end - start) % 4, 0);
                        for tooth in part.mounted[start..end].chunks_exact(4) {
                            near((tooth[1] - tooth[0]).len(), p.tooth_depth);
                            let x = (tooth[0] - a).dot(u);
                            let y = (tooth[3] - a).dot(u);
                            spans.push((x.min(y), x.max(y), s.face));
                        }
                    }
                    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
                    assert!(spans.len() >= 3 && spans.len() % 2 == 1);
                    for pair in spans.windows(2) {
                        assert_ne!(pair[0].2, pair[1].2);
                        near(pair[1].0 - pair[0].1, d.gap);
                    }
                }
            }
        }
    }
}

#[test]
fn acute_coupon_distinguishes_the_visible_gap_from_the_setback() {
    let mut d = Design {
        solid: Solid::Tetrahedron,
        edge: 100.,
        thickness: 3.,
        wood: true,
        sample: Sample::Pair,
        ..Design::default()
    };
    let p = evaluate(&d).panels.unwrap();
    near(p.inset, 3. * 2f64.sqrt() + 0.05);
    near(
        p.outer_opening.unwrap(),
        (6. * 2f64.sqrt() + 0.1) / 3f64.sqrt(),
    );
    d.angled_fingers = true;
    let p = evaluate(&d).panels.unwrap();
    near(p.tooth_depth, 9. / 8f64.sqrt());
    near(p.inset - p.tooth_depth, 3. / 8f64.sqrt());
    d.edge = 26.;
    assert_eq!(
        d.build(&CancellationToken::new()).unwrap_err(),
        Error::Joint
    );
}
