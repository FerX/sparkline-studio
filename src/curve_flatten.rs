//! Short-circuit host adaptation of Kurbo0.13.1 flatten; geometry math is pinned.
//! Copyright (c)2018 Raph Levien. MIT license: assets/licenses/kurbo/LICENSE-MIT.
//! Source commit838b69ef35f3381cefc007d86aa8364f5a6dc673, bezpath.rs/quadbez.rs.
use kurbo::{CubicBez, ParamCurve, PathEl, QuadBez};
use std::sync::atomic::{AtomicBool, Ordering};
const TO_QUAD_TOL: f64 = 0.1;
#[derive(Debug, PartialEq)]
pub(crate) enum FlattenError<E> {
    Cancelled,
    InvalidTolerance,
    WorkspaceLimit,
    Allocation,
    Output(E),
}
fn checkpoint<E>(cancel: &AtomicBool) -> Result<(), FlattenError<E>> {
    if cancel.load(Ordering::Relaxed) {
        Err(FlattenError::Cancelled)
    } else {
        Ok(())
    }
}
pub(crate) fn flatten<E>(
    path: impl IntoIterator<Item = PathEl>,
    tolerance: f64,
    cancel: &AtomicBool,
    workspace_limit: usize,
    mut callback: impl FnMut(PathEl) -> Result<(), E>,
) -> Result<(), FlattenError<E>> {
    if !tolerance.is_finite() || tolerance <= 0.0 || tolerance * TO_QUAD_TOL == 0.0 {
        return Err(FlattenError::InvalidTolerance);
    }
    let sqrt_tol = tolerance.sqrt();
    let mut last_pt = None;
    let mut quad_buf = Vec::new();
    for el in path {
        checkpoint(cancel)?;
        match el {
            PathEl::MoveTo(p) => {
                last_pt = Some(p);
                callback(PathEl::MoveTo(p)).map_err(FlattenError::Output)?;
            }
            PathEl::LineTo(p) => {
                last_pt = Some(p);
                callback(PathEl::LineTo(p)).map_err(FlattenError::Output)?;
            }
            PathEl::QuadTo(p1, p2) => {
                if let Some(p0) = last_pt {
                    let q = QuadBez::new(p0, p1, p2);
                    let params = estimate_subdiv(&q, sqrt_tol);
                    let n = ((0.5 * params.val / sqrt_tol).ceil() as usize).max(1);
                    let step = 1.0 / (n as f64);
                    for i in 1..n {
                        if i.is_multiple_of(128) {
                            checkpoint(cancel)?;
                        }
                        let u = (i as f64) * step;
                        let t = determine_subdiv_t(&params, u);
                        let p = q.eval(t);
                        callback(PathEl::LineTo(p)).map_err(FlattenError::Output)?;
                    }
                    callback(PathEl::LineTo(p2)).map_err(FlattenError::Output)?;
                }
                last_pt = Some(p2);
            }
            PathEl::CurveTo(p1, p2, p3) => {
                if let Some(p0) = last_pt {
                    let c = CubicBez::new(p0, p1, p2, p3);

                    // Subdivide into quadratics, and estimate the number of
                    // subdivisions required for each, summing to arrive at an
                    // estimate for the number of subdivisions for the cubic.
                    // Also retain these parameters for later.
                    let iter = c.to_quads(tolerance * TO_QUAD_TOL);
                    quad_buf.clear();
                    let count = iter.size_hint().0;
                    let bytes = count
                        .checked_mul(std::mem::size_of::<(QuadBez, FlattenParams)>())
                        .ok_or(FlattenError::WorkspaceLimit)?;
                    if bytes > workspace_limit {
                        return Err(FlattenError::WorkspaceLimit);
                    }
                    quad_buf
                        .try_reserve_exact(count)
                        .map_err(|_| FlattenError::Allocation)?;
                    let sqrt_remain_tol = sqrt_tol * (1.0 - TO_QUAD_TOL).sqrt();
                    let mut sum = 0.0;
                    for (index, (_, _, q)) in iter.enumerate() {
                        if index.is_multiple_of(128) {
                            checkpoint(cancel)?;
                        }
                        let params = estimate_subdiv(&q, sqrt_remain_tol);
                        sum += params.val;
                        quad_buf.push((q, params));
                    }
                    let n = ((0.5 * sum / sqrt_remain_tol).ceil() as usize).max(1);

                    // Iterate through the quadratics, outputting the points of
                    // subdivisions that fall within that quadratic.
                    if n == usize::MAX {
                        return Err(FlattenError::WorkspaceLimit);
                    }
                    let step = sum / (n as f64);
                    let mut i: usize = 1;
                    let mut val_sum = 0.0;
                    for (index, (q, params)) in quad_buf.iter().enumerate() {
                        if index.is_multiple_of(128) {
                            checkpoint(cancel)?;
                        }
                        let mut target = (i as f64) * step;
                        let recip_val = params.val.recip();
                        while target < val_sum + params.val {
                            if i.is_multiple_of(128) {
                                checkpoint(cancel)?;
                            }
                            let u = (target - val_sum) * recip_val;
                            let t = determine_subdiv_t(params, u);
                            let p = q.eval(t);
                            callback(PathEl::LineTo(p)).map_err(FlattenError::Output)?;
                            i += 1;
                            if i == n + 1 {
                                break;
                            }
                            target = (i as f64) * step;
                        }
                        val_sum += params.val;
                    }
                    callback(PathEl::LineTo(p3)).map_err(FlattenError::Output)?;
                }
                last_pt = Some(p3);
            }
            PathEl::ClosePath => {
                last_pt = None;
                callback(PathEl::ClosePath).map_err(FlattenError::Output)?;
            }
        }
    }
    Ok(())
}
fn estimate_subdiv(q: &QuadBez, sqrt_tol: f64) -> FlattenParams {
    // Determine transformation to $y = x^2$ parabola.
    let d01 = q.p1 - q.p0;
    let d12 = q.p2 - q.p1;
    let dd = d01 - d12;
    let cross = (q.p2 - q.p0).cross(dd);
    let x0 = d01.dot(dd) * cross.recip();
    let x2 = d12.dot(dd) * cross.recip();
    let scale = (cross / (dd.hypot() * (x2 - x0))).abs();

    // Compute number of subdivisions needed.
    let a0 = approx_parabola_integral(x0);
    let a2 = approx_parabola_integral(x2);
    let val = if scale.is_finite() {
        let da = (a2 - a0).abs();
        let sqrt_scale = scale.sqrt();
        if x0.signum() == x2.signum() {
            da * sqrt_scale
        } else {
            // Handle cusp case (segment contains curvature maximum)
            let xmin = sqrt_tol / sqrt_scale;
            sqrt_tol * da / approx_parabola_integral(xmin)
        }
    } else {
        0.0
    };
    let u0 = approx_parabola_inv_integral(a0);
    let u2 = approx_parabola_inv_integral(a2);
    let uscale = (u2 - u0).recip();
    FlattenParams {
        a0,
        a2,
        u0,
        uscale,
        val,
    }
}

// Maps a value from 0..1 to 0..1.
fn determine_subdiv_t(params: &FlattenParams, x: f64) -> f64 {
    let a = params.a0 + (params.a2 - params.a0) * x;
    let u = approx_parabola_inv_integral(a);
    (u - params.u0) * params.uscale
}

pub(crate) struct FlattenParams {
    a0: f64,
    a2: f64,
    u0: f64,
    uscale: f64,
    /// The number of `subdivisions * 2 * sqrt_tol`.
    pub(crate) val: f64,
}

/// An approximation to $\int (1 + 4x^2) ^ -0.25 dx$
///
/// This is used for flattening curves.
fn approx_parabola_integral(x: f64) -> f64 {
    const D: f64 = 0.67;
    x / (1.0 - D + (D.powi(4) + 0.25 * x * x).sqrt().sqrt())
}

/// An approximation to the inverse parabola integral.
fn approx_parabola_inv_integral(x: f64) -> f64 {
    const B: f64 = 0.39;
    x * (1.0 - B + (B * B + 0.25 * x * x).sqrt())
}

/// Fallible output growth. This bounds this buffer, not all retained app memory.
pub(crate) fn push<T>(values: &mut Vec<T>, value: T, limit: usize) -> Result<(), FlattenError<()>> {
    let count = values
        .len()
        .checked_add(1)
        .ok_or(FlattenError::WorkspaceLimit)?;
    let bytes = count
        .checked_mul(std::mem::size_of::<T>())
        .ok_or(FlattenError::WorkspaceLimit)?;
    if bytes > limit {
        return Err(FlattenError::WorkspaceLimit);
    }
    if values.len() == values.capacity() {
        let maximum = limit / std::mem::size_of::<T>().max(1);
        let target = count.saturating_add(1023).min(maximum);
        values
            .try_reserve_exact(target - values.len())
            .map_err(|_| FlattenError::Allocation)?;
    }
    values.push(value);
    Ok(())
}

pub(crate) fn message<E>(error: FlattenError<E>) -> String {
    match error {
        FlattenError::Cancelled => "Cancelled".into(),
        FlattenError::InvalidTolerance => {
            "Curve flattening tolerance must be finite and positive".into()
        }
        FlattenError::WorkspaceLimit => crate::processing::resources::EXCEEDED.into(),
        FlattenError::Allocation => "Not enough memory for preparation materialization".into(),
        FlattenError::Output(_) => "Curve flattening output failed".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::BezPath;

    #[test]
    fn pinned_upstream_vertex_sequence_is_exact() {
        for scale in [0.001, 1.0, 1000.0] {
            for tolerance in [0.001, 0.01, 0.1, 1.0] {
                for seed in 0..40 {
                    let v = seed as f64 * 0.17;
                    let mut path = BezPath::new();
                    path.move_to((v * scale, -scale));
                    path.quad_to(((v - 4.0) * scale, 5.0 * scale), (8.0 * scale, scale));
                    path.curve_to(
                        (4.0 * scale, -9.0 * scale),
                        (-3.0 * scale, 6.0 * scale),
                        (v * scale, scale),
                    );
                    path.close_path();
                    path.move_to((0.0, 0.0));
                    path.quad_to((0.0, 0.0), (0.0, 0.0));
                    path.curve_to((0.0, 0.0), (0.0, 0.0), (0.0, 0.0));
                    let mut expected = Vec::new();
                    kurbo::flatten(path.elements().iter().copied(), tolerance, |e| {
                        expected.push(e)
                    });
                    let mut actual = Vec::new();
                    flatten(
                        path.elements().iter().copied(),
                        tolerance,
                        &AtomicBool::new(false),
                        1 << 28,
                        |e| {
                            actual.push(e);
                            Ok::<_, ()>(())
                        },
                    )
                    .unwrap();
                    // PathEl equality is numeric; compare the bit patterns as well.
                    assert_eq!(format!("{expected:?}"), format!("{actual:?}"));
                    assert_eq!(expected, actual);
                    for (a, b) in expected.iter().zip(&actual) {
                        let bits = |el: &PathEl| match el {
                            PathEl::MoveTo(p) | PathEl::LineTo(p) => [p.x.to_bits(), p.y.to_bits()],
                            PathEl::ClosePath => [0, 0],
                            _ => unreachable!(),
                        };
                        assert_eq!(bits(a), bits(b));
                    }
                }
            }
        }
    }

    #[test]
    fn callback_failure_stops_inside_single_curve() {
        for cubic in [false, true] {
            let mut path = BezPath::new();
            path.move_to((0.0, 0.0));
            if cubic {
                path.curve_to((100.0, 900.0), (-300.0, -700.0), (10.0, 1.0));
            } else {
                path.quad_to((100.0, 900.0), (10.0, 1.0));
            }
            let mut count = 0;
            let result = flatten(
                path.elements().iter().copied(),
                0.00001,
                &AtomicBool::new(false),
                1 << 28,
                |_| {
                    count += 1;
                    if count == 7 {
                        Err("stop")
                    } else {
                        Ok(())
                    }
                },
            );
            assert_eq!(result, Err(FlattenError::Output("stop")));
            assert_eq!(count, 7);
        }
    }

    #[test]
    fn cancellation_is_observed_inside_single_curve() {
        let cancel = AtomicBool::new(false);
        let path = [
            PathEl::MoveTo((0.0, 0.0).into()),
            PathEl::QuadTo((100.0, 900.0).into(), (10.0, 1.0).into()),
        ];
        let mut count = 0;
        let result = flatten(path, 0.0000001, &cancel, 1 << 28, |_| {
            count += 1;
            if count == 7 {
                cancel.store(true, Ordering::Relaxed);
            }
            Ok::<_, ()>(())
        });
        assert_eq!(result, Err(FlattenError::Cancelled));
        assert!(count <= 129, "checkpoint must stop the active quadratic");
    }

    #[test]
    fn invalid_tolerance_pre_cancel_and_workspace_refuse() {
        for tolerance in [0.0, -1.0, f64::NAN, f64::INFINITY, f64::from_bits(1)] {
            assert_eq!(
                flatten([], tolerance, &AtomicBool::new(false), 0, |_| Ok::<_, ()>(
                    ()
                )),
                Err(FlattenError::InvalidTolerance)
            );
        }
        let path = [
            PathEl::MoveTo((0.0, 0.0).into()),
            PathEl::CurveTo((1.0, 9.0).into(), (-3.0, -7.0).into(), (1.0, 1.0).into()),
        ];
        assert_eq!(
            flatten(
                path,
                0.01,
                &AtomicBool::new(true),
                1000,
                |_| Ok::<_, ()>(())
            ),
            Err(FlattenError::Cancelled)
        );
        assert_eq!(
            flatten(path, 0.01, &AtomicBool::new(false), 0, |_| Ok::<_, ()>(())),
            Err(FlattenError::WorkspaceLimit)
        );
        let mut output = Vec::new();
        assert_eq!(
            push(&mut output, 5u64, 7),
            Err(FlattenError::WorkspaceLimit)
        );
        assert!(output.is_empty());
    }
}
