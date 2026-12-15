//! Acknowledged program lines to completed plan motions, for display only.
//!
//! The table is read from the admitted program with the runtime's own cursor,
//! so its line numbering is the one `Progress` reports. It never changes the
//! program and is absent whenever its motion count disagrees with the plan.
use super::ProgramSource;
use std::sync::atomic::AtomicBool;

/// Lines that are not plan motions are few: header, boundary `S0` and footer.
const MAX_OTHER_LINES: usize = 4_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineMap {
    /// Zero-based indices of program lines that are not plan motions, ascending.
    other: Vec<u32>,
    total_lines: usize,
    motions: usize,
}

fn is_motion(line: &[u8]) -> bool {
    line.starts_with(b"G0 X") || line.starts_with(b"G1 X")
}

impl LineMap {
    /// `Ok(None)` when the program does not hold the plan's motions as one line
    /// each, after at most one positioning line; the caller then shows no
    /// drawing progress.
    pub fn build(
        program: &ProgramSource,
        plan_motions: usize,
        cancel: &AtomicBool,
    ) -> Result<Option<Self>, String> {
        if plan_motions == 0 {
            return Ok(None);
        }
        let mut cursor = program.cursor(cancel)?;
        let mut other = Vec::new();
        let mut first_motion = None;
        let mut motions = 0usize;
        let mut index = 0usize;
        while let Some(line) = cursor.next_line(cancel)? {
            let Ok(at) = u32::try_from(index) else {
                return Ok(None);
            };
            if is_motion(&line) {
                first_motion.get_or_insert(at);
                motions += 1;
            } else {
                if other.len() >= MAX_OTHER_LINES {
                    return Ok(None);
                }
                other
                    .try_reserve(1)
                    .map_err(|_| "Not enough memory for job progress")?;
                other.push(at);
            }
            index += 1;
        }
        // Every serializer may place the head at the plan's start first; that
        // line is not a plan motion.
        match (motions.checked_sub(plan_motions), first_motion) {
            (Some(0), _) => {}
            (Some(1), Some(positioning)) => {
                let at = other.partition_point(|line| *line < positioning);
                other.insert(at, positioning);
            }
            _ => return Ok(None),
        }
        Ok(Some(Self {
            other,
            total_lines: index,
            motions: plan_motions,
        }))
    }

    pub fn motions(&self) -> usize {
        self.motions
    }

    /// Plan motions among the first `acknowledged_lines` program lines.
    pub fn motions_done(&self, acknowledged_lines: usize) -> usize {
        let lines = acknowledged_lines.min(self.total_lines);
        let Ok(limit) = u32::try_from(lines) else {
            return self.motions;
        };
        let skipped = self.other.partition_point(|line| *line < limit);
        (lines - skipped).min(self.motions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn map(text: &str, motions: usize) -> Option<LineMap> {
        let program =
            ProgramSource::admit(Arc::new(text.as_bytes().to_vec()), &AtomicBool::new(false))
                .unwrap();
        LineMap::build(&program, motions, &AtomicBool::new(false)).unwrap()
    }

    #[test]
    fn header_positioning_boundaries_and_footer_are_not_plan_motions() {
        let text = "M5\nS0\nG21 G90\nG0 X0.000 Y0.000 S0\nM4 S0\n\
                    G0 X1.000 Y0.000 S0\nG1 X2.000 Y0.000 F600.000 S100\nS0\n\
                    G0 X3.000 Y0.000 S0\nG1 X4.000 Y0.000 F600.000 S100\nS0\nM5\n";
        let map = map(text, 4).unwrap();
        assert_eq!(map.motions(), 4);
        // Lines 0..=4 are header; line 5 is the first plan motion.
        for (lines, done) in [
            (0, 0),
            (5, 0),
            (6, 1),
            (7, 2),
            (8, 2),
            (9, 3),
            (10, 4),
            (12, 4),
            (99, 4),
        ] {
            assert_eq!(map.motions_done(lines), done, "after {lines} lines");
        }
    }

    #[test]
    fn a_program_without_a_positioning_line_counts_every_motion() {
        let text = "M5\nG0 X1.000 Y0.000 S0\nM4 S0\nG1 X2.000 Y0.000 F600.000 S100\nS0\nM5\n";
        let map = map(text, 2).unwrap();
        assert_eq!(map.motions_done(1), 0);
        assert_eq!(map.motions_done(2), 1);
        assert_eq!(map.motions_done(4), 2);
    }

    #[test]
    fn a_motion_count_that_differs_from_the_plan_publishes_no_table() {
        let text = "M4 S0\nG1 X2.000 Y0.000 F600.000 S100\nS0\nM5\n";
        assert!(map(text, 2).is_none());
        assert!(map(text, 0).is_none());
        let three =
            "M4 S0\nG0 X1.000 Y0.000 S0\nG0 X2.000 Y0.000 S0\nG1 X3.000 Y0.000 F600.000 S100\nM5\n";
        assert!(map(three, 1).is_none());
    }

    #[test]
    fn every_machine_serializer_yields_one_line_per_plan_motion() {
        use crate::document::{Document, Geometry};
        use crate::machine::OriginCorner;
        use crate::processing::{coordinate_policy::CoordinatePolicy, MachineExportProfile};
        let cancel = AtomicBool::new(false);
        let mut document = Document::default();
        document.add("Left", Geometry::Rectangle, [10.0, 10.0], [10.0, 10.0]);
        document.add("Right", Geometry::Ellipse, [40.0, 30.0], [12.0, 8.0]);
        let plan = crate::processing::prepare(&document, &cancel, |_, _| {}).unwrap();
        assert!(plan.count > 8);
        for origin in [
            OriginCorner::LowerLeft,
            OriginCorner::LowerRight,
            OriginCorner::UpperLeft,
            OriginCorner::UpperRight,
        ] {
            for s_max in [1000, 255] {
                let profile = MachineExportProfile {
                    air: Default::default(),
                    origin,
                    policy: CoordinatePolicy::DeclaredBounds,
                    s_max,
                    workspace_mm: [400., 400.],
                };
                let bound = plan.export_for_machine(&profile, &cancel).unwrap();
                let program = ProgramSource::admit(bound.bytes.clone(), &cancel).unwrap();
                let map = LineMap::build(&program, plan.count, &cancel)
                    .unwrap()
                    .unwrap_or_else(|| panic!("no table for {origin:?} S{s_max}"));
                let total = program.metadata().line_count as usize;
                assert_eq!(map.motions_done(0), 0);
                assert_eq!(map.motions_done(total), plan.count);
                // Progress never goes backwards and never skips a motion.
                let mut previous = 0;
                for lines in 0..=total {
                    let done = map.motions_done(lines);
                    assert!(done == previous || done == previous + 1);
                    previous = done;
                }
            }
        }
    }

    #[test]
    fn a_cancelled_read_fails_instead_of_publishing_a_partial_table() {
        let program = ProgramSource::admit(
            Arc::new(b"M4 S0\nG1 X2.000 Y0.000 F600.000 S100\nM5\n".to_vec()),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(LineMap::build(&program, 1, &AtomicBool::new(true)).is_err());
    }
}
