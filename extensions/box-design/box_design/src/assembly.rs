//! Qualified, display-only assembly frames for generated cutting panels.
//!
//! The manufacturing contours are never modified here.  Frames map the
//! existing cut-local coordinates into assembled world space and are checked
//! against the declared box envelope before publication.

use crate::{
    error::BoxError,
    layout,
    types::{
        AssemblyFrameV1, Axis, BoxDefinition, HandleAxis, LidStyle, Panel, PanelRole, SemanticMark,
    },
};

const ORACLE_EPS: f64 = 1e-6;

fn frame(origin: [f64; 3], u: [f64; 3], v: [f64; 3], n: [f64; 3]) -> AssemblyFrameV1 {
    AssemblyFrameV1 {
        version: AssemblyFrameV1::VERSION,
        origin,
        u,
        v,
        n,
    }
}

fn horizontal(x: f64, y: f64, z: f64) -> AssemblyFrameV1 {
    frame([x, y, z], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0])
}

fn front(x: f64, y: f64, z: f64) -> AssemblyFrameV1 {
    frame(
        [x, y, z],
        [1.0, 0.0, 0.0],
        [0.0, 0.0, -1.0],
        [0.0, 1.0, 0.0],
    )
}

fn side(x: f64, y: f64, z: f64) -> AssemblyFrameV1 {
    frame(
        [x, y, z],
        [0.0, 1.0, 0.0],
        [0.0, 0.0, -1.0],
        [-1.0, 0.0, 0.0],
    )
}

pub(crate) fn translated_local(
    source: &AssemblyFrameV1,
    x: f64,
    y: f64,
    z: f64,
) -> AssemblyFrameV1 {
    let mut origin = source.origin;
    for (axis, value) in origin.iter_mut().enumerate() {
        *value += x * source.u[axis] + y * source.v[axis] + z * source.n[axis];
    }
    frame(origin, source.u, source.v, source.n)
}

pub(crate) fn assign_frames(
    definition: &BoxDefinition,
    panels: &mut [Panel],
) -> Result<(), BoxError> {
    let evaluated = layout::evaluate(definition)?;
    let thickness = definition.thickness;
    let tilted = definition.tilted();
    let handle = panels
        .iter()
        .find(|panel| panel.role == PanelRole::Handle)
        .map(|handle| {
            let lid = panels
                .iter()
                .find(|panel| panel.role == PanelRole::LidTop)
                .ok_or_else(|| BoxError::InvalidGeometry {
                    message: "Handle has no upper lid plate".into(),
                })?;
            handle_frame(definition, handle, lid)
        })
        .transpose()?;
    for panel in panels.iter_mut() {
        let explicit = match panel.role.clone() {
            PanelRole::Floor if tilted => {
                // Local y climbs the slope from the front wall's inner face;
                // the origin lies on the floor's lower face.
                let (_, sin, cos) = definition.floor_slope();
                frame(
                    [
                        0.0,
                        thickness * sin,
                        definition.floor_lift_at(0.0) - thickness * cos,
                    ],
                    [1.0, 0.0, 0.0],
                    [0.0, cos, sin],
                    [0.0, -sin, cos],
                )
            }
            PanelRole::Floor => horizontal(-thickness, -thickness, -thickness),
            // Local y = 0 is each wall's own top: the front and the back wall
            // at their height above the floor beneath them, the side walls
            // at the higher end of the rim.
            PanelRole::FrontWall => front(
                0.0,
                -thickness,
                definition.front_wall_height() + definition.floor_lift_at(0.0),
            ),
            PanelRole::BackWall => front(
                0.0,
                definition.depth,
                definition.height + definition.floor_lift_at(definition.depth),
            ),
            PanelRole::LeftWall => side(0.0, 0.0, definition.body_top()),
            PanelRole::RightWall => side(definition.width + thickness, 0.0, definition.body_top()),
            PanelRole::VerticalDivider | PanelRole::HorizontalDivider => {
                let wall = evaluated
                    .walls
                    .iter()
                    .find(|wall| wall.id == panel.id)
                    .ok_or_else(|| BoxError::InvalidGeometry {
                        message: format!("{} has no evaluated divider span", panel.id),
                    })?;
                // On a tilted floor a divider from front to back has its
                // top highest at the back, and an upright one rests on the
                // floor with its back face.
                match wall.axis {
                    Axis::X => side(
                        wall.position + thickness / 2.0,
                        wall.low,
                        definition.divider_height + definition.floor_lift_at(wall.high),
                    ),
                    Axis::Y => front(
                        wall.low,
                        wall.position - thickness / 2.0,
                        definition.divider_height
                            + definition.floor_lift_at(wall.position + thickness / 2.0),
                    ),
                }
            }
            PanelRole::LidTop | PanelRole::LidBottom => lid_plate_frame(definition, panel)?,
            PanelRole::LidSide
            | PanelRole::LidBrim
            | PanelRole::LidFang
            | PanelRole::LidSupport => lid_component_frame(definition, panel)?,
            PanelRole::Handle => handle.clone().ok_or_else(|| BoxError::InvalidGeometry {
                message: "Handle has no assembly frame".into(),
            })?,
            PanelRole::BackingStrip | PanelRole::JointCoupon => {
                return Err(BoxError::InvalidGeometry {
                    message: format!(
                        "{} cannot be framed before split/coupon placement",
                        panel.id
                    ),
                });
            }
        };
        validate_frame(&panel.id, &explicit)?;
        panel.assembly_frame = Some(explicit);
    }
    validate_body_bounds(definition, panels)
}

fn lid_plate_frame(d: &BoxDefinition, panel: &Panel) -> Result<AssemblyFrameV1, BoxError> {
    let (x, y, z) = match (d.lid_style, panel.role.clone()) {
        (LidStyle::Inset, PanelRole::LidTop) => {
            (d.lid_clearance, d.lid_clearance, d.divider_height)
        }
        (LidStyle::Flat, PanelRole::LidBottom) => {
            (d.lid_clearance, d.lid_clearance, d.height - d.thickness)
        }
        (LidStyle::Flat, PanelRole::LidTop) => (-d.thickness, -d.thickness, d.height),
        (LidStyle::OverTheTop, PanelRole::LidTop) => {
            let width = d.width + 2.0 * d.thickness + d.lid_play;
            let depth = d.depth + 2.0 * d.thickness + d.lid_play;
            ((d.width - width) / 2.0, (d.depth - depth) / 2.0, d.height)
        }
        (LidStyle::OnTop, PanelRole::LidTop) => (0.0, 0.0, d.height + d.lid_height),
        (LidStyle::FlatBrim | LidStyle::FlatFang, PanelRole::LidTop) => {
            (-d.thickness, -d.thickness, d.height)
        }
        _ => {
            return Err(BoxError::InvalidGeometry {
                message: format!("{} has no qualified lid plate frame", panel.id),
            });
        }
    };
    Ok(horizontal(x, y, z))
}

fn lid_component_frame(d: &BoxDefinition, panel: &Panel) -> Result<AssemblyFrameV1, BoxError> {
    let index = terminal_index(&panel.id)?;
    let result = match panel.role.clone() {
        PanelRole::LidSide => {
            let (width, depth) = match d.lid_style {
                LidStyle::OverTheTop => (
                    d.width + 2.0 * d.thickness + d.lid_play,
                    d.depth + 2.0 * d.thickness + d.lid_play,
                ),
                LidStyle::OnTop => (d.width, d.depth),
                _ => return unqualified(&panel.id),
            };
            let x = (d.width - width) / 2.0;
            let y = (d.depth - depth) / 2.0;
            let top = if d.lid_style == LidStyle::OnTop {
                d.height + d.lid_height
            } else {
                d.height
            };
            match index {
                0 => front(x, y, top),
                1 => side(x + width + d.thickness, y, top),
                2 => front(x, y + depth, top),
                3 => side(x, y, top),
                _ => return unqualified(&panel.id),
            }
        }
        PanelRole::LidBrim if d.lid_style == LidStyle::FlatBrim => {
            let c = d.lid_clearance;
            match index {
                0 => front(c, c, d.height),
                1 => side(d.width - c, c + d.thickness, d.height),
                2 => front(c, d.depth - c - d.thickness, d.height),
                3 => side(c + d.thickness, c + d.thickness, d.height),
                _ => return unqualified(&panel.id),
            }
        }
        PanelRole::LidFang if d.lid_style == LidStyle::FlatFang => {
            let c = d.lid_clearance;
            let f = d.fang_size.max(d.thickness);
            let z = d.height - d.brim_height;
            match index {
                0 => side(c, c, z),
                1 => front(d.width - c - f, c + d.thickness, z),
                2 => front(c, d.depth - c, z),
                3 => side(d.width - c - d.thickness, d.depth - c - f, z),
                _ => return unqualified(&panel.id),
            }
        }
        PanelRole::LidSupport if d.lid_style == LidStyle::OnTop => match index {
            0 => front(0.0, d.thickness, d.height),
            1 => front(d.width - 4.0 * d.thickness, d.thickness, d.height),
            2 => front(0.0, d.depth, d.height),
            3 => front(d.width - 4.0 * d.thickness, d.depth, d.height),
            _ => return unqualified(&panel.id),
        },
        _ => return unqualified(&panel.id),
    };
    Ok(result)
}

fn handle_frame(
    d: &BoxDefinition,
    handle: &Panel,
    lid: &Panel,
) -> Result<AssemblyFrameV1, BoxError> {
    let lid_frame = lid_plate_frame(d, lid)?;
    let slot = lid
        .marks
        .iter()
        .find_map(|mark| match mark {
            SemanticMark::HandleSlot { bounds, .. } => Some(bounds),
            _ => None,
        })
        .ok_or_else(|| BoxError::InvalidGeometry {
            message: "Upper lid plate has no handle slot".into(),
        })?;
    let seat = translated_local(
        &lid_frame,
        slot.min_x.midpoint(slot.max_x),
        slot.min_y.midpoint(slot.max_y),
        d.thickness,
    );
    let [x, y, top] = seat.origin;
    let center = handle.bounds.min_x.midpoint(handle.bounds.max_x);
    let shoulder_y = handle.bounds.max_y - d.thickness;
    let z = top + shoulder_y;
    Ok(match d.handle_axis {
        HandleAxis::Horizontal => front(x - center, y - d.thickness / 2.0, z),
        HandleAxis::Vertical => side(x + d.thickness / 2.0, y - center, z),
    })
}

fn terminal_index(id: &str) -> Result<usize, BoxError> {
    id.rsplit('/')
        .next()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| BoxError::InvalidGeometry {
            message: format!("{id} has no stable component index"),
        })
}

fn unqualified<T>(id: &str) -> Result<T, BoxError> {
    Err(BoxError::InvalidGeometry {
        message: format!("{id} has no qualified assembly frame"),
    })
}

fn validate_frame(id: &str, frame: &AssemblyFrameV1) -> Result<(), BoxError> {
    if frame.version != AssemblyFrameV1::VERSION
        || !frame
            .origin
            .iter()
            .chain(frame.u.iter())
            .chain(frame.v.iter())
            .chain(frame.n.iter())
            .all(|value| value.is_finite())
    {
        return Err(BoxError::InvalidGeometry {
            message: format!("{id} has an invalid assembly frame"),
        });
    }
    let dot = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
    let cross = |a: [f64; 3], b: [f64; 3]| {
        [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ]
    };
    let unit = [frame.u, frame.v, frame.n]
        .iter()
        .all(|axis| (dot(*axis, *axis) - 1.0).abs() <= ORACLE_EPS);
    let orthogonal = dot(frame.u, frame.v).abs() <= ORACLE_EPS
        && dot(frame.u, frame.n).abs() <= ORACLE_EPS
        && dot(frame.v, frame.n).abs() <= ORACLE_EPS;
    if !unit || !orthogonal || dot(cross(frame.u, frame.v), frame.n) < 1.0 - ORACLE_EPS {
        return Err(BoxError::InvalidGeometry {
            message: format!("{id} has a non-rigid assembly frame"),
        });
    }
    Ok(())
}

fn validate_body_bounds(d: &BoxDefinition, panels: &[Panel]) -> Result<(), BoxError> {
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for panel in panels.iter().filter(|panel| {
        matches!(
            panel.role.clone(),
            PanelRole::Floor
                | PanelRole::FrontWall
                | PanelRole::BackWall
                | PanelRole::LeftWall
                | PanelRole::RightWall
                | PanelRole::VerticalDivider
                | PanelRole::HorizontalDivider
        )
    }) {
        let frame = panel
            .assembly_frame
            .as_ref()
            .expect("body frames are assigned in the same pass");
        for x in [panel.bounds.min_x, panel.bounds.max_x] {
            for y in [panel.bounds.min_y, panel.bounds.max_y] {
                for z in [0.0, d.thickness] {
                    let local = [x, y, z];
                    for axis in 0..3 {
                        let value = frame.origin[axis]
                            + local[0] * frame.u[axis]
                            + local[1] * frame.v[axis]
                            + local[2] * frame.n[axis];
                        min[axis] = min[axis].min(value);
                        max[axis] = max[axis].max(value);
                    }
                }
            }
        }
    }
    let expected_min = [-d.thickness, -d.thickness, -d.thickness];
    let expected_max = [d.width + d.thickness, d.depth + d.thickness, d.body_top()];
    if min
        .iter()
        .zip(expected_min)
        .chain(max.iter().zip(expected_max))
        .any(|(actual, expected)| (*actual - expected).abs() > ORACLE_EPS)
    {
        return Err(BoxError::InvalidGeometry {
            message: format!(
                "assembled body bounds [{min:?}..{max:?}] do not match [{expected_min:?}..{expected_max:?}]"
            ),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{assign_frames, translated_local, validate_frame};
    use crate::types::LidHandle;
    use crate::{cancel::CancellationToken, generator, types::*};

    fn definition() -> BoxDefinition {
        BoxDefinition {
            width: 180.0,
            depth: 120.0,
            height: 60.0,
            front_height: None,
            floor_rise: None,
            thickness: 3.0,
            compartments: true,
            columns: 3,
            rows: 2,
            divider_height: 45.0,
            removed: vec![],
            wall_layout: None,
            wall_links: None,
            finger_width: None,
            finger_space: None,
            joint_clearance: 0.0,
            lid_style: LidStyle::None,
            lid_handle: LidHandle::None,
            lid_clearance: 0.1,
            lid_play: 0.3,
            lid_height: 12.0,
            brim_height: 3.0,
            handle_height: 24.0,
            fitted_handles: false,
            handle_width: 0.0,
            handle_axis: HandleAxis::Horizontal,
            handle_clearance: 0.0,
            fang_size: 0.0,
            inset_openings: vec![],
            inset_slot_placement: Default::default(),
            inset_hole_diameter: 20.0,
            inset_slot_length: 30.0,
            inset_slot_width: 10.0,
            inset_slot_inset: 15.0,
            assembly_references: false,
            reference_height: 3.0,
            reference_margin: 2.0,
            split: None,
        }
    }

    #[test]
    fn default_body_receives_explicit_rigid_frames() {
        let d = definition();
        let request = GenerateRequest {
            schema: SCHEMA_V1,
            operation_id: "frame-test".into(),
            document_id: "fixture".into(),
            document_revision: 1,
            generation: 1,
            definition: d,
        };
        let proposal = generator::generate(&request, &CancellationToken::new()).unwrap();
        for panel in &proposal.panels {
            let frame = panel.assembly_frame.as_ref().unwrap();
            validate_frame(&panel.id, frame).unwrap();
        }
        let frame = |id: &str| {
            proposal
                .panels
                .iter()
                .find(|panel| panel.id == id)
                .unwrap()
                .assembly_frame
                .as_ref()
                .unwrap()
                .origin
        };
        assert_eq!(frame("wall/front"), [0.0, -3.0, 60.0]);
        assert_eq!(frame("wall/back"), [0.0, 120.0, 60.0]);
        assert_eq!(frame("wall/left"), [0.0, 0.0, 60.0]);
        assert_eq!(frame("wall/right"), [183.0, 0.0, 60.0]);
    }

    #[test]
    fn unequal_divider_span_uses_evaluated_coordinates() {
        let mut d = definition();
        d.wall_layout = Some(WallLayout {
            xs: vec![0.31, 0.72],
            ys: vec![0.43],
            vertical: vec![vec![true, true, true, true], vec![true, false, true, true]],
            horizontal: vec![vec![true; 3], vec![true; 3], vec![true; 3]],
        });
        let mut panels = generator::generate(
            &GenerateRequest {
                schema: SCHEMA_V1,
                operation_id: "asymmetric".into(),
                document_id: "fixture".into(),
                document_revision: 1,
                generation: 1,
                definition: d.clone(),
            },
            &CancellationToken::new(),
        )
        .unwrap()
        .panels;
        assign_frames(&d, &mut panels).unwrap();
        assert!(panels.iter().all(|panel| panel.assembly_frame.is_some()));
        let divider = panels
            .iter()
            .find(|panel| panel.id == "divider/v/1/0")
            .unwrap();
        let origin = divider.assembly_frame.as_ref().unwrap().origin;
        assert!((origin[0] - 57.3).abs() < 1e-9);
        assert!((origin[1] - 0.0).abs() < 1e-9);
        assert!((origin[2] - 45.0).abs() < 1e-9);
    }

    #[test]
    fn every_generated_lid_component_has_an_explicit_frame() {
        for style in [
            LidStyle::Flat,
            LidStyle::OverTheTop,
            LidStyle::OnTop,
            LidStyle::FlatBrim,
            LidStyle::FlatFang,
            LidStyle::Inset,
        ] {
            let mut d = definition();
            d.lid_style = style;
            d.fang_size = 6.0;
            let proposal = generator::generate(
                &GenerateRequest {
                    schema: SCHEMA_V1,
                    operation_id: format!("lid-{style:?}"),
                    document_id: "fixture".into(),
                    document_revision: 1,
                    generation: 1,
                    definition: d,
                },
                &CancellationToken::new(),
            )
            .unwrap();
            assert!(proposal
                .panels
                .iter()
                .all(|panel| panel.assembly_frame.is_some()));
        }
    }

    #[test]
    fn handle_is_seated_at_the_upper_lid_face() {
        for (style, expected_face) in [
            (LidStyle::Inset, 48.),
            (LidStyle::Flat, 63.),
            (LidStyle::OnTop, 75.),
        ] {
            for axis in [HandleAxis::Horizontal, HandleAxis::Vertical] {
                for kind in [LidHandle::LongRounded, LidHandle::Knob] {
                    let mut d = definition();
                    d.lid_style = style;
                    d.lid_height = 12.;
                    d.lid_handle = kind;
                    d.handle_axis = axis;
                    d.handle_width = 42.;
                    d.handle_height = 16.;
                    let proposal = generator::generate(
                        &GenerateRequest {
                            schema: SCHEMA_V1,
                            operation_id: "handle-frame".into(),
                            document_id: "fixture".into(),
                            document_revision: 1,
                            generation: 1,
                            definition: d.clone(),
                        },
                        &CancellationToken::new(),
                    )
                    .unwrap();
                    let lid = proposal
                        .panels
                        .iter()
                        .find(|p| p.role == PanelRole::LidTop)
                        .unwrap();
                    let handle = proposal
                        .panels
                        .iter()
                        .find(|p| p.role == PanelRole::Handle)
                        .unwrap();
                    let frame = handle.assembly_frame.as_ref().unwrap();
                    let plate = lid.assembly_frame.as_ref().unwrap();
                    let slot = lid
                        .marks
                        .iter()
                        .find_map(|mark| match mark {
                            SemanticMark::HandleSlot { bounds, .. } => Some(bounds),
                            _ => None,
                        })
                        .unwrap();
                    let center =
                        translated_local(frame, handle.bounds.max_x / 2., 0., d.thickness / 2.);
                    // Through the plate's own frame: its local y may run
                    // either way along world y.
                    let seat = translated_local(
                        plate,
                        (slot.min_x + slot.max_x) / 2.,
                        (slot.min_y + slot.max_y) / 2.,
                        0.,
                    );
                    for axis in 0..2 {
                        assert!((center.origin[axis] - seat.origin[axis]).abs() < 1e-9);
                    }
                    assert_eq!(
                        frame.u,
                        if axis == HandleAxis::Horizontal {
                            [1., 0., 0.]
                        } else {
                            [0., 1., 0.]
                        }
                    );
                    assert!(center.origin[2] > expected_face);
                    let lower_edge = translated_local(frame, 0., handle.bounds.max_y, 0.);
                    assert_eq!(lower_edge.origin[2], expected_face - d.thickness);
                }
            }
        }
    }

    #[test]
    fn split_children_keep_parent_frame_and_backings_receive_explicit_offsets() {
        let mut d = definition();
        d.compartments = false;
        d.columns = 1;
        d.rows = 1;
        d.split = Some(SplitPolicy {
            usable_width: 100.0,
            usable_height: 100.0,
            rotate: false,
            method: SeamMethod::Backing,
            pitch: 12.0,
            depth: 3.0,
            backing_width: Some(18.0),
            panel_overrides: std::collections::BTreeMap::new(),
            panel_methods: std::collections::BTreeMap::new(),
        });
        let proposal = generator::generate(
            &GenerateRequest {
                schema: SCHEMA_V1,
                operation_id: "split-frame".into(),
                document_id: "fixture".into(),
                document_revision: 1,
                generation: 1,
                definition: d,
            },
            &CancellationToken::new(),
        )
        .unwrap();
        let floor_children: Vec<_> = proposal
            .panels
            .iter()
            .filter(|panel| panel.source_id == "floor" && panel.split.is_some())
            .collect();
        assert!(floor_children.len() > 1);
        assert!(floor_children
            .windows(2)
            .all(|pair| { pair[0].assembly_frame == pair[1].assembly_frame }));
        assert!(proposal
            .panels
            .iter()
            .filter(|panel| panel.role == PanelRole::BackingStrip)
            .all(|panel| panel.assembly_frame.is_some() && panel.source_id != panel.id));
    }

    #[test]
    fn display_face_depth_uses_the_explicit_frame_normal_without_changing_local_xy() {
        let source = AssemblyFrameV1 {
            version: AssemblyFrameV1::VERSION,
            origin: [11.0, 17.0, 23.0],
            u: [0.0, 1.0, 0.0],
            v: [0.0, 0.0, -1.0],
            n: [-1.0, 0.0, 0.0],
        };
        validate_frame("asymmetric-display", &source).unwrap();
        let local_front = translated_local(&source, 7.0, 13.0, 0.0);
        let local_back = translated_local(&source, 7.0, 13.0, 3.0);
        assert_eq!(local_front.origin, [11.0, 24.0, 10.0]);
        assert_eq!(local_back.origin, [8.0, 24.0, 10.0]);
        assert_eq!(local_front.u, local_back.u);
        assert_eq!(local_front.v, local_back.v);
        assert_eq!(local_front.n, local_back.n);
    }
}
