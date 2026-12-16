//! Display decimation of the visual grid on the original snap lattice.

use eframe::egui::{Color32, Stroke};

/// A neutral line relative to the actual page, also when the dark theme uses white paper.
fn grid_stroke(background: Color32, contrast: u8, pixels_per_point: f32) -> Stroke {
    let grey =
        (u16::from(background.r()) + 2 * u16::from(background.g()) + u16::from(background.b())) / 4;
    let delta = 18 + (u16::from(contrast) * 4 / 5) as u8;
    let shade = if grey > 127 {
        (grey as u8).saturating_sub(delta)
    } else {
        (grey as u8).saturating_add(delta)
    };
    Stroke::new(1. / pixels_per_point, Color32::from_gray(shade))
}

pub(in crate::app) struct GridLines {
    minor: Stroke,
    major: Stroke,
    interval: usize,
}

impl GridLines {
    pub(in crate::app) fn new(
        bg: Color32,
        display: &crate::preferences::DisplayPreferences,
        dpi: f32,
    ) -> Self {
        let contrast = display.grid_contrast;
        let interval = usize::from(display.grid_major_every);
        Self {
            minor: grid_stroke(
                bg,
                if interval == 0 {
                    contrast
                } else {
                    contrast * 2 / 3
                },
                dpi,
            ),
            major: grid_stroke(bg, contrast + 25, dpi),
            interval,
        }
    }

    pub(in crate::app) fn at(&self, index: usize) -> Stroke {
        if self.interval != 0 && index.is_multiple_of(self.interval) {
            self.major
        } else {
            self.minor
        }
    }
}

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

#[test]
fn grid_stroke_contrast_follows_the_paper_at_physical_pixel_width() {
    for dpi in [1., 1.25, 1.5, 2.] {
        for bg in [
            Color32::WHITE,
            Color32::from_gray(32),
            super::WORKSPACE_BACKGROUND,
        ] {
            let lines = [0, 50, 100].map(|value| grid_stroke(bg, value, dpi));
            assert!((lines[1].width * dpi - 1.).abs() < 1e-5);
            let distances = lines.map(|line| line.color.g().abs_diff(bg.g()));
            assert!(distances[0] < distances[1] && distances[1] < distances[2]);
            assert!(distances[1] > 18);
        }
    }
}

#[test]
fn grid_stroke_major_lines_count_visible_intervals_from_the_origin() {
    for interval in crate::preferences::DisplayPreferences::GRID_INTERVALS {
        let prefs = crate::preferences::DisplayPreferences {
            grid_major_every: interval,
            ..Default::default()
        };
        for bg in [Color32::WHITE, Color32::from_gray(30)] {
            let lines = GridLines::new(bg, &prefs, 1.25);
            for n in 0..=20 {
                let major = interval != 0 && n % usize::from(interval) == 0;
                assert_eq!(lines.at(n).color != lines.at(1).color, major);
            }
        }
    }
}
