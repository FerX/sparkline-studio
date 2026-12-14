//! Fixed-grid material resolution and closed-region offset construction.

use super::{GeometryError, OverlayShapes};
use i_overlay::core::{
    fill_rule::FillRule, integer::OverlayInt, overlay::Overlay, overlay_rule::OverlayRule,
};
use i_overlay::i_float::{adapter::FloatPointAdapter, float::rect::FloatRect, int::angle::Angle};
use i_overlay::i_shape::float::adapter::{ShapesToFloat, ShapesToInt};
use i_overlay::i_shape::int::shape::IntShapes;
use i_overlay::mesh::float::style::LineJoin;
use i_overlay::mesh::int::{
    outline::offset::IntOutlineOffset,
    style::{IntLineJoin, IntOutlineStyle},
};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) fn outline(
    shapes: &OverlayShapes,
    distance_mm: f64,
    join: &LineJoin<f64>,
    grid_mm: f64,
) -> Result<OverlayShapes, GeometryError> {
    let join = IntLineJoin::from(join);
    let mut bounds = FloatRect::with_iter(shapes.iter().flatten().flatten())
        .map_err(range_error)?
        .ok_or(GeometryError::EmptyPath)?;

    // Keep the same padding and grid origin as the float outline adapter.
    // The integer angle's sine is expressed in Q30 units.
    let reach = match join {
        IntLineJoin::Miter(angle) => {
            let half_sine = Angle::from_bits(angle.bits() / 2).sin();
            1.1 * f64::from(1_u32 << 30) / f64::from(half_sine)
        }
        _ => 1.1,
    };
    bounds
        .add_offset(2. * distance_mm.abs() * reach)
        .map_err(range_error)?;
    let adapter =
        FloatPointAdapter::<[f64; 2], i32>::try_with_scale_conservative(bounds, 1. / grid_mm)
            .map_err(range_error)?;
    let inputs = shapes.to_int(&adapter);

    validate_grid_contours(&inputs, None)?;

    let mut material = Vec::new();
    for (index, compound) in inputs.iter().enumerate() {
        let regions = Overlay::from_subj(compound).overlay(OverlayRule::Subject, FillRule::NonZero);
        if regions.is_empty() {
            return Err(GeometryError::PlanarOperation {
                reason: format!("closed offset compound {index} has no material on its grid"),
            });
        }
        material.extend(regions);
    }

    let style = IntOutlineStyle::new(adapter.round_len_to_int(distance_mm)).line_join(join);
    material.validate_outline(&style).map_err(range_error)?;
    let result = material.outline(&style).map_err(range_error)?;
    Ok(result.to_float(&adapter))
}

pub(super) fn unite_bands(
    shapes: &OverlayShapes,
    grid_mm: f64,
    cancel: &AtomicBool,
) -> Result<OverlayShapes, GeometryError> {
    let bounds = FloatRect::with_iter(shapes.iter().flatten().flatten())
        .map_err(range_error)?
        .ok_or(GeometryError::EmptyPath)?;
    let adapter =
        FloatPointAdapter::<[f64; 2], i64>::try_with_scale_conservative(bounds, 1. / grid_mm)
            .map_err(range_error)?;
    let inputs = shapes.to_int(&adapter);
    validate_grid_contours(&inputs, Some(cancel))?;
    let result = Overlay::from_subj(&inputs).overlay(OverlayRule::Subject, FillRule::NonZero);
    Ok(result.to_float(&adapter))
}

fn validate_grid_contours<I: OverlayInt>(
    shapes: &IntShapes<I>,
    cancel: Option<&AtomicBool>,
) -> Result<(), GeometryError> {
    for (index, contour) in shapes.iter().flatten().enumerate() {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(GeometryError::Cancelled);
        }
        if Overlay::from_subj(contour)
            .overlay(OverlayRule::Subject, FillRule::EvenOdd)
            .is_empty()
        {
            return Err(GeometryError::DegenerateContour { contour: index });
        }
    }
    Ok(())
}

fn range_error(error: impl std::fmt::Debug) -> GeometryError {
    GeometryError::PlanarOperation {
        reason: format!("fixed-grid offset rejected its coordinate range: {error:?}"),
    }
}
