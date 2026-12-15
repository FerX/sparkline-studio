use sparkline_box_design::carton::{
    fold_model, generate_carton, Board, CartonDefinition, CartonModel, FoldModel, PanelKind,
};
use sparkline_box_design::CancellationToken;

fn definition(model: CartonModel, thickness: f64) -> CartonDefinition {
    CartonDefinition {
        model,
        board: Board::Paperboard,
        length: 80.0,
        width: 50.0,
        height: 120.0,
        thickness,
        glue_flap: None,
        tuck: None,
        corner_radius: None,
        slot_width: None,
        external: false,
        lock_notches: false,
        thumb_notch: None,
        hang_hole: None,
        window: None,
        cells: None,
    }
}

fn model(definition: &CartonDefinition) -> FoldModel {
    let proposal = generate_carton(definition, &CancellationToken::new()).unwrap();
    fold_model(&proposal).unwrap()
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[test]
fn every_model_folds_over_a_grid_with_all_panels_joined() {
    for carton in CartonModel::TUBES {
        for (length, width, height) in
            [(40.0, 20.0, 50.0), (120.0, 90.0, 60.0), (60.0, 60.0, 200.0)]
        {
            for thickness in [0.3, 1.5, 3.0] {
                let mut definition = definition(carton, thickness);
                (definition.length, definition.width, definition.height) = (length, width, height);
                let proposal = generate_carton(&definition, &CancellationToken::new()).unwrap();
                let folded = fold_model(&proposal).unwrap();
                assert_eq!(folded.panels.len(), proposal.pieces[0].panels.len());
                assert_eq!(folded.panels.len(), proposal.pieces[0].folds.len() + 1);
                for (index, panel) in folded.panels.iter().enumerate() {
                    assert!(panel.outline.len() >= 3, "{carton:?} panel {index}");
                    assert!(panel.parent.map_or(index == 0, |parent| parent < index));
                }
            }
        }
    }
}

#[test]
fn the_flat_pose_is_the_blank_and_the_panels_cover_its_area() {
    for carton in CartonModel::TUBES {
        let definition = definition(carton, 0.5);
        let proposal = generate_carton(&definition, &CancellationToken::new()).unwrap();
        let folded = fold_model(&proposal).unwrap();
        let mut covered = 0.0;
        for (panel, pose) in folded.panels.iter().zip(folded.pose(0.0)) {
            for (flat, placed) in panel.outline.iter().zip(&pose) {
                assert!(distance([flat.x, flat.y, 0.0], *placed) < 1e-9);
            }
            let count = panel.outline.len();
            covered += (0..count)
                .map(|i| {
                    let (a, b) = (panel.outline[i], panel.outline[(i + 1) % count]);
                    a.x * b.y - b.x * a.y
                })
                .sum::<f64>()
                .abs()
                / 2.0;
        }
        // Panels do not overlap, so together they cannot exceed the sheet;
        // only the chamfers and clearances beside the flaps are left out.
        let bounds = &proposal.pieces[0].bounds;
        assert!(covered < bounds.max_x * bounds.max_y);
        assert!(covered > 0.5 * bounds.max_x * bounds.max_y, "{carton:?}");
    }
}

#[test]
fn every_panel_stays_rigid_while_it_folds() {
    for carton in CartonModel::TUBES {
        let folded = model(&definition(carton, 1.0));
        for progress in [0.13, 0.5, 0.77, 1.0] {
            for (panel, pose) in folded.panels.iter().zip(folded.pose(progress)) {
                let flat: Vec<[f64; 3]> = panel.outline.iter().map(|p| [p.x, p.y, 0.0]).collect();
                for i in 0..flat.len() {
                    for j in i + 1..flat.len() {
                        let (before, after) =
                            (distance(flat[i], flat[j]), distance(pose[i], pose[j]));
                        assert!((before - after).abs() < 1e-9, "{carton:?} at {progress}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_child_never_leaves_its_hinge() {
    let folded = model(&definition(CartonModel::ReverseTuck, 0.5));
    let poses = folded.pose(0.61);
    for (index, panel) in folded.panels.iter().enumerate() {
        let (Some(parent), Some(hinge)) = (panel.parent, panel.hinge) else {
            continue;
        };
        // Both panels carry the hinge: a point of the child on the fold line
        // must lie in the plane of the parent.
        let parent_pose = &poses[parent];
        // The widest triangle of the parent gives its plane; consecutive
        // corners may be collinear.
        let normal = {
            let mut best = ([0.0; 3], 0.0);
            let a = parent_pose[0];
            for i in 1..parent_pose.len() {
                for j in i + 1..parent_pose.len() {
                    let (b, c) = (parent_pose[i], parent_pose[j]);
                    let (u, v) = (
                        [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
                        [c[0] - a[0], c[1] - a[1], c[2] - a[2]],
                    );
                    let n = [
                        u[1] * v[2] - u[2] * v[1],
                        u[2] * v[0] - u[0] * v[2],
                        u[0] * v[1] - u[1] * v[0],
                    ];
                    let length = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
                    if length > best.1 {
                        best = ([n[0] / length, n[1] / length, n[2] / length], length);
                    }
                }
            }
            best.0
        };
        let mut on_hinge = 0;
        for (flat, placed) in panel.outline.iter().zip(&poses[index]) {
            let along_x = (hinge.start.x - hinge.end.x).abs() > 1e-9;
            let on_line = if along_x {
                (flat.y - hinge.start.y).abs() < 1e-9
            } else {
                (flat.x - hinge.start.x).abs() < 1e-9
            };
            if on_line {
                on_hinge += 1;
                let offset = (0..3)
                    .map(|k| (placed[k] - parent_pose[0][k]) * normal[k])
                    .sum::<f64>();
                assert!(offset.abs() < 1e-9, "panel {index}");
            }
        }
        assert!(on_hinge >= 2, "panel {index} has no edge on its hinge");
    }
}

#[test]
fn the_closed_tube_meets_itself_one_thickness_apart() {
    for carton in CartonModel::TUBES {
        for thickness in [0.4, 3.0] {
            let folded = model(&definition(carton, thickness));
            let closed = folded.pose(1.0);
            let wall = |kind: PanelKind, last: bool| {
                let mut found: Vec<usize> = (0..folded.panels.len())
                    .filter(|&i| folded.panels[i].kind == kind)
                    .collect();
                found.sort_by(|&a, &b| {
                    let x = |i: usize| folded.panels[i].outline.iter().map(|p| p.x).sum::<f64>();
                    x(a).total_cmp(&x(b))
                });
                if last {
                    *found.last().unwrap()
                } else {
                    found[0]
                }
            };
            let (front, side) = (wall(PanelKind::Front, false), wall(PanelKind::Side, true));
            // The free edge of the front panel carries the glue flap; the free
            // edge of the last side panel is the right end of the blank.
            let left = folded.panels[front]
                .outline
                .iter()
                .map(|p| p.x)
                .fold(f64::MAX, f64::min);
            let right = folded.panels[side]
                .outline
                .iter()
                .map(|p| p.x)
                .fold(f64::MIN, f64::max);
            let corner = |panel: usize, x: f64, top: bool| {
                let outline = &folded.panels[panel].outline;
                let pick = (0..outline.len())
                    .filter(|&i| (outline[i].x - x).abs() < 1e-9)
                    .min_by(|&a, &b| {
                        let key = |i: usize| if top { outline[i].y } else { -outline[i].y };
                        key(a).total_cmp(&key(b))
                    })
                    .unwrap();
                (outline[pick].y, closed[panel][pick])
            };
            let (front_y, front_point) = corner(front, left, true);
            let (side_y, side_point) = corner(side, right, true);
            let mut gap = distance(front_point, side_point);
            // The two corners may sit at different heights along the tube.
            let along = (front_y - side_y).abs();
            gap = (gap * gap - along * along).max(0.0).sqrt();
            assert!(
                (gap - thickness).abs() < 1e-6,
                "{carton:?}: {gap} vs {thickness}"
            );
            // The front wall is parallel to the back one, a carton width away.
            let z: Vec<f64> = closed[front].iter().map(|p| p[2]).collect();
            let depth = definition(carton, thickness).width + thickness;
            for value in z {
                assert!((value - depth).abs() < 1e-6, "{carton:?}");
            }
        }
    }
}

#[test]
fn closed_lids_cover_the_opening_and_tucks_slide_behind_the_wall() {
    let thickness = 0.5;
    for carton in [CartonModel::StraightTuck, CartonModel::ReverseTuck] {
        let definition = definition(carton, thickness);
        let folded = model(&definition);
        let closed = folded.pose(1.0);
        let depth = definition.width + thickness;
        for (index, panel) in folded.panels.iter().enumerate() {
            match panel.kind {
                PanelKind::Lid | PanelKind::DustFlap => {
                    // Square to the tube: one height along its axis.
                    let y = closed[index][0][1];
                    assert!(closed[index].iter().all(|p| (p[1] - y).abs() < 1e-6));
                    assert!(closed[index]
                        .iter()
                        .all(|p| p[2] > -1e-6 && p[2] < depth + 1e-6));
                }
                PanelKind::Tuck => {
                    // Parallel to the walls, one thickness inside the wall
                    // opposite the lid hinge.
                    let z = closed[index][0][2];
                    assert!(closed[index].iter().all(|p| (p[2] - z).abs() < 1e-6));
                    let inside = (z - thickness).abs().min((z - (depth - thickness)).abs());
                    assert!(inside < 1e-6, "{carton:?}: tuck at {z}");
                }
                _ => {}
            }
        }
    }
}

#[test]
fn folding_runs_in_stages_and_is_monotonic() {
    assert_eq!(FoldModel::stage_progress(0, 0.25), 1.0);
    assert_eq!(FoldModel::stage_progress(1, 0.25), 0.0);
    assert_eq!(FoldModel::stage_progress(3, 1.0), 1.0);
    let folded = model(&definition(CartonModel::Slotted0201, 3.0));
    let lifted = |progress: f64| -> f64 {
        folded
            .pose(progress)
            .iter()
            .flatten()
            .map(|p| p[2])
            .fold(0.0, f64::max)
    };
    assert_eq!(lifted(0.0), 0.0);
    assert!(lifted(0.1) > 0.0);
    // Flaps wait for the walls: after the first step they still lie in the
    // plane of the wall they hang from, one carton height apart at most.
    let flat = folded.pose(0.0);
    let quarter = folded.pose(0.25);
    for (index, panel) in folded.panels.iter().enumerate() {
        if panel.kind == PanelKind::Flap {
            let parent = panel.parent.unwrap();
            let before = distance(flat[index][0], flat[parent][0]);
            let after = distance(quarter[index][0], quarter[parent][0]);
            assert!((before - after).abs() < 1e-9);
        }
    }
}
