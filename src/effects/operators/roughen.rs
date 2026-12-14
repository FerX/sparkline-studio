//! Subdivides every segment by length and moves the new and old nodes at random.
//! The saved seed makes the result repeatable.

use kurbo::{BezPath, ParamCurve, ParamCurveArclen, Point, Vec2};

use super::{contours, EffectError, Limits};

pub struct Roughen {
    pub amplitude_mm: f64,
    pub segment_mm: f64,
    pub seed: u32,
    pub smooth: bool,
}

/// SplitMix64: a fixed, documented sequence, stable across platforms and releases.
fn mix(value: u64) -> u64 {
    let mut z = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// A displacement spread evenly over the disk of the given radius.
fn jitter(seed: u32, contour: usize, node: usize, radius: f64) -> Vec2 {
    let base = mix(u64::from(seed) ^ mix(contour as u64)).wrapping_add(node as u64);
    let unit = |value: u64| (value >> 11) as f64 / (1u64 << 53) as f64;
    let angle = unit(mix(base)) * std::f64::consts::TAU;
    let length = radius * unit(mix(mix(base))).sqrt();
    Vec2::new(angle.cos(), angle.sin()) * length
}

pub fn roughen(
    path: &BezPath,
    settings: &Roughen,
    limits: &Limits<'_>,
) -> Result<BezPath, EffectError> {
    let positive = |value: f64| value.is_finite() && value > 0.0;
    if !positive(settings.amplitude_mm) || !positive(settings.segment_mm) {
        return Err(limits.invalid("roughen needs a positive size and step"));
    }
    let mut output = BezPath::new();
    for (index, contour) in contours(path).into_iter().enumerate() {
        let mut nodes: Vec<Point> = vec![contour.start];
        for segment in &contour.segments {
            limits.cancelled()?;
            let accuracy = settings.segment_mm * 1e-3;
            let length = segment.arclen(accuracy);
            let count = (length / settings.segment_mm).ceil().max(1.0);
            if !count.is_finite() || count > limits.maximum.saturating_sub(nodes.len()) as f64 {
                return Err(limits.capacity());
            }
            let count = count as usize;
            for step in 1..=count {
                let t = if step == count {
                    1.0
                } else {
                    segment.inv_arclen(length * step as f64 / count as f64, accuracy)
                };
                nodes.push(segment.eval(t));
            }
        }
        // A closed contour repeats its first node; move it only once.
        if contour.closed && nodes.len() > 1 && nodes[nodes.len() - 1] == nodes[0] {
            nodes.pop();
        }
        let last = nodes.len() - 1;
        for (node, point) in nodes.iter_mut().enumerate() {
            // Open ends stay where they join other artwork.
            if contour.closed || (node != 0 && node != last) {
                *point += jitter(settings.seed, index, node, settings.amplitude_mm);
            }
        }
        append(&mut output, &nodes, contour.closed, settings.smooth, limits)?;
    }
    Ok(output)
}

fn append(
    output: &mut BezPath,
    nodes: &[Point],
    closed: bool,
    smooth: bool,
    limits: &Limits<'_>,
) -> Result<(), EffectError> {
    limits.check(output)?;
    output.move_to(nodes[0]);
    let count = nodes.len();
    let at = |index: isize| {
        if closed {
            nodes[index.rem_euclid(count as isize) as usize]
        } else {
            nodes[index.clamp(0, count as isize - 1) as usize]
        }
    };
    let edges = if closed { count } else { count - 1 };
    for edge in 0..edges {
        limits.check(output)?;
        let i = edge as isize;
        if smooth {
            // Catmull-Rom through the moved nodes.
            output.curve_to(
                at(i) + (at(i + 1) - at(i - 1)) / 6.0,
                at(i + 1) - (at(i + 2) - at(i)) / 6.0,
                at(i + 1),
            );
        } else if !(closed && edge + 1 == edges) {
            output.line_to(at(i + 1));
        }
    }
    if closed {
        output.close_path();
    }
    Ok(())
}
