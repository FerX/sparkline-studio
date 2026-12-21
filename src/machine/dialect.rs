//! Closed set of qualified GRBL-family dialects served by the shared session.
//! A dialect names protocol identity and local wire rules only; it never grants
//! readiness or motion admission, which stay with controller observation.

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ControllerDialect {
    Grbl11f,
    Grbl11h,
    Falcon2Pro,
    GrblHalXyz,
    FluidNcLaser,
}

/// What a saved profile's `version_prefix` asks for. `Unknown` keeps the
/// rejected key visible instead of folding it into a supported dialect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirmwareExpectation<'a> {
    Automatic,
    Fixed(ControllerDialect),
    Unknown(&'a str),
}

impl<'a> FirmwareExpectation<'a> {
    pub const AUTOMATIC_KEY: &'static str = "auto";

    pub(super) fn accepts(self, dialect: ControllerDialect) -> bool {
        matches!(self, Self::Automatic) || self == Self::Fixed(dialect)
    }

    pub fn from_key(key: &'a str) -> Self {
        if key == Self::AUTOMATIC_KEY {
            Self::Automatic
        } else {
            ControllerDialect::from_key(key).map_or(Self::Unknown(key), Self::Fixed)
        }
    }
}

pub(crate) struct DialectSpec {
    /// Persisted profile value and connection-bound wire key.
    pub(crate) key: &'static str,
    /// Wait for each line's acknowledgement before sending the next line. The
    /// shared receive-credit limit applies in addition, never instead.
    pub(crate) one_line_per_ack: bool,
    /// Static limits only. Fresh observations still govern each operation.
    pub(super) parameter_writes: bool,
    pub(super) extended_rx_credit: bool,
    pub(super) manual_only: Option<super::firmware::ExtendedFamily>,
}

impl ControllerDialect {
    /// Selector order.
    pub const ALL: [Self; 5] = [
        Self::Grbl11f,
        Self::Grbl11h,
        Self::Falcon2Pro,
        Self::GrblHalXyz,
        Self::FluidNcLaser,
    ];

    pub(crate) const fn spec(self) -> &'static DialectSpec {
        match self {
            Self::Grbl11f => &DialectSpec {
                key: "1.1f",
                parameter_writes: true,
                extended_rx_credit: true,
                manual_only: None,
                one_line_per_ack: false,
            },
            Self::Grbl11h => &DialectSpec {
                key: "1.1h",
                parameter_writes: true,
                extended_rx_credit: true,
                manual_only: None,
                one_line_per_ack: false,
            },
            Self::Falcon2Pro => &DialectSpec {
                key: "creality-falcon2-pro",
                parameter_writes: false,
                extended_rx_credit: false,
                manual_only: None,
                one_line_per_ack: false,
            },
            Self::GrblHalXyz => &DialectSpec {
                key: "grblhal-xyz",
                parameter_writes: false,
                extended_rx_credit: false,
                manual_only: Some(super::firmware::ExtendedFamily::GrblHal),
                one_line_per_ack: false,
            },
            Self::FluidNcLaser => &DialectSpec {
                key: "fluidnc-laser",
                parameter_writes: false,
                extended_rx_credit: false,
                manual_only: Some(super::firmware::ExtendedFamily::FluidNc),
                one_line_per_ack: true,
            },
        }
    }

    pub const fn key(self) -> &'static str {
        self.spec().key
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|dialect| dialect.key() == key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_exactly_the_persisted_profile_values_in_selector_order() {
        assert_eq!(
            ControllerDialect::ALL.map(ControllerDialect::key),
            [
                "1.1f",
                "1.1h",
                "creality-falcon2-pro",
                "grblhal-xyz",
                "fluidnc-laser"
            ]
        );
        for dialect in ControllerDialect::ALL {
            assert_eq!(ControllerDialect::from_key(dialect.key()), Some(dialect));
        }
    }

    #[test]
    fn expectation_distinguishes_automatic_fixed_and_unknown_keys() {
        assert_eq!(
            FirmwareExpectation::from_key("auto"),
            FirmwareExpectation::Automatic
        );
        for dialect in ControllerDialect::ALL {
            assert_eq!(
                FirmwareExpectation::from_key(dialect.key()),
                FirmwareExpectation::Fixed(dialect)
            );
        }
        for key in [
            "",
            "Auto",
            "AUTO",
            " auto",
            "1.1",
            "1.1g",
            "1.1h.20190825",
            "1.1H",
            "grblhal",
            "fluidnc",
            "FluidNC-laser",
            "creality-falcon2-pro ",
        ] {
            assert_eq!(
                FirmwareExpectation::from_key(key),
                FirmwareExpectation::Unknown(key),
                "{key:?}"
            );
            assert_eq!(ControllerDialect::from_key(key), None, "{key:?}");
        }
    }

    #[test]
    fn only_fluidnc_sends_one_line_per_acknowledgement() {
        for dialect in ControllerDialect::ALL {
            assert_eq!(
                dialect.spec().one_line_per_ack,
                dialect == ControllerDialect::FluidNcLaser
            );
        }
    }
}
