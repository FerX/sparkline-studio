//! Strict admission for immutable reviewed low-power direct Frame programs.

use super::{
    DirectFrame, ExecutionSnapshot, FrameProposal, MachineProfile, PoweredControllerProof,
    ProgramCursor,
};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

const MARKER: &[u8] = b"(SparkLine reviewed low-power direct frame v1)\n";
const MODAL: &[u8] = b"G21 G17 G90 G94 G54 G40 G49 G92.1\n";

pub struct LowPowerFrameAdmission<'a> {
    pub proposal: &'a FrameProposal,
    pub profile: &'a MachineProfile,
    pub observation: &'a PoweredControllerProof,
    pub connection_epoch: u64,
    pub power_s: u32,
}

#[derive(Clone, Debug)]
pub struct LowPowerFrame {
    snapshot: ExecutionSnapshot,
    direct: DirectFrame,
    profile: MachineProfile,
    observation: PoweredControllerProof,
    connection_epoch: u64,
    power_s: u32,
}

impl LowPowerFrame {
    pub fn admit(
        admission: LowPowerFrameAdmission<'_>,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        checkpoint(cancel)?;
        admission.profile.validate()?;
        let blockers = admission
            .observation
            .blockers(admission.profile, admission.connection_epoch);
        if !blockers.is_empty() {
            return Err(blockers
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; "));
        }
        let cap = admission.profile.s_max / 20;
        if cap == 0 || admission.power_s == 0 || admission.power_s > cap {
            return Err(format!(
                "Low-power Frame S must be between 1 and {cap} (5% of the observed maximum)"
            ));
        }

        // This admission remains the single authority for route, quantization,
        // nearest entry, workspace bounds, S0 approach and captured return.
        let direct = DirectFrame::admit(admission.proposal, cancel)?;
        direct.validate_profile(admission.profile)?;
        let bytes = build_program(&direct, admission.proposal, admission.power_s, cancel)?;
        let snapshot = ExecutionSnapshot::new_cancellable(
            admission.proposal.source_plan_id.clone(),
            Arc::new(bytes),
            cancel,
        )?;
        let frame = Self {
            snapshot,
            direct,
            profile: admission.profile.clone(),
            observation: admission.observation.clone(),
            connection_epoch: admission.connection_epoch,
            power_s: admission.power_s,
        };
        frame.recheck(cancel)?;
        Ok(frame)
    }

    pub fn plan_id(&self) -> &str {
        self.direct.plan_id()
    }

    pub fn power_s(&self) -> u32 {
        self.power_s
    }

    pub(crate) fn entry_um(&self) -> [i32; 2] {
        self.direct.entry_um()
    }

    pub(crate) fn start_um(&self) -> [i32; 2] {
        self.direct.start_um()
    }

    pub(crate) fn approach_lines(&self) -> usize {
        self.direct.approach_lines()
    }

    #[cfg(test)] // read only by the frame-plan tests
    pub(crate) fn first_powered_line(&self) -> usize {
        // marker, M5, S0, modal, approach and M4 S0 precede the first powered G1.
        6
    }

    pub(crate) fn power_arm_line(&self) -> usize {
        // Zero-based line index of M4 S0. Any partial write arms conservative reset.
        5
    }

    pub(crate) fn power_off_acknowledged_lines(&self) -> Result<usize, String> {
        let trailing = if self.start_um() == self.entry_um() {
            2 // final M5, S0
        } else {
            3 // S0 return, final M5, S0
        };
        self.total_lines()?
            .checked_sub(trailing)
            .ok_or("Low-power Frame shutdown position is invalid".into())
    }

    pub(crate) fn total_lines(&self) -> Result<usize, String> {
        usize::try_from(self.snapshot.program.metadata().line_count)
            .map_err(|_| "Low-power Frame has too many lines".into())
    }

    pub(crate) fn byte_len(&self) -> u64 {
        self.snapshot.program.metadata().byte_len
    }

    pub(crate) fn cursor(&self, cancel: &AtomicBool) -> Result<ProgramCursor, String> {
        self.snapshot.program.cursor(cancel)
    }

    pub(crate) fn recheck(&self, cancel: &AtomicBool) -> Result<(), String> {
        checkpoint(cancel)?;
        self.direct.recheck(cancel)?;
        if self.snapshot.program_sha256 != self.snapshot.program.metadata().sha256
            || self.snapshot.plan_id != self.direct.plan_id()
            || !self.snapshot.program.is_low_power_frame()
        {
            return Err("Low-power Frame snapshot identity is inconsistent".into());
        }
        validate_program(self, cancel)
    }

    pub(crate) fn recheck_environment(
        &self,
        profile: &MachineProfile,
        observation: &PoweredControllerProof,
        connection_epoch: u64,
    ) -> Result<(), String> {
        if profile != &self.profile || connection_epoch != self.connection_epoch {
            return Err("Low-power Frame profile or connection changed after review".into());
        }
        let blockers = observation.blockers(profile, connection_epoch);
        if !blockers.is_empty() {
            return Err(blockers
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; "));
        }
        if !same_observation_facts(&self.observation, observation) {
            return Err("Low-power Frame controller facts changed after review".into());
        }
        self.direct.validate_profile(profile)
    }
}

fn same_observation_facts(
    reviewed: &PoweredControllerProof,
    current: &PoweredControllerProof,
) -> bool {
    let first = &reviewed.controller;
    let second = &current.controller;
    first.connection_epoch == second.connection_epoch
        && first.banner_version == second.banner_version
        && first.build == second.build
        && first.settings == second.settings
        && first.parser == second.parser
        && first.controller_state == second.controller_state
        && reviewed.g92_offset_mm == current.g92_offset_mm
        && reviewed.startup_blocks == current.startup_blocks
}

fn build_program(
    direct: &DirectFrame,
    proposal: &FrameProposal,
    power_s: u32,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    let lines = direct_lines(direct, cancel)?;
    let perimeter_count = proposal.perimeter_um.len();
    let has_return = direct.start_um() != direct.entry_um();
    let expected_direct_lines = perimeter_count
        .checked_add(7)
        .and_then(|count| count.checked_add(usize::from(has_return)))
        .ok_or("Low-power Frame route length overflow")?;
    if lines.len() != expected_direct_lines || lines.len() < 7 {
        return Err("Low-power Frame source route is incomplete".into());
    }

    let mut output = Vec::new();
    push(&mut output, MARKER)?;
    for line in [&lines[1], &lines[2], &lines[3], &lines[4]] {
        checkpoint(cancel)?;
        push(&mut output, line)?;
    }
    push(&mut output, b"M4 S0\n")?;
    for line in &lines[5..5 + perimeter_count] {
        checkpoint(cancel)?;
        let text = std::str::from_utf8(line)
            .map_err(|_| "Low-power Frame source movement is not ASCII")?;
        let prefix = text
            .strip_suffix(" S0\n")
            .ok_or("Low-power Frame source perimeter is not laser off")?;
        let powered = format!("{prefix} S{power_s}\n");
        push(&mut output, powered.as_bytes())?;
    }
    push(&mut output, b"M5\n")?;
    push(&mut output, b"S0\n")?;
    if has_return {
        push(&mut output, &lines[5 + perimeter_count])?;
    }
    push(&mut output, b"M5\n")?;
    push(&mut output, b"S0\n")?;
    Ok(output)
}

fn direct_lines(frame: &DirectFrame, cancel: &AtomicBool) -> Result<Vec<Vec<u8>>, String> {
    let count = frame.total_lines()?;
    let mut cursor = frame.cursor(cancel)?;
    let mut lines = Vec::with_capacity(count);
    while let Some(line) = cursor.next_line(cancel)? {
        checkpoint(cancel)?;
        lines.push(line);
        if lines.len() > count {
            return Err("Direct Frame returned more lines than reviewed".into());
        }
    }
    if lines.len() != count {
        return Err("Direct Frame returned fewer lines than reviewed".into());
    }
    Ok(lines)
}

fn validate_program(frame: &LowPowerFrame, cancel: &AtomicBool) -> Result<(), String> {
    let direct = direct_lines(&frame.direct, cancel)?;
    let mut cursor = frame.snapshot.program.cursor(cancel)?;
    expect(&mut cursor, MARKER, cancel)?;
    expect(&mut cursor, b"M5\n", cancel)?;
    expect(&mut cursor, b"S0\n", cancel)?;
    expect(&mut cursor, MODAL, cancel)?;
    expect(&mut cursor, &direct[4], cancel)?;
    expect(&mut cursor, b"M4 S0\n", cancel)?;

    let has_return = frame.start_um() != frame.entry_um();
    let direct_movement_lines = frame
        .direct
        .total_lines()?
        .checked_sub(6)
        .ok_or("Low-power Frame source route is incomplete")?;
    let perimeter_count = direct_movement_lines
        .checked_sub(1 + usize::from(has_return))
        .ok_or("Low-power Frame perimeter is incomplete")?;
    if perimeter_count < 2 {
        return Err("Low-power Frame requires a closed perimeter".into());
    }
    for source in &direct[5..5 + perimeter_count] {
        checkpoint(cancel)?;
        let source = std::str::from_utf8(source)
            .map_err(|_| "Low-power Frame source movement is not ASCII")?;
        let prefix = source
            .strip_suffix(" S0\n")
            .ok_or("Low-power Frame source perimeter is not laser off")?;
        let expected = format!("{prefix} S{}\n", frame.power_s);
        expect(&mut cursor, expected.as_bytes(), cancel)?;
    }
    expect(&mut cursor, b"M5\n", cancel)?;
    expect(&mut cursor, b"S0\n", cancel)?;
    if has_return {
        expect(&mut cursor, &direct[5 + perimeter_count], cancel)?;
    }
    expect(&mut cursor, b"M5\n", cancel)?;
    expect(&mut cursor, b"S0\n", cancel)?;
    if cursor.next_line(cancel)?.is_some() {
        return Err("Low-power Frame contains trailing commands".into());
    }
    Ok(())
}

fn expect(cursor: &mut ProgramCursor, expected: &[u8], cancel: &AtomicBool) -> Result<(), String> {
    match cursor.next_line(cancel)? {
        Some(line) if line == expected => Ok(()),
        _ => Err("Invalid low-power Frame format".into()),
    }
}

fn push(output: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > super::MAX_PROGRAM_LINE_BYTES
        || output.len().checked_add(bytes.len()).is_none()
    {
        return Err("Low-power Frame program exceeds the supported size".into());
    }
    output.extend_from_slice(bytes);
    Ok(())
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Low-power Frame admission cancelled".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{
        BuildObservation, ControllerObservation, CoordinateMode, HomingAssumption,
        ObservedControllerState, OriginCorner, ParserObservation, ProgramSource,
        SettingsObservation,
    };

    fn profile() -> MachineProfile {
        MachineProfile {
            id: "virtual".into(),
            name: "Virtual".into(),
            serial_port: "virtual".into(),
            baud: 115_200,
            workspace_mm: [400.0, 400.0],
            s_max: 1_000,
            version_prefix: "1.1h".into(),
            coordinate_mode: CoordinateMode::DeclaredBounds,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        }
    }

    fn proof() -> PoweredControllerProof {
        PoweredControllerProof {
            controller: ControllerObservation {
                connection_epoch: 7,
                coordinate_basis: super::super::observation::CoordinateBasisObservation {
                    recovered_axis: None,
                    g54_mm: [0.; 3],
                    g92_mm: [0.; 3],
                    tlo_mm: 0.,
                },
                banner_version: "1.1h".into(),
                build: BuildObservation {
                    vendor_notice: None,
                    creality_build: None,
                    grblhal_xyz: false,
                    fluidnc_laser: false,
                    version: "1.1h.20190825".into(),
                    options: "V".into(),
                    planner_blocks: Some(15),
                    rx_buffer_bytes: Some(128),
                },
                settings: SettingsObservation {
                    report_inches: false,
                    homing_enabled: true,
                    spindle_max: 1_000,
                    spindle_min: 0,
                    laser_mode: true,
                    xy_steps_per_mm: Some([80., 80.]),
                },
                parser: ParserObservation {
                    modes: ["G54", "G17", "G21", "G90", "G94", "M5", "S0"]
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                },
                controller_state: ObservedControllerState::Idle,
                completed_at_ms: 10,
                cv50_g54_status: None,
                double_crlf: false,
            },
            g92_offset_mm: [0.0; 3],
            startup_blocks: [String::new(), String::new()],
        }
    }

    fn proposal() -> FrameProposal {
        let bytes = Arc::new(b"(SparkLine reviewed direct frame v1)\nM5\nS0\nG21 G17 G90 G94 G54 G40 G49 G92.1\nG1 X10.000 Y10.000 F1000.000 S0\nG1 X20.000 Y10.000 F1000.000 S0\nG1 X20.000 Y20.000 F1000.000 S0\nG1 X10.000 Y20.000 F1000.000 S0\nG1 X10.000 Y10.000 F1000.000 S0\nG1 X0.000 Y0.000 F1000.000 S0\nM5\nS0\n".to_vec());
        FrameProposal {
            source_plan_id: "a".repeat(64),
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
            snapshot: ExecutionSnapshot::new("a".repeat(64), bytes).unwrap(),
        }
    }

    fn admit(power_s: u32) -> Result<LowPowerFrame, String> {
        LowPowerFrame::admit(
            LowPowerFrameAdmission {
                proposal: &proposal(),
                profile: &profile(),
                observation: &proof(),
                connection_epoch: 7,
                power_s,
            },
            &AtomicBool::new(false),
        )
    }

    #[test]
    fn admits_constant_m4_power_at_bounded_endpoints() {
        for power in [1, 50] {
            let frame = admit(power).unwrap();
            assert_eq!(frame.power_s(), power);
            assert_eq!(frame.entry_um(), [10_000, 10_000]);
            assert_eq!(frame.start_um(), [0, 0]);
            assert_eq!(frame.power_arm_line(), 5);
            assert_eq!(frame.first_powered_line(), 6);
            assert_eq!(frame.power_off_acknowledged_lines().unwrap(), 12);
            frame.recheck(&AtomicBool::new(false)).unwrap();
            let bytes = frame.snapshot.program.memory_bytes().unwrap();
            let text = std::str::from_utf8(bytes).unwrap();
            assert!(text.contains("M4 S0\nG1 X20.000 Y10.000 F1000.000 S"));
            assert!(!text.contains("M3"));
            assert!(text.ends_with("G1 X0.000 Y0.000 F1000.000 S0\nM5\nS0\n"));
        }
    }

    #[test]
    fn rejects_power_outside_five_percent_and_ineligible_observation() {
        assert!(admit(0).unwrap_err().contains("between 1"));
        assert!(admit(51).unwrap_err().contains("between 1"));
        let mut observed = proof();
        observed.g92_offset_mm = [1.0, 0.0, 0.0];
        assert!(LowPowerFrame::admit(
            LowPowerFrameAdmission {
                proposal: &proposal(),
                profile: &profile(),
                observation: &observed,
                connection_epoch: 7,
                power_s: 1,
            },
            &AtomicBool::new(false),
        )
        .unwrap_err()
        .contains("G92"));
    }

    #[test]
    fn powered_and_direct_markers_are_mutually_exclusive_and_mutations_refuse() {
        let mut frame = admit(10).unwrap();
        assert!(DirectFrame::admit(
            &FrameProposal {
                snapshot: frame.snapshot.clone(),
                ..proposal()
            },
            &AtomicBool::new(false)
        )
        .is_err());

        let original = frame
            .snapshot
            .program
            .memory_bytes()
            .unwrap()
            .as_ref()
            .clone();
        for (from, to) in [
            ("M4 S0\n", "M3 S0\n"),
            (" S10\n", " S11\n"),
            ("M5\nS0\nG1 X0", "S0\nM5\nG1 X0"),
        ] {
            let text = std::str::from_utf8(&original)
                .unwrap()
                .replacen(from, to, 1);
            frame.snapshot =
                ExecutionSnapshot::new("a".repeat(64), Arc::new(text.into_bytes())).unwrap();
            assert!(frame.recheck(&AtomicBool::new(false)).is_err());
            frame = admit(10).unwrap();
        }
    }

    #[test]
    fn spooled_snapshot_rechecks_and_cancellation_is_nonpublishing() {
        let mut frame = admit(10).unwrap();
        let bytes = frame.snapshot.program.memory_bytes().unwrap().clone();
        let directory = tempfile::tempdir().unwrap();
        let program = ProgramSource::admit_spooled_for_test(bytes, directory.path()).unwrap();
        frame.snapshot = ExecutionSnapshot::from_program("a".repeat(64), program).unwrap();
        frame.recheck(&AtomicBool::new(false)).unwrap();

        let cancel = AtomicBool::new(true);
        assert!(LowPowerFrame::admit(
            LowPowerFrameAdmission {
                proposal: &proposal(),
                profile: &profile(),
                observation: &proof(),
                connection_epoch: 7,
                power_s: 10,
            },
            &cancel,
        )
        .unwrap_err()
        .contains("cancelled"));
    }

    #[test]
    fn environment_recheck_is_exact_except_for_completion_timestamp() {
        let frame = admit(10).unwrap();
        let mut refreshed = proof();
        refreshed.controller.completed_at_ms += 100;
        frame
            .recheck_environment(&profile(), &refreshed, 7)
            .unwrap();
        refreshed.controller.settings.spindle_max = 999;
        assert!(frame
            .recheck_environment(&profile(), &refreshed, 7)
            .is_err());
    }
}
