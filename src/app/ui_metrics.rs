//! Shared logical geometry for SparkLine controls and owned icons.

use crate::preferences::ToolbarIconSize;
use eframe::egui;

pub(super) const RAIL_MARGIN: egui::Margin = egui::Margin::symmetric(4, 5);
pub(super) const RAIL_ITEM_SPACING: egui::Vec2 = egui::vec2(0., 3.);

fn metrics_id() -> egui::Id {
    egui::Id::new("sparkline-ui-metrics")
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct UiMetrics {
    pub(super) glyph: f32,
    pub(super) button: f32,
    pub(super) row_height: f32,
    pub(super) rail_width: f32,
}

impl UiMetrics {
    pub(super) const fn for_size(choice: ToolbarIconSize) -> Self {
        match choice {
            ToolbarIconSize::Small => Self {
                glyph: 16.0,
                button: 32.0,
                row_height: 32.0,
                rail_width: 40.0,
            },
            ToolbarIconSize::Medium => Self {
                glyph: 24.0,
                button: 32.0,
                row_height: 32.0,
                rail_width: 40.0,
            },
            ToolbarIconSize::Large => Self {
                glyph: 32.0,
                button: 40.0,
                row_height: 40.0,
                rail_width: 48.0,
            },
        }
    }

    /// Glyph used beside a text label, derived from the primary toolbar role.
    pub(super) fn small_glyph(self) -> f32 {
        (self.glyph * 0.75).clamp(14.0, 24.0)
    }

    /// Glyph used in popup/menu rows, with more breathing room than the rail.
    pub(super) fn popup_glyph(self) -> f32 {
        (self.glyph * (5.0 / 6.0)).clamp(16.0, 28.0)
    }

    /// Non-action table headings follow the popup visual weight.
    pub(super) fn heading_glyph(self) -> f32 {
        self.popup_glyph()
    }

    pub(super) fn group_width(self, columns: usize, gap: f32) -> f32 {
        if columns == 0 {
            0.0
        } else {
            self.button * columns as f32 + gap.max(0.0) * columns.saturating_sub(1) as f32
        }
    }
}

pub(super) fn install(ctx: &egui::Context, choice: ToolbarIconSize) {
    ctx.data_mut(|data| data.insert_temp(metrics_id(), UiMetrics::for_size(choice)));
}

pub(super) fn get(ctx: &egui::Context) -> UiMetrics {
    ctx.data_mut(|data| data.get_temp(metrics_id()))
        .unwrap_or_else(|| UiMetrics::for_size(ToolbarIconSize::Medium))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_keep_logical_targets_and_eight_pixel_rail_margins() {
        let small = UiMetrics::for_size(ToolbarIconSize::Small);
        let medium = UiMetrics::for_size(ToolbarIconSize::Medium);
        let large = UiMetrics::for_size(ToolbarIconSize::Large);

        assert_eq!(
            (small.glyph, small.button, small.rail_width),
            (16.0, 32.0, 40.0)
        );
        assert_eq!(
            (medium.glyph, medium.button, medium.rail_width),
            (24.0, 32.0, 40.0)
        );
        assert_eq!(
            (large.glyph, large.button, large.rail_width),
            (32.0, 40.0, 48.0)
        );
        for metrics in [small, medium, large] {
            assert!(metrics.button >= 32.0);
            assert_eq!(metrics.rail_width - metrics.button, 8.0);
        }
    }

    #[test]
    fn secondary_roles_and_groups_are_derived_from_the_selected_preset() {
        let medium = UiMetrics::for_size(ToolbarIconSize::Medium);
        assert_eq!(medium.small_glyph(), 18.0);
        assert_eq!(medium.popup_glyph(), 20.0);
        assert_eq!(medium.heading_glyph(), 20.0);
        assert_eq!(medium.group_width(3, 6.0), 108.0);
        assert_eq!(medium.group_width(0, 6.0), 0.0);
    }

    #[test]
    fn installed_metrics_are_logical_and_do_not_depend_on_display_scale() {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(2.0);
        install(&ctx, ToolbarIconSize::Large);
        let at_two_x = get(&ctx);
        ctx.set_pixels_per_point(1.0);
        let at_one_x = get(&ctx);
        assert_eq!(at_two_x, at_one_x);
        assert_eq!(at_one_x.button, 40.0);
        assert_eq!(at_one_x.glyph, 32.0);
    }

    #[test]
    fn missing_install_uses_medium_without_mutating_global_style() {
        let ctx = egui::Context::default();
        assert_eq!(get(&ctx), UiMetrics::for_size(ToolbarIconSize::Medium));
    }
}
