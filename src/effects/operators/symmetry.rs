//! Exact reflected and rotated copies of the whole path, kept up to date with
//! its source because they are part of the effect stack.

use kurbo::{Affine, BezPath, PathEl, Point, Shape, Vec2};

use super::{EffectError, Limits};

pub const MAX_COPIES: u32 = 360;

/// Reflection about the line through `origin` in direction `angle`.
fn reflection(origin: Point, angle: f64) -> Affine {
    let shift = origin.to_vec2();
    Affine::translate(shift)
        * Affine::rotate(angle)
        * Affine::scale_non_uniform(1.0, -1.0)
        * Affine::rotate(-angle)
        * Affine::translate(-shift)
}

/// Append every transformed copy. A reflected copy is also reversed so that its
/// contours keep their winding, and overlapping copies do not cancel each other.
fn copies(
    path: &BezPath,
    transforms: impl Iterator<Item = (Affine, bool)>,
    limits: &Limits<'_>,
) -> Result<BezPath, EffectError> {
    let mirrored = path.reverse_subpaths();
    let mut output: Vec<PathEl> = Vec::new();
    for (transform, reflected) in transforms {
        limits.cancelled()?;
        let source = if reflected { &mirrored } else { path };
        if source.elements().len() > limits.maximum.saturating_sub(output.len()) {
            return Err(limits.capacity());
        }
        output.extend(source.elements().iter().map(|element| transform * *element));
    }
    Ok(BezPath::from_vec(output))
}

pub fn mirror(
    path: &BezPath,
    origin: Point,
    angle: f64,
    keep_original: bool,
    limits: &Limits<'_>,
) -> Result<BezPath, EffectError> {
    if !(origin.x.is_finite() && origin.y.is_finite() && angle.is_finite()) {
        return Err(limits.invalid("mirror needs a finite axis"));
    }
    let original = keep_original.then_some((Affine::IDENTITY, false));
    copies(
        path,
        original
            .into_iter()
            .chain([(reflection(origin, angle), true)]),
        limits,
    )
}

pub fn rotate(
    path: &BezPath,
    center: Point,
    count: u32,
    step: f64,
    mirror_alternate: bool,
    limits: &Limits<'_>,
) -> Result<BezPath, EffectError> {
    let finite = center.x.is_finite() && center.y.is_finite() && step.is_finite();
    if !finite || !(2..=MAX_COPIES).contains(&count) {
        return Err(limits.invalid("rotation needs a finite centre and 2 to 360 copies"));
    }
    // Alternate copies are reflected about the ray from the centre to the artwork.
    let toward: Vec2 = path.bounding_box().center() - center;
    let axis = if toward.hypot() > 1e-9 {
        toward.atan2()
    } else {
        0.0
    };
    let flipped = reflection(center, axis);
    copies(
        path,
        (0..count).map(|index| {
            let turn = Affine::rotate_about(step * f64::from(index), center);
            if mirror_alternate && index % 2 == 1 {
                (turn * flipped, true)
            } else {
                (turn, false)
            }
        }),
        limits,
    )
}
