//! Explicit protocol release recognition; recognition never grants motion admission.
use super::ControllerDialect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GrblRelease {
    V11f,
    V11h,
}
impl GrblRelease {
    pub(crate) fn from_profile(value: &str) -> Option<Self> {
        match value {
            "1.1f" => Some(Self::V11f),
            "1.1h" => Some(Self::V11h),
            _ => None,
        }
    }
    pub(crate) fn from_report(value: &str) -> Option<Self> {
        if let Some(release) = Self::reported(value) {
            return Some(release);
        }
        let (release, build) = value.rsplit_once('.')?;
        if build.is_empty() || !build.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        Self::reported(release)
    }
    /// Upstream 1.1g (June 2018 to August 2019) is the development line that
    /// became 1.1h and speaks the same protocol; it is served as 1.1h. It is
    /// not a profile value.
    fn reported(release: &str) -> Option<Self> {
        if release == "1.1g" {
            Some(Self::V11h)
        } else {
            Self::from_profile(release)
        }
    }
}

/// A vendor signature in $I is stronger evidence than the shared GRBL release.
pub(crate) fn creality_falcon2_pro_build(line: &str) -> Option<&str> {
    let build = line
        .strip_prefix("[software versions: ")?
        .strip_suffix(']')?;
    let suffix = build.strip_prefix("CV50-Pro-MASTER-Release")?;
    (suffix.is_empty() || suffix.starts_with(' ')).then_some(build)
}

/// Only completed observations reach this boundary. Vendor signatures must
/// agree with one another and, for upstream-compatible builds, the banner.
pub(super) fn identify(banner: &str, build: &super::BuildObservation) -> Option<ControllerDialect> {
    let falcon = build.creality_build.is_some();
    match (falcon, build.grblhal_xyz, build.fluidnc_laser) {
        (false, false, true) => return Some(ControllerDialect::FluidNcLaser),
        (true, true, _) | (true, _, true) | (_, true, true) => return None,
        _ => {}
    }
    let release = GrblRelease::from_report(banner)?;
    if GrblRelease::from_report(&build.version) != Some(release) {
        return None;
    }
    if falcon {
        return (release == GrblRelease::V11f).then_some(ControllerDialect::Falcon2Pro);
    }
    if build.grblhal_xyz {
        return Some(ControllerDialect::GrblHalXyz);
    }
    Some(match release {
        GrblRelease::V11f => ControllerDialect::Grbl11f,
        GrblRelease::V11h => ControllerDialect::Grbl11h,
    })
}

pub(crate) const CV50_PRO_DAMAGED_G54_BUILD: &str = "CV50-Pro-MASTER-Release V1.0.0 20231204-1353";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExtendedFamily {
    FluidNc,
    GrblHal,
}

impl ExtendedFamily {
    pub(crate) fn from_banner(line: &str) -> Option<Self> {
        if let Some((release, help)) = line
            .strip_prefix("GrblHAL ")
            .and_then(|rest| rest.split_once(' '))
        {
            if GrblRelease::from_report(release).is_some() && help == "['$' or '$HELP' for help]" {
                return Some(Self::GrblHal);
            }
        }
        Self::fluidnc_banner(line)
    }

    pub(crate) fn fluidnc_banner(line: &str) -> Option<Self> {
        let (compatibility, rest) = line.strip_prefix("Grbl ")?.split_once(" [FluidNC ")?;
        (numeric_compatibility_token(compatibility) && rest.ends_with(" '$' for help]"))
            .then_some(Self::FluidNc)
    }

    pub(crate) fn from_build_record(line: &str) -> Option<Self> {
        if line == "[FIRMWARE:grblHAL]" {
            return Some(Self::GrblHal);
        }
        let ver = line.strip_prefix("[VER:")?.strip_suffix(']')?;
        let (compatibility, build) = ver.split_once(" FluidNC ")?;
        let (build, _) = build.split_once(':')?;
        (numeric_compatibility_token(compatibility) && !build.trim().is_empty())
            .then_some(Self::FluidNc)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::FluidNc => "FluidNC",
            Self::GrblHal => "grblHAL",
        }
    }
}

fn numeric_compatibility_token(value: &str) -> bool {
    value
        .split('.')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn documented_release_and_numeric_build_are_distinct_from_lookalikes() {
        for (value, release) in [
            ("1.1f", GrblRelease::V11f),
            ("1.1f.20170801", GrblRelease::V11f),
            ("1.1h", GrblRelease::V11h),
            ("1.1h.20190825", GrblRelease::V11h),
            ("1.1g", GrblRelease::V11h),
            ("1.1g.20181112", GrblRelease::V11h),
        ] {
            assert_eq!(GrblRelease::from_report(value), Some(release));
        }
        for value in [
            "1.1",
            "1.1e",
            "1.1g.",
            "1.3a",
            "1.1hacked",
            "1.1h.",
            "1.1h.nan",
            "1.1h.20190825.extra",
            "1.1h. 20190825",
            "1.1h.20190825\n",
            "FluidNC v3.9.0",
            "grblHAL 1.1f",
        ] {
            assert_eq!(GrblRelease::from_report(value), None, "{value:?}");
        }
    }
}
