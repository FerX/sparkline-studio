//! Typed, immutable laser-off machine operations.

use super::{CoordinateMode, ExecutionSnapshot, HomingAssumption, MachineProfile};
use std::sync::Arc;

const MAX_FEED: f64 = 10_000.0;
const MAX_JOG: f64 = 100.0;

fn finite_pair(value: [f64; 2], label: &str) -> Result<[f64; 2], String> {
    if value.iter().any(|component| !component.is_finite()) {
        return Err(format!(
            "{label} must contain finite millimeter coordinates"
        ));
    }
    Ok(value)
}

fn feed(value: f64) -> Result<f64, String> {
    if !value.is_finite() || !(1.0..=MAX_FEED).contains(&value) {
        return Err("Movement speed must be between 1 and 10000 mm/min".into());
    }
    Ok(value)
}

fn inside(profile: &MachineProfile, point: [f64; 2]) -> bool {
    match profile.coordinate_mode {
        CoordinateMode::DeclaredBounds => {
            point[0] >= 0.0
                && point[1] >= 0.0
                && point[0] <= profile.workspace_mm[0]
                && point[1] <= profile.workspace_mm[1]
        }
        CoordinateMode::ManualPositioning => {
            point[0].abs() <= 10_000.0 && point[1].abs() <= 10_000.0
        }
    }
}

fn fmt(value: f64) -> String {
    format!("{value:.3}")
}

pub fn build_incremental_jog(
    profile: &MachineProfile,
    current: [f64; 2],
    delta: [f64; 2],
    feed_mm_min: f64,
) -> Result<ExecutionSnapshot, String> {
    profile.validate()?;
    let current = finite_pair(current, "Current position")?;
    let delta = finite_pair(delta, "Jog distance")?;
    let speed = feed(feed_mm_min)?;
    if delta == [0.0, 0.0] || delta.iter().any(|component| component.abs() > MAX_JOG) {
        return Err("Choose a nonzero jog of at most 100 mm per axis".into());
    }
    let rounded = [
        (delta[0] * 1_000.0).round() / 1_000.0,
        (delta[1] * 1_000.0).round() / 1_000.0,
    ];
    if rounded == [0.0, 0.0] {
        return Err("Jog is smaller than 0.001 mm".into());
    }
    let target = [current[0] + rounded[0], current[1] + rounded[1]];
    if !inside(profile, current) || !inside(profile, target) {
        return Err("Jog would leave the declared machine workspace".into());
    }
    ExecutionSnapshot::from_bytes(Arc::new(
        format!(
            "$J=G21 G91 X{} Y{} F{}\n",
            fmt(rounded[0]),
            fmt(rounded[1]),
            fmt(speed)
        )
        .into_bytes(),
    ))
}

pub fn build_absolute_jog(
    profile: &MachineProfile,
    current: [f64; 2],
    target: [f64; 2],
    feed_mm_min: f64,
) -> Result<ExecutionSnapshot, String> {
    profile.validate()?;
    let current = finite_pair(current, "Current position")?;
    let target = finite_pair(target, "Target position")?;
    let speed = feed(feed_mm_min)?;
    if !inside(profile, current) || !inside(profile, target) {
        return Err("Move would leave the declared machine workspace".into());
    }
    if matches!(profile.coordinate_mode, CoordinateMode::ManualPositioning)
        && ((target[0] - current[0]).abs() > MAX_JOG || (target[1] - current[1]).abs() > MAX_JOG)
    {
        return Err("Manual Go is limited to 100 mm per axis".into());
    }
    if target == current {
        return Err("The controller is already at the requested position".into());
    }
    ExecutionSnapshot::from_bytes(Arc::new(
        format!(
            "$J=G21 G90 X{} Y{} F{}\n",
            fmt(target[0]),
            fmt(target[1]),
            fmt(speed)
        )
        .into_bytes(),
    ))
}

pub fn build_set_origin(current: [f64; 2]) -> Result<ExecutionSnapshot, String> {
    finite_pair(current, "Current position")?;
    ExecutionSnapshot::from_bytes(Arc::new(b"M5\nS0\nG10 L20 P1 X0 Y0\n".to_vec()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OriginAction {
    Set,
    Clear,
    Restore([i32; 2]),
}

impl OriginAction {
    pub(crate) fn snapshot(self, current: [f64; 2]) -> Result<ExecutionSnapshot, String> {
        finite_pair(current, "Current position")?;
        match self {
            Self::Set => build_set_origin(current),
            Self::Restore(xy) => {
                let [x, y] = xy.map(|v| f64::from(v) / 1000.);
                ExecutionSnapshot::from_bytes(Arc::new(
                    format!("M5\nS0\nG10 L2 P1 X{x:.3} Y{y:.3}\n").into_bytes(),
                ))
            }
            Self::Clear => {
                ExecutionSnapshot::from_bytes(Arc::new(b"M5\nS0\nG10 L2 P1 X0 Y0\n".to_vec()))
            }
        }
    }

    pub(crate) fn verifies(
        self,
        before: super::CoordinateObservation,
        after: super::CoordinateObservation,
    ) -> bool {
        let equal = |left, right| {
            super::quantize_frame_point(left)
                .ok()
                .zip(super::quantize_frame_point(right).ok())
                .is_some_and(|(a, b)| a == b)
        };
        after.idle
            && equal(before.machine_mm, after.machine_mm)
            && match self {
                Self::Set => equal(after.work_mm, [0., 0.]),
                Self::Clear => equal(after.wco_mm, [0., 0.]),
                Self::Restore(xy) => equal(after.wco_mm, xy.map(|v| f64::from(v) / 1000.)),
            }
    }
}

#[derive(Clone, Debug)]
pub struct OriginAdmission {
    pub(crate) profile: MachineProfile,
    pub(crate) connection_epoch: u64,
    pub(crate) coordinates: super::CoordinateObservation,
}

impl OriginAdmission {
    pub fn offsets(&self, action: OriginAction) -> ([f64; 2], [f64; 2]) {
        (
            self.coordinates.wco_mm,
            match action {
                OriginAction::Set => self.coordinates.machine_mm,
                OriginAction::Clear => [0.; 2],
                OriginAction::Restore(xy) => xy.map(|v| f64::from(v) / 1000.),
            },
        )
    }

    pub fn position_mm(&self) -> [f64; 2] {
        self.coordinates.work_mm
    }

    pub(crate) fn current(
        &self,
        profile: &MachineProfile,
        epoch: u64,
        coordinates: super::CoordinateObservation,
        now_ms: u64,
        same_session: bool,
    ) -> bool {
        self.profile == *profile
            && self.connection_epoch == epoch
            && coordinates.idle
            && now_ms >= coordinates.observed_ms
            && now_ms - coordinates.observed_ms <= 2_000
            && (!same_session
                || (self.coordinates.basis_compatible(coordinates)
                    && coordinates.sequence >= self.coordinates.sequence))
            && [
                self.coordinates.work_mm,
                self.coordinates.machine_mm,
                self.coordinates.wco_mm,
            ]
            .into_iter()
            .zip([
                coordinates.work_mm,
                coordinates.machine_mm,
                coordinates.wco_mm,
            ])
            .all(|(a, b)| {
                super::quantize_frame_point(a)
                    .ok()
                    .zip(super::quantize_frame_point(b).ok())
                    .is_some_and(|(a, b)| a == b)
            })
    }
}

pub fn build_home(profile: &MachineProfile) -> Result<ExecutionSnapshot, String> {
    profile.validate()?;
    if profile.homing != HomingAssumption::ControllerConfigured {
        return Err("Home is unavailable for a manual-positioning device".into());
    }
    ExecutionSnapshot::from_bytes(Arc::new(b"M5\nS0\n$H\n".to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::{CoordinateMode, OriginCorner};

    fn profile() -> MachineProfile {
        MachineProfile {
            id: "virtual".into(),
            name: "Virtual".into(),
            serial_port: "virtual://grbl".into(),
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

    #[test]
    fn jog_is_laser_off_bounded_and_quantized() {
        let snapshot =
            build_incremental_jog(&profile(), [10.0, 20.0], [0.0006, -5.0], 1_500.0).unwrap();
        let bytes = snapshot.program.memory_bytes().unwrap();
        assert_eq!(&**bytes, b"$J=G21 G91 X0.001 Y-5.000 F1500.000\n");
        assert!(build_incremental_jog(&profile(), [0.0, 0.0], [-1.0, 0.0], 500.0).is_err());
        let text = std::str::from_utf8(bytes).unwrap();
        assert!(!text.contains("M3") && !text.contains("M4") && !text.contains(" S"));
    }

    #[test]
    fn absolute_positioning_is_laser_off_and_uses_reviewed_g54_target() {
        let snapshot =
            build_absolute_jog(&profile(), [12.0, 30.0], [40.1254, 80.5], 900.0).unwrap();
        let bytes = snapshot.program.memory_bytes().unwrap();
        assert_eq!(&**bytes, b"$J=G21 G90 X40.125 Y80.500 F900.000\n");
        let text = std::str::from_utf8(bytes).unwrap();
        assert!(!text.contains("M3") && !text.contains("M4") && !text.contains(" S"));
        assert!(build_absolute_jog(&profile(), [12.0, 30.0], [401.0, 80.5], 900.0).is_err());
    }

    #[test]
    fn origin_actions_have_distinct_exact_nonmotion_bytes_and_result_proofs() {
        let before = super::super::CoordinateObservation {
            work_mm: [20., 30.],
            machine_mm: [25., 37.],
            wco_mm: [5., 7.],
            observed_ms: 10,
            basis_revision: 1,
            sequence: 1,
            idle: true,
        };
        let set = super::super::CoordinateObservation {
            work_mm: [0., 0.],
            wco_mm: [25., 37.],
            sequence: 2,
            ..before
        };
        let clear = super::super::CoordinateObservation {
            work_mm: [25., 37.],
            wco_mm: [0., 0.],
            sequence: 2,
            ..before
        };
        assert!(OriginAction::Set.verifies(before, set));
        assert!(OriginAction::Clear.verifies(before, clear));
        assert!(!OriginAction::Set.verifies(before, clear));
        assert!(!OriginAction::Clear.verifies(before, set));
        assert!(!OriginAction::Set.verifies(
            before,
            super::super::CoordinateObservation {
                machine_mm: [26., 37.],
                ..set
            }
        ));
        assert!(!OriginAction::Set.verifies(
            before,
            super::super::CoordinateObservation { idle: false, ..set }
        ));
        assert_eq!(
            &**OriginAction::Clear
                .snapshot(before.work_mm)
                .unwrap()
                .program
                .memory_bytes()
                .unwrap(),
            b"M5\nS0\nG10 L2 P1 X0 Y0\n"
        );
        let admission = OriginAdmission {
            profile: profile(),
            connection_epoch: 4,
            coordinates: before,
        };
        assert!(admission.current(&profile(), 4, before, 11, true));
        assert!(!admission.current(&profile(), 4, before, 2011, true));
        assert!(!admission.current(&profile(), 4, before, 9, true));
        assert!(!admission.current(&profile(), 5, before, 11, true));
        assert!(!admission.current(
            &profile(),
            4,
            super::super::CoordinateObservation {
                basis_revision: 2,
                ..before
            },
            11,
            true
        ));
    }

    #[test]
    fn home_requires_explicit_controller_configuration() {
        assert!(build_home(&profile()).is_err());
        let mut configured = profile();
        configured.homing = HomingAssumption::ControllerConfigured;
        let snapshot = build_home(&configured).unwrap();
        assert_eq!(&**snapshot.program.memory_bytes().unwrap(), b"M5\nS0\n$H\n");
    }
}
