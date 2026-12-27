use super::FirmwareExpectation;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const PROFILE_CATALOG_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub enum CoordinateMode {
    DeclaredBounds,
    ManualPositioning,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum OriginCorner {
    #[default]
    LowerLeft,
    LowerRight,
    UpperLeft,
    UpperRight,
}

impl OriginCorner {
    pub const ALL: [Self; 4] = [
        Self::UpperLeft,
        Self::UpperRight,
        Self::LowerLeft,
        Self::LowerRight,
    ];

    pub fn label_key(self) -> &'static str {
        match self {
            Self::LowerLeft => "devices.origin_lower_left",
            Self::LowerRight => "devices.origin_lower_right",
            Self::UpperLeft => "devices.origin_upper_left",
            Self::UpperRight => "devices.origin_upper_right",
        }
    }

    pub fn signs(self) -> [f64; 2] {
        [
            if matches!(self, Self::LowerRight | Self::UpperRight) {
                -1.
            } else {
                1.
            },
            if matches!(self, Self::UpperLeft | Self::UpperRight) {
                -1.
            } else {
                1.
            },
        ]
    }

    /// Self-inverse workspace/native point map; vectors deliberately omit offsets.
    pub fn map_point(self, point: [f64; 2], workspace: [f64; 2]) -> [f64; 2] {
        let signs = self.signs();
        std::array::from_fn(|axis| {
            if signs[axis] < 0. {
                workspace[axis] - point[axis]
            } else {
                point[axis]
            }
        })
    }

    pub fn map_vector(self, vector: [f64; 2]) -> [f64; 2] {
        let signs = self.signs();
        std::array::from_fn(|axis| {
            if vector[axis] == 0. {
                0.
            } else {
                vector[axis] * signs[axis]
            }
        })
    }

    pub fn map_um(self, point: [i32; 2], workspace: [f64; 2]) -> Result<[i32; 2], String> {
        let extent = super::quantize_frame_point(workspace)?;
        let signs = self.signs();
        let mut result = point;
        for axis in 0..2 {
            if signs[axis] < 0. {
                result[axis] = extent[axis]
                    .checked_sub(point[axis])
                    .ok_or("Device coordinate overflow")?;
            }
        }
        Ok(result)
    }
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum HomingAssumption {
    #[default]
    Manual,
    ControllerConfigured,
}

/// State of the DTR and RTS lines while the port is open.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum ControlLines {
    /// Both lines active, as most senders and POSIX systems leave them.
    #[default]
    Asserted,
    /// Both lines inactive, for boards that must not see them.
    Released,
}

impl ControlLines {
    fn is_default(&self) -> bool {
        *self == Self::Asserted
    }
}

/// Serial speeds a profile may name; no speed is ever probed.
pub const SUPPORTED_BAUD_RATES: [u32; 9] = [
    9_600, 19_200, 38_400, 57_600, 115_200, 230_400, 250_000, 460_800, 921_600,
];

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MachineProfile {
    pub id: String,
    pub name: String,
    pub serial_port: String,
    pub baud: u32,
    pub workspace_mm: [f64; 2],
    pub s_max: u32,
    pub version_prefix: String,
    pub coordinate_mode: CoordinateMode,
    #[serde(default)]
    pub origin: OriginCorner,
    #[serde(default)]
    pub homing: HomingAssumption,
    /// Omitted from the file while default, so earlier builds still read it.
    #[serde(default, skip_serializing_if = "ControlLines::is_default")]
    pub control_lines: ControlLines,
}

/// Resolved only for an explicit connection. These values never change the
/// stored profile or its identity in a reviewed job.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum LocalConnection {
    Simulator,
    Serial(SerialConnection),
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct SerialConnection {
    pub(super) port: String,
    pub(super) baud: u32,
    pub(super) control_lines: ControlLines,
}

impl MachineProfile {
    pub(crate) const SIMULATOR_PORT: &'static str = "virtual://grbl";

    /// Quantize in the native work frame so reflecting back preserves the observed micrometre.
    pub(crate) fn work_to_page_um(&self, work_mm: [f64; 2]) -> Result<[i32; 2], String> {
        self.origin
            .map_um(super::quantize_frame_point(work_mm)?, self.workspace_mm)
    }

    pub(crate) fn is_simulator(&self) -> bool {
        self.serial_port == Self::SIMULATOR_PORT
    }

    pub(super) fn local_connection(&self) -> Result<LocalConnection, String> {
        self.validate()?;
        if self.is_simulator() {
            return Ok(LocalConnection::Simulator);
        }
        // Never reinterpret another protocol or a mistyped simulator as a
        // physical port. A rejected destination remains editable in catalog v1.
        if self.serial_port.contains("://") {
            return Err("Machine serial port is invalid".into());
        }
        Ok(LocalConnection::Serial(SerialConnection {
            port: self.serial_port.clone(),
            baud: self.baud,
            control_lines: self.control_lines,
        }))
    }

    pub const AUTOMATIC_FIRMWARE: &'static str = FirmwareExpectation::AUTOMATIC_KEY;

    /// Typed reading of the saved `version_prefix`; the stored string is unchanged.
    pub fn firmware_expectation(&self) -> FirmwareExpectation<'_> {
        FirmwareExpectation::from_key(&self.version_prefix)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.id.is_empty()
            || self.id.len() > 64
            || !self
                .id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        {
            return Err("Machine profile ID must be 1-64 ASCII letters, digits, '-' or '_'".into());
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 128 {
            return Err("Machine profile name must contain at most 128 characters".into());
        }
        if self.serial_port.is_empty()
            || self.serial_port.len() > 1_024
            || self.serial_port.contains('\0')
        {
            return Err("Machine serial port is invalid".into());
        }
        if !SUPPORTED_BAUD_RATES.contains(&self.baud) {
            return Err("Machine serial speed is not a supported baud rate".into());
        }
        if self
            .workspace_mm
            .iter()
            .any(|value| !value.is_finite() || *value <= 0. || *value > 100_000.)
        {
            return Err("Machine workspace must be finite and positive".into());
        }
        if !(1..=1_000_000).contains(&self.s_max) {
            return Err("Controller power maximum must be between 1 and 1,000,000".into());
        }
        match self.firmware_expectation() {
            FirmwareExpectation::Fixed(dialect)
                if dialect.spec().manual_only.is_some() && self.homing != HomingAssumption::Manual => Err(
                "This extended firmware profile requires manual positioning without homing".into(),
            ),
            FirmwareExpectation::Unknown(_) => Err(
                "Select Automatic, GRBL 1.1f, GRBL 1.1h, Creality Falcon2 Pro, grblHAL XYZ or FluidNC laser"
                    .into(),
            ),
            FirmwareExpectation::Automatic | FirmwareExpectation::Fixed(_) => Ok(()),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProfileCatalog {
    pub version: u32,
    pub profiles: Vec<MachineProfile>,
    pub default_profile: Option<String>,
    pub active_profile: Option<String>,
}

impl Default for ProfileCatalog {
    fn default() -> Self {
        Self {
            version: PROFILE_CATALOG_VERSION,
            profiles: vec![],
            default_profile: None,
            active_profile: None,
        }
    }
}

impl ProfileCatalog {
    pub fn validate(&self) -> Result<(), String> {
        if self.version != PROFILE_CATALOG_VERSION {
            return Err("Unsupported machine profile catalog version".into());
        }
        let mut ids = HashSet::new();
        for profile in &self.profiles {
            profile.validate()?;
            if !ids.insert(profile.id.as_str()) {
                return Err("Machine profile IDs must be unique".into());
            }
        }
        for selected in [&self.default_profile, &self.active_profile]
            .into_iter()
            .flatten()
        {
            if !ids.contains(selected.as_str()) {
                return Err("Selected machine profile does not exist".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(id: &str) -> MachineProfile {
        MachineProfile {
            id: id.into(),
            name: "Virtual GRBL".into(),
            serial_port: "/dev/virtual".into(),
            baud: 115_200,
            workspace_mm: [400., 400.],
            s_max: 1_000,
            version_prefix: "1.1h".into(),
            coordinate_mode: CoordinateMode::DeclaredBounds,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        }
    }

    #[test]
    fn ctrl824_local_connection_preserves_v1_serial_settings_and_simulator_identity() {
        let mut p = profile("bench");
        p.control_lines = ControlLines::Released;
        p.baud = 250_000;
        for path in ["COM6", r"\\.\COM12", "/dev/cu.usbmodem01", "/dev/ttyUSB0"] {
            p.serial_port = path.into();
            let original = serde_json::to_vec(&p).unwrap();
            let restored: MachineProfile = serde_json::from_slice(&original).unwrap();
            assert_eq!(
                restored.local_connection().unwrap(),
                LocalConnection::Serial(SerialConnection {
                    port: path.into(),
                    baud: 250_000,
                    control_lines: ControlLines::Released
                })
            );
            assert_eq!(original, serde_json::to_vec(&restored).unwrap());
        }
        p.serial_port = "virtual://grbl".into();
        assert_eq!(p.local_connection().unwrap(), LocalConnection::Simulator);
        p.baud = 0;
        assert!(p.local_connection().is_err());
    }

    #[test]
    fn profile_catalog_validates_stable_selection() {
        let valid = ProfileCatalog {
            version: PROFILE_CATALOG_VERSION,
            profiles: vec![profile("grbl-main")],
            default_profile: Some("grbl-main".into()),
            active_profile: Some("grbl-main".into()),
        };
        valid.validate().unwrap();
        let mut duplicate = valid.clone();
        duplicate.profiles.push(profile("grbl-main"));
        assert!(duplicate.validate().is_err());
        let mut missing = valid;
        missing.active_profile = Some("missing".into());
        assert!(missing.validate().is_err());
    }

    #[test]
    fn control_lines_stay_out_of_the_file_until_changed_and_speeds_are_a_closed_list() {
        let mut saved = profile("grbl-main");
        let json = serde_json::to_string(&saved).unwrap();
        assert!(!json.contains("control_lines"), "{json}");
        assert_eq!(
            serde_json::from_str::<MachineProfile>(&json).unwrap(),
            saved
        );
        saved.control_lines = ControlLines::Released;
        let json = serde_json::to_string(&saved).unwrap();
        assert!(json.contains(r#""control_lines":"Released""#), "{json}");
        assert_eq!(
            serde_json::from_str::<MachineProfile>(&json).unwrap(),
            saved
        );
        for baud in SUPPORTED_BAUD_RATES {
            saved.baud = baud;
            saved.validate().unwrap();
        }
        for baud in [0, 300, 115_201, 1_000_000] {
            saved.baud = baud;
            assert!(saved.validate().is_err(), "{baud}");
        }
    }

    #[test]
    fn legacy_profile_defaults_to_supported_origin_and_manual_homing() {
        let json = r#"{
          "id":"legacy","name":"Legacy GRBL","serial_port":"virtual://grbl",
          "baud":115200,"workspace_mm":[400.0,300.0],"s_max":1000,
          "version_prefix":"1.1h","coordinate_mode":"DeclaredBounds"
        }"#;
        let profile: MachineProfile = serde_json::from_str(json).unwrap();
        assert_eq!(profile.origin, OriginCorner::LowerLeft);
        assert_eq!(profile.homing, HomingAssumption::Manual);
        profile.validate().unwrap();
    }
}

#[cfg(test)]
mod origin_tests {
    use super::*;

    #[test]
    fn four_origins_round_trip_points_vectors_and_catalogs_336() {
        let size = [401.125, 279.375];
        for (corner, expected) in [
            (OriginCorner::LowerLeft, [17.25, 31.125]),
            (OriginCorner::LowerRight, [383.875, 31.125]),
            (OriginCorner::UpperLeft, [17.25, 248.25]),
            (OriginCorner::UpperRight, [383.875, 248.25]),
        ] {
            let point = [17.25, 31.125];
            assert_eq!(corner.map_point(point, size), expected);
            assert_eq!(corner.map_point(expected, size), point);
            let vector = [3.5, -7.25];
            assert_eq!(corner.map_vector(corner.map_vector(vector)), vector);
            let delta = corner.map_point([point[0] + vector[0], point[1] + vector[1]], size);
            assert_eq!(
                [delta[0] - expected[0], delta[1] - expected[1]],
                corner.map_vector(vector)
            );
            let um = [17_250, 31_125];
            assert_eq!(
                corner
                    .map_um(corner.map_um(um, size).unwrap(), size)
                    .unwrap(),
                um
            );
            let mut profile: MachineProfile = serde_json::from_str(r#"{"id":"fixture","name":"Fixture","serial_port":"virtual://grbl","baud":115200,"workspace_mm":[401.125,279.375],"s_max":1000,"version_prefix":"1.1h","coordinate_mode":"DeclaredBounds"}"#).unwrap();
            profile.origin = corner;
            let catalog = ProfileCatalog {
                profiles: vec![profile],
                ..Default::default()
            };
            let loaded: ProfileCatalog =
                serde_json::from_slice(&serde_json::to_vec(&catalog).unwrap()).unwrap();
            loaded.validate().unwrap();
            assert_eq!(loaded, catalog);
        }
        assert!(OriginCorner::LowerRight
            .map_um([i32::MIN, 0], size)
            .is_err());
    }
}

#[cfg(test)]
mod firmware_family_regression {
    use super::*;
    #[test]
    fn upstream_grbl11f_profile_can_reach_observation_without_claiming_readiness() {
        let profile: MachineProfile = serde_json::from_str(r#"{"id":"grbl11f","name":"GRBL 1.1f fixture","serial_port":"virtual://grbl","baud":115200,"workspace_mm":[400,415],"s_max":1000,"version_prefix":"1.1f","coordinate_mode":"DeclaredBounds"}"#).unwrap();
        assert!(
            profile.validate().is_ok(),
            "a documented GRBL1.1 release must reach capability observation"
        );
    }
}
