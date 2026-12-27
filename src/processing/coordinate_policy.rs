pub(super) const WORKSPACE_ERROR: &str = "Plan coordinates exceed the declared machine workspace";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CoordinatePolicy {
    #[default]
    DeclaredBounds,
    ManualPositioning,
}

impl CoordinatePolicy {
    pub fn validate_point(self, point: [i32; 2], workspace: [f64; 2]) -> Result<(), String> {
        if workspace
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.0 || *value > 100_000.0)
        {
            return Err("Invalid machine workspace".into());
        }

        match self {
            Self::DeclaredBounds => {
                if point.iter().enumerate().any(|(axis, value)| {
                    *value < 0 || f64::from(*value) / 1_000.0 > workspace[axis]
                }) {
                    return Err(WORKSPACE_ERROR.into());
                }
            }
            Self::ManualPositioning => {
                const LIMIT_UM: i64 = 10_000_000;
                if point.iter().any(|value| i64::from(*value).abs() > LIMIT_UM) {
                    return Err("Point exceeds the manual coordinate limit".into());
                }
            }
        }
        Ok(())
    }

    pub const fn hash_tag(self) -> u8 {
        match self {
            Self::DeclaredBounds => 0,
            Self::ManualPositioning => 1,
        }
    }
}

#[cfg(test)]
pub fn signed_mm(value: i32) -> String {
    let value = i64::from(value);
    let negative = value < 0;
    let magnitude = value.abs();
    let prefix = if negative { "-" } else { "" };
    format!("{prefix}{}.{:03}", magnitude / 1_000, magnitude % 1_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKSPACE: [f64; 2] = [400.0, 300.0];

    #[test]
    fn quality870_exact_decimal_edge_is_inside() {
        for um in [32_010, 64_020, 128_010, 256_020] {
            let mm = f64::from(um) / 1000.;
            let p = CoordinatePolicy::DeclaredBounds;
            p.validate_point([um, um], [mm; 2]).unwrap();
            assert!(p.validate_point([um + 1, um], [mm; 2]).is_err());
            assert!(p.validate_point([um, um], [mm, mm - 0.0001]).is_err());
        }
    }
    #[test]
    fn declared_bounds_accept_edges_and_reject_negative_axes_or_overrun() {
        let policy = CoordinatePolicy::DeclaredBounds;
        policy.validate_point([0, 0], WORKSPACE).unwrap();
        policy
            .validate_point([400_000, 300_000], WORKSPACE)
            .unwrap();
        assert!(policy.validate_point([-1, 0], WORKSPACE).is_err());
        assert!(policy.validate_point([0, -1], WORKSPACE).is_err());
        assert!(policy.validate_point([400_001, 0], WORKSPACE).is_err());
        assert!(policy.validate_point([0, 300_001], WORKSPACE).is_err());
    }

    #[test]
    fn manual_positioning_accepts_signed_limits_and_rejects_one_beyond() {
        let policy = CoordinatePolicy::ManualPositioning;
        for point in [
            [-10_000_000, 0],
            [10_000_000, 0],
            [0, -10_000_000],
            [0, 10_000_000],
            [-5_000, 3_000],
        ] {
            policy.validate_point(point, WORKSPACE).unwrap();
        }
        assert!(policy.validate_point([-10_000_001, 0], WORKSPACE).is_err());
        assert!(policy.validate_point([10_000_001, 0], WORKSPACE).is_err());
        assert!(policy.validate_point([0, -10_000_001], WORKSPACE).is_err());
        assert!(policy.validate_point([0, 10_000_001], WORKSPACE).is_err());
    }

    #[test]
    fn both_policies_reject_invalid_workspaces() {
        for workspace in [
            [0.0, 1.0],
            [-1.0, 1.0],
            [f64::NAN, 1.0],
            [f64::INFINITY, 1.0],
            [100_000.001, 1.0],
        ] {
            assert!(CoordinatePolicy::DeclaredBounds
                .validate_point([0, 0], workspace)
                .is_err());
            assert!(CoordinatePolicy::ManualPositioning
                .validate_point([0, 0], workspace)
                .is_err());
        }
    }

    #[test]
    fn default_and_hash_tags_are_stable() {
        assert_eq!(
            CoordinatePolicy::default(),
            CoordinatePolicy::DeclaredBounds
        );
        assert_eq!(CoordinatePolicy::DeclaredBounds.hash_tag(), 0);
        assert_eq!(CoordinatePolicy::ManualPositioning.hash_tag(), 1);
    }

    #[test]
    fn signed_formatter_is_exact_and_never_wraps_unsigned() {
        assert_eq!(signed_mm(0), "0.000");
        assert_eq!(signed_mm(1), "0.001");
        assert_eq!(signed_mm(-1), "-0.001");
        assert_eq!(signed_mm(5_000), "5.000");
        assert_eq!(signed_mm(-5_000), "-5.000");
        assert_eq!(signed_mm(i32::MAX), "2147483.647");
        assert_eq!(signed_mm(i32::MIN), "-2147483.648");
        assert!(!signed_mm(-1).contains("4294967"));
        assert_ne!(signed_mm(0), "-0.000");
    }
}
