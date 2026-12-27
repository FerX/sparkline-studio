//! Complete, bounded review of external GRBL XY programs.

use crate::grbl_syntax::{lex_line, modal_group, Block, MAX_DWELL_SECONDS};
use sha2::{Digest, Sha256};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

pub const MAX_SOURCE_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_SOURCE_LINES: usize = 200_000;
pub const MAX_COMMANDS: usize = 100_000;
pub use crate::grbl_syntax::MAX_SERIAL_LINE_BYTES;
const MAX_TOTAL_DWELL_SECONDS: f64 = 36_000.0;
const MAX_ABS_COORDINATE_MM: f64 = 10_000.0;
const PREAMBLE: &[u8] = b"M5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nG0\n";
const FOOTER: &[u8] = b"M5\nS0\nG21 G17 G90 G94 G54 G40 G49\n";

#[derive(Clone, Debug, PartialEq)]
pub struct ImportProfile {
    pub origin: crate::machine::OriginCorner,
    pub air: crate::machine::automation::Air,
    pub workspace_mm: [f64; 2],
    pub s_max: u32,
    pub declared_bounds: bool,
    /// The generated reviewed preamble explicitly selects G54 and clears G92.
    pub assumes_g54_page_origin: bool,
}

impl ImportProfile {
    pub fn validate(&self) -> Result<(), String> {
        if self
            .workspace_mm
            .iter()
            .any(|v| !v.is_finite() || *v <= 0.0 || *v > 100_000.0)
        {
            return Err("Machine workspace must be finite and positive".into());
        }
        if !(1..=1_000_000).contains(&self.s_max) {
            return Err("Controller power maximum must be between 1 and 1,000,000".into());
        }
        if !self.assumes_g54_page_origin {
            return Err(
                "External G-code review requires an explicit G54 page-origin assumption".into(),
            );
        }
        Ok(())
    }

    pub fn fingerprint(&self) -> Result<String, String> {
        self.validate()?;
        let mut digest = Sha256::new();
        digest.update(b"SparkLine reviewed external GRBL XY v1");
        for value in self.workspace_mm {
            digest.update(value.to_bits().to_le_bytes());
        }
        digest.update(self.s_max.to_le_bytes());
        digest.update(self.origin.label_key().as_bytes());
        if self.air != Default::default() {
            digest.update([self.air as u8]);
        }
        digest.update([
            u8::from(self.declared_bounds),
            u8::from(self.assumes_g54_page_origin),
        ]);
        Ok(format!("{:x}", digest.finalize()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerMode {
    StaticM3,
    DynamicM4,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ReviewPrimitive {
    Line {
        from: [f64; 2],
        to: [f64; 2],
        rapid: bool,
        feed_mm_min: Option<f64>,
        power: f64,
    },
    Arc {
        from: [f64; 2],
        to: [f64; 2],
        center: [f64; 2],
        clockwise: bool,
        sweep: f64,
        feed_mm_min: f64,
        power: f64,
    },
    Dwell {
        at: [f64; 2],
        seconds: f64,
        power: f64,
    },
}

#[derive(Clone, Debug)]
pub struct ReviewedGcode {
    pub source_sha256: String,
    pub program_sha256: String,
    pub profile_fingerprint: String,
    /// Generated reviewed program: safe insertions + accepted canonical source.
    pub bytes: Arc<Vec<u8>>,
    pub accepted_source: Arc<String>,
    pub insertions_summary: &'static str,
    pub primitives: Vec<ReviewPrimitive>,
    pub motion_bounds: [f64; 4],
    pub geometry_bounds: [f64; 4],
    pub feed_range_mm_min: [f64; 2],
    pub max_power: f64,
    pub power_modes: Vec<PowerMode>,
    pub dwell_seconds: f64,
    pub powered_dwell_seconds: f64,
    pub moves: usize,
}

impl ReviewedGcode {
    /// Interpret and validate in native coordinates first. Only the displayed
    /// primitives and their bounds belong in the application's coordinate frame.
    fn orient_preview(
        &mut self,
        profile: &ImportProfile,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        let origin = profile.origin;
        if origin == crate::machine::OriginCorner::LowerLeft {
            return Ok(());
        }
        let extent = crate::machine::quantize_frame_point(profile.workspace_mm)?
            .map(|v| f64::from(v) / 1000.);
        let map = |p| origin.map_point(p, extent);
        let [sx, sy] = origin.signs();
        for (index, primitive) in self.primitives.iter_mut().enumerate() {
            if index.is_multiple_of(1024) && cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            match primitive {
                ReviewPrimitive::Line { from, to, .. } => {
                    *from = map(*from);
                    *to = map(*to);
                }
                ReviewPrimitive::Arc {
                    from,
                    to,
                    center,
                    clockwise,
                    ..
                } => {
                    *from = map(*from);
                    *to = map(*to);
                    *center = map(*center);
                    if sx != sy {
                        *clockwise = !*clockwise;
                    }
                }
                ReviewPrimitive::Dwell { at, .. } => *at = map(*at),
            }
        }
        for b in [&mut self.motion_bounds, &mut self.geometry_bounds] {
            let [x, y] = map([b[0], b[1]]);
            let [u, v] = map([b[2], b[3]]);
            *b = [x.min(u), y.min(v), x.max(u), y.max(v)];
        }
        Ok(())
    }

    pub fn validate_integrity(
        &self,
        profile: &ImportProfile,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        if profile.fingerprint()? != self.profile_fingerprint {
            return Err("The machine profile changed after G-code review".into());
        }
        if self.bytes.is_empty() || self.bytes.len() > MAX_SOURCE_BYTES + 1_024 {
            return Err("Reviewed G-code byte snapshot is invalid".into());
        }
        if format!("{:x}", Sha256::digest(self.bytes.as_slice())) != self.program_sha256 {
            return Err("Reviewed G-code bytes no longer match their digest".into());
        }
        if self.moves == 0
            || self.primitives.is_empty()
            || !bounds_are_finite(self.motion_bounds)
            || !bounds_are_finite(self.geometry_bounds)
            || self.feed_range_mm_min[0] <= 0.0
            || self.feed_range_mm_min[1] < self.feed_range_mm_min[0]
        {
            return Err("Reviewed G-code metadata is invalid".into());
        }
        validate_serial_stream(&self.bytes, cancel)
    }
}

#[derive(Clone, Copy, Debug)]
struct ArcGeometry {
    center: [f64; 2],
    radius: f64,
    start_angle: f64,
    sweep: f64,
    clockwise: bool,
}

pub fn review_bytes(
    data: &[u8],
    profile: &ImportProfile,
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> Result<ReviewedGcode, String> {
    profile.validate()?;
    let source_sha256 = format!("{:x}", Sha256::digest(data));
    let blocks = lex(data, cancel, &mut |done, total| {
        progress(done / 2, total);
    })?;
    let mut state = Interpreter::new(profile);
    for (index, block) in blocks.iter().enumerate() {
        if index.is_multiple_of(1_024) {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            progress(
                data.len() / 2 + data.len() / 2 * index / blocks.len(),
                data.len(),
            );
        }
        state.apply(block)?;
    }
    progress(data.len(), data.len());
    let mut review = state.finish(blocks, source_sha256, profile)?;
    review.orient_preview(profile, cancel)?;
    Ok(review)
}

pub(crate) const AMBIGUOUS_ARC: &str = "Arc angle too small to distinguish from a full circle";

pub(crate) const UNKNOWN_START: &str =
    "Set absolute X and Y with power off before relative motion, arcs or laser use";

struct Interpreter<'a> {
    profile: &'a ImportProfile,
    position: [f64; 2],
    located: [bool; 2],
    scale: f64,
    absolute: bool,
    motion: u8,
    feed: Option<f64>,
    power: f64,
    spindle: u8,
    ended: bool,
    air_on: bool,
    motion_bounds: [f64; 4],
    geometry_bounds: Option<[f64; 4]>,
    feeds: Vec<f64>,
    power_modes: Vec<PowerMode>,
    max_power: f64,
    dwell_seconds: f64,
    powered_dwell_seconds: f64,
    moves: usize,
    cutting_moves: usize,
    primitives: Vec<ReviewPrimitive>,
}

impl<'a> Interpreter<'a> {
    fn new(profile: &'a ImportProfile) -> Self {
        Self {
            profile,
            position: [0.0, 0.0],
            located: [false; 2],
            scale: 1.0,
            absolute: true,
            motion: 0,
            feed: None,
            power: 0.0,
            spindle: 5,
            ended: false,
            air_on: false,
            motion_bounds: [0.0; 4],
            geometry_bounds: None,
            feeds: vec![],
            power_modes: vec![],
            max_power: 0.0,
            dwell_seconds: 0.0,
            powered_dwell_seconds: 0.0,
            moves: 0,
            cutting_moves: 0,
            primitives: vec![],
        }
    }

    fn apply(&mut self, block: &Block) -> Result<(), String> {
        self.apply_inner(block)
            .map_err(|e| format!("Line {}: {e}", block.line))
    }

    fn apply_inner(&mut self, block: &Block) -> Result<(), String> {
        if self.ended {
            return Err("Commands after program end are not supported".into());
        }
        // An imported program may only use the configured native output. Keep
        // coolant commands standalone so each receives its own acknowledgement.
        if matches!(block.canonical.as_str(), "M7" | "M8" | "M9") {
            let air = self.profile.air;
            let on = block.canonical != "M9";
            if !air.is_native() || block.canonical.as_bytes() != air.command(on).trim_ascii() {
                return Err("Air Assist command does not match the device".into());
            }
            if on && self.air_on {
                return Err("Air Assist is already on".into());
            }
            self.air_on = on;
            return Ok(());
        }
        let mut values = std::collections::BTreeMap::new();
        let mut groups = std::collections::BTreeMap::new();
        let mut g_codes = vec![];
        for word in &block.words {
            if !word.value.is_finite() {
                return Err("Command numbers must be finite".into());
            }
            if matches!(word.letter, 'G' | 'M') {
                let (group, code) = modal_group(word.letter, word.value)?;
                if groups.insert(group, code).is_some() {
                    return Err("Repeated or conflicting modal commands".into());
                }
                if word.letter == 'G' {
                    g_codes.push(code);
                }
            } else if values.insert(word.letter, word.value).is_some() {
                return Err(format!("Repeated {} word", word.letter));
            }
        }
        if contains_code(&g_codes, 20.0) {
            self.scale = 25.4;
        }
        if contains_code(&g_codes, 21.0) {
            self.scale = 1.0;
        }
        if contains_code(&g_codes, 90.0) {
            self.absolute = true;
        }
        if contains_code(&g_codes, 91.0) {
            self.absolute = false;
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
            if !(0.0..=f64::from(self.profile.s_max)).contains(value) {
                return Err("Power exceeds the observed controller S maximum".into());
            }
            self.power = *value;
        }
        if self.spindle == 3 {
            push_unique(&mut self.power_modes, PowerMode::StaticM3);
        } else if self.spindle == 4 {
            push_unique(&mut self.power_modes, PowerMode::DynamicM4);
        }
        let active_power = if matches!(self.spindle, 3 | 4) {
            self.power
        } else {
            0.0
        };
        if self.spindle == 3 && active_power > 0. && self.located != [true; 2] {
            return Err(UNKNOWN_START.into());
        }
        self.max_power = self.max_power.max(active_power);
        self.apply_motion_and_nonmodal(&values, &groups, active_power)
    }

    fn apply_motion_and_nonmodal(
        &mut self,
        values: &std::collections::BTreeMap<char, f64>,
        groups: &std::collections::BTreeMap<&'static str, f64>,
        active_power: f64,
    ) -> Result<(), String> {
        let has_axes = values.contains_key(&'X') || values.contains_key(&'Y');
        let has_arc =
            values.contains_key(&'I') || values.contains_key(&'J') || values.contains_key(&'R');
        let nonmodal = groups.get("G:nonmodal").copied();
        if let Some(code) = nonmodal {
            if groups.contains_key("G:motion") || has_axes || has_arc {
                return Err("Non-motion command conflicts with motion words".into());
            }
            if code == 4.0 {
                let seconds = values
                    .get(&'P')
                    .copied()
                    .ok_or("Dwell needs P seconds from 0 to 3,600")?;
                if !(0.0..=MAX_DWELL_SECONDS).contains(&seconds) {
                    return Err("Dwell needs P seconds from 0 to 3,600".into());
                }
                self.dwell_seconds += seconds;
                if self.dwell_seconds > MAX_TOTAL_DWELL_SECONDS {
                    return Err("Total dwell exceeds 36,000 seconds".into());
                }
                let dwell_power = if self.spindle == 3 { active_power } else { 0.0 };
                if dwell_power > 0.0 {
                    self.powered_dwell_seconds += seconds;
                }
                self.primitives.push(ReviewPrimitive::Dwell {
                    at: self.position,
                    seconds,
                    power: dwell_power,
                });
            } else if values.contains_key(&'P') {
                return Err("P is only supported with G4".into());
            }
        } else if values.contains_key(&'P') {
            return Err("P is only supported with G4".into());
        }
        if has_arc && !matches!(self.motion, 2 | 3) {
            return Err("Arc words require G2/G3".into());
        }

        if has_axes || has_arc {
            if self.motion != 0 && self.feed.is_none() {
                return Err("Set a known F feed before feed-controlled motion".into());
            }
            let end = [
                axis_end(
                    values.get(&'X').copied(),
                    self.position[0],
                    self.scale,
                    self.absolute,
                ),
                axis_end(
                    values.get(&'Y').copied(),
                    self.position[1],
                    self.scale,
                    self.absolute,
                ),
            ];
            // A G0 to zero still establishes an axis even if the assumed position was zero.
            if self.located != [true; 2]
                && (!self.absolute
                    || matches!(self.motion, 2 | 3)
                    || (self.motion != 0 && active_power > 0.))
            {
                return Err(UNKNOWN_START.into());
            }
            if self.absolute {
                self.located[0] |= values.contains_key(&'X');
                self.located[1] |= values.contains_key(&'Y');
            }
            let changed = end != self.position || matches!(self.motion, 2 | 3);
            if changed {
                let primitive = if matches!(self.motion, 2 | 3) {
                    let arc =
                        arc_geometry(self.position, end, values, self.scale, self.motion == 2)?;
                    for point in arc_extrema(self.position, end, arc) {
                        self.admit_point(point)?;
                        self.admit_geometry(point, false);
                    }
                    ReviewPrimitive::Arc {
                        from: self.position,
                        to: end,
                        center: arc.center,
                        clockwise: arc.clockwise,
                        sweep: arc.sweep,
                        feed_mm_min: self.feed.expect("feed checked"),
                        power: active_power,
                    }
                } else {
                    for point in [self.position, end] {
                        self.admit_point(point)?;
                    }
                    if self.moves == 0 && self.motion == 0 {
                        self.admit_geometry(end, false);
                    } else {
                        self.admit_geometry(self.position, false);
                        self.admit_geometry(end, false);
                    }
                    ReviewPrimitive::Line {
                        from: self.position,
                        to: end,
                        rapid: self.motion == 0,
                        feed_mm_min: if self.motion == 0 { None } else { self.feed },
                        power: if self.motion == 0 { 0.0 } else { active_power },
                    }
                };
                self.moves += 1;
                if self.motion != 0 {
                    self.cutting_moves += 1;
                    self.feeds.push(self.feed.expect("feed checked"));
                }
                self.primitives.push(primitive);
            }
            self.position = end;
        }
        if groups.contains_key("M:end") {
            if has_axes || has_arc || nonmodal == Some(4.0) {
                return Err("Program end must not share a motion or dwell block".into());
            }
            self.ended = true;
        }
        Ok(())
    }

    fn admit_point(&mut self, point: [f64; 2]) -> Result<(), String> {
        if point
            .iter()
            .any(|v| !v.is_finite() || v.abs() > MAX_ABS_COORDINATE_MM)
        {
            return Err("Motion exceeds supported ±10,000 mm coordinates".into());
        }
        if self.profile.declared_bounds
            && (point[0] < -1e-9
                || point[1] < -1e-9
                || point[0] > self.profile.workspace_mm[0] + 1e-9
                || point[1] > self.profile.workspace_mm[1] + 1e-9)
        {
            return Err("Motion exceeds the device workspace".into());
        }
        extend_bounds(&mut self.motion_bounds, point);
        Ok(())
    }

    fn admit_geometry(&mut self, point: [f64; 2], exclude: bool) {
        if exclude {
            return;
        }
        if let Some(bounds) = &mut self.geometry_bounds {
            extend_bounds(bounds, point);
        } else {
            self.geometry_bounds = Some([point[0], point[1], point[0], point[1]]);
        }
    }

    fn finish(
        self,
        blocks: Vec<Block>,
        source_sha256: String,
        profile: &ImportProfile,
    ) -> Result<ReviewedGcode, String> {
        if self.air_on {
            return Err("Switch Air Assist off with M9 before program end".into());
        }
        if self.cutting_moves == 0 {
            return Err("File needs actual feed-controlled machining motion".into());
        }
        let geometry_bounds = self
            .geometry_bounds
            .ok_or("File contains no processing geometry")?;
        if !profile.declared_bounds
            && (geometry_bounds[2] - geometry_bounds[0] > profile.workspace_mm[0] + 1e-9
                || geometry_bounds[3] - geometry_bounds[1] > profile.workspace_mm[1] + 1e-9)
        {
            return Err("Processing geometry exceeds nominal device dimensions".into());
        }
        let accepted_source = blocks
            .iter()
            .map(|block| block.canonical.as_str())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let mut bytes = Vec::with_capacity(PREAMBLE.len() + FOOTER.len() + accepted_source.len());
        bytes.extend_from_slice(PREAMBLE);
        bytes.extend_from_slice(accepted_source.as_bytes());
        bytes.extend_from_slice(FOOTER);
        validate_serial_stream(&bytes, &AtomicBool::new(false))?;
        let program_sha256 = format!("{:x}", Sha256::digest(&bytes));
        let mut feeds = self.feeds;
        feeds.sort_by(f64::total_cmp);
        Ok(ReviewedGcode {
            source_sha256,
            program_sha256,
            profile_fingerprint: profile.fingerprint()?,
            bytes: Arc::new(bytes),
            accepted_source: Arc::new(accepted_source),
            insertions_summary: "Added M5/S0; selected G21/G17/G90/G94/G54/G40/G49; cleared G92 before the accepted source; appended M5/S0 and restored those modes.",
            primitives: self.primitives,
            motion_bounds: self.motion_bounds,
            geometry_bounds,
            feed_range_mm_min: [feeds[0], *feeds.last().expect("cutting feed")],
            max_power: self.max_power,
            power_modes: self.power_modes,
            dwell_seconds: self.dwell_seconds,
            powered_dwell_seconds: self.powered_dwell_seconds,
            moves: self.moves,
        })
    }
}

fn lex(
    data: &[u8],
    cancel: &AtomicBool,
    progress: &mut impl FnMut(usize, usize),
) -> Result<Vec<Block>, String> {
    if data.is_empty() || data.len() > MAX_SOURCE_BYTES {
        return Err("Choose a nonempty G-code file no larger than 16 MiB".into());
    }
    if data
        .iter()
        .any(|byte| *byte < 32 && !matches!(*byte, b'\r' | b'\n' | b'\t'))
    {
        return Err("G-code contains a protocol control character".into());
    }
    let source = std::str::from_utf8(data)
        .map_err(|_| "G-code must be UTF-8 text with ASCII command words")?;
    if source.bytes().filter(|byte| *byte == b'\n').count() > MAX_SOURCE_LINES
        || source.bytes().filter(|byte| *byte == b'\r').count() > MAX_SOURCE_LINES
    {
        return Err("G-code exceeds the supported line count".into());
    }
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut blocks = vec![];
    let prefix_bytes = data.len().saturating_sub(source.len());
    let mut start = 0;
    let mut line_index = 0usize;
    let source_bytes = source.as_bytes();
    let mut cursor = 0;
    while cursor <= source_bytes.len() {
        let at_end = cursor == source_bytes.len();
        let at_break = !at_end && matches!(source_bytes[cursor], b'\n' | b'\r');
        if !at_end && !at_break {
            cursor += 1;
            continue;
        }
        if line_index.is_multiple_of(1_024) {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            progress(prefix_bytes + cursor, data.len());
        }
        if line_index >= MAX_SOURCE_LINES {
            return Err("G-code exceeds the supported line count".into());
        }
        let line = &source[start..cursor];
        if let Some(block) = lex_line(line_index + 1, line)? {
            blocks.push(block);
            if blocks.len() > MAX_COMMANDS {
                return Err("G-code exceeds 100,000 commands".into());
            }
        }
        line_index += 1;
        if at_end {
            break;
        }
        cursor += 1;
        if source_bytes[cursor - 1] == b'\r'
            && cursor < source_bytes.len()
            && source_bytes[cursor] == b'\n'
        {
            cursor += 1;
        }
        start = cursor;
        if cursor == source_bytes.len() {
            break;
        }
    }
    if blocks.is_empty() {
        return Err("G-code contains no commands".into());
    }
    Ok(blocks)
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

fn arc_extrema(start: [f64; 2], end: [f64; 2], arc: ArcGeometry) -> Vec<[f64; 2]> {
    let mut points = vec![start, end];
    for angle in [
        0.0,
        std::f64::consts::FRAC_PI_2,
        std::f64::consts::PI,
        3.0 * std::f64::consts::FRAC_PI_2,
    ] {
        let delta = if arc.clockwise {
            (arc.start_angle - angle).rem_euclid(std::f64::consts::TAU)
        } else {
            (angle - arc.start_angle).rem_euclid(std::f64::consts::TAU)
        };
        if delta <= arc.sweep + 1e-12 {
            points.push([
                arc.center[0] + arc.radius * angle.cos(),
                arc.center[1] + arc.radius * angle.sin(),
            ]);
        }
    }
    points
}

fn axis_end(word: Option<f64>, current: f64, scale: f64, absolute: bool) -> f64 {
    if absolute {
        word.map_or(current, |value| value * scale)
    } else {
        current + word.unwrap_or(0.0) * scale
    }
}
fn contains_code(codes: &[f64], expected: f64) -> bool {
    codes.iter().any(|code| (*code - expected).abs() <= 1e-12)
}
fn push_unique(values: &mut Vec<PowerMode>, value: PowerMode) {
    if !values.contains(&value) {
        values.push(value);
        values.sort_by_key(|mode| match mode {
            PowerMode::DynamicM4 => 0,
            PowerMode::StaticM3 => 1,
        });
    }
}
fn extend_bounds(bounds: &mut [f64; 4], point: [f64; 2]) {
    bounds[0] = bounds[0].min(point[0]);
    bounds[1] = bounds[1].min(point[1]);
    bounds[2] = bounds[2].max(point[0]);
    bounds[3] = bounds[3].max(point[1]);
}
fn bounds_are_finite(bounds: [f64; 4]) -> bool {
    bounds.iter().all(|v| v.is_finite()) && bounds[0] <= bounds[2] && bounds[1] <= bounds[3]
}
fn validate_serial_stream(bytes: &[u8], cancel: &AtomicBool) -> Result<(), String> {
    if bytes.is_empty() || !bytes.ends_with(b"\n") {
        return Err("Reviewed G-code must be nonempty and newline terminated".into());
    }
    for (index, line) in bytes.split_inclusive(|byte| *byte == b'\n').enumerate() {
        if index.is_multiple_of(4_096) && cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        if line.len() > MAX_SERIAL_LINE_BYTES
            || line.len() < 2
            || !line[..line.len() - 1]
                .iter()
                .all(|byte| byte.is_ascii_graphic() || *byte == b' ')
        {
            return Err("Reviewed G-code contains an invalid serial line".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality870_arc_rejects_ambiguous_near_zero_sweep_and_radius_circle() {
        for program in [
            "G0X20Y10\nG3X20Y10.000001I-10F500\n",
            "G0X76.2Y10\nG20G2X3R1F20\n",
        ] {
            assert!(review(program.as_bytes()).is_err());
        }
        assert!(review(b"G0X20Y10\nG3X20Y10.001I-10F500\n").is_ok());
    }

    #[test]
    fn audit_nonfinite_and_extreme_coordinates_fail_review() {
        for value in [
            "NaN",
            "inf",
            "-inf",
            "1e309",
            "-1e309",
            "1000000000000000000000000000000",
        ] {
            let source = format!("G21 G90\nG1 X{value} Y1 F100\n");
            assert!(review(source.as_bytes()).is_err(), "accepted {value}");
        }
    }

    #[test]
    fn audit_gcode_line_endings_and_comments_preserve_reviewed_geometry() {
        let baseline = review(b"G21 G90\nG0 X10 Y10\nG1 X20 Y20 F400\nM5\n").unwrap();
        for ending in ["\n", "\r\n"] {
            let source = [
                "G21 G90 ; units",
                "G0 X10 Y10 (locate)",
                "G1 X20 Y20 F400 ; cut",
                "M5",
                "",
            ]
            .join(ending);
            let result = review(source.as_bytes()).unwrap();
            assert_eq!(result.geometry_bounds, baseline.geometry_bounds);
            assert_eq!(result.feed_range_mm_min, baseline.feed_range_mm_min);
            assert_eq!(result.max_power, baseline.max_power);
            result
                .validate_integrity(&profile(), &AtomicBool::new(false))
                .unwrap();
        }
    }

    #[test]
    fn air792_native_import_must_be_matched_standalone_and_balanced() {
        let mut device = profile();
        let data = b"M8\nG1 X12 F500\nM9\n";
        assert!(review(data).is_err());
        device.air = crate::machine::automation::Air::M8;
        let check = |bytes: &[u8]| review_bytes(bytes, &device, &AtomicBool::new(false), |_, _| {});
        assert!(check(data).is_ok());
        for bytes in [
            b"M7\nG1 X12 F500\nM9\n".as_slice(),
            b"M8 G1 X12 F500\nM9\n",
            b"M8\nG1 X12 F500\n",
            b"M8\nM8\nG1 X12 F500\nM9\n",
        ] {
            assert!(check(bytes).is_err());
        }
    }

    #[test]
    fn quality870_rejects_powered_start_without_absolute_xy() {
        for g in ["", "G0X5\n", "G91G0X1Y1\nG90\n"] {
            let s = format!(
                "(Captured G54 start; explicit finalized travel)\n{g}M4 S0\nG1 X20 Y30 F600 S200\n"
            );
            assert!(review(s.as_bytes()).is_err());
        }
        assert!(review(b"G0 X0 Y0\nM4 S0\nG1 X20 Y30 F600 S200\n").is_ok());
    }

    #[test]
    fn quality870_orientation_keeps_native_bytes_arcs_dwell_and_unit_modes() {
        use crate::machine::OriginCorner;
        let source = b"G20 G90\nG0X1Y1\nG21\nM3S50\nG4P0.05\nG91\nG3X10Y10I0J10F300\nM5\n";
        let baseline = review(source).unwrap();
        for origin in OriginCorner::ALL {
            let p = ImportProfile {
                origin,
                ..profile()
            };
            let r = review_bytes(source, &p, &AtomicBool::new(false), |_, _| {}).unwrap();
            assert_eq!(r.bytes, baseline.bytes);
            let map = |v| origin.map_point(v, p.workspace_mm);
            assert!(
                matches!(r.primitives[1],ReviewPrimitive::Dwell{at,..} if at==map([25.4,25.4]))
            );
            let ReviewPrimitive::Arc {
                from,
                to,
                center,
                clockwise,
                ..
            } = r.primitives[2]
            else {
                panic!("arc expected")
            };
            assert_eq!(from, map([25.4, 25.4]));
            assert_eq!(to, map([35.4, 35.4]));
            assert_eq!(center, map([25.4, 35.4]));
            assert_eq!(
                clockwise,
                matches!(origin, OriginCorner::LowerRight | OriginCorner::UpperLeft)
            );
            for [x, y] in [from, to] {
                let [l, b, r, t] = r.geometry_bounds;
                assert!(x >= l - 1e-8 && y >= b - 1e-8 && x <= r + 1e-8 && y <= t + 1e-8);
            }
        }
        assert!(review(b"M3S30\nG4P1\nG0X1Y2\nG1X2F500\n")
            .unwrap_err()
            .contains(UNKNOWN_START));
    }

    #[test]
    fn quality870_relative_motion_and_arcs_need_a_known_start_even_at_zero_power() {
        for program in [
            "G20G91\nG1X1F10\n",
            "G90G0Y2\nG91G0X1\nG90G1X1F600\n",
            "G2X10Y0I5J0F500\n",
            "M3S100\nG0X1Y2S0\nG1X3F500\n",
        ] {
            assert!(
                review(program.as_bytes())
                    .unwrap_err()
                    .contains(UNKNOWN_START),
                "{program}"
            );
        }
        let limit = review(b"G0X90Y50\nG20G91\nG1X1F10\n").unwrap_err();
        assert!(limit.contains("workspace"));
    }

    fn profile() -> ImportProfile {
        ImportProfile {
            air: Default::default(),
            workspace_mm: [100.0, 100.0],
            s_max: 1_000,
            declared_bounds: true,
            assumes_g54_page_origin: true,
            origin: Default::default(),
        }
    }
    fn review(source: &[u8]) -> Result<ReviewedGcode, String> {
        review_bytes(source, &profile(), &AtomicBool::new(false), |_, _| {})
    }

    #[test]
    fn compact_comments_modal_power_and_generated_program_identity() {
        let source = b"N10 G0X10Y10 ; locate\r\nM4S200\nG1X20F400\nY20\nM5\nM2\n";
        let program = review(source).unwrap();
        assert_eq!(program.geometry_bounds, [10.0, 10.0, 20.0, 20.0]);
        assert_eq!(program.feed_range_mm_min, [400.0, 400.0]);
        assert_eq!(program.max_power, 200.0);
        assert_eq!(program.power_modes, vec![PowerMode::DynamicM4]);
        assert!(!program.accepted_source.contains("N10"));
        assert!(String::from_utf8_lossy(&program.bytes).starts_with("M5\nS0\nG21"));
        program
            .validate_integrity(&profile(), &AtomicBool::new(false))
            .unwrap();
    }

    #[test]
    fn relative_inches_and_arc_extrema_are_analytic() {
        let inches = review(b"G0X0Y0\nG20G91\nG1X1F10\nG21\nY1\n").unwrap();
        assert_eq!(inches.motion_bounds, [0.0, 0.0, 25.4, 1.0]);
        assert_eq!(inches.feed_range_mm_min, [254.0, 254.0]);
        let circle = review(b"G0X20Y10\nG3I-10J0F300\n").unwrap();
        for (actual, expected) in circle
            .geometry_bounds
            .into_iter()
            .zip([0.0, 0.0, 20.0, 20.0])
        {
            assert!((actual - expected).abs() < 1e-9);
        }
        assert!(matches!(circle.primitives[1], ReviewPrimitive::Arc { .. }));
    }

    #[test]
    fn radius_arcs_dwell_and_manual_positioning_are_reviewed() {
        let minor = review(b"G0X20Y20\nM3S100\nG4P2\nG2X30Y20R10F300\n").unwrap();
        let major = review(b"G0X20Y20\nG2X30Y20R-10F300\n").unwrap();
        assert!(minor.geometry_bounds[3] < major.geometry_bounds[3]);
        assert_eq!(minor.dwell_seconds, 2.0);
        assert_eq!(minor.powered_dwell_seconds, 2.0);
        let manual = ImportProfile {
            declared_bounds: false,
            ..profile()
        };
        let reviewed = review_bytes(
            b"G0X-20Y-20\nG1X-10F300\n",
            &manual,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .unwrap();
        assert_eq!(reviewed.geometry_bounds, [-20.0, -20.0, -10.0, -20.0]);
    }

    #[test]
    fn unsupported_or_ambiguous_semantics_publish_nothing() {
        for source in [
            b"G10L2P1X0".as_slice(),
            b"G92X0",
            b"G53G0X0",
            b"G55",
            b"G93",
            b"M8",
            b"M0",
            b"G1X1",
            b"G1X1X2F100",
            b"G1X1F100\nM2\nG1X2",
            b"M3S100",
        ] {
            assert!(
                review(source).is_err(),
                "accepted {}",
                String::from_utf8_lossy(source)
            );
        }

        for source in [
            b"$H".as_slice(),
            b"?",
            b"G1X[2]F100",
            b"G1X1e3F100",
            b"G1X1*17F100",
            b"G1Z1F100",
        ] {
            assert!(
                review(source).is_err(),
                "accepted lexical or unsupported-axis input {}",
                String::from_utf8_lossy(source)
            );
        }
    }

    #[test]
    fn analytic_arc_extrema_are_checked_against_the_workspace() {
        let error = review(b"G0X90Y50\nG2X90Y50I20J0F300\n").unwrap_err();
        assert!(error.contains("workspace"), "{error}");

        let inside = review(b"G0X80Y50\nG2X80Y50I-20J0F300\n").unwrap();
        assert_eq!(inside.geometry_bounds, [40.0, 30.0, 80.0, 70.0]);
    }

    #[test]
    fn cancellation_limits_profile_change_and_digest_changes_are_rejected() {
        assert_eq!(
            review_bytes(b"G1X1F100\n", &profile(), &AtomicBool::new(true), |_, _| {}).unwrap_err(),
            "Cancelled"
        );
        assert!(review(&[b'X'; 128]).is_err());
        let mut program = review(b"G1X1F100\n").unwrap();
        Arc::make_mut(&mut program.bytes)[0] = b'G';
        assert!(program
            .validate_integrity(&profile(), &AtomicBool::new(false))
            .unwrap_err()
            .contains("digest"));
        let changed = ImportProfile {
            workspace_mm: [200.0, 100.0],
            ..profile()
        };
        assert!(review(b"G1X1F100\n")
            .unwrap()
            .validate_integrity(&changed, &AtomicBool::new(false))
            .is_err());
    }

    #[test]
    fn progress_is_monotonic_and_crlf_errors_keep_physical_line_numbers() {
        let mut updates = Vec::new();
        let source = b"G0X1Y1\r\nG1X2F100\r\nY2\r\n";
        review_bytes(
            source,
            &profile(),
            &AtomicBool::new(false),
            |done, total| {
                assert!(done <= total);
                updates.push(done);
            },
        )
        .unwrap();
        assert!(updates.windows(2).all(|pair| pair[0] <= pair[1]));
        assert_eq!(updates.last().copied(), Some(source.len()));

        let error = review(b"G21\r\nM3S1001\r\nG1X1F100\r\n").unwrap_err();
        assert!(error.starts_with("Line 2:"), "{error}");
    }
}
