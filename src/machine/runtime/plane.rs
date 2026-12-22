//! The declared bed must not follow a G54 write. Pin the observed XY offset,
//! never a position inferred from travel, WCO alone, or the selected corner.
use super::*;
use crate::machine::quantize_frame_point;
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::OnceLock,
};

const SHIFTED: &str =
    "G54 differs from the bed reference. Check the device and restore the reference in Position.";
const UNKNOWN: &str = "Cannot verify the stored bed reference for this device.";

#[derive(Clone, Default)]
pub(super) struct Plane {
    path: Option<PathBuf>,
    reference: Arc<OnceLock<Result<Reference, String>>>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
struct Reference {
    profile: String,
    port: String,
    g54_um: [i32; 2],
}

impl Reference {
    fn load_or_create(self, path: &Path) -> Result<Self, String> {
        let read = || -> Result<Self, String> {
            let mut bytes = Vec::new();
            fs::File::open(path)
                .and_then(|f| f.take(4097).read_to_end(&mut bytes))
                .map_err(|_| UNKNOWN)?;
            if bytes.len() > 4096 {
                return Err(UNKNOWN.into());
            }
            let saved: Self = serde_json::from_slice(&bytes).map_err(|_| UNKNOWN)?;
            if saved.profile != self.profile
                || saved.g54_um.iter().any(|v| v.unsigned_abs() > 10_000_000)
            {
                return Err(UNKNOWN.into());
            }
            Ok(saved)
        };
        fs::create_dir_all(path.parent().ok_or(UNKNOWN)?).map_err(|_| UNKNOWN)?;
        match fs::File::create_new(path) {
            Ok(mut file) => {
                let bytes = serde_json::to_vec(&self).map_err(|_| UNKNOWN)?;
                file.write_all(&bytes)
                    .and_then(|_| file.sync_all())
                    .map_err(|_| UNKNOWN)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return Err(UNKNOWN.into()),
        }
        read()
    }
}

fn g54(observation: &ControllerObservation) -> Result<[i32; 2], String> {
    let basis = observation.coordinate_basis;
    if basis.g92_mm[..2] != [0., 0.] {
        return Err(UNKNOWN.into());
    }
    quantize_frame_point([basis.g54_mm[0], basis.g54_mm[1]])
}

impl Plane {
    pub(super) fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            ..Self::default()
        }
    }
    pub(super) fn bind(&self, profile: &MachineProfile, observation: &ControllerObservation) {
        self.reference.get_or_init(|| {
            let value = Reference {
                profile: profile.id.clone(),
                port: profile.serial_port.clone(),
                g54_um: g54(observation)?,
            };
            if let Some(path) = &self.path {
                value.load_or_create(path)
            } else {
                Ok(value)
            }
        });
    }
    fn reference(&self) -> Result<&Reference, String> {
        self.reference
            .get()
            .ok_or(UNKNOWN)?
            .as_ref()
            .map_err(Clone::clone)
    }
    pub(super) fn check(&self, wco: [f64; 2]) -> Result<(), String> {
        if self.reference()?.g54_um != quantize_frame_point(wco)? {
            return Err(SHIFTED.into());
        }
        Ok(())
    }
    pub(super) fn verify(&self, obs: &ControllerObservation) -> Result<(), String> {
        if self.reference()?.g54_um != g54(obs)? {
            return Err(SHIFTED.into());
        }
        Ok(())
    }
    pub(super) fn validate_write(
        &self,
        action: OriginAction,
        admission: &OriginAdmission,
        obs: &ControllerObservation,
    ) -> Result<(), String> {
        let saved = self.reference()?;
        if g54(obs)? != quantize_frame_point(admission.coordinates.wco_mm)? {
            return Err(UNKNOWN.into());
        }
        if let OriginAction::Restore(offset) = action {
            if saved.g54_um != offset
                || saved.port != admission.profile.serial_port
                || saved.profile != admission.profile.id
            {
                return Err(UNKNOWN.into());
            }
        }
        Ok(())
    }
}

pub(super) fn requires_plane(snapshot: &ExecutionSnapshot) -> bool {
    !is_read_only_observation_snapshot(snapshot)
        && !snapshot.program.memory_bytes().is_some_and(|bytes| {
            matches!(
                bytes.as_slice(),
                b"M9\n" | b"(SL air off)\n" | b"M5\n" | b"M5\nS0\n"
            )
        })
}

impl RuntimeHandle {
    pub(crate) fn require_bed_reference(&self) -> Result<(), String> {
        if let Some(obs) = self.status.observation.as_ref() {
            self.controls.plane.verify(obs)?;
            if let Some(coords) = self.status.coordinates {
                self.controls.plane.check(coords.wco_mm)?;
            }
        }
        Ok(())
    }
    pub(crate) fn restore_bed_action(&self, profile: &MachineProfile) -> Option<OriginAction> {
        let saved = self.controls.plane.reference().ok()?;
        (self.require_bed_reference().is_err()
            && saved.profile == profile.id
            && saved.port == profile.serial_port)
            .then_some(OriginAction::Restore(saved.g54_um))
    }
}

impl Plane {
    pub(super) fn macro_shift(
        &self,
        coords: CoordinateObservation,
        obs: &ControllerObservation,
    ) -> Result<[f64; 2], String> {
        let reference = self.reference()?.g54_um;
        let current = g54(obs)?;
        if current != quantize_frame_point(coords.wco_mm)? {
            return Err(UNKNOWN.into());
        }
        Ok(std::array::from_fn(|i| {
            (f64::from(current[i]) - f64::from(reference[i])) / 1000.
        }))
    }
}
