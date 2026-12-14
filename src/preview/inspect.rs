//! Read-only questions about a finalized plan. Every scan is cancellable and
//! belongs on a worker: a plan can hold millions of motions.
use crate::processing::{motion_seconds, Plan};
use std::sync::atomic::{AtomicBool, Ordering};

const BATCH: usize = 4096;
/// More separate cuts than this cannot be numbered legibly.
pub const NUMBERED_CUTS: usize = 150;

/// Motion ranges in plan order with the processing layer that produced them.
pub fn layer_spans(plan: &Plan) -> Vec<(usize, usize, u64)> {
    let mut spans: Vec<(usize, usize, u64)> = Vec::new();
    for span in &plan.provenance {
        match spans.last_mut() {
            Some(last) if last.2 == span.layer_id && last.1 == span.start_motion => {
                last.1 = span.end_motion;
            }
            _ => spans.push((span.start_motion, span.end_motion, span.layer_id)),
        }
    }
    spans
}

pub fn layer_at(spans: &[(usize, usize, u64)], index: usize) -> Option<u64> {
    let at = spans.partition_point(|span| span.1 <= index);
    spans
        .get(at)
        .filter(|span| span.0 <= index)
        .map(|span| span.2)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LayerTotal {
    pub layer: u64,
    pub seconds: f64,
    pub length_mm: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    /// Laser-on work per layer, in the order layers first cut.
    pub layers: Vec<LayerTotal>,
    pub travel_seconds: f64,
    pub travel_mm: f64,
    /// First motion and start point (micrometres) of each separate cut; empty
    /// when there are more than `NUMBERED_CUTS`.
    pub cuts: Vec<(usize, [i32; 2])>,
    pub too_many_cuts: bool,
}

fn length_mm(from: [i32; 2], to: [i32; 2]) -> f64 {
    (f64::from(to[0]) - f64::from(from[0])).hypot(f64::from(to[1]) - f64::from(from[1])) / 1000.
}

pub fn summarize(
    plan: &Plan,
    spans: &[(usize, usize, u64)],
    cancel: &AtomicBool,
) -> Option<Summary> {
    let mut summary = Summary::default();
    let mut previous = plan.initial_position;
    let mut cutting = false;
    for index in 0..plan.count {
        if index % BATCH == 0 && cancel.load(Ordering::Acquire) {
            return None;
        }
        let motion = plan.motion(index).ok()?;
        let seconds = motion_seconds(previous, motion);
        let length = length_mm(previous, motion.end);
        if motion.power > 0 {
            let layer = layer_at(spans, index).unwrap_or_default();
            let at = match summary.layers.iter().position(|t| t.layer == layer) {
                Some(at) => at,
                None => {
                    summary.layers.push(LayerTotal {
                        layer,
                        ..Default::default()
                    });
                    summary.layers.len() - 1
                }
            };
            summary.layers[at].seconds += seconds;
            summary.layers[at].length_mm += length;
            if !cutting && !summary.too_many_cuts {
                if summary.cuts.len() == NUMBERED_CUTS {
                    summary.too_many_cuts = true;
                    summary.cuts.clear();
                } else {
                    summary.cuts.push((index, previous));
                }
            }
            cutting = true;
        } else {
            summary.travel_seconds += seconds;
            summary.travel_mm += length;
            // A laser-off move ends the cut; zero-length pauses do not.
            cutting &= length == 0.;
        }
        previous = motion.end;
    }
    Some(summary)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub index: usize,
    /// Playback time at the closest point of the motion.
    pub seconds: f64,
    pub point_mm: [f64; 2],
    pub feed_mm_min: f64,
    /// Zero for a laser-off move.
    pub power_percent: f64,
    pub pass: u32,
    pub layer: Option<u64>,
}

/// The visible motion closest to a point, within `radius_mm`. Cuts win over
/// travel at equal distance; among equals the latest drawn wins.
pub fn nearest(
    plan: &Plan,
    spans: &[(usize, usize, u64)],
    hidden: &[u64],
    travel: bool,
    point_mm: [f64; 2],
    radius_mm: f64,
    cancel: &AtomicBool,
) -> Option<Option<Hit>> {
    let mut best: Option<(f64, bool, Hit)> = None;
    let mut previous = plan.initial_position;
    let mut elapsed = 0.;
    for index in 0..plan.count {
        if index % BATCH == 0 && cancel.load(Ordering::Acquire) {
            return None;
        }
        let motion = plan.motion(index).ok()?;
        let seconds = motion_seconds(previous, motion);
        let from = previous.map(|v| f64::from(v) / 1000.);
        let to = motion.end.map(|v| f64::from(v) / 1000.);
        let start = elapsed;
        elapsed += seconds;
        previous = motion.end;
        let powered = motion.power > 0;
        let layer = layer_at(spans, index);
        if (!powered && !travel) || (powered && layer.is_some_and(|l| hidden.contains(&l))) {
            continue;
        }
        let delta = [to[0] - from[0], to[1] - from[1]];
        let square = delta[0] * delta[0] + delta[1] * delta[1];
        let along = if square > 0. {
            (((point_mm[0] - from[0]) * delta[0] + (point_mm[1] - from[1]) * delta[1]) / square)
                .clamp(0., 1.)
        } else {
            0.
        };
        let closest = [from[0] + along * delta[0], from[1] + along * delta[1]];
        let distance = (closest[0] - point_mm[0]).hypot(closest[1] - point_mm[1]);
        if distance > radius_mm {
            continue;
        }
        let better = best.as_ref().is_none_or(|(held, held_powered, _)| {
            if powered == *held_powered {
                distance <= *held + 1e-9
            } else {
                // A cut under the pointer beats a travel line crossing it.
                powered && distance <= *held + radius_mm * 0.5
                    || !powered && distance + radius_mm * 0.5 < *held
            }
        });
        if better {
            let feed = if motion.kind == 0 {
                6000.
            } else {
                f64::from(motion.feed) / 1000.
            };
            best = Some((
                distance,
                powered,
                Hit {
                    index,
                    seconds: (start + along * seconds).min(plan.seconds),
                    point_mm: closest,
                    feed_mm_min: feed,
                    power_percent: f64::from(motion.power) / 10.,
                    pass: motion.pass,
                    layer: layer.filter(|_| powered),
                },
            ));
        }
    }
    Some(best.map(|(_, _, hit)| hit))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo() -> Plan {
        crate::processing::prepare(
            &crate::document::Document::demo(),
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap()
    }

    #[test]
    fn layer_and_travel_totals_add_up_to_the_plan() {
        let plan = demo();
        let spans = layer_spans(&plan);
        assert!(!spans.is_empty());
        let summary = summarize(&plan, &spans, &AtomicBool::new(false)).unwrap();
        let cut_mm: f64 = summary.layers.iter().map(|t| t.length_mm).sum();
        let seconds: f64 =
            summary.layers.iter().map(|t| t.seconds).sum::<f64>() + summary.travel_seconds;
        assert!(
            (cut_mm - plan.powered_length_mm).abs() < 1e-3,
            "{cut_mm} {}",
            plan.powered_length_mm
        );
        assert!((summary.travel_mm - plan.travel_length_mm).abs() < 1e-3);
        assert!((seconds - plan.seconds).abs() < 1e-3, "{seconds}");
        assert!(summary.too_many_cuts || !summary.cuts.is_empty());
        assert!(summarize(&plan, &spans, &AtomicBool::new(true)).is_none());
    }

    #[test]
    fn the_closest_cut_is_found_and_its_time_reaches_that_point() {
        let plan = demo();
        let spans = layer_spans(&plan);
        let cancel = AtomicBool::new(false);
        let index = (0..plan.count)
            .find(|&i| plan.motion(i).unwrap().power > 0)
            .unwrap();
        let from = if index == 0 {
            plan.initial_position
        } else {
            plan.motion(index - 1).unwrap().end
        };
        let to = plan.motion(index).unwrap().end;
        let middle = [
            f64::from(from[0] + to[0]) / 2000.,
            f64::from(from[1] + to[1]) / 2000.,
        ];
        let hit = nearest(&plan, &spans, &[], true, middle, 0.5, &cancel)
            .unwrap()
            .unwrap();
        assert!(hit.power_percent > 0.);
        let at = plan.position_at(hit.seconds);
        assert!(
            (at[0] - hit.point_mm[0]).hypot(at[1] - hit.point_mm[1]) < 0.01,
            "{at:?} {:?}",
            hit.point_mm
        );
        let layer = hit.layer.unwrap();
        // A hidden layer is not found, and a far point finds nothing.
        let hidden = nearest(&plan, &spans, &[layer], false, middle, 0.001, &cancel).unwrap();
        assert!(hidden.is_none_or(|other| other.layer != Some(layer)));
        let far = nearest(&plan, &spans, &[], true, [-1e6, -1e6], 1., &cancel).unwrap();
        assert!(far.is_none());
        assert!(nearest(&plan, &spans, &[], true, middle, 1., &AtomicBool::new(true)).is_none());
    }
}
