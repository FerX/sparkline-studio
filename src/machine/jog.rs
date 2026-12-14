//! Immutable admission for one bounded, laser-off GRBL jog.

use super::{
    build_absolute_jog, build_incremental_jog, CapturedStartAdmission, CoordinateObservation,
    ExecutionSnapshot, MachineProfile,
};

const MAX_COORDINATE_AGE_MS: u64 = 2_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JogMode {
    Incremental,
    Absolute,
}

#[derive(Clone, Debug)]
pub struct JogAdmission {
    profile: MachineProfile,
    connection_epoch: u64,
    coordinates: CoordinateObservation,
    capture: CapturedStartAdmission,
    snapshot: ExecutionSnapshot,
    mode: JogMode,
    target_mm: [f64; 2],
}

impl JogAdmission {
    pub fn capture(
        profile: &MachineProfile,
        connection_epoch: u64,
        coordinates: CoordinateObservation,
        now_ms: u64,
        snapshot: ExecutionSnapshot,
    ) -> Result<Self, String> {
        fresh(
            coordinates,
            now_ms,
            "Read a fresh controller position before jogging",
        )?;
        let capture = CapturedStartAdmission::capture(profile, &coordinates, connection_epoch)?;
        let (mode, values) = parse_jog(&snapshot)?;
        let rebuilt = match mode {
            JogMode::Incremental => {
                build_incremental_jog(profile, coordinates.work_mm, values.xy, values.feed)?
            }
            JogMode::Absolute => {
                build_absolute_jog(profile, coordinates.work_mm, values.xy, values.feed)?
            }
        };
        let original = snapshot
            .program
            .memory_bytes()
            .ok_or("Jog command must be retained as one bounded in-memory line")?;
        let canonical = rebuilt
            .program
            .memory_bytes()
            .expect("a bounded jog builder always returns one in-memory line");
        if original.as_slice() != canonical.as_slice() {
            return Err("Jog command is not the canonical bounded laser-off form".into());
        }
        let target_mm = match mode {
            JogMode::Incremental => [
                coordinates.work_mm[0] + values.xy[0],
                coordinates.work_mm[1] + values.xy[1],
            ],
            JogMode::Absolute => values.xy,
        };
        Ok(Self {
            profile: profile.clone(),
            connection_epoch,
            coordinates,
            capture,
            snapshot,
            mode,
            target_mm,
        })
    }

    pub fn profile(&self) -> &MachineProfile {
        &self.profile
    }

    pub fn connection_epoch(&self) -> u64 {
        self.connection_epoch
    }

    pub fn coordinates(&self) -> CoordinateObservation {
        self.coordinates
    }

    pub fn mode(&self) -> JogMode {
        self.mode
    }

    pub fn target_mm(&self) -> [f64; 2] {
        self.target_mm
    }

    pub(crate) fn snapshot(&self) -> &ExecutionSnapshot {
        &self.snapshot
    }

    pub(crate) fn into_snapshot(self) -> ExecutionSnapshot {
        self.snapshot
    }

    pub fn validate_current(
        &self,
        profile: &MachineProfile,
        connection_epoch: u64,
        coordinates: CoordinateObservation,
        now_ms: u64,
    ) -> Result<(), String> {
        fresh(
            coordinates,
            now_ms,
            "Controller position is stale; review the jog again",
        )?;
        self.capture
            .validate_current(profile, &coordinates, connection_epoch)
            .map_err(|_| {
                "Device, connection, coordinate basis or position changed; review the jog again"
                    .to_owned()
            })
    }
}

fn fresh(coordinates: CoordinateObservation, now_ms: u64, message: &str) -> Result<(), String> {
    if now_ms < coordinates.observed_ms || now_ms - coordinates.observed_ms > MAX_COORDINATE_AGE_MS
    {
        return Err(message.into());
    }
    Ok(())
}

struct ParsedJog {
    xy: [f64; 2],
    feed: f64,
}

fn parse_jog(snapshot: &ExecutionSnapshot) -> Result<(JogMode, ParsedJog), String> {
    let bytes = snapshot
        .program
        .memory_bytes()
        .ok_or("Jog command must be retained as one bounded in-memory line")?;
    let source = std::str::from_utf8(bytes).map_err(|_| "Jog command must be ASCII")?;
    let line = source
        .strip_suffix('\n')
        .ok_or("Jog command must be one newline-terminated line")?;
    if line.contains('\r') || line.contains('\n') {
        return Err("Jog command must contain exactly one line".into());
    }
    let words = line.split_ascii_whitespace().collect::<Vec<_>>();
    if words.len() != 5 || words[0] != "$J=G21" {
        return Err("Jog command must use only $J=G21, G90/G91, X, Y and F".into());
    }
    let mode = match words[1] {
        "G90" => JogMode::Absolute,
        "G91" => JogMode::Incremental,
        _ => return Err("Jog command must select exactly G90 or G91".into()),
    };
    let x = decimal_word(words[2], 'X')?;
    let y = decimal_word(words[3], 'Y')?;
    let feed = decimal_word(words[4], 'F')?;
    Ok((mode, ParsedJog { xy: [x, y], feed }))
}

fn decimal_word(word: &str, prefix: char) -> Result<f64, String> {
    let value = word
        .strip_prefix(prefix)
        .ok_or_else(|| format!("Jog command requires one {prefix} word"))?
        .parse::<f64>()
        .map_err(|_| format!("Jog {prefix} value is invalid"))?;
    if !value.is_finite() {
        return Err(format!("Jog {prefix} value must be finite"));
    }
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{CoordinateMode, HomingAssumption, OriginCorner};
    use std::sync::Arc;

    fn profile(mode: CoordinateMode) -> MachineProfile {
        MachineProfile {
            id: "virtual".into(),
            name: "Virtual GRBL".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115_200,
            workspace_mm: [400.0, 300.0],
            s_max: 1_000,
            version_prefix: "1.1h".into(),
            coordinate_mode: mode,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        }
    }

    fn coordinates() -> CoordinateObservation {
        CoordinateObservation {
            work_mm: [20.0, 30.0],
            machine_mm: [25.0, 37.0],
            wco_mm: [5.0, 7.0],
            observed_ms: 100,
            basis_revision: 3,
            sequence: 7,
            idle: true,
        }
    }

    fn snapshot(bytes: &[u8]) -> ExecutionSnapshot {
        ExecutionSnapshot::from_bytes(Arc::new(bytes.to_vec())).unwrap()
    }

    #[test]
    fn captures_canonical_incremental_and_absolute_jogs() {
        let profile = profile(CoordinateMode::DeclaredBounds);
        let coordinates = coordinates();
        let incremental =
            build_incremental_jog(&profile, coordinates.work_mm, [-5.0, 2.5], 900.0).unwrap();
        let incremental =
            JogAdmission::capture(&profile, 4, coordinates, 101, incremental).unwrap();
        assert_eq!(incremental.mode(), JogMode::Incremental);
        assert_eq!(incremental.target_mm(), [15.0, 32.5]);
        assert_eq!(incremental.profile(), &profile);
        assert_eq!(incremental.connection_epoch(), 4);
        assert_eq!(incremental.coordinates(), coordinates);

        let absolute =
            build_absolute_jog(&profile, coordinates.work_mm, [40.0, 50.0], 1_200.0).unwrap();
        let absolute = JogAdmission::capture(&profile, 4, coordinates, 101, absolute).unwrap();
        assert_eq!(absolute.mode(), JogMode::Absolute);
        assert_eq!(absolute.target_mm(), [40.0, 50.0]);
        assert_eq!(
            absolute
                .snapshot()
                .program
                .memory_bytes()
                .unwrap()
                .as_slice(),
            b"$J=G21 G90 X40.000 Y50.000 F1200.000\n"
        );
    }

    #[test]
    fn manual_mode_admits_signed_targets_but_preserves_delta_limit() {
        let profile = profile(CoordinateMode::ManualPositioning);
        let coordinates = CoordinateObservation {
            work_mm: [-20.0, -30.0],
            machine_mm: [-15.0, -23.0],
            ..coordinates()
        };
        let valid =
            build_absolute_jog(&profile, coordinates.work_mm, [-50.0, -70.0], 800.0).unwrap();
        assert!(JogAdmission::capture(&profile, 4, coordinates, 101, valid).is_ok());
        assert!(
            build_absolute_jog(&profile, coordinates.work_mm, [-120.001, -30.0], 800.0).is_err()
        );
    }

    #[test]
    fn rejects_power_extra_lines_axes_words_and_noncanonical_forms() {
        let profile = profile(CoordinateMode::DeclaredBounds);
        let coordinates = coordinates();
        for bytes in [
            b"$J=G21 G91 X1.000 Y0.000 F1000.000 S0\n".as_slice(),
            b"$J=G21 G91 X1.000 Y0.000 Z0.000 F1000.000\n".as_slice(),
            b"$J=G21 G91 X1.000 Y0.000 F1000.000\nG0 X0 Y0\n".as_slice(),
            b"$J=G21 G91 Y0.000 X1.000 F1000.000\n".as_slice(),
            b"$J=G21 G91 X1 Y0 F1000\n".as_slice(),
            b"$J=G20 G91 X1.000 Y0.000 F1000.000\n".as_slice(),
            b"$J=G21 G92 X1.000 Y0.000 F1000.000\n".as_slice(),
        ] {
            assert!(JogAdmission::capture(&profile, 4, coordinates, 101, snapshot(bytes)).is_err());
        }
    }

    #[test]
    fn capture_requires_fresh_idle_coherent_coordinates_and_bounds() {
        let profile = profile(CoordinateMode::DeclaredBounds);
        let valid = build_incremental_jog(&profile, [20.0, 30.0], [1.0, 0.0], 1_000.0).unwrap();
        assert!(JogAdmission::capture(&profile, 4, coordinates(), 2_100, valid.clone()).is_ok());
        assert!(JogAdmission::capture(&profile, 4, coordinates(), 2_101, valid.clone()).is_err());
        assert!(JogAdmission::capture(
            &profile,
            4,
            CoordinateObservation {
                idle: false,
                ..coordinates()
            },
            101,
            valid.clone()
        )
        .is_err());
        assert!(JogAdmission::capture(
            &profile,
            4,
            CoordinateObservation {
                machine_mm: [26.0, 37.0],
                ..coordinates()
            },
            101,
            valid
        )
        .is_err());

        let outside = snapshot(b"$J=G21 G91 X-21.000 Y0.000 F1000.000\n");
        assert!(JogAdmission::capture(&profile, 4, coordinates(), 101, outside).is_err());
    }

    #[test]
    fn queue_recheck_rejects_profile_epoch_position_basis_idle_and_age_changes() {
        let profile = profile(CoordinateMode::DeclaredBounds);
        let coordinates = coordinates();
        let admission = JogAdmission::capture(
            &profile,
            4,
            coordinates,
            101,
            build_incremental_jog(&profile, coordinates.work_mm, [1.0, 0.0], 1_000.0).unwrap(),
        )
        .unwrap();
        let fresh = CoordinateObservation {
            observed_ms: 200,
            sequence: 8,
            ..coordinates
        };
        admission.validate_current(&profile, 4, fresh, 201).unwrap();

        let mut changed_profile = profile.clone();
        changed_profile.workspace_mm[0] = 399.0;
        assert!(admission
            .validate_current(&changed_profile, 4, fresh, 201)
            .is_err());
        assert!(admission.validate_current(&profile, 5, fresh, 201).is_err());
        for changed in [
            CoordinateObservation {
                work_mm: [21.0, 30.0],
                machine_mm: [26.0, 37.0],
                ..fresh
            },
            CoordinateObservation {
                wco_mm: [6.0, 7.0],
                basis_revision: 4,
                ..fresh
            },
            CoordinateObservation {
                idle: false,
                ..fresh
            },
        ] {
            assert!(admission
                .validate_current(&profile, 4, changed, 201)
                .is_err());
        }
        assert!(admission
            .validate_current(&profile, 4, fresh, 2_201)
            .is_err());
    }

    #[test]
    fn into_snapshot_preserves_exact_identity_and_allocation() {
        let profile = profile(CoordinateMode::DeclaredBounds);
        let coordinates = coordinates();
        let snapshot =
            build_incremental_jog(&profile, coordinates.work_mm, [1.0, 0.0], 1_000.0).unwrap();
        let digest = snapshot.program_sha256.clone();
        let bytes = snapshot.program.memory_bytes().unwrap().clone();
        let admitted = JogAdmission::capture(&profile, 4, coordinates, 101, snapshot).unwrap();
        let retained = admitted.into_snapshot();
        assert_eq!(retained.program_sha256, digest);
        assert!(Arc::ptr_eq(
            retained.program.memory_bytes().unwrap(),
            &bytes
        ));
    }
}
