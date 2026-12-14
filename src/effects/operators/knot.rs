//! Opens a gap in the strand that passes underneath at every crossing.
//!
//! Over and under alternate while travelling along the artwork, as in a woven
//! cord. The remaining pieces are exact parts of the source segments.

use kurbo::{BezPath, ParamCurve, ParamCurveArclen, ParamCurveDeriv, PathSeg, Point, Vec2};

use super::{close_contour, contours, push_segment, unit, Contour, EffectError, Limits};

const FLATNESS_MM: f64 = 0.005;
const MAX_CHORDS: usize = 200_000;
const MAX_COMPARISONS: usize = 40_000_000;
const MAX_CROSSINGS: usize = 20_000;
/// Crossings flatter than this are treated as touching, not crossing.
const MIN_SINE: f64 = 0.02;
const ACCURACY: f64 = 1e-6;

#[derive(Clone, Copy)]
struct Chord {
    contour: usize,
    segment: usize,
    from: (f64, Point),
    to: (f64, Point),
}

/// A found crossing: point, sine of the angle and the two (contour, position) passes.
type Crossing = (Point, f64, [(usize, f64); 2]);

/// One pass through a crossing, located by arc length along its contour.
#[derive(Clone, Copy)]
struct Visit {
    contour: usize,
    position: f64,
    crossing: usize,
}

struct Measured {
    contour: Contour,
    /// Arc length at the start of every segment, followed by the total.
    offsets: Vec<f64>,
}

impl Measured {
    fn total(&self) -> f64 {
        self.offsets.last().copied().unwrap_or(0.0)
    }
}

pub fn knot(
    path: &BezPath,
    gap_mm: f64,
    swap: bool,
    limits: &Limits<'_>,
) -> Result<BezPath, EffectError> {
    if !gap_mm.is_finite() || gap_mm <= 0.0 {
        return Err(limits.invalid("knot needs a positive gap"));
    }
    let measured: Vec<Measured> = contours(path)
        .into_iter()
        .map(|contour| {
            let mut offsets = vec![0.0];
            for segment in &contour.segments {
                let last = offsets[offsets.len() - 1];
                offsets.push(last + segment.arclen(ACCURACY));
            }
            Measured { contour, offsets }
        })
        .collect();
    let chords = chords(&measured, limits)?;
    let (visits, sines) = crossings(&measured, &chords, limits)?;
    let under = weave(&visits, sines.len(), swap);
    let mut output = BezPath::new();
    for (index, strand) in measured.iter().enumerate() {
        let hidden: Vec<(f64, f64)> = visits
            .iter()
            .zip(&under)
            .filter(|(visit, under)| visit.contour == index && **under)
            .map(|(visit, _)| {
                // The clearance is measured across the strand that stays whole.
                let half = gap_mm * 0.5 / sines[visit.crossing].max(0.2);
                (visit.position - half, visit.position + half)
            })
            .collect();
        append_visible(&mut output, strand, hidden, limits)?;
    }
    if output.elements().is_empty() {
        return Err(limits.invalid("the gap hides the whole artwork"));
    }
    Ok(output)
}

fn chords(measured: &[Measured], limits: &Limits<'_>) -> Result<Vec<Chord>, EffectError> {
    let mut result = Vec::new();
    for (contour, strand) in measured.iter().enumerate() {
        for (segment, source) in strand.contour.segments.iter().enumerate() {
            limits.cancelled()?;
            // Chords of a cubic stay within the flatness when there are this many.
            let c = source.to_cubic();
            let bend = ((c.p0 - c.p1) + (c.p2 - c.p1))
                .hypot()
                .max(((c.p1 - c.p2) + (c.p3 - c.p2)).hypot());
            let count = if matches!(source, PathSeg::Line(_)) {
                1
            } else {
                (0.75 * bend / FLATNESS_MM).sqrt().ceil().clamp(1.0, 4096.0) as usize
            };
            if result.len() + count > MAX_CHORDS {
                return Err(limits.approximation());
            }
            let mut from = (0.0, source.start());
            for step in 1..=count {
                let t = step as f64 / count as f64;
                let to = (t, source.eval(t));
                result.push(Chord {
                    contour,
                    segment,
                    from,
                    to,
                });
                from = to;
            }
        }
    }
    Ok(result)
}

fn crossings(
    measured: &[Measured],
    chords: &[Chord],
    limits: &Limits<'_>,
) -> Result<(Vec<Visit>, Vec<f64>), EffectError> {
    let low = |c: &Chord| c.from.1.x.min(c.to.1.x);
    let high = |c: &Chord| c.from.1.x.max(c.to.1.x);
    let mut order: Vec<usize> = (0..chords.len()).collect();
    order.sort_by(|a, b| low(&chords[*a]).total_cmp(&low(&chords[*b])));
    let mut found: Vec<Crossing> = Vec::new();
    let mut compared = 0usize;
    for (rank, &first) in order.iter().enumerate() {
        limits.cancelled()?;
        let a = chords[first];
        for &second in &order[rank + 1..] {
            let b = chords[second];
            if low(&b) > high(&a) {
                break;
            }
            compared += 1;
            if compared > MAX_COMPARISONS {
                return Err(limits.approximation());
            }
            let Some((ta, tb)) = chord_hit(&a, &b) else {
                continue;
            };
            let sa = measured[a.contour].contour.segments[a.segment];
            let sb = measured[b.contour].contour.segments[b.segment];
            let Some((ta, tb)) = refine(sa, sb, ta, tb) else {
                continue;
            };
            let point = sa.eval(ta);
            let (Some(da), Some(db)) = (direction(sa, ta), direction(sb, tb)) else {
                continue;
            };
            let sine = da.cross(db).abs();
            if sine < MIN_SINE {
                continue;
            }
            let position = |chord: &Chord, segment: PathSeg, t: f64| {
                measured[chord.contour].offsets[chord.segment]
                    + segment.subsegment(0.0..t).arclen(ACCURACY)
            };
            let passes = [
                (a.contour, position(&a, sa, ta)),
                (b.contour, position(&b, sb, tb)),
            ];
            // Consecutive pieces meet at their shared node without crossing.
            if passes[0].0 == passes[1].0 {
                let total = measured[a.contour].total();
                let apart = (passes[0].1 - passes[1].1).abs();
                let apart = if measured[a.contour].contour.closed {
                    apart.min(total - apart)
                } else {
                    apart
                };
                if apart < FLATNESS_MM * 4.0 {
                    continue;
                }
            }
            // A crossing at a chord node is seen by more than one chord pair.
            let repeated = found.iter().any(|(other, _, seen)| {
                other.distance(point) < FLATNESS_MM * 4.0
                    && passes.iter().all(|p| {
                        seen.iter()
                            .any(|s| s.0 == p.0 && (s.1 - p.1).abs() < FLATNESS_MM * 8.0)
                    })
            });
            if !repeated {
                if found.len() >= MAX_CROSSINGS {
                    return Err(limits.approximation());
                }
                found.push((point, sine, passes));
            }
        }
    }
    // Number crossings by position so the weave does not depend on search order.
    found.sort_by(|a, b| a.0.y.total_cmp(&b.0.y).then(a.0.x.total_cmp(&b.0.x)));
    let mut visits = Vec::with_capacity(found.len() * 2);
    for (crossing, (_, _, passes)) in found.iter().enumerate() {
        for &(contour, position) in passes {
            visits.push(Visit {
                contour,
                position,
                crossing,
            });
        }
    }
    visits.sort_by(|a, b| {
        a.contour
            .cmp(&b.contour)
            .then(a.position.total_cmp(&b.position))
    });
    Ok((visits, found.into_iter().map(|f| f.1).collect()))
}

/// Decide for every visit whether it passes underneath.
fn weave(visits: &[Visit], crossings: usize, swap: bool) -> Vec<bool> {
    let mut first: Vec<Option<bool>> = vec![None; crossings];
    let mut result = Vec::with_capacity(visits.len());
    let mut next = swap;
    let mut contour = None;
    for visit in visits {
        if contour != Some(visit.contour) {
            contour = Some(visit.contour);
            next = swap;
        }
        let under = match first[visit.crossing] {
            // The other strand already chose; this one takes the opposite side.
            Some(other) => !other,
            None => {
                first[visit.crossing] = Some(next);
                next
            }
        };
        result.push(under);
        next = !under;
    }
    result
}

fn chord_hit(a: &Chord, b: &Chord) -> Option<(f64, f64)> {
    let r = a.to.1 - a.from.1;
    let s = b.to.1 - b.from.1;
    let denominator = r.cross(s);
    if denominator.abs() < 1e-12 {
        return None;
    }
    let offset = b.from.1 - a.from.1;
    let u = offset.cross(s) / denominator;
    let v = offset.cross(r) / denominator;
    let inside = |value: f64| (-1e-9..=1.0 + 1e-9).contains(&value);
    (inside(u) && inside(v)).then(|| {
        (
            a.from.0 + (a.to.0 - a.from.0) * u.clamp(0.0, 1.0),
            b.from.0 + (b.to.0 - b.from.0) * v.clamp(0.0, 1.0),
        )
    })
}

/// Newton steps from the chord estimate to the crossing of the two curves.
fn refine(a: PathSeg, b: PathSeg, mut ta: f64, mut tb: f64) -> Option<(f64, f64)> {
    for _ in 0..16 {
        let gap = a.eval(ta) - b.eval(tb);
        if gap.hypot() < ACCURACY {
            break;
        }
        let da = derivative(a, ta);
        let db = derivative(b, tb);
        let determinant = da.cross(db);
        if determinant.abs() < 1e-12 {
            break;
        }
        ta = (ta - gap.cross(db) / determinant).clamp(0.0, 1.0);
        tb = (tb - gap.cross(da) / determinant).clamp(0.0, 1.0);
    }
    (a.eval(ta).distance(b.eval(tb)) < FLATNESS_MM * 2.0).then_some((ta, tb))
}

fn derivative(segment: PathSeg, t: f64) -> Vec2 {
    segment.to_cubic().deriv().eval(t).to_vec2()
}

fn direction(segment: PathSeg, t: f64) -> Option<Vec2> {
    unit(derivative(segment, t)).or_else(|| unit(derivative(segment, t.clamp(1e-3, 1.0 - 1e-3))))
}

fn append_visible(
    output: &mut BezPath,
    strand: &Measured,
    hidden: Vec<(f64, f64)>,
    limits: &Limits<'_>,
) -> Result<(), EffectError> {
    let total = strand.total();
    let contour = &strand.contour;
    if hidden.is_empty() || contour.segments.is_empty() {
        limits.check(output)?;
        output.move_to(
            contour
                .segments
                .first()
                .map_or(contour.start, |s| s.start()),
        );
        for segment in &contour.segments {
            limits.check(output)?;
            push_segment(output, *segment);
        }
        if contour.closed {
            close_contour(output);
        }
        return Ok(());
    }
    // Wrap gaps across the seam of a closed contour, then merge overlaps.
    let mut gaps = Vec::new();
    for (from, to) in hidden {
        gaps.push((from.max(0.0), to.min(total)));
        if contour.closed {
            if from < 0.0 {
                gaps.push((total + from, total));
            }
            if to > total {
                gaps.push((0.0, to - total));
            }
        }
    }
    gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut visible = Vec::new();
    let mut reached = 0.0;
    for (from, to) in gaps {
        if from > reached + ACCURACY {
            visible.push((reached, from));
        }
        reached = f64::max(reached, to);
    }
    if total > reached + ACCURACY {
        visible.push((reached, total));
    }
    // The last and first pieces of a closed contour are one piece.
    let joined = contour.closed
        && visible.len() > 1
        && visible[0].0 <= ACCURACY
        && visible[visible.len() - 1].1 >= total - ACCURACY;
    if joined {
        let head = visible.remove(0);
        let last = visible.len() - 1;
        visible[last].1 = total + head.1;
    }
    for (from, to) in visible {
        let mut started = false;
        // A joined piece continues past the end into the first segments.
        for lap in [0.0, total] {
            for (index, segment) in contour.segments.iter().enumerate() {
                let (low, high) = (strand.offsets[index] + lap, strand.offsets[index + 1] + lap);
                let (a, b) = (from.max(low), to.min(high));
                if b - a <= ACCURACY {
                    continue;
                }
                limits.check(output)?;
                let parameter = |position: f64| {
                    if position <= low + ACCURACY {
                        0.0
                    } else if position >= high - ACCURACY {
                        1.0
                    } else {
                        segment.inv_arclen(position - low, ACCURACY)
                    }
                };
                let part = segment.subsegment(parameter(a)..parameter(b));
                if !started {
                    output.move_to(part.start());
                    started = true;
                }
                push_segment(output, part);
            }
        }
    }
    Ok(())
}
