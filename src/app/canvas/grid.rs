//! Display decimation of the visual grid on the original snap lattice.

const MIN_GRID_SPACING_PHYSICAL_PX: f64 = 16.0;
const MAX_DISPLAY_GRID_LINES: usize = 4_096;

pub(super) fn adaptive_grid_step(
    base_mm: f64,
    zoom: f64,
    pixels_per_point: f64,
    page_size_mm: [f64; 2],
) -> Option<f64> {
    if !base_mm.is_finite()
        || base_mm <= 0.0
        || !zoom.is_finite()
        || zoom <= 0.0
        || !pixels_per_point.is_finite()
        || pixels_per_point <= 0.0
        || page_size_mm
            .iter()
            .any(|value| !value.is_finite() || *value < 0.0)
    {
        return None;
    }
    let physical_base = base_mm * zoom * pixels_per_point;
    if !physical_base.is_finite() || physical_base <= 0.0 {
        return None;
    }
    let spacing_ratio = (MIN_GRID_SPACING_PHYSICAL_PX / physical_base).max(1.0);
    let line_budget = (MAX_DISPLAY_GRID_LINES - 2) as f64;
    let budget_ratio = ((page_size_mm[0] + page_size_mm[1]) / (base_mm * line_budget)).max(1.0);
    let required = spacing_ratio.max(budget_ratio);
    if !required.is_finite() {
        return None;
    }
    let mut decade = 1.0;
    for _ in 0..32 {
        for factor in [1.0, 2.0, 5.0] {
            let multiplier = decade * factor;
            if multiplier >= required {
                let step = base_mm * multiplier;
                return (step.is_finite() && step > 0.0).then_some(step);
            }
        }
        decade *= 10.0;
        if !decade.is_finite() {
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_grid_is_bounded_and_remains_on_the_base_lattice() {
        let base = 1.0;
        for (zoom, dpi) in [(0.001, 1.0), (0.5, 2.0), (4.0, 1.0), (16.0, 1.0)] {
            let step = adaptive_grid_step(base, zoom, dpi, [300.0, 220.0]).unwrap();
            let multiplier = step / base;
            assert!((multiplier - multiplier.round()).abs() < 1e-12);
            assert!(step * zoom * dpi >= MIN_GRID_SPACING_PHYSICAL_PX);
            let lines = (300.0 / step).floor() as usize + (220.0 / step).floor() as usize + 2;
            assert!(lines <= MAX_DISPLAY_GRID_LINES);
        }
        assert_eq!(
            adaptive_grid_step(base, 16.0, 1.0, [300.0, 220.0]),
            Some(base)
        );
        assert!(adaptive_grid_step(f64::NAN, 1.0, 1.0, [1.0, 1.0]).is_none());
        assert!(adaptive_grid_step(1.0, 0.0, 1.0, [1.0, 1.0]).is_none());
    }
}
