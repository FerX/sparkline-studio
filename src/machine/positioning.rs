//! Pure page-local positioning helpers for reviewed laser-off moves.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PositionAnchor {
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl PositionAnchor {
    pub const ALL: [Self; 9] = [
        Self::TopLeft,
        Self::TopCenter,
        Self::TopRight,
        Self::CenterLeft,
        Self::Center,
        Self::CenterRight,
        Self::BottomLeft,
        Self::BottomCenter,
        Self::BottomRight,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::TopLeft => "Top left",
            Self::TopCenter => "Top center",
            Self::TopRight => "Top right",
            Self::CenterLeft => "Center left",
            Self::Center => "Center",
            Self::CenterRight => "Center right",
            Self::BottomLeft => "Bottom left",
            Self::BottomCenter => "Bottom center",
            Self::BottomRight => "Bottom right",
        }
    }
}

fn valid_bounds(bounds: [f64; 4]) -> Result<[f64; 4], String> {
    if bounds.iter().any(|value| !value.is_finite())
        || bounds[0] > bounds[2]
        || bounds[1] > bounds[3]
    {
        return Err("Selection bounds must be finite and ordered".into());
    }
    Ok(bounds)
}

pub fn selection_envelope(bounds: impl IntoIterator<Item = [f64; 4]>) -> Result<[f64; 4], String> {
    let mut bounds = bounds.into_iter();
    let mut envelope = valid_bounds(bounds.next().ok_or("Select at least one object")?)?;
    for candidate in bounds {
        let candidate = valid_bounds(candidate)?;
        envelope[0] = envelope[0].min(candidate[0]);
        envelope[1] = envelope[1].min(candidate[1]);
        envelope[2] = envelope[2].max(candidate[2]);
        envelope[3] = envelope[3].max(candidate[3]);
    }
    Ok(envelope)
}

pub fn anchor_point(bounds: [f64; 4], anchor: PositionAnchor) -> Result<[f64; 2], String> {
    let [left, top, right, bottom] = valid_bounds(bounds)?;
    let center = [(left + right) * 0.5, (top + bottom) * 0.5];
    Ok(match anchor {
        PositionAnchor::TopLeft => [left, top],
        PositionAnchor::TopCenter => [center[0], top],
        PositionAnchor::TopRight => [right, top],
        PositionAnchor::CenterLeft => [left, center[1]],
        PositionAnchor::Center => center,
        PositionAnchor::CenterRight => [right, center[1]],
        PositionAnchor::BottomLeft => [left, bottom],
        PositionAnchor::BottomCenter => [center[0], bottom],
        PositionAnchor::BottomRight => [right, bottom],
    })
}

/// Validate a canvas target in active-Page-local G54 coordinates.
/// `Page::origin` is deliberately absent: it is workspace presentation only.
pub fn validate_page_target(point: [f64; 2], page_size: [f64; 2]) -> Result<[f64; 2], String> {
    if point
        .iter()
        .chain(page_size.iter())
        .any(|value| !value.is_finite())
        || page_size[0] <= 0.0
        || page_size[1] <= 0.0
    {
        return Err("Page target and size must be finite".into());
    }
    if point[0] < 0.0 || point[1] < 0.0 || point[0] > page_size[0] || point[1] > page_size[1] {
        return Err("Choose a point inside the active Page".into());
    }
    Ok(point)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_nine_anchors_are_exact() {
        let bounds = [10.0, 20.0, 30.0, 60.0];
        let expected = [
            [10.0, 20.0],
            [20.0, 20.0],
            [30.0, 20.0],
            [10.0, 40.0],
            [20.0, 40.0],
            [30.0, 40.0],
            [10.0, 60.0],
            [20.0, 60.0],
            [30.0, 60.0],
        ];
        for (anchor, expected) in PositionAnchor::ALL.into_iter().zip(expected) {
            assert_eq!(anchor_point(bounds, anchor).unwrap(), expected);
        }
    }

    #[test]
    fn envelope_combines_distinct_selected_objects() {
        assert_eq!(
            selection_envelope([[20.0, 30.0, 40.0, 50.0], [5.0, 10.0, 25.0, 70.0]]).unwrap(),
            [5.0, 10.0, 40.0, 70.0]
        );
        assert!(selection_envelope([]).is_err());
    }

    #[test]
    fn page_target_is_local_and_bounded() {
        assert_eq!(
            validate_page_target([0.0, 400.0], [400.0, 400.0]).unwrap(),
            [0.0, 400.0]
        );
        assert!(validate_page_target([-0.001, 1.0], [400.0, 400.0]).is_err());
        assert!(validate_page_target([401.0, 1.0], [400.0, 400.0]).is_err());
    }
}
