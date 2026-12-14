// Copyright 2018 the Kurbo Authors
// SPDX-License-Identifier: MIT
// Adapted from Kurbo 0.13.1 bezpath.rs and quadbez.rs. See assets/licenses/kurbo/LICENSE-MIT.

use kurbo::{BezPath, CubicBez, ParamCurve, PathEl, QuadBez};
use std::sync::atomic::AtomicBool;

use super::{check_cancelled, EffectError};

const CUBIC_TO_QUAD_SHARE: f64 = 0.1;

/// Stream the same samples as Kurbo's flattener with a fallible consumer.
/// Returns whether the validated input contained a curve.
pub(super) fn try_flatten(
    path: &BezPath,
    tolerance: f64,
    cancelled: &AtomicBool,
    mut emit: impl FnMut(PathEl) -> Result<(), EffectError>,
) -> Result<bool, EffectError> {
    let sqrt_tolerance = tolerance.sqrt();
    let mut emit_checked = |element| {
        check_cancelled(cancelled)?;
        emit(element)
    };
    let mut current = None;
    let mut has_curves = false;
    for &element in path.elements() {
        check_cancelled(cancelled)?;
        match element {
            PathEl::MoveTo(point) | PathEl::LineTo(point) => {
                emit_checked(element)?;
                current = Some(point);
            }
            PathEl::QuadTo(control, end) => {
                has_curves = true;
                if let Some(start) = current {
                    let quad = QuadBez::new(start, control, end);
                    let params = QuadSubdivision::estimate(quad, sqrt_tolerance);
                    let count = subdivision_count(params.weight, sqrt_tolerance);
                    let step = 1.0 / count as f64;
                    for index in 1..count {
                        let fraction = index as f64 * step;
                        emit_checked(PathEl::LineTo(quad.eval(params.parameter(fraction))))?;
                    }
                    emit_checked(PathEl::LineTo(end))?;
                }
                current = Some(end);
            }
            PathEl::CurveTo(first, second, end) => {
                has_curves = true;
                if let Some(start) = current {
                    emit_cubic(
                        CubicBez::new(start, first, second, end),
                        tolerance,
                        sqrt_tolerance,
                        cancelled,
                        &mut emit_checked,
                    )?;
                }
                current = Some(end);
            }
            PathEl::ClosePath => {
                emit_checked(element)?;
                current = None;
            }
        }
    }
    Ok(has_curves)
}

fn emit_cubic(
    cubic: CubicBez,
    tolerance: f64,
    sqrt_tolerance: f64,
    cancelled: &AtomicBool,
    emit: &mut impl FnMut(PathEl) -> Result<(), EffectError>,
) -> Result<(), EffectError> {
    let quad_tolerance = tolerance * CUBIC_TO_QUAD_SHARE;
    let sqrt_remaining_tolerance = sqrt_tolerance * (1.0 - CUBIC_TO_QUAD_SHARE).sqrt();

    // Two lazy passes retain Kurbo's summation order with no quadratic buffer.
    let mut total_weight = 0.0;
    for (_, _, quad) in cubic.to_quads(quad_tolerance) {
        check_cancelled(cancelled)?;
        total_weight += QuadSubdivision::estimate(quad, sqrt_remaining_tolerance).weight;
    }
    let count = subdivision_count(total_weight, sqrt_remaining_tolerance);
    let step = total_weight / count as f64;
    let mut index = 1;
    let mut prior_weight = 0.0;
    for (_, _, quad) in cubic.to_quads(quad_tolerance) {
        check_cancelled(cancelled)?;
        let params = QuadSubdivision::estimate(quad, sqrt_remaining_tolerance);
        let mut target = index as f64 * step;
        let inverse_weight = params.weight.recip();
        while target < prior_weight + params.weight {
            let fraction = (target - prior_weight) * inverse_weight;
            emit(PathEl::LineTo(quad.eval(params.parameter(fraction))))?;
            index += 1;
            // Keep walking the quadratics in the same order as the reference.
            if index - 1 == count {
                break;
            }
            target = index as f64 * step;
        }
        prior_weight += params.weight;
    }
    emit(PathEl::LineTo(cubic.p3))
}

fn subdivision_count(weight: f64, sqrt_tolerance: f64) -> usize {
    ((0.5 * weight / sqrt_tolerance).ceil() as usize).max(1)
}

struct QuadSubdivision {
    a0: f64,
    a2: f64,
    u0: f64,
    inverse_u_span: f64,
    weight: f64,
}

impl QuadSubdivision {
    fn estimate(quad: QuadBez, sqrt_tolerance: f64) -> Self {
        let d01 = quad.p1 - quad.p0;
        let d12 = quad.p2 - quad.p1;
        let dd = d01 - d12;
        let cross = (quad.p2 - quad.p0).cross(dd);
        let x0 = d01.dot(dd) * cross.recip();
        let x2 = d12.dot(dd) * cross.recip();
        let scale = (cross / (dd.hypot() * (x2 - x0))).abs();
        let a0 = parabola_integral(x0);
        let a2 = parabola_integral(x2);
        let weight = if scale.is_finite() {
            let da = (a2 - a0).abs();
            let sqrt_scale = scale.sqrt();
            if x0.signum() == x2.signum() {
                da * sqrt_scale
            } else {
                let xmin = sqrt_tolerance / sqrt_scale;
                sqrt_tolerance * da / parabola_integral(xmin)
            }
        } else {
            0.0
        };
        let u0 = inverse_parabola_integral(a0);
        let u2 = inverse_parabola_integral(a2);
        Self {
            a0,
            a2,
            u0,
            inverse_u_span: (u2 - u0).recip(),
            weight,
        }
    }

    fn parameter(&self, fraction: f64) -> f64 {
        let a = self.a0 + (self.a2 - self.a0) * fraction;
        let u = inverse_parabola_integral(a);
        (u - self.u0) * self.inverse_u_span
    }
}

fn parabola_integral(x: f64) -> f64 {
    const D: f64 = 0.67;
    x / (1.0 - D + (D.powi(4) + 0.25 * x * x).sqrt().sqrt())
}

fn inverse_parabola_integral(x: f64) -> f64 {
    const B: f64 = 0.39;
    x * (1.0 - B + (B * B + 0.25 * x * x).sqrt())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn streaming_matches_every_reference_sample_and_contour_marker() {
        let cancelled = AtomicBool::new(false);
        for (scale, tolerance) in [(0.001, 1.0e-6), (1.0, 0.01), (10_000.0, 0.01)] {
            let mut path = BezPath::new();
            for index in 0..32 {
                let x = f64::from(index) * scale;
                path.move_to((x, -0.0));
                path.quad_to((x + scale, scale), (x + 2.0 * scale, 0.0));
                path.quad_to((x + 3.0 * scale, 0.0), (x + 3.0 * scale, 0.0));
                path.curve_to(
                    (x + scale, 2.0 * scale),
                    (x - scale, -scale * f64::from(index)),
                    (x, 0.0),
                );
                path.curve_to((x, 0.0), (x, 0.0), (x, 0.0));
                path.line_to((x, scale));
                if index % 2 == 0 {
                    path.close_path();
                }
            }
            let mut expected = Vec::new();
            kurbo::flatten(path.elements().iter().copied(), tolerance, |element| {
                expected.push(element);
            });
            let mut actual = Vec::new();
            assert!(try_flatten(&path, tolerance, &cancelled, |element| {
                actual.push(element);
                Ok(())
            })
            .unwrap());
            assert_eq!(actual.len(), expected.len());
            for (actual, expected) in actual.into_iter().zip(expected) {
                match (actual, expected) {
                    (PathEl::MoveTo(actual), PathEl::MoveTo(expected))
                    | (PathEl::LineTo(actual), PathEl::LineTo(expected)) => {
                        assert_eq!(actual.x.to_bits(), expected.x.to_bits());
                        assert_eq!(actual.y.to_bits(), expected.y.to_bits());
                    }
                    (PathEl::ClosePath, PathEl::ClosePath) => {}
                    pair => panic!("Differing contour elements: {pair:?}"),
                }
            }
        }
    }

    #[test]
    fn a_single_dense_cubic_stops_on_consumer_rejection_or_cancellation() {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.curve_to((99.0, -70.0), (56.0, 90.0), (110.0, 20.0));
        path.close_path();
        let cancelled = AtomicBool::new(false);
        let mut callbacks = 0;
        let result = try_flatten(&path, 1.0e-6, &cancelled, |element| {
            callbacks += 1;
            if callbacks == 4 {
                assert!(matches!(element, PathEl::LineTo(point) if point.x < 110.0));
                return Err(EffectError::OutputCapacity { maximum: 3 });
            }
            Ok(())
        });
        assert_eq!(result, Err(EffectError::OutputCapacity { maximum: 3 }));
        assert_eq!(callbacks, 4);

        callbacks = 0;
        let result = try_flatten(&path, 1.0e-6, &cancelled, |_| {
            callbacks += 1;
            if callbacks == 3 {
                cancelled.store(true, Ordering::Relaxed);
            }
            Ok(())
        });
        assert_eq!(result, Err(EffectError::Cancelled));
        assert_eq!(callbacks, 3);
    }
}
