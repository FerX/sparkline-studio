//! Strict admission for immutable laser-off direct Frame programs.

use super::{
    frame::{FRAME_MANUAL_LIMIT_UM, MAX_FRAME_PERIMETER_POINTS},
    CoordinateMode, ExecutionSnapshot, FrameProposal, MachineProfile, ProgramCursor,
};
use std::sync::atomic::{AtomicBool, Ordering};

const MARKER: &[u8] = b"(SparkLine reviewed direct frame v1)\n";
const MODAL: &[u8] = b"G21 G17 G90 G94 G54 G40 G49 G92.1\n";

#[derive(Clone, Debug)]
pub struct DirectFrame {
    snapshot: ExecutionSnapshot,
    entry_um: [i32; 2],
    start_um: [i32; 2],
    route_bounds_um: [i32; 4],
    approach_lines: usize,
}

impl DirectFrame {
    pub fn admit(proposal: &FrameProposal, cancel: &AtomicBool) -> Result<Self, String> {
        if proposal.source_plan_id != proposal.snapshot.plan_id {
            return Err("Direct Frame source identity does not match its snapshot".into());
        }
        if proposal.snapshot.program_sha256 != proposal.snapshot.program.metadata().sha256 {
            return Err("Direct Frame snapshot digest identity is inconsistent".into());
        }
        if proposal.perimeter_um.len() < 2 {
            return Err("Direct Frame perimeter is collapsed".into());
        }
        if proposal.perimeter_um.len() > MAX_FRAME_PERIMETER_POINTS {
            return Err(format!(
                "Direct Frame perimeter exceeds the {MAX_FRAME_PERIMETER_POINTS}-point limit"
            ));
        }
        let entry_index = nearest(&proposal.perimeter_um, proposal.start_um, cancel)?;
        let entry_um = proposal.perimeter_um[entry_index];
        let frame = Self {
            snapshot: proposal.snapshot.clone(),
            entry_um,
            start_um: proposal.start_um,
            route_bounds_um: [0; 4],
            // marker, M5, S0, modal and the approach movement
            approach_lines: 5,
        };
        let summary = frame.validate(&proposal.perimeter_um, cancel)?;
        let frame = Self {
            route_bounds_um: summary.bounds,
            ..frame
        };
        Ok(frame)
    }

    pub fn plan_id(&self) -> &str {
        &self.snapshot.plan_id
    }

    pub(crate) fn entry_um(&self) -> [i32; 2] {
        self.entry_um
    }

    pub(crate) fn start_um(&self) -> [i32; 2] {
        self.start_um
    }

    pub(crate) fn approach_lines(&self) -> usize {
        self.approach_lines
    }

    pub(crate) fn total_lines(&self) -> Result<usize, String> {
        usize::try_from(self.snapshot.program.metadata().line_count)
            .map_err(|_| "Direct Frame has too many lines".into())
    }

    pub(crate) fn byte_len(&self) -> u64 {
        self.snapshot.program.metadata().byte_len
    }

    pub(crate) fn cursor(&self, cancel: &AtomicBool) -> Result<ProgramCursor, String> {
        // Opening a cursor fully re-verifies private spool identity and bytes.
        self.snapshot.program.cursor(cancel)
    }

    pub(crate) fn recheck(&self, cancel: &AtomicBool) -> Result<(), String> {
        let expected = expected_route_from_snapshot(self, cancel)?;
        if expected.entry != self.entry_um
            || expected.start != self.start_um
            || expected.bounds != self.route_bounds_um
        {
            return Err("Direct Frame route metadata changed before execution".into());
        }
        Ok(())
    }

    pub(crate) fn validate_profile(&self, profile: &MachineProfile) -> Result<(), String> {
        profile.validate()?;
        let [min_x, min_y, max_x, max_y] = self.route_bounds_um;
        match profile.coordinate_mode {
            CoordinateMode::DeclaredBounds => {
                let limit_x = profile.workspace_mm[0] * 1_000.0;
                let limit_y = profile.workspace_mm[1] * 1_000.0;
                if min_x < 0
                    || min_y < 0
                    || f64::from(max_x) > limit_x
                    || f64::from(max_y) > limit_y
                {
                    return Err("Direct Frame would leave the declared machine workspace".into());
                }
            }
            CoordinateMode::ManualPositioning => {
                if [min_x, min_y, max_x, max_y]
                    .into_iter()
                    .any(|value| i64::from(value).abs() > i64::from(FRAME_MANUAL_LIMIT_UM))
                {
                    return Err("Direct Frame exceeds the manual coordinate limit".into());
                }
            }
        }
        Ok(())
    }

    fn validate(
        &self,
        perimeter: &[[i32; 2]],
        cancel: &AtomicBool,
    ) -> Result<RouteSummary, String> {
        validate_program(self, Some(perimeter), cancel)
    }
}

struct RouteSummary {
    entry: [i32; 2],
    start: [i32; 2],
    bounds: [i32; 4],
}

fn expected_route_from_snapshot(
    frame: &DirectFrame,
    cancel: &AtomicBool,
) -> Result<RouteSummary, String> {
    validate_program(frame, None, cancel)
}

fn validate_program(
    frame: &DirectFrame,
    expected: Option<&[[i32; 2]]>,
    cancel: &AtomicBool,
) -> Result<RouteSummary, String> {
    let mut cursor = frame.snapshot.program.cursor(cancel)?;
    expect_line(&mut cursor, MARKER, cancel)?;
    expect_line(&mut cursor, b"M5\n", cancel)?;
    expect_line(&mut cursor, b"S0\n", cancel)?;
    expect_line(&mut cursor, MODAL, cancel)?;

    let movement_count = expected.map_or_else(
        || {
            frame.total_lines().and_then(|lines| {
                lines
                    .checked_sub(6)
                    .ok_or("Direct Frame is incomplete".into())
            })
        },
        |perimeter| {
            perimeter
                .len()
                .checked_add(1)
                .and_then(|count| count.checked_add(usize::from(frame.start_um != frame.entry_um)))
                .ok_or("Direct Frame route length overflow".into())
        },
    )?;
    if movement_count < 3 {
        return Err("Direct Frame requires a closed perimeter".into());
    }
    let mut feed = None;
    let mut entry = None;
    let mut last = None;
    let mut bounds = None;
    let expected_first = if let Some(perimeter) = expected {
        Some(nearest(perimeter, frame.start_um, cancel)?)
    } else {
        None
    };
    if let Some(perimeter) = expected {
        let expected_lines = movement_count
            .checked_add(6)
            .ok_or("Direct Frame line count overflow")?;
        if frame.total_lines()? != expected_lines {
            return Err("Direct Frame line count does not match the reviewed route".into());
        }
        if perimeter.len() > MAX_FRAME_PERIMETER_POINTS {
            return Err("Direct Frame perimeter exceeds the supported point limit".into());
        }
    }
    for index in 0..movement_count {
        checkpoint(cancel)?;
        let line = cursor
            .next_line(cancel)?
            .ok_or("Direct Frame ended before its route was complete")?;
        let (point, parsed_feed) = parse_move(&line)?;
        if let (Some(perimeter), Some(first)) = (expected, expected_first) {
            let expected_point = if index <= perimeter.len() {
                perimeter[(first + index) % perimeter.len()]
            } else {
                frame.start_um
            };
            if point != expected_point {
                return Err("Direct Frame route does not match the reviewed perimeter".into());
            }
        }
        extend_bounds(&mut bounds, point);
        if feed.is_some_and(|value| value != parsed_feed) {
            return Err("Direct Frame movement speed is inconsistent".into());
        }
        feed = Some(parsed_feed);
        entry.get_or_insert(point);
        last = Some(point);
    }
    expect_line(&mut cursor, b"M5\n", cancel)?;
    expect_line(&mut cursor, b"S0\n", cancel)?;
    if cursor.next_line(cancel)?.is_some() {
        return Err("Direct Frame contains trailing commands".into());
    }
    let entry = entry.ok_or("Direct Frame has no entry movement")?;
    let start = last.ok_or("Direct Frame has no return movement")?;
    if expected.is_none() && (entry != frame.entry_um || start != frame.start_um) {
        return Err("Direct Frame route metadata changed before execution".into());
    }
    Ok(RouteSummary {
        entry,
        start,
        bounds: bounds.ok_or("Direct Frame has no route bounds")?,
    })
}

fn expect_line(
    cursor: &mut ProgramCursor,
    expected: &[u8],
    cancel: &AtomicBool,
) -> Result<(), String> {
    match cursor.next_line(cancel)? {
        Some(line) if line == expected => Ok(()),
        _ => Err("Invalid direct Frame format".into()),
    }
}

fn parse_move(line: &[u8]) -> Result<([i32; 2], u64), String> {
    let text = std::str::from_utf8(line).map_err(|_| "Direct Frame movement is not ASCII")?;
    let text = text
        .strip_suffix('\n')
        .ok_or("Direct Frame movement is not newline terminated")?;
    let words = text.split(' ').collect::<Vec<_>>();
    if words.len() != 5 || words[0] != "G1" || words[4] != "S0" {
        return Err("Direct Frame permits only canonical laser-off G1 movements".into());
    }
    let x = parse_fixed_um(words[1], 'X')?;
    let y = parse_fixed_um(words[2], 'Y')?;
    let feed = parse_fixed_positive(words[3], 'F')?;
    let canonical = format!(
        "G1 {} {} {} S0",
        format_fixed_signed('X', x),
        format_fixed_signed('Y', y),
        format_fixed_unsigned('F', feed)
    );
    if text != canonical {
        return Err("Direct Frame movement is not in canonical format".into());
    }
    Ok(([x, y], feed))
}

fn format_fixed_signed(prefix: char, value: i32) -> String {
    let value = i64::from(value);
    let sign = if value < 0 { "-" } else { "" };
    let magnitude = value.abs();
    format!(
        "{prefix}{sign}{}.{:03}",
        magnitude / 1_000,
        magnitude % 1_000
    )
}

fn format_fixed_unsigned(prefix: char, value: u64) -> String {
    format!("{prefix}{}.{:03}", value / 1_000, value % 1_000)
}

fn parse_fixed_um(word: &str, prefix: char) -> Result<i32, String> {
    let value = word
        .strip_prefix(prefix)
        .ok_or("Direct Frame coordinate is missing")?;
    let negative = value.starts_with('-');
    let digits = value.strip_prefix('-').unwrap_or(value);
    let (whole, fraction) = digits
        .split_once('.')
        .ok_or("Direct Frame values require three decimals")?;
    if whole.is_empty()
        || fraction.len() != 3
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err("Direct Frame values require canonical three-decimal notation".into());
    }
    let whole: i64 = whole
        .parse()
        .map_err(|_| "Direct Frame coordinate is outside the supported range")?;
    let fraction: i64 = fraction.parse().unwrap();
    let magnitude = whole
        .checked_mul(1_000)
        .and_then(|value| value.checked_add(fraction))
        .ok_or("Direct Frame coordinate is outside the supported range")?;
    let signed_value = if negative { -magnitude } else { magnitude };
    i32::try_from(signed_value)
        .map_err(|_| "Direct Frame coordinate is outside the supported range".into())
}

fn parse_fixed_positive(word: &str, prefix: char) -> Result<u64, String> {
    let digits = word
        .strip_prefix(prefix)
        .ok_or("Direct Frame speed is missing")?;
    let (whole, fraction) = digits
        .split_once('.')
        .ok_or("Direct Frame values require three decimals")?;
    if whole.is_empty()
        || fraction.len() != 3
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err("Direct Frame values require canonical three-decimal notation".into());
    }
    let whole: u64 = whole
        .parse()
        .map_err(|_| "Direct Frame speed is outside the supported range")?;
    let fraction: u64 = fraction.parse().unwrap();
    let value = whole
        .checked_mul(1_000)
        .and_then(|value| value.checked_add(fraction))
        .ok_or("Direct Frame speed is outside the supported range")?;
    if !(1_000..=10_000_000).contains(&value) {
        return Err("Direct Frame speed must be between 1 and 10000 mm/min".into());
    }
    Ok(value)
}

fn nearest(perimeter: &[[i32; 2]], start: [i32; 2], cancel: &AtomicBool) -> Result<usize, String> {
    checkpoint(cancel)?;
    let mut best = None;
    for (index, point) in perimeter.iter().copied().enumerate() {
        if index % 256 == 0 {
            checkpoint(cancel)?;
        }
        let dx = i128::from(point[0]) - i128::from(start[0]);
        let dy = i128::from(point[1]) - i128::from(start[1]);
        let key = (dx * dx + dy * dy, index);
        if best.is_none_or(|(_, best_key)| key < best_key) {
            best = Some((index, key));
        }
    }
    best.map(|(index, _)| index)
        .ok_or("Direct Frame perimeter is empty".into())
}

fn extend_bounds(bounds: &mut Option<[i32; 4]>, point: [i32; 2]) {
    *bounds = Some(match *bounds {
        None => [point[0], point[1], point[0], point[1]],
        Some([min_x, min_y, max_x, max_y]) => [
            min_x.min(point[0]),
            min_y.min(point[1]),
            max_x.max(point[0]),
            max_y.max(point[1]),
        ],
    });
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Direct Frame admission cancelled".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{
        ExecutionSnapshot, FrameProposal, HomingAssumption, MachineProfile, OriginCorner,
    };
    use std::sync::Arc;

    fn proposal(bytes: &[u8]) -> FrameProposal {
        let plan_id = "a".repeat(64);
        FrameProposal {
            source_plan_id: plan_id.clone(),
            source_bounds_um: [10_000, 10_000, 20_000, 20_000],
            anchor_target_um: [10_000, 10_000],
            translation_um: [0, 0],
            start_um: [0, 0],
            perimeter_um: vec![
                [10_000, 10_000],
                [20_000, 10_000],
                [20_000, 20_000],
                [10_000, 20_000],
            ],
            snapshot: ExecutionSnapshot::new(plan_id, Arc::new(bytes.to_vec())).unwrap(),
        }
    }

    fn canonical() -> Vec<u8> {
        b"(SparkLine reviewed direct frame v1)\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nG1 X10.000 Y10.000 F1000.000 S0\nG1 X20.000 Y10.000 F1000.000 S0\nG1 X20.000 Y20.000 F1000.000 S0\nG1 X10.000 Y20.000 F1000.000 S0\nG1 X10.000 Y10.000 F1000.000 S0\nG1 X0.000 Y0.000 F1000.000 S0\nM5\nS0\n".to_vec()
    }

    fn profile(mode: CoordinateMode, workspace_mm: [f64; 2]) -> MachineProfile {
        MachineProfile {
            id: "test".into(),
            name: "Test".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115_200,
            workspace_mm,
            s_max: 1_000,
            version_prefix: "1.1h".into(),
            coordinate_mode: mode,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        }
    }

    #[test]
    fn admits_exact_s0_route_and_rechecks_without_snapshot_escape() {
        let frame = DirectFrame::admit(&proposal(&canonical()), &AtomicBool::new(false)).unwrap();
        assert_eq!(frame.plan_id(), "a".repeat(64));
        assert_eq!(frame.entry_um(), [10_000, 10_000]);
        assert_eq!(frame.approach_lines(), 5);
        frame.recheck(&AtomicBool::new(false)).unwrap();
    }

    #[test]
    fn rejects_power_spoof_route_change_and_cancellation() {
        let powered = canonical()
            .windows(2)
            .position(|pair| pair == b"S0")
            .map(|_| canonical())
            .unwrap();
        let mut powered = powered;
        let index = powered
            .windows(3)
            .position(|window| window == b"S0\n")
            .unwrap();
        powered[index + 1] = b'1';
        assert!(DirectFrame::admit(&proposal(&powered), &AtomicBool::new(false)).is_err());

        let mut changed = canonical();
        let index = changed
            .windows(6)
            .position(|window| window == b"20.000")
            .unwrap();
        changed[index] = b'3';
        assert!(DirectFrame::admit(&proposal(&changed), &AtomicBool::new(false)).is_err());

        assert!(DirectFrame::admit(&proposal(&canonical()), &AtomicBool::new(true)).is_err());
    }

    #[test]
    fn rejects_forged_digest_and_oversized_perimeter_before_route_copy() {
        let mut forged = proposal(&canonical());
        forged.snapshot.program_sha256 = "0".repeat(64);
        assert!(DirectFrame::admit(&forged, &AtomicBool::new(false)).is_err());

        let mut oversized = proposal(&canonical());
        oversized.perimeter_um = vec![[0, 0]; MAX_FRAME_PERIMETER_POINTS + 1];
        let error = DirectFrame::admit(&oversized, &AtomicBool::new(false)).unwrap_err();
        assert!(error.contains("point limit"));
    }

    #[test]
    fn active_profile_rejects_forged_bounds_but_manual_mode_allows_negative_route() {
        let frame = DirectFrame::admit(&proposal(&canonical()), &AtomicBool::new(false)).unwrap();
        assert!(frame
            .validate_profile(&profile(CoordinateMode::DeclaredBounds, [15.0, 15.0]))
            .is_err());
        frame
            .validate_profile(&profile(CoordinateMode::DeclaredBounds, [25.0, 25.0]))
            .unwrap();

        let plan_id = "b".repeat(64);
        let bytes = Arc::new(b"(SparkLine reviewed direct frame v1)\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nG1 X-20.000 Y-20.000 F1000.000 S0\nG1 X-10.000 Y-20.000 F1000.000 S0\nG1 X-10.000 Y-10.000 F1000.000 S0\nG1 X-20.000 Y-10.000 F1000.000 S0\nG1 X-20.000 Y-20.000 F1000.000 S0\nG1 X-25.000 Y-25.000 F1000.000 S0\nM5\nS0\n".to_vec());
        let negative = FrameProposal {
            source_plan_id: plan_id.clone(),
            source_bounds_um: [-20_000, -20_000, -10_000, -10_000],
            anchor_target_um: [-20_000, -20_000],
            translation_um: [0, 0],
            start_um: [-25_000, -25_000],
            perimeter_um: vec![
                [-20_000, -20_000],
                [-10_000, -20_000],
                [-10_000, -10_000],
                [-20_000, -10_000],
            ],
            snapshot: ExecutionSnapshot::new(plan_id, bytes).unwrap(),
        };
        let negative = DirectFrame::admit(&negative, &AtomicBool::new(false)).unwrap();
        negative
            .validate_profile(&profile(CoordinateMode::ManualPositioning, [1.0, 1.0]))
            .unwrap();
        assert!(negative
            .validate_profile(&profile(CoordinateMode::DeclaredBounds, [100.0, 100.0]))
            .is_err());
    }
}
