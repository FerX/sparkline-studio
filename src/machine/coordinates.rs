const COHERENCE_EPSILON_MM: f64 = 1.0e-6;
pub(super) const BASIS_AGREEMENT_EPSILON_MM: f64 = 1.0e-3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CoordinateObservation {
    pub work_mm: [f64; 2],
    pub machine_mm: [f64; 2],
    pub wco_mm: [f64; 2],
    pub observed_ms: u64,
    pub basis_revision: u64,
    pub sequence: u64,
    pub idle: bool,
}

impl CoordinateObservation {
    pub(crate) fn basis_compatible(self, other: Self) -> bool {
        self.basis_revision == other.basis_revision && self.wco_mm == other.wco_mm
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CoordinateTracker {
    wco_mm: Option<[f64; 2]>,
    parameter_wco_mm: Option<[f64; 2]>,
    parameter_basis_rejected: bool,
    latest: Option<CoordinateObservation>,
    basis_revision: u64,
    sequence: u64,
}

impl CoordinateTracker {
    pub fn seed_parameter_wco(&mut self, wco_mm: [f64; 2]) -> bool {
        if !point_finite(wco_mm) {
            self.reject_parameter_basis();
            return false;
        }
        self.latest = None;
        self.basis_revision = self.basis_revision.saturating_add(1);
        self.parameter_wco_mm = Some(wco_mm);
        self.wco_mm = Some(wco_mm);
        self.parameter_basis_rejected = false;
        true
    }

    pub fn observe(&mut self, record: &str, now_ms: u64) -> Option<CoordinateObservation> {
        if self.parameter_basis_rejected {
            return None;
        }
        let fields = match parse_coordinate_fields(record) {
            Some(fields) => fields,
            None => {
                if coordinate_report_present(record) {
                    self.invalidate();
                }
                return None;
            }
        };
        let reported_wco = fields.wco_mm.map(xy).or_else(|| {
            self.wco_mm
                .is_none()
                .then(|| fields.effective_wco().map(xy))
                .flatten()
        });
        if let (Some(reported), Some(expected)) = (reported_wco, self.parameter_wco_mm) {
            if !points_close_within(reported, expected, BASIS_AGREEMENT_EPSILON_MM) {
                self.reject_parameter_basis();
                return None;
            }
        }
        let wco_mm = self.parameter_wco_mm.or(reported_wco).or(self.wco_mm)?;
        let basis_changed = self.wco_mm != Some(wco_mm);
        let basis_revision = if basis_changed {
            self.basis_revision.saturating_add(1)
        } else {
            self.basis_revision
        };
        let (work_mm, machine_mm) = match (fields.work_mm.map(xy), fields.machine_mm.map(xy)) {
            (Some(work_mm), Some(machine_mm)) => {
                let derived = subtract(machine_mm, wco_mm);
                if !point_finite(derived) || !points_close(work_mm, derived) {
                    self.invalidate();
                    return None;
                }
                (work_mm, machine_mm)
            }
            (Some(work_mm), None) => {
                let machine_mm = add(work_mm, wco_mm);
                if !point_finite(machine_mm) {
                    self.invalidate();
                    return None;
                }
                (work_mm, machine_mm)
            }
            (None, Some(machine_mm)) => {
                let work_mm = subtract(machine_mm, wco_mm);
                if !point_finite(work_mm) {
                    self.invalidate();
                    return None;
                }
                (work_mm, machine_mm)
            }
            (None, None) => {
                if basis_changed {
                    self.wco_mm = Some(wco_mm);
                    self.latest = None;
                    self.basis_revision = basis_revision;
                }
                return None;
            }
        };
        let observation = CoordinateObservation {
            work_mm,
            machine_mm,
            wco_mm,
            observed_ms: now_ms,
            basis_revision,
            sequence: self.sequence.saturating_add(1),
            idle: fields.idle,
        };
        self.wco_mm = Some(wco_mm);
        self.basis_revision = basis_revision;
        self.sequence = observation.sequence;
        self.latest = Some(observation);
        Some(observation)
    }

    pub fn latest(&self) -> Option<CoordinateObservation> {
        self.latest
    }

    pub fn invalidate(&mut self) {
        self.wco_mm = None;
        self.parameter_wco_mm = None;
        self.parameter_basis_rejected = false;
        self.latest = None;
        self.basis_revision = self.basis_revision.saturating_add(1);
    }

    fn reject_parameter_basis(&mut self) {
        self.wco_mm = None;
        self.parameter_wco_mm = None;
        self.parameter_basis_rejected = true;
        self.latest = None;
        self.basis_revision = self.basis_revision.saturating_add(1);
    }
}

pub(crate) fn standalone_work_position(record: &str) -> Option<[f64; 2]> {
    let fields = parse_coordinate_fields(record)?;
    (fields.machine_mm.is_none() && fields.wco_mm.is_none())
        .then_some(fields.work_mm.map(xy))
        .flatten()
}

pub(crate) fn coordinate_report_present(record: &str) -> bool {
    if !record.starts_with('<') || !record.ends_with('>') {
        return false;
    }
    record[1..record.len() - 1].split('|').skip(1).any(|field| {
        field.starts_with("WPos:") || field.starts_with("MPos:") || field.starts_with("WCO:")
    })
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct CoordinateFields {
    work_mm: Option<[f64; 3]>,
    machine_mm: Option<[f64; 3]>,
    wco_mm: Option<[f64; 3]>,
    idle: bool,
}

fn xy([x, y, _]: [f64; 3]) -> [f64; 2] {
    [x, y]
}

impl CoordinateFields {
    fn effective_wco(self) -> Option<[f64; 3]> {
        self.wco_mm.or_else(|| {
            let machine = self.machine_mm?;
            let work = self.work_mm?;
            let difference = std::array::from_fn(|axis| machine[axis] - work[axis]);
            difference
                .iter()
                .all(|n| n.is_finite())
                .then_some(difference)
        })
    }
}

/// Only a single complete report can attest to an effective origin.
pub(super) fn fresh_idle_wco(record: &str) -> Result<Option<[f64; 3]>, &'static str> {
    let fields = parse_coordinate_fields(record).ok_or("malformed coordinate report")?;
    if !fields.idle {
        return Err("controller is not Idle");
    }
    if fields.machine_mm.is_none() && fields.work_mm.is_none() {
        return Err("status has no position");
    }
    let Some(wco) = fields.effective_wco() else {
        return if fields.work_mm.is_some() && fields.machine_mm.is_some() {
            Err("position difference is not finite")
        } else {
            Ok(None)
        };
    };
    for axis in 0..3 {
        let valid = match (fields.machine_mm, fields.work_mm) {
            (Some(machine), Some(work)) => {
                ((machine[axis] - wco[axis]) - work[axis]).abs() <= COHERENCE_EPSILON_MM
            }
            (Some(machine), None) => (machine[axis] - wco[axis]).is_finite(),
            (None, Some(work)) => (work[axis] + wco[axis]).is_finite(),
            (None, None) => false,
        };
        if !valid {
            return Err("inconsistent machine and work positions");
        }
    }
    Ok(Some(wco))
}

fn parse_coordinate_fields(record: &str) -> Option<CoordinateFields> {
    if !record.starts_with('<') || !record.ends_with('>') {
        return None;
    }
    let mut parsed = CoordinateFields::default();
    let mut fields = record[1..record.len() - 1].split('|');
    parsed.idle = fields.next()? == "Idle";
    for field in fields {
        let destination = if let Some(value) = field.strip_prefix("WPos:") {
            (&mut parsed.work_mm, value)
        } else if let Some(value) = field.strip_prefix("MPos:") {
            (&mut parsed.machine_mm, value)
        } else if let Some(value) = field.strip_prefix("WCO:") {
            (&mut parsed.wco_mm, value)
        } else {
            continue;
        };
        if destination.0.is_some() {
            return None;
        }
        *destination.0 = Some(parse_xyz(destination.1)?);
    }
    Some(parsed)
}

fn parse_xyz(value: &str) -> Option<[f64; 3]> {
    let mut values = value.split(',');
    let x = values.next()?.parse::<f64>().ok()?;
    let y = values.next()?.parse::<f64>().ok()?;
    let z = values.next()?.parse::<f64>().ok()?;
    if values.next().is_some() || ![x, y, z].iter().all(|value| value.is_finite()) {
        return None;
    }
    Some([x, y, z])
}

fn add(left: [f64; 2], right: [f64; 2]) -> [f64; 2] {
    [left[0] + right[0], left[1] + right[1]]
}

fn subtract(left: [f64; 2], right: [f64; 2]) -> [f64; 2] {
    [left[0] - right[0], left[1] - right[1]]
}

fn points_close(left: [f64; 2], right: [f64; 2]) -> bool {
    points_close_within(left, right, COHERENCE_EPSILON_MM)
}

fn points_close_within(left: [f64; 2], right: [f64; 2], epsilon_mm: f64) -> bool {
    (left[0] - right[0]).abs() <= epsilon_mm && (left[1] - right[1]).abs() <= epsilon_mm
}

fn point_finite(point: [f64; 2]) -> bool {
    point[0].is_finite() && point[1].is_finite()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falcon_capture_tests_same_connection_reported_work_offset() {
        // The 579 capture had no WCO. The zero WCO came from another capture
        // taken at a different time. Inject it here without claiming it was seen by 579.
        let idle = "<Idle|MPos:0.000,0.000,0.000|Bf:127,65535|FS:0,0|Ov:100,100,100|A:S>";
        let zero_wco = "<Idle|MPos:0.000,0.000,0.000|WCO:0.000,0.000,0.000>";
        let matching_wco = "<Idle|MPos:0.000,0.000,0.000|WCO:0.000,0.008,0.000>";
        let mut tracker = CoordinateTracker::default();
        assert_eq!(tracker.observe(idle, 525), None);
        let live = tracker.observe(zero_wco, 990).unwrap();
        assert_eq!(live.work_mm, [0.0, 0.0]);
        assert!(live.basis_compatible(tracker.observe(idle, 1000).unwrap()));

        // G92 and TLO were zero. Reconstructing only X must preserve the
        // finite Y from G54, which disagrees with the injected zero WCO.
        let mut cross_checked = CoordinateTracker::default();
        assert!(cross_checked.seed_parameter_wco([live.wco_mm[0], 0.008]));
        assert_eq!(cross_checked.observe(zero_wco, 990), None);
        let mut cross_checked = CoordinateTracker::default();
        assert!(cross_checked.seed_parameter_wco([live.wco_mm[0], 0.008]));
        let coherent = cross_checked.observe(matching_wco, 990).unwrap();
        assert_eq!(coherent.work_mm, [0.0, -0.008]);

        // A later offset change invalidates a review made against the old basis.
        assert!(!live.basis_compatible(tracker.observe(matching_wco, 1010).unwrap()));
        tracker.invalidate();
        assert_eq!(tracker.observe(idle, 1020), None);
    }

    #[test]
    fn falcon_prologue_check_requires_an_explicit_fresh_work_offset() {
        // This represents replies to status probes before and after the full
        // prologue. Stock GRBL preserves the offset when G54 is already active
        // and G92 is zero. The Falcon's post-prologue reply is still unknown.
        let idle_matching = "<Idle|MPos:0,0,0|WCO:0,0.008,0>";
        let mut tracker = CoordinateTracker::default();
        let before = tracker.observe(idle_matching, 100).unwrap();
        let status_without_wco = "<Idle|MPos:0,0,0>";
        let cached = tracker.observe(status_without_wco, 101).unwrap();
        assert!(before.basis_compatible(cached));
        assert_eq!(
            parse_coordinate_fields(status_without_wco).unwrap().wco_mm,
            None
        );

        let fields = parse_coordinate_fields(idle_matching).unwrap();
        let after = tracker.observe(idle_matching, 102).unwrap();
        assert_eq!(fields.wco_mm.map(xy), Some(before.wco_mm));
        assert!(before.basis_compatible(after));

        let changed = tracker.observe("<Idle|MPos:0,0,0|WCO:0,0,0>", 103).unwrap();
        assert!(!before.basis_compatible(changed));
        assert_eq!(tracker.observe("<Idle|MPos:0,0,0|WCO:nan,0,0>", 104), None);
    }

    #[test]
    fn resolves_wpos_and_mpos_with_intermittent_same_session_wco() {
        let mut tracker = CoordinateTracker::default();
        let first = tracker
            .observe("<Idle|MPos:12.5,7,0|WCO:2.5,-3,0>", 10)
            .unwrap();
        assert_eq!(first.work_mm, [10.0, 10.0]);
        assert_eq!(first.machine_mm, [12.5, 7.0]);
        assert!(first.idle);
        let second = tracker.observe("<Idle|MPos:13.5,8,0|FS:0,0>", 20).unwrap();
        assert_eq!(second.work_mm, [11.0, 11.0]);
        assert!(first.basis_compatible(second));
        assert_eq!(second.sequence, first.sequence + 1);
    }

    #[test]
    fn changed_wco_advances_basis_and_rejects_inconsistent_pairs() {
        let mut tracker = CoordinateTracker::default();
        let first = tracker.observe("<Idle|WPos:1,2,0|WCO:10,20,0>", 1).unwrap();
        let changed = tracker.observe("<Idle|WPos:1,2,0|WCO:11,20,0>", 2).unwrap();
        assert!(!first.basis_compatible(changed));
        assert_eq!(changed.machine_mm, [12.0, 22.0]);
        assert_eq!(tracker.observe("<Idle|WPos:1,2,0|MPos:99,99,0>", 3), None);
        assert_eq!(tracker.latest(), None);
    }

    #[test]
    fn malformed_duplicates_and_cross_session_cache_are_rejected() {
        let mut tracker = CoordinateTracker::default();
        assert_eq!(tracker.observe("<Idle|WPos:1,2,0>", 1), None);
        assert_eq!(
            tracker.observe("<Idle|WPos:1,2,0|WPos:1,2,0|WCO:0,0,0>", 2),
            None
        );
        assert_eq!(tracker.observe("<Idle|MPos:nan,2,0|WCO:0,0,0>", 3), None);
        tracker.observe("<Idle|MPos:1,2,0|WCO:0,0,0>", 4).unwrap();
        tracker.invalidate();
        assert_eq!(tracker.latest(), None);
        assert_eq!(tracker.observe("<Idle|MPos:1,2,0>", 5), None);
        assert_eq!(
            standalone_work_position("<Idle|WPos:1,2,0>"),
            Some([1.0, 2.0])
        );
        assert_eq!(
            standalone_work_position("<Idle|WPos:1,2,0|WPos:1,2,0>"),
            None
        );
    }

    #[test]
    fn bad_coordinate_reports_invalidate_previous_admission() {
        let invalid_records = [
            "<Idle|MPos:broken,2,0|WCO:0,0,0>",
            "<Idle|MPos:1,2,nan|WCO:0,0,0>",
            "<Idle|MPos:1,2,0|MPos:1,2,0|WCO:0,0,0>",
            "<Idle|MPos:1.7976931348623157e308,2,0|WCO:-1.7976931348623157e308,0,0>",
            "<Idle|WPos:1,2,0|MPos:9,9,0|WCO:0,0,0>",
        ];
        for record in invalid_records {
            let mut tracker = CoordinateTracker::default();
            tracker.observe("<Idle|MPos:1,2,0|WCO:0,0,0>", 1).unwrap();
            assert_eq!(tracker.observe(record, 2), None, "{record}");
            assert_eq!(tracker.latest(), None, "{record}");
        }
    }

    #[test]
    fn parameter_basis_derives_actual_mpos_only_offset_and_rejects_conflict() {
        let mut tracker = CoordinateTracker::default();
        assert!(tracker.seed_parameter_wco([2.0, 0.0]));
        let actual = tracker.observe("<Idle|MPos:0,0,0|FS:0,0>", 10).unwrap();
        assert_eq!(actual.work_mm, [-2.0, 0.0]);
        assert_eq!(actual.wco_mm, [2.0, 0.0]);

        assert_eq!(tracker.observe("<Idle|MPos:0,0,0|WCO:2.002,0,0>", 11), None);
        assert_eq!(tracker.latest(), None);
        assert_eq!(tracker.observe("<Idle|MPos:0,0,0|WCO:7,0,0>", 12), None);
        assert!(tracker.seed_parameter_wco([2.0, 0.0]));
        assert_eq!(
            tracker.observe("<Idle|MPos:0,0,0>", 13).unwrap().work_mm,
            [-2.0, 0.0]
        );
    }

    #[test]
    fn parameter_basis_accepts_status_wco_within_one_micron() {
        let mut tracker = CoordinateTracker::default();
        assert!(tracker.seed_parameter_wco([2.0, -1.0]));
        let observed = tracker
            .observe("<Idle|MPos:0,0,0|WCO:2.0009,-1.0009,0>", 1)
            .unwrap();
        assert_eq!(observed.wco_mm, [2.0, -1.0]);
        assert_eq!(observed.work_mm, [-2.0, 1.0]);
    }

    #[test]
    fn reseeding_identical_parameter_basis_invalidates_earlier_position() {
        let mut tracker = CoordinateTracker::default();
        assert!(tracker.seed_parameter_wco([2.0, 0.0]));
        let first = tracker.observe("<Idle|MPos:0,0,0>", 1).unwrap();
        assert!(tracker.seed_parameter_wco([2.0, 0.0]));
        assert_eq!(tracker.latest(), None);
        let second = tracker.observe("<Idle|MPos:0,0,0>", 2).unwrap();
        assert!(second.basis_revision > first.basis_revision);
    }
}
