//! Only a saved macro may interleave reviewed XY segments with typed origin writes.
//! The serial worker releases one segment at a time, never an entire G10 stream.
use super::*;
use crate::machine::{classify_macro, macro_origin, MacroClass};
use std::collections::VecDeque;

enum Step {
    Program(ExecutionSnapshot),
    Origin(OriginAction),
}

pub(super) struct Sequence {
    steps: VecDeque<(usize, Step)>,
    line: usize,
    verified: Option<CoordinateObservation>,
}

impl Sequence {
    pub(super) fn parse(snapshot: &ExecutionSnapshot) -> Result<Self, String> {
        let bytes = snapshot
            .program
            .memory_bytes()
            .ok_or("Expected an in-memory macro")?;
        let source = std::str::from_utf8(bytes).map_err(|_| "Invalid macro")?;
        if classify_macro(source.trim_end_matches('\n'))? != MacroClass::ReviewedXyProgram
            || snapshot.automation.is_some()
        {
            return Err("Expected a validated XY macro".into());
        }
        let mut steps = VecDeque::new();
        let mut block = Vec::new();
        let mut first = 1;
        for (index, line) in source.lines().enumerate() {
            if let Some(action) = macro_origin(line) {
                if !block.is_empty() {
                    let part = ExecutionSnapshot::from_bytes(Arc::new(std::mem::take(&mut block)))?;
                    steps.push_back((first, Step::Program(part)));
                }
                steps.push_back((index + 1, Step::Origin(action)));
                first = index + 2;
            } else {
                block.extend_from_slice(line.as_bytes());
                block.push(b'\n');
            }
        }
        if first == 1 {
            return Err("Missing origin command".into());
        }
        if !block.is_empty() {
            steps.push_back((
                first,
                Step::Program(ExecutionSnapshot::from_bytes(Arc::new(block))?),
            ));
        }
        Ok(Self {
            steps,
            line: 1,
            verified: None,
        })
    }

    pub(super) fn next(
        &mut self,
        profile: &MachineProfile,
        connection_epoch: u64,
        session: &GrblSession,
    ) -> Result<Command, String> {
        let (line, step) = self.steps.pop_front().ok_or("Empty macro")?;
        self.line = line;
        match step {
            Step::Program(snapshot) => Ok(Command::Start {
                snapshot,
                admission: None,
            }),
            Step::Origin(action) => {
                let coordinates = session
                    .latest_coordinates()
                    .filter(|c| c.idle)
                    .ok_or("Missing idle coordinates before G10")?;
                Ok(Command::Origin(
                    action,
                    OriginAdmission {
                        profile: profile.clone(),
                        connection_epoch,
                        coordinates,
                    },
                    NEXT_ORIGIN_REQUEST.fetch_add(1, Ordering::Relaxed),
                ))
            }
        }
    }

    pub(super) fn remaining(&self) -> bool {
        !self.steps.is_empty()
    }
    pub(super) fn annotate(&self, cause: &mut Cause) {
        cause.text = format!("Macro L{} · {}", self.line, cause.text);
    }
    // Only a command rejection identifies the next unacknowledged line.
    // Asynchronous alarms and connection failures have no such attribution.
    pub(super) fn annotate_rejection(&self, cause: &mut Cause, session: &GrblSession) {
        let progress = session.progress();
        if matches!(cause.code, Some(crate::machine::ControllerCode::Error(_)))
            && progress.acknowledged_lines < progress.fully_written_lines
        {
            let line = self.line + progress.acknowledged_lines;
            cause.text = format!("Macro L{line} · {}", cause.text);
        }
    }

    pub(super) fn verified(&mut self, session: &GrblSession) {
        self.verified = session.latest_coordinates();
    }

    pub(super) fn validate_segment(
        &self,
        plane: &plane::Plane,
        profile: &MachineProfile,
        observation: &ControllerObservation,
        snapshot: &ExecutionSnapshot,
    ) -> Result<(), String> {
        let Some(coords) = self.verified else {
            return plane.verify(observation);
        };
        let shift = plane.macro_shift(coords, observation)?;
        let bytes = snapshot
            .program
            .memory_bytes()
            .ok_or("Missing macro segment")?;
        let source = std::str::from_utf8(bytes).map_err(|_| "Invalid macro")?;
        validate_targets(
            source,
            self.line,
            coords.work_mm,
            shift,
            profile,
            observation,
        )
    }
}

// Use the pinned bed, never the translated work rectangle. Only linear XY
// motion is representable here. Do not infer motion from a previous job.
fn validate_targets(
    source: &str,
    first: usize,
    mut work: [f64; 2],
    shift: [f64; 2],
    profile: &MachineProfile,
    obs: &ControllerObservation,
) -> Result<(), String> {
    let mode = |code: &str| obs.parser.modes.iter().any(|m| m == code);
    let mut relative = mode("G91");
    let mut linear = mode("G0") || mode("G1");
    for (i, line) in source.lines().enumerate() {
        let mut axes = [None; 2];
        let error = || {
            format!(
                "Macro L{} · Cannot verify XY target against the machine bed",
                first + i
            )
        };
        for word in line.to_ascii_uppercase().split_ascii_whitespace() {
            match word {
                "G90" => relative = false,
                "G91" => relative = true,
                "G0" | "G00" | "G1" | "G01" => linear = true,
                _ if word.starts_with(['X', 'Y', 'F']) => {
                    let value = &word[1..];
                    if !value
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-'))
                    {
                        return Err(error());
                    }
                    let n = value.parse::<f64>().map_err(|_| error())?;
                    if !n.is_finite() {
                        return Err(error());
                    }
                    if !word.starts_with('F')
                        && axes[usize::from(word.starts_with('Y'))]
                            .replace(n)
                            .is_some()
                    {
                        return Err(error());
                    }
                }
                _ => {}
            }
        }
        if axes == [None, None] {
            continue;
        }
        if !linear {
            return Err(error());
        }
        for axis in 0..2 {
            if let Some(value) = axes[axis] {
                work[axis] = if relative { work[axis] + value } else { value };
            }
            let bed = work[axis] + shift[axis];
            if !(0.0..=profile.workspace_mm[axis]).contains(&bed) {
                return Err(error());
            }
        }
    }
    Ok(())
}

impl RuntimeHandle {
    pub(crate) fn start_macro(&mut self, snapshot: ExecutionSnapshot) -> Result<(), String> {
        if !snapshot.program.contains_coordinate_write() {
            return self.start_manual(snapshot);
        }
        let sequence = Sequence::parse(&snapshot)?;
        self.origin_admission(self.profile())?;
        let last_program = sequence.steps.back().and_then(|(_, step)| match step {
            Step::Program(snapshot) => Some(snapshot.plan_id.clone()),
            Step::Origin(_) => None,
        });
        self.controls.cancel_start.store(false, Ordering::Release);
        self.tx
            .try_send(Command::OriginMacro(Box::new(sequence)))
            .map_err(|e| e.to_string())?;
        self.controls
            .reference_generation
            .fetch_add(1, Ordering::AcqRel);
        self.console_epoch = None;
        self.manual_plan = last_program;
        self.status.state = RuntimeState::Starting;
        self.status.plan_id = None;
        self.status.progress = empty_progress();
        self.status.note("Starting macro…");
        Ok(())
    }
}
