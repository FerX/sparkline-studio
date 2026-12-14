//! Pure effect-handle descriptions and drag proposals.
//!
//! Canvas code owns hit testing and gesture lifetime. This module only maps a
//! stored stage to stable handles and produces a validated replacement stage.

use crate::effect_stack::{StoredEffect, StoredStage};
use kurbo::Point;

const MIN_FRAME_EXTENT_MM: f64 = 1.0e-6;
const MIN_BEND_RADIUS_MM: f64 = 1.0e-6;
const MIN_BEND_SWEEP_RADIANS: f64 = 1.0e-6;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EffectHandleId {
    FrameCorner(u8),
    AffineOrigin,
    AffineAxisX,
    AffineAxisY,
    Corner(u8),
    BoundaryControl { boundary: u8, control: u8 },
    BendCenter,
    BendStart,
    BendEnd,
    BendBaseline,
    BendOffset,
    GuideControl { segment: u16, control: u8 },
    LatticeControl { column: u8, row: u8 },
    SymmetryCenter,
    MirrorAxis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectHandleRole {
    Frame,
    Corner,
    Tangent,
    Center,
    Arc,
    Baseline,
    Offset,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectHandle {
    pub id: EffectHandleId,
    pub position: Point,
    pub role: EffectHandleRole,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectGuideLine {
    pub from: Point,
    pub to: Point,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EffectHandleOverlay {
    pub handles: Vec<EffectHandle>,
    pub guides: Vec<EffectGuideLine>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EffectDragModifiers {
    /// Constrain the dragged value to the dominant axis from its initial point.
    pub constrain_axis: bool,
}

pub fn overlay(stage: &StoredStage) -> Result<EffectHandleOverlay, String> {
    stage.validate(0)?;
    // Path operators ignore the source frame, so it has nothing to drag.
    let (mut handles, mut guides) = if stage.effect.is_operator() {
        (Vec::new(), Vec::new())
    } else {
        (
            frame_handles(stage.frame).to_vec(),
            frame_guides(stage.frame).to_vec(),
        )
    };
    match &stage.effect {
        StoredEffect::Affine { coefficients } => {
            let [x, y, width, height] = stage.frame;
            let origin = affine_point(*coefficients, Point::new(x, y));
            let axis_x = affine_point(*coefficients, Point::new(x + width, y));
            let axis_y = affine_point(*coefficients, Point::new(x, y + height));
            handles.extend([
                handle(
                    EffectHandleId::AffineOrigin,
                    origin,
                    EffectHandleRole::Center,
                ),
                handle(EffectHandleId::AffineAxisX, axis_x, EffectHandleRole::Arc),
                handle(EffectHandleId::AffineAxisY, axis_y, EffectHandleRole::Arc),
            ]);
            guides.extend([
                EffectGuideLine {
                    from: origin,
                    to: axis_x,
                },
                EffectGuideLine {
                    from: origin,
                    to: axis_y,
                },
            ]);
        }
        StoredEffect::Perspective { corners } | StoredEffect::Envelope { corners } => {
            handles.extend(corners.iter().enumerate().map(|(index, point)| {
                handle(
                    EffectHandleId::Corner(index as u8),
                    point_from(*point),
                    EffectHandleRole::Corner,
                )
            }));
            guides.extend(closed_guides(corners));
        }
        StoredEffect::CurvedEnvelope { boundaries } => {
            for (boundary, controls) in boundaries.iter().enumerate() {
                guides.extend(controls.windows(2).map(|pair| EffectGuideLine {
                    from: point_from(pair[0]),
                    to: point_from(pair[1]),
                }));
                for (control, coordinate) in controls.iter().enumerate() {
                    let role = if control == 0 || control == 3 {
                        EffectHandleRole::Corner
                    } else {
                        EffectHandleRole::Tangent
                    };
                    // Shared endpoints are represented once by Corner handles.
                    if role == EffectHandleRole::Tangent {
                        handles.push(handle(
                            EffectHandleId::BoundaryControl {
                                boundary: boundary as u8,
                                control: control as u8,
                            },
                            point_from(*coordinate),
                            role,
                        ));
                    }
                }
            }
            let corners = curved_corners(boundaries);
            handles.extend(corners.iter().enumerate().map(|(index, point)| {
                handle(
                    EffectHandleId::Corner(index as u8),
                    point_from(*point),
                    EffectHandleRole::Corner,
                )
            }));
        }
        StoredEffect::CircularBend {
            center,
            radius_mm,
            start_radians,
            sweep_radians,
            baseline_mm,
            offset_mm,
            reverse,
            ..
        } => {
            let center = point_from(*center);
            let start = polar(center, *radius_mm, *start_radians);
            let end = polar(center, *radius_mm, *start_radians + *sweep_radians);
            let middle_angle = *start_radians + *sweep_radians * 0.5;
            let direction = if *reverse { -1.0 } else { 1.0 };
            let guide_mid = polar(center, *radius_mm, middle_angle);
            let normal = Point::new(
                middle_angle.cos() * direction,
                middle_angle.sin() * direction,
            );
            let baseline = baseline_point(stage.frame, *baseline_mm);
            let offset = Point::new(
                guide_mid.x + normal.x * *offset_mm,
                guide_mid.y + normal.y * *offset_mm,
            );
            handles.extend([
                handle(EffectHandleId::BendCenter, center, EffectHandleRole::Center),
                handle(EffectHandleId::BendStart, start, EffectHandleRole::Arc),
                handle(EffectHandleId::BendEnd, end, EffectHandleRole::Arc),
                handle(
                    EffectHandleId::BendBaseline,
                    baseline,
                    EffectHandleRole::Baseline,
                ),
                handle(EffectHandleId::BendOffset, offset, EffectHandleRole::Offset),
            ]);
            guides.extend([
                EffectGuideLine {
                    from: center,
                    to: start,
                },
                EffectGuideLine {
                    from: center,
                    to: end,
                },
                EffectGuideLine {
                    from: guide_mid,
                    to: offset,
                },
            ]);
        }
        StoredEffect::GuideBend {
            guide,
            baseline_mm,
            offset_mm,
            ..
        } => {
            for (segment, controls) in guide.iter().enumerate() {
                guides.extend(controls.windows(2).map(|pair| EffectGuideLine {
                    from: point_from(pair[0]),
                    to: point_from(pair[1]),
                }));
                for (control, coordinate) in controls.iter().enumerate() {
                    // Shared join anchors are owned by the earlier segment.
                    if control == 0 && segment > 0 {
                        continue;
                    }
                    handles.push(handle(
                        EffectHandleId::GuideControl {
                            segment: segment as u16,
                            control: control as u8,
                        },
                        point_from(*coordinate),
                        if control == 0 || control == 3 {
                            EffectHandleRole::Corner
                        } else {
                            EffectHandleRole::Tangent
                        },
                    ));
                }
            }
            handles.push(handle(
                EffectHandleId::BendBaseline,
                baseline_point(stage.frame, *baseline_mm),
                EffectHandleRole::Baseline,
            ));
            let middle = guide
                .get(guide.len() / 2)
                .map(|segment| point_from(segment[0]))
                .unwrap_or(Point::ORIGIN);
            handles.push(handle(
                EffectHandleId::BendOffset,
                Point::new(middle.x, middle.y + *offset_mm),
                EffectHandleRole::Offset,
            ));
        }
        StoredEffect::Lattice { points } => {
            // The grid replaces the frame, whose handles sit on its corners.
            handles.clear();
            guides.clear();
            for (column, controls) in points.iter().enumerate() {
                for (row, control) in controls.iter().enumerate() {
                    if row > 0 {
                        guides.push(EffectGuideLine {
                            from: point_from(controls[row - 1]),
                            to: point_from(*control),
                        });
                    }
                    if column > 0 {
                        guides.push(EffectGuideLine {
                            from: point_from(points[column - 1][row]),
                            to: point_from(*control),
                        });
                    }
                    let corner = matches!(column, 0 | 3) && matches!(row, 0 | 3);
                    handles.push(handle(
                        EffectHandleId::LatticeControl {
                            column: column as u8,
                            row: row as u8,
                        },
                        point_from(*control),
                        if corner {
                            EffectHandleRole::Corner
                        } else {
                            EffectHandleRole::Tangent
                        },
                    ));
                }
            }
        }
        StoredEffect::Mirror {
            origin,
            angle_degrees,
            ..
        } => {
            let origin = point_from(*origin);
            let reach = (stage.frame[2].max(stage.frame[3]) * 0.6).max(5.0);
            let end = polar(origin, reach, angle_degrees.to_radians());
            guides.push(EffectGuideLine {
                from: polar(origin, -reach, angle_degrees.to_radians()),
                to: end,
            });
            handles.push(handle(
                EffectHandleId::SymmetryCenter,
                origin,
                EffectHandleRole::Center,
            ));
            handles.push(handle(
                EffectHandleId::MirrorAxis,
                end,
                EffectHandleRole::Arc,
            ));
        }
        StoredEffect::Rotate { center, .. } => {
            handles.push(handle(
                EffectHandleId::SymmetryCenter,
                point_from(*center),
                EffectHandleRole::Center,
            ));
        }
        StoredEffect::Simplify { .. }
        | StoredEffect::Roughen { .. }
        | StoredEffect::Knot { .. }
        | StoredEffect::Hinge { .. } => {}
    }
    Ok(EffectHandleOverlay { handles, guides })
}

/// Return a complete validated stage proposal. The input is never mutated.
pub fn drag(
    stage: &StoredStage,
    id: EffectHandleId,
    pointer: Point,
    drag_origin: Point,
    modifiers: EffectDragModifiers,
) -> Result<StoredStage, String> {
    if !pointer.x.is_finite() || !pointer.y.is_finite() {
        return Err("Effect handle position must be finite".into());
    }
    let mut candidate = stage.clone();
    let pointer = if modifiers.constrain_axis {
        constrain(pointer, drag_origin)
    } else {
        pointer
    };
    match id {
        EffectHandleId::FrameCorner(index) => drag_frame_corner(&mut candidate, index, pointer)?,
        EffectHandleId::AffineOrigin
        | EffectHandleId::AffineAxisX
        | EffectHandleId::AffineAxisY => drag_affine(&mut candidate, id, pointer)?,
        EffectHandleId::Corner(index) => drag_corner(&mut candidate.effect, index, pointer)?,
        EffectHandleId::BoundaryControl { boundary, control } => {
            let StoredEffect::CurvedEnvelope { boundaries } = &mut candidate.effect else {
                return Err("This handle does not belong to the selected effect".into());
            };
            let Some(point) = boundaries
                .get_mut(boundary as usize)
                .and_then(|points| points.get_mut(control as usize))
            else {
                return Err("Curved-envelope handle is outside the supported range".into());
            };
            *point = [pointer.x, pointer.y];
        }
        EffectHandleId::BendCenter => {
            let StoredEffect::CircularBend { center, .. } = &mut candidate.effect else {
                return Err("This handle does not belong to the selected effect".into());
            };
            *center = [pointer.x, pointer.y];
        }
        EffectHandleId::BendStart | EffectHandleId::BendEnd => {
            drag_bend_arc(&mut candidate.effect, id, pointer)?;
        }
        EffectHandleId::BendBaseline => match &mut candidate.effect {
            StoredEffect::CircularBend { baseline_mm, .. }
            | StoredEffect::GuideBend { baseline_mm, .. } => {
                *baseline_mm = pointer.y - candidate.frame[1]
            }
            _ => return Err("This handle does not belong to the selected effect".into()),
        },
        EffectHandleId::BendOffset => drag_bend_offset(&mut candidate.effect, pointer)?,
        EffectHandleId::SymmetryCenter => match &mut candidate.effect {
            StoredEffect::Mirror { origin: center, .. } | StoredEffect::Rotate { center, .. } => {
                *center = [pointer.x, pointer.y]
            }
            _ => return Err("This handle does not belong to the selected effect".into()),
        },
        EffectHandleId::MirrorAxis => {
            let StoredEffect::Mirror {
                origin,
                angle_degrees,
                ..
            } = &mut candidate.effect
            else {
                return Err("This handle does not belong to the selected effect".into());
            };
            let direction = pointer - point_from(*origin);
            if direction.hypot() < MIN_FRAME_EXTENT_MM {
                return Err("Mirror axis needs a direction".into());
            }
            *angle_degrees = direction.atan2().to_degrees();
        }
        EffectHandleId::LatticeControl { column, row } => {
            let StoredEffect::Lattice { points } = &mut candidate.effect else {
                return Err("This handle does not belong to the selected effect".into());
            };
            let Some(point) = points
                .get_mut(column as usize)
                .and_then(|controls| controls.get_mut(row as usize))
            else {
                return Err("Grid handle is outside the supported range".into());
            };
            *point = [pointer.x, pointer.y];
        }
        EffectHandleId::GuideControl { segment, control } => {
            drag_guide_control(&mut candidate.effect, segment, control, pointer)?
        }
    }
    candidate.validate(0)?;
    Ok(candidate)
}

/// The evaluator measures the baseline from the frame origin.
fn baseline_point([x, y, width, _]: [f64; 4], baseline_mm: f64) -> Point {
    Point::new(x + width * 0.5, y + baseline_mm)
}

fn handle(id: EffectHandleId, position: Point, role: EffectHandleRole) -> EffectHandle {
    EffectHandle { id, position, role }
}

fn point_from(value: [f64; 2]) -> Point {
    Point::new(value[0], value[1])
}

fn polar(center: Point, radius: f64, angle: f64) -> Point {
    Point::new(
        center.x + radius * angle.cos(),
        center.y + radius * angle.sin(),
    )
}

fn constrain(pointer: Point, origin: Point) -> Point {
    if (pointer.x - origin.x).abs() >= (pointer.y - origin.y).abs() {
        Point::new(pointer.x, origin.y)
    } else {
        Point::new(origin.x, pointer.y)
    }
}

fn frame_points(frame: [f64; 4]) -> [Point; 4] {
    let [x, y, width, height] = frame;
    [
        Point::new(x, y),
        Point::new(x + width, y),
        Point::new(x + width, y + height),
        Point::new(x, y + height),
    ]
}

fn frame_handles(frame: [f64; 4]) -> [EffectHandle; 4] {
    frame_points(frame).map_with_index(|index, point| {
        handle(
            EffectHandleId::FrameCorner(index as u8),
            point,
            EffectHandleRole::Frame,
        )
    })
}

fn frame_guides(frame: [f64; 4]) -> [EffectGuideLine; 4] {
    let points = frame_points(frame);
    [0, 1, 2, 3].map(|index| EffectGuideLine {
        from: points[index],
        to: points[(index + 1) % 4],
    })
}

fn closed_guides(points: &[[f64; 2]; 4]) -> [EffectGuideLine; 4] {
    [0, 1, 2, 3].map(|index| EffectGuideLine {
        from: point_from(points[index]),
        to: point_from(points[(index + 1) % 4]),
    })
}

fn drag_frame_corner(stage: &mut StoredStage, index: u8, pointer: Point) -> Result<(), String> {
    let [x, y, width, height] = stage.frame;
    let (x0, y0, x1, y1) = (x, y, x + width, y + height);
    let (nx0, ny0, nx1, ny1) = match index {
        0 => (pointer.x, pointer.y, x1, y1),
        1 => (x0, pointer.y, pointer.x, y1),
        2 => (x0, y0, pointer.x, pointer.y),
        3 => (pointer.x, y0, x1, pointer.y),
        _ => return Err("Frame handle is outside the supported range".into()),
    };
    if nx1 - nx0 < MIN_FRAME_EXTENT_MM || ny1 - ny0 < MIN_FRAME_EXTENT_MM {
        return Err("Effect frame must keep positive width and height".into());
    }
    stage.frame = [nx0, ny0, nx1 - nx0, ny1 - ny0];
    Ok(())
}

fn drag_corner(effect: &mut StoredEffect, index: u8, pointer: Point) -> Result<(), String> {
    let value = [pointer.x, pointer.y];
    match effect {
        StoredEffect::Perspective { corners } | StoredEffect::Envelope { corners } => {
            let Some(corner) = corners.get_mut(index as usize) else {
                return Err("Corner handle is outside the supported range".into());
            };
            *corner = value;
        }
        StoredEffect::CurvedEnvelope { boundaries } => match index {
            0 => {
                boundaries[0][0] = value;
                boundaries[3][0] = value;
            }
            1 => {
                boundaries[0][3] = value;
                boundaries[1][0] = value;
            }
            2 => {
                boundaries[1][3] = value;
                boundaries[2][3] = value;
            }
            3 => {
                boundaries[2][0] = value;
                boundaries[3][3] = value;
            }
            _ => return Err("Corner handle is outside the supported range".into()),
        },
        _ => return Err("This handle does not belong to the selected effect".into()),
    }
    Ok(())
}

fn curved_corners(boundaries: &[[[f64; 2]; 4]; 4]) -> [[f64; 2]; 4] {
    [
        boundaries[0][0],
        boundaries[0][3],
        boundaries[1][3],
        boundaries[2][0],
    ]
}

fn affine_point(coefficients: [f64; 6], point: Point) -> Point {
    let [a, b, c, d, e, f] = coefficients;
    Point::new(a * point.x + c * point.y + e, b * point.x + d * point.y + f)
}

fn drag_affine(stage: &mut StoredStage, id: EffectHandleId, pointer: Point) -> Result<(), String> {
    let StoredEffect::Affine { coefficients } = &mut stage.effect else {
        return Err("This handle does not belong to the selected effect".into());
    };
    let [x, y, width, height] = stage.frame;
    let origin = affine_point(*coefficients, Point::new(x, y));
    let axis_x = affine_point(*coefficients, Point::new(x + width, y));
    let axis_y = affine_point(*coefficients, Point::new(x, y + height));
    let (new_origin, new_x, new_y) = match id {
        EffectHandleId::AffineOrigin => {
            let delta = pointer - origin;
            (pointer, axis_x + delta, axis_y + delta)
        }
        EffectHandleId::AffineAxisX => (origin, pointer, axis_y),
        EffectHandleId::AffineAxisY => (origin, axis_x, pointer),
        _ => unreachable!(),
    };
    let vx = (new_x - new_origin) / width;
    let vy = (new_y - new_origin) / height;
    if (vx.x * vy.y - vx.y * vy.x).abs() < 1.0e-12 {
        return Err("Affine handles must not collapse the artwork".into());
    }
    let e = new_origin.x - vx.x * x - vy.x * y;
    let f = new_origin.y - vx.y * x - vy.y * y;
    *coefficients = [vx.x, vx.y, vy.x, vy.y, e, f];
    Ok(())
}

fn drag_bend_arc(
    effect: &mut StoredEffect,
    id: EffectHandleId,
    pointer: Point,
) -> Result<(), String> {
    let StoredEffect::CircularBend {
        center,
        radius_mm,
        start_radians,
        sweep_radians,
        ..
    } = effect
    else {
        return Err("This handle does not belong to the selected effect".into());
    };
    let center = point_from(*center);
    let delta = pointer - center;
    let radius = delta.hypot();
    if radius < MIN_BEND_RADIUS_MM {
        return Err("Circular bend radius must stay positive".into());
    }
    let angle = delta.y.atan2(delta.x);
    *radius_mm = radius;
    match id {
        EffectHandleId::BendStart => {
            let end = *start_radians + *sweep_radians;
            let sweep = signed_angle_delta(angle, end, sweep_radians.signum());
            if sweep.abs() < MIN_BEND_SWEEP_RADIANS {
                return Err("Circular bend sweep must stay non-zero".into());
            }
            *start_radians = angle;
            *sweep_radians = sweep;
        }
        EffectHandleId::BendEnd => {
            let sweep = signed_angle_delta(*start_radians, angle, sweep_radians.signum());
            if sweep.abs() < MIN_BEND_SWEEP_RADIANS {
                return Err("Circular bend sweep must stay non-zero".into());
            }
            *sweep_radians = sweep;
        }
        _ => unreachable!(),
    }
    Ok(())
}

fn signed_angle_delta(start: f64, end: f64, sign: f64) -> f64 {
    let mut positive = (end - start).rem_euclid(std::f64::consts::TAU);
    if positive < MIN_BEND_SWEEP_RADIANS {
        positive = std::f64::consts::TAU - MIN_BEND_SWEEP_RADIANS;
    }
    if sign < 0.0 {
        positive - std::f64::consts::TAU
    } else {
        positive
    }
}

fn drag_bend_offset(effect: &mut StoredEffect, pointer: Point) -> Result<(), String> {
    if let StoredEffect::GuideBend {
        guide, offset_mm, ..
    } = effect
    {
        let Some(segment) = guide.get(guide.len() / 2) else {
            return Err("The open bend guide has no segments".into());
        };
        *offset_mm = pointer.y - segment[0][1];
        return Ok(());
    }
    let StoredEffect::CircularBend {
        center,
        radius_mm,
        start_radians,
        sweep_radians,
        offset_mm,
        reverse,
        ..
    } = effect
    else {
        return Err("This handle does not belong to the selected effect".into());
    };
    let angle = *start_radians + *sweep_radians * 0.5;
    let guide = polar(point_from(*center), *radius_mm, angle);
    let sign = if *reverse { -1.0 } else { 1.0 };
    let normal = Point::new(angle.cos() * sign, angle.sin() * sign);
    *offset_mm = (pointer - guide).dot(normal.to_vec2());
    Ok(())
}

fn drag_guide_control(
    effect: &mut StoredEffect,
    segment: u16,
    control: u8,
    pointer: Point,
) -> Result<(), String> {
    let StoredEffect::GuideBend { guide, .. } = effect else {
        return Err("This handle does not belong to the selected effect".into());
    };
    let segment = segment as usize;
    let control = control as usize;
    if segment >= guide.len() || control >= 4 {
        return Err("Open-guide handle is outside the supported range".into());
    }
    let old = point_from(guide[segment][control]);
    let value = [pointer.x, pointer.y];
    if control == 0 || control == 3 {
        let delta = pointer - old;
        guide[segment][control] = value;
        if control == 0 {
            guide[segment][1][0] += delta.x;
            guide[segment][1][1] += delta.y;
            if segment > 0 {
                guide[segment - 1][3] = value;
                guide[segment - 1][2][0] += delta.x;
                guide[segment - 1][2][1] += delta.y;
            }
        } else {
            guide[segment][2][0] += delta.x;
            guide[segment][2][1] += delta.y;
            if segment + 1 < guide.len() {
                guide[segment + 1][0] = value;
                guide[segment + 1][1][0] += delta.x;
                guide[segment + 1][1][1] += delta.y;
            }
        }
        return Ok(());
    }
    guide[segment][control] = value;
    // Preserve a smooth join by mirroring the opposite tangent direction while
    // retaining that tangent's previous length.
    if control == 1 && segment > 0 {
        let anchor = point_from(guide[segment][0]);
        let direction = anchor - pointer;
        let old_length = (point_from(guide[segment - 1][2]) - anchor).hypot();
        if direction.hypot() > MIN_FRAME_EXTENT_MM {
            let opposite = anchor + direction / direction.hypot() * old_length;
            guide[segment - 1][2] = [opposite.x, opposite.y];
        }
    } else if control == 2 && segment + 1 < guide.len() {
        let anchor = point_from(guide[segment][3]);
        let direction = anchor - pointer;
        let old_length = (point_from(guide[segment + 1][1]) - anchor).hypot();
        if direction.hypot() > MIN_FRAME_EXTENT_MM {
            let opposite = anchor + direction / direction.hypot() * old_length;
            guide[segment + 1][1] = [opposite.x, opposite.y];
        }
    }
    Ok(())
}

trait MapArrayWithIndex<T, U, const N: usize> {
    fn map_with_index(self, f: impl FnMut(usize, T) -> U) -> [U; N];
}

impl<T, U, const N: usize> MapArrayWithIndex<T, U, N> for [T; N] {
    fn map_with_index(self, mut f: impl FnMut(usize, T) -> U) -> [U; N] {
        let mut index = 0;
        self.map(|value| {
            let result = f(index, value);
            index += 1;
            result
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(effect: StoredEffect) -> StoredStage {
        StoredStage {
            id: "effect-1".into(),
            enabled: true,
            frame: [0.0, 0.0, 100.0, 50.0],
            fit_input: false,
            effect,
        }
    }

    #[test]
    fn grid_offers_sixteen_handles_and_operators_none_713() {
        let frame = [2.0, 3.0, 30.0, 12.0];
        let stage = StoredStage {
            id: "grid".into(),
            enabled: true,
            frame,
            fit_input: true,
            effect: StoredEffect::identity_lattice(frame).unwrap(),
        };
        let overlay = overlay(&stage).unwrap();
        assert_eq!(overlay.handles.len(), 16);
        assert_eq!(overlay.guides.len(), 24);
        let id = EffectHandleId::LatticeControl { column: 1, row: 2 };
        let moved = drag(
            &stage,
            id,
            Point::new(20.0, 13.0),
            Point::ORIGIN,
            EffectDragModifiers::default(),
        )
        .unwrap();
        let StoredEffect::Lattice { points } = &moved.effect else {
            panic!("grid effect expected");
        };
        assert_eq!(points[1][2], [20.0, 13.0]);
        let operator = StoredStage {
            effect: StoredEffect::default_simplify(),
            ..stage
        };
        assert!(super::overlay(&operator).unwrap().handles.is_empty());
    }

    #[test]
    fn curved_corner_drag_updates_both_shared_endpoints() {
        let source = stage(StoredEffect::identity_curved([0., 0., 100., 50.]).unwrap());
        let moved = drag(
            &source,
            EffectHandleId::Corner(2),
            Point::new(115., 65.),
            Point::new(100., 50.),
            EffectDragModifiers::default(),
        )
        .unwrap();
        let StoredEffect::CurvedEnvelope { boundaries } = moved.effect else {
            unreachable!()
        };
        assert_eq!(boundaries[1][3], [115., 65.]);
        assert_eq!(boundaries[2][3], [115., 65.]);
        assert_eq!(
            source.effect,
            StoredEffect::identity_curved([0., 0., 100., 50.]).unwrap()
        );
    }

    #[test]
    fn affine_origin_drag_translates_without_changing_basis() {
        let source = stage(StoredEffect::identity_affine());
        let moved = drag(
            &source,
            EffectHandleId::AffineOrigin,
            Point::new(12., 8.),
            Point::ZERO,
            EffectDragModifiers::default(),
        )
        .unwrap();
        assert_eq!(
            moved.effect,
            StoredEffect::Affine {
                coefficients: [1., 0., 0., 1., 12., 8.]
            }
        );
    }

    #[test]
    fn axis_constraint_and_invalid_frame_are_explicit() {
        let source = stage(StoredEffect::identity_envelope([0., 0., 100., 50.]).unwrap());
        let constrained = drag(
            &source,
            EffectHandleId::Corner(0),
            Point::new(12., 3.),
            Point::ZERO,
            EffectDragModifiers {
                constrain_axis: true,
            },
        )
        .unwrap();
        let StoredEffect::Envelope { corners } = constrained.effect else {
            unreachable!()
        };
        assert_eq!(corners[0], [12., 0.]);
        assert!(drag(
            &source,
            EffectHandleId::FrameCorner(0),
            Point::new(100., 50.),
            Point::ZERO,
            EffectDragModifiers::default(),
        )
        .is_err());
    }

    #[test]
    fn bend_handles_update_arc_baseline_and_offset() {
        let source = stage(StoredEffect::default_bend([0., 0., 100., 50.]).unwrap());
        let baseline = drag(
            &source,
            EffectHandleId::BendBaseline,
            Point::new(50., 17.),
            Point::new(50., 0.),
            EffectDragModifiers::default(),
        )
        .unwrap();
        let StoredEffect::CircularBend { baseline_mm, .. } = baseline.effect else {
            unreachable!()
        };
        assert_eq!(baseline_mm, 17.);

        let overlay = overlay(&source).unwrap();
        assert!(overlay
            .handles
            .iter()
            .any(|handle| handle.id == EffectHandleId::BendOffset));
        assert!(overlay
            .handles
            .iter()
            .any(|handle| handle.id == EffectHandleId::BendStart));
        assert!(overlay
            .handles
            .iter()
            .any(|handle| handle.id == EffectHandleId::BendEnd));
    }

    #[test]
    fn the_baseline_handle_is_measured_from_the_stage_frame_707() {
        // The evaluator reads the baseline from the frame origin, not from zero.
        let frame = [10.0, 42.0, 18.0, 14.0];
        for effect in [
            StoredEffect::default_bend(frame).unwrap(),
            StoredEffect::default_guide_bend(frame).unwrap(),
        ] {
            let source = StoredStage {
                frame,
                ..stage(effect.clone())
            };
            let position = overlay(&source)
                .unwrap()
                .handles
                .into_iter()
                .find(|handle| handle.id == EffectHandleId::BendBaseline)
                .unwrap()
                .position;
            assert_eq!(position, Point::new(19.0, 42.0), "{effect:?}");
            let drag_to = |y| {
                drag(
                    &source,
                    EffectHandleId::BendBaseline,
                    Point::new(19.0, y),
                    position,
                    EffectDragModifiers::default(),
                )
                .unwrap()
                .effect
            };
            // Releasing the handle where it was changes nothing.
            assert_eq!(drag_to(42.0), effect);
            let (StoredEffect::CircularBend { baseline_mm, .. }
            | StoredEffect::GuideBend { baseline_mm, .. }) = drag_to(47.0)
            else {
                unreachable!()
            };
            assert_eq!(baseline_mm, 5.0);
        }
    }

    #[test]
    fn guide_handles_keep_join_connected_and_tangent_smooth() {
        let mut source = stage(StoredEffect::default_guide_bend([0.0, 0.0, 100.0, 20.0]).unwrap());
        let StoredEffect::GuideBend { guide, .. } = &mut source.effect else {
            unreachable!()
        };
        guide.push([
            guide[0][3],
            [133.333_333, 0.0],
            [166.666_667, 0.0],
            [200.0, 0.0],
        ]);
        let moved = drag(
            &source,
            EffectHandleId::GuideControl {
                segment: 0,
                control: 3,
            },
            Point::new(100.0, 15.0),
            Point::new(100.0, 0.0),
            EffectDragModifiers::default(),
        )
        .unwrap();
        let StoredEffect::GuideBend { guide, .. } = moved.effect else {
            unreachable!()
        };
        assert_eq!(guide[0][3], guide[1][0]);
        let incoming = point_from(guide[0][3]) - point_from(guide[0][2]);
        let outgoing = point_from(guide[1][1]) - point_from(guide[1][0]);
        assert!(incoming.cross(outgoing).abs() < 1.0e-8);
        assert!(incoming.dot(outgoing) > 0.0);
    }
}
