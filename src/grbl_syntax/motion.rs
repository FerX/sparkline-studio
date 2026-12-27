//! Shared GRBL XY block semantics. Does not grant permission to execute a program.
use super::{modal_group, Block, MAX_DWELL_SECONDS};

pub(crate) const AMBIGUOUS_ARC: &str = "Arc angle too small to distinguish from a full circle";

#[derive(Clone, Copy, Debug)]
pub(crate) struct ArcGeometry {
    pub(crate) center: [f64; 2],
    pub(crate) radius: f64,
    pub(crate) start_angle: f64,
    pub(crate) sweep: f64,
    pub(crate) clockwise: bool,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Modal {
    pub(crate) scale: f64,
    pub(crate) absolute: bool,
    pub(crate) motion: u8,
    pub(crate) feed: Option<f64>,
    pub(crate) power: f64,
    pub(crate) spindle: u8,
}

impl Default for Modal {
    fn default() -> Self {
        Self {
            scale: 1.0,
            absolute: true,
            motion: 0,
            feed: None,
            power: 0.0,
            spindle: 5,
        }
    }
}

pub(crate) struct Movement {
    pub end: [f64; 2],
    pub axes: [bool; 2],
    pub arc: Option<ArcGeometry>,
}

pub(crate) struct Step {
    pub modal: Modal,
    pub movement: Option<Movement>,
    pub dwell: Option<f64>,
    pub ended: bool,
}

impl Modal {
    /// Decode against the last programmed endpoint. A rejected block changes nothing.
    pub fn decode(mut self, block: &Block, start: [f64; 2], s_max: u32) -> Result<Step, String> {
        let mut values = std::collections::BTreeMap::new();
        let mut groups = std::collections::BTreeMap::new();
        for word in &block.words {
            if !word.value.is_finite() {
                return Err("Command numbers must be finite".into());
            }
            if matches!(word.letter, 'G' | 'M') {
                let (group, code) = modal_group(word.letter, word.value)?;
                if groups.insert(group, code).is_some() {
                    return Err("Repeated or conflicting modal commands".into());
                }
            } else if values.insert(word.letter, word.value).is_some() {
                return Err(format!("Repeated {} word", word.letter));
            }
        }
        if let Some(code) = groups.get("G:units") {
            self.scale = if *code == 20. { 25.4 } else { 1. };
        }
        if let Some(code) = groups.get("G:distance") {
            self.absolute = *code == 90.;
        }
        if let Some(code) = groups.get("G:motion") {
            self.motion = *code as u8;
        }
        if let Some(code) = groups.get("M:power") {
            self.spindle = *code as u8;
        }
        if let Some(value) = values.get(&'F') {
            let feed = *value * self.scale;
            if !(0.0 < feed && feed <= 1_000_000.0) {
                return Err("Feed must be positive and at most 1,000,000 mm/min".into());
            }
            self.feed = Some(feed);
        }
        if let Some(value) = values.get(&'S') {
            if !(0.0..=f64::from(s_max)).contains(value) {
                return Err("Power exceeds the observed controller S maximum".into());
            }
            self.power = *value;
        }
        let axes = ['X', 'Y'].map(|axis| values.contains_key(&axis));
        let has_arc = ['I', 'J', 'R'].iter().any(|k| values.contains_key(k));
        let moves = axes.contains(&true) || has_arc;
        let nonmodal = groups.get("G:nonmodal").copied();
        if nonmodal.is_some() && (moves || groups.contains_key("G:motion")) {
            return Err("Non-motion command conflicts with motion words".into());
        }
        let dwell = if nonmodal == Some(4.) {
            let seconds = values
                .get(&'P')
                .copied()
                .ok_or("Dwell needs P seconds from 0 to 3,600")?;
            if !(0.0..=MAX_DWELL_SECONDS).contains(&seconds) {
                return Err("Dwell needs P seconds from 0 to 3,600".into());
            }
            Some(seconds)
        } else {
            if values.contains_key(&'P') {
                return Err("P is only supported with G4".into());
            }
            None
        };
        let ended = groups.contains_key("M:end");
        if ended && (moves || dwell.is_some()) {
            return Err("Program end must not share a motion or dwell block".into());
        }
        if has_arc && !matches!(self.motion, 2 | 3) {
            return Err("Arc words require G2/G3".into());
        }
        let movement = if moves {
            let end = std::array::from_fn(|i| {
                axis_end(
                    values.get(&['X', 'Y'][i]).copied(),
                    start[i],
                    self.scale,
                    self.absolute,
                )
            });
            if !end.iter().all(|v| v.is_finite()) {
                return Err("Motion coordinates must be finite".into());
            }
            let arc = if matches!(self.motion, 2 | 3) {
                Some(arc_geometry(
                    start,
                    end,
                    &values,
                    self.scale,
                    self.motion == 2,
                )?)
            } else {
                None
            };
            Some(Movement { end, axes, arc })
        } else {
            None
        };
        Ok(Step {
            modal: self,
            movement,
            dwell,
            ended,
        })
    }
}

fn arc_geometry(
    start: [f64; 2],
    end: [f64; 2],
    words: &std::collections::BTreeMap<char, f64>,
    scale: f64,
    clockwise: bool,
) -> Result<ArcGeometry, String> {
    // Account only for floating-point roundoff when switching units (e.g. 3 in vs 76.2 mm).
    let coincident = start
        .into_iter()
        .zip(end)
        .all(|(a, b)| (a - b).abs() <= 4.0 * f64::EPSILON * a.abs().max(b.abs()));
    let (center, radius);
    if let Some(raw_radius) = words.get(&'R') {
        if words.contains_key(&'I') || words.contains_key(&'J') || coincident {
            return Err("Radius arcs need distinct endpoints and no I/J offsets".into());
        }
        let signed_radius = *raw_radius * scale;
        let dx = end[0] - start[0];
        let dy = end[1] - start[1];
        let chord = dx.hypot(dy);
        if signed_radius == 0.0 || chord == 0.0 || chord > 2.0 * signed_radius.abs() + 1e-12 {
            return Err("Arc radius cannot reach its endpoint".into());
        }
        let height = (signed_radius * signed_radius - chord * chord / 4.0)
            .max(0.0)
            .sqrt();
        let mut sign = if clockwise { -1.0 } else { 1.0 };
        if signed_radius < 0.0 {
            sign *= -1.0;
        }
        center = [
            (start[0] + end[0]) / 2.0 - sign * dy * height / chord,
            (start[1] + end[1]) / 2.0 + sign * dx * height / chord,
        ];
        radius = signed_radius.abs();
    } else {
        if !words.contains_key(&'I') && !words.contains_key(&'J') {
            return Err("Arc requires I/J offsets or R".into());
        }
        center = [
            start[0] + words.get(&'I').copied().unwrap_or(0.0) * scale,
            start[1] + words.get(&'J').copied().unwrap_or(0.0) * scale,
        ];
        radius = (start[0] - center[0]).hypot(start[1] - center[1]);
        let other = (end[0] - center[0]).hypot(end[1] - center[1]);
        let difference = (radius - other).abs();
        if radius == 0.0 || difference > 0.5 || (difference > 0.005 && difference > 0.001 * radius)
        {
            return Err("Arc center and endpoint radii are inconsistent".into());
        }
    }
    let start_angle = (start[1] - center[1]).atan2(start[0] - center[0]);
    let end_angle = (end[1] - center[1]).atan2(end[0] - center[0]);
    let sweep = if coincident {
        std::f64::consts::TAU
    } else if clockwise {
        (start_angle - end_angle).rem_euclid(std::f64::consts::TAU)
    } else {
        (end_angle - start_angle).rem_euclid(std::f64::consts::TAU)
    };
    // GRBL may interpolate a full turn at or below ARC_ANGULAR_TRAVEL_EPSILON.
    // Do not approve a short segment when controller and review may disagree.
    const MIN_UNAMBIGUOUS_SWEEP: f64 = 5e-7;
    if sweep <= MIN_UNAMBIGUOUS_SWEEP {
        return Err(AMBIGUOUS_ARC.into());
    }
    Ok(ArcGeometry {
        center,
        radius,
        start_angle,
        sweep,
        clockwise,
    })
}

fn axis_end(word: Option<f64>, current: f64, scale: f64, absolute: bool) -> f64 {
    if absolute {
        word.map_or(current, |value| value * scale)
    } else {
        current + word.unwrap_or(0.0) * scale
    }
}
