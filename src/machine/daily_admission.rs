use super::{quantize_frame_point, CoordinateObservation, MachineProfile};
use sha2::{Digest, Sha256};

const MAX_COORDINATE_AGE_MS: u64 = 2_000;

/// Immutable proof that a Current Position plan was reviewed against one
/// controller connection and one coherent coordinate observation.
#[derive(Clone, Debug)]
pub struct CapturedStartAdmission {
    profile: MachineProfile,
    connection_epoch: u64,
    coordinates: CoordinateObservation,
}

impl CapturedStartAdmission {
    pub fn capture(
        profile: &MachineProfile,
        coordinates: &CoordinateObservation,
        connection_epoch: u64,
    ) -> Result<Self, String> {
        profile.validate()?;
        if connection_epoch == 0 || !coordinates.idle || coordinates.sequence == 0 {
            return Err("Capture a fresh idle controller position before preparing the job".into());
        }
        let work = quantize_frame_point(coordinates.work_mm)?;
        let machine = quantize_frame_point(coordinates.machine_mm)?;
        let wco = quantize_frame_point(coordinates.wco_mm)?;
        if work[0].checked_add(wco[0]) != Some(machine[0])
            || work[1].checked_add(wco[1]) != Some(machine[1])
        {
            return Err("Captured work, machine and offset coordinates are inconsistent".into());
        }
        Ok(Self {
            profile: profile.clone(),
            connection_epoch,
            coordinates: *coordinates,
        })
    }

    pub fn position_mm(&self) -> [f64; 2] {
        self.coordinates.work_mm
    }

    pub fn connection_epoch(&self) -> u64 {
        self.connection_epoch
    }

    pub fn profile_id(&self) -> &str {
        &self.profile.id
    }

    /// Stable plan-input identity. Observation time and sequence are deliberately
    /// excluded so an identical fresh status does not invalidate cached work.
    pub fn fingerprint(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(b"SparkLine captured-start admission v1");
        let profile = serde_json::to_vec(&self.profile)
            .expect("a validated machine profile is always serializable");
        hash.update(profile.len().to_le_bytes());
        hash.update(profile);
        hash.update(self.connection_epoch.to_le_bytes());
        hash.update(self.coordinates.basis_revision.to_le_bytes());
        for point in [
            self.coordinates.work_mm,
            self.coordinates.machine_mm,
            self.coordinates.wco_mm,
        ] {
            let quantized = quantize_frame_point(point)
                .expect("capture admitted only finite representable coordinates");
            for value in quantized {
                hash.update(value.to_le_bytes());
            }
        }
        format!("{:x}", hash.finalize())
    }

    pub fn validate_current(
        &self,
        profile: &MachineProfile,
        coordinates: &CoordinateObservation,
        connection_epoch: u64,
    ) -> Result<(), String> {
        if self.profile != *profile || self.connection_epoch != connection_epoch {
            return Err("Device or connection changed; prepare the job again".into());
        }
        if !coordinates.idle {
            return Err("The controller is not idle; wait before starting the job".into());
        }
        if coordinates.observed_ms < self.coordinates.observed_ms
            || coordinates.wco_mm != self.coordinates.wco_mm
        {
            return Err("Controller coordinate basis changed; prepare the job again".into());
        }
        if !physical_coordinates_equal(self.coordinates, *coordinates) {
            return Err("Controller position changed; prepare the job again".into());
        }
        Ok(())
    }

    pub(crate) fn current_connection(
        &self,
        connection_epoch: u64,
        coordinates: CoordinateObservation,
        now_ms: u64,
        same_tracker: bool,
    ) -> bool {
        self.current(
            &self.profile,
            connection_epoch,
            coordinates,
            now_ms,
            same_tracker,
        )
    }

    pub(crate) fn current(
        &self,
        profile: &MachineProfile,
        connection_epoch: u64,
        coordinates: CoordinateObservation,
        now_ms: u64,
        _same_tracker: bool,
    ) -> bool {
        self.profile == *profile
            && self.connection_epoch == connection_epoch
            && coordinates.idle
            && self.position_matches(coordinates, now_ms)
    }

    /// The runtime already verified the profile and connection on this session.
    /// This also compares held positions without treating Hold as permission to write.
    pub(super) fn position_matches(&self, coordinates: CoordinateObservation, now_ms: u64) -> bool {
        now_ms >= coordinates.observed_ms
            && now_ms - coordinates.observed_ms <= MAX_COORDINATE_AGE_MS
            && coordinates.observed_ms >= self.coordinates.observed_ms
            && coordinates.wco_mm == self.coordinates.wco_mm
            && physical_coordinates_equal(self.coordinates, coordinates)
    }
}

/// A reviewed start pins both the head and the coordinate origin. After the
/// first actual move the head can change, but G54 must stay in the same frame.
pub(super) struct ReviewedCoordinates {
    admission: CapturedStartAdmission,
    before_motion: Option<crate::grbl_syntax::motion::Modal>,
    programmed_mm: [f64; 2],
}

impl ReviewedCoordinates {
    pub(super) fn new(admission: CapturedStartAdmission) -> Self {
        Self {
            programmed_mm: admission.position_mm(),
            admission,
            before_motion: Some(Default::default()),
        }
    }

    pub(super) fn may_write(&self, latest: Option<CoordinateObservation>, now_ms: u64) -> bool {
        self.before_motion.is_none()
            || latest.is_some_and(|position| {
                position.idle && self.admission.position_matches(position, now_ms)
            })
    }

    pub(super) fn matches_report(
        &self,
        position: CoordinateObservation,
        held: bool,
        now_ms: u64,
    ) -> bool {
        if self.before_motion.is_some() {
            (position.idle || held) && self.admission.position_matches(position, now_ms)
        } else {
            position.wco_mm == self.admission.coordinates.wco_mm
        }
    }

    pub(super) fn completed_line(&mut self, line: &[u8]) {
        let Some(modal) = self.before_motion else {
            return;
        };
        // Reuse the review interpreter, including units, partial axes and
        // full circles. Comments, the fixed modal preamble and non-motion
        // controller commands cannot release the start check.
        let Ok(raw) = std::str::from_utf8(line) else {
            return;
        };
        let Ok(Some(block)) = crate::grbl_syntax::lex_line(1, raw.trim_ascii_end()) else {
            return;
        };
        let start = self.admission.position_mm();
        let Ok(step) = modal.decode(&block, self.programmed_mm, self.admission.profile.s_max)
        else {
            return;
        };
        // Use the same physical precision as the admission check. For
        // example, 3 inches and 76.2 mm differ in the last bit of an f64.
        let moved = step.movement.is_some_and(|m| {
            // Carry the exact endpoint across relative sub-micron deltas.
            self.programmed_mm = m.end;
            m.arc.is_some()
                || quantize_frame_point(m.end)
                    .ok()
                    .zip(quantize_frame_point(start).ok())
                    .is_some_and(|(to, from)| to != from)
        });
        self.before_motion = (!moved).then_some(step.modal);
    }
}

fn physical_coordinates_equal(
    captured: CoordinateObservation,
    current: CoordinateObservation,
) -> bool {
    [captured.work_mm, captured.machine_mm, captured.wco_mm]
        .into_iter()
        .zip([current.work_mm, current.machine_mm, current.wco_mm])
        .all(|(left, right)| {
            quantize_frame_point(left)
                .ok()
                .zip(quantize_frame_point(right).ok())
                .is_some_and(|(left, right)| left == right)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{CoordinateMode, HomingAssumption, OriginCorner};

    fn profile() -> MachineProfile {
        MachineProfile {
            id: "virtual".into(),
            name: "Virtual GRBL".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115_200,
            workspace_mm: [400.0, 300.0],
            s_max: 1_000,
            version_prefix: "1.1h".into(),
            coordinate_mode: CoordinateMode::DeclaredBounds,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        }
    }

    fn coordinates() -> CoordinateObservation {
        CoordinateObservation {
            work_mm: [20.125, 30.25],
            machine_mm: [25.125, 37.25],
            wco_mm: [5.0, 7.0],
            observed_ms: 100,
            basis_revision: 3,
            sequence: 7,
            idle: true,
        }
    }

    #[test]
    fn capture_requires_coherent_idle_coordinates() {
        let profile = profile();
        let observation = coordinates();
        let admission = CapturedStartAdmission::capture(&profile, &observation, 4).unwrap();
        assert_eq!(admission.position_mm(), observation.work_mm);
        assert_eq!(admission.profile_id(), profile.id);
        assert_eq!(admission.connection_epoch(), 4);
        assert_eq!(admission.fingerprint().len(), 64);
        assert_eq!(
            admission.fingerprint(),
            CapturedStartAdmission::capture(
                &profile,
                &CoordinateObservation {
                    observed_ms: 900,
                    sequence: 99,
                    ..observation
                },
                4
            )
            .unwrap()
            .fingerprint()
        );

        assert!(CapturedStartAdmission::capture(
            &profile,
            &CoordinateObservation {
                idle: false,
                ..observation
            },
            4
        )
        .is_err());
        assert!(CapturedStartAdmission::capture(
            &profile,
            &CoordinateObservation {
                machine_mm: [26.0, 37.25],
                ..observation
            },
            4
        )
        .is_err());
    }

    #[test]
    fn admission_rejects_motion_offset_reset_epoch_and_stale_observation() {
        let profile = profile();
        let observation = coordinates();
        let admission = CapturedStartAdmission::capture(&profile, &observation, 4).unwrap();
        let next = CoordinateObservation {
            observed_ms: 200,
            sequence: 8,
            ..observation
        };
        assert!(admission.current(&profile, 4, next, 201, true));
        assert!(admission.validate_current(&profile, &next, 4).is_ok());
        assert!(!admission.current(
            &profile,
            4,
            CoordinateObservation {
                work_mm: [21.125, 30.25],
                machine_mm: [26.125, 37.25],
                ..next
            },
            201,
            true
        ));
        assert!(!admission.current(
            &profile,
            4,
            CoordinateObservation {
                work_mm: [19.125, 30.25],
                wco_mm: [6.0, 7.0],
                basis_revision: 4,
                ..next
            },
            201,
            true
        ));
        assert!(!admission.current(&profile, 5, next, 201, true));
        assert!(!admission.current(&profile, 4, next, 2_201, true));
        assert!(admission.validate_current(&profile, &next, 5).is_err());
    }

    #[test]
    fn a_new_session_may_reset_local_counters_but_not_physical_evidence() {
        let profile = profile();
        let observation = coordinates();
        let admission = CapturedStartAdmission::capture(&profile, &observation, 4).unwrap();
        let refreshed = CoordinateObservation {
            observed_ms: 250,
            basis_revision: 1,
            sequence: 1,
            ..observation
        };
        assert!(admission.current(&profile, 4, refreshed, 251, true));
        assert!(admission.current(&profile, 4, refreshed, 251, false));
        assert!(admission.validate_current(&profile, &refreshed, 4).is_ok());

        let older = CoordinateObservation {
            observed_ms: 99,
            ..refreshed
        };
        assert!(!admission.current(&profile, 4, older, 251, true));
        assert!(admission.validate_current(&profile, &older, 4).is_err());

        let shifted = CoordinateObservation {
            work_mm: [21.125, 30.25],
            machine_mm: [26.125, 37.25],
            ..refreshed
        };
        assert!(!admission.current(&profile, 4, shifted, 251, true));
        assert!(admission.validate_current(&profile, &shifted, 4).is_err());

        let changed_wco = CoordinateObservation {
            machine_mm: [25.125_000_001, 37.25],
            wco_mm: [5.000_000_001, 7.0],
            ..refreshed
        };
        assert!(!admission.current(&profile, 4, changed_wco, 251, true));
        assert!(admission
            .validate_current(&profile, &changed_wco, 4)
            .is_err());

        let running = CoordinateObservation {
            idle: false,
            ..refreshed
        };
        assert!(!admission.current(&profile, 4, running, 251, true));
        assert!(admission.validate_current(&profile, &running, 4).is_err());

        let mut changed_profile = profile.clone();
        changed_profile.name = "Other profile".into();
        assert!(!admission.current(&changed_profile, 4, refreshed, 251, true));
        assert!(admission
            .validate_current(&changed_profile, &refreshed, 4)
            .is_err());
        assert!(!admission.current(&profile, 5, refreshed, 251, true));
        assert!(admission.validate_current(&profile, &refreshed, 5).is_err());
    }

    #[test]
    fn fingerprint_changes_for_plan_relevant_profile_epoch_basis_and_position() {
        let profile = profile();
        let observation = coordinates();
        let original = CapturedStartAdmission::capture(&profile, &observation, 4)
            .unwrap()
            .fingerprint();

        let mut renamed_profile = profile.clone();
        renamed_profile.name = "Renamed virtual GRBL".into();
        assert_ne!(
            original,
            CapturedStartAdmission::capture(&renamed_profile, &observation, 4)
                .unwrap()
                .fingerprint()
        );
        assert_ne!(
            original,
            CapturedStartAdmission::capture(&profile, &observation, 5)
                .unwrap()
                .fingerprint()
        );
        assert_ne!(
            original,
            CapturedStartAdmission::capture(
                &profile,
                &CoordinateObservation {
                    basis_revision: 4,
                    ..observation
                },
                4,
            )
            .unwrap()
            .fingerprint()
        );
        assert_ne!(
            original,
            CapturedStartAdmission::capture(
                &profile,
                &CoordinateObservation {
                    work_mm: [21.125, 30.25],
                    machine_mm: [26.125, 37.25],
                    ..observation
                },
                4,
            )
            .unwrap()
            .fingerprint()
        );
    }
}
