//! Explicit draft-only positioning choices; never infer or migrate saved policy.
use super::localization;
use crate::machine::{CoordinateMode, HomingAssumption, MachineProfile, OriginCorner};
use eframe::egui;

const SETUPS: [(CoordinateMode, HomingAssumption, &str); 3] = [
    (
        CoordinateMode::ManualPositioning,
        HomingAssumption::Manual,
        "devices.setup_manual",
    ),
    (
        CoordinateMode::DeclaredBounds,
        HomingAssumption::ControllerConfigured,
        "devices.setup_homing",
    ),
    (
        CoordinateMode::DeclaredBounds,
        HomingAssumption::Manual,
        "devices.setup_known",
    ),
];

pub(super) fn setup_label(profile: &MachineProfile) -> &'static str {
    SETUPS
        .iter()
        .find(|(mode, homing, _)| *mode == profile.coordinate_mode && *homing == profile.homing)
        .map_or("devices.setup_custom", |(_, _, key)| *key)
}

pub(super) fn setup_hint(profile: &MachineProfile) -> &'static str {
    if profile.coordinate_mode == CoordinateMode::ManualPositioning {
        "devices.setup_manual_hint"
    } else if profile.homing == HomingAssumption::ControllerConfigured {
        "devices.setup_homing_hint"
    } else {
        "devices.setup_known_hint"
    }
}

pub(super) fn origin_label(profile: &MachineProfile) -> &'static str {
    if profile.coordinate_mode == CoordinateMode::ManualPositioning {
        "devices.axis_orientation"
    } else {
        "devices.origin"
    }
}

pub(super) fn positioning_setup(ui: &mut egui::Ui, draft: &mut MachineProfile) {
    ui.vertical(|ui| {
        // The three choices read as one group beside their caption.
        ui.spacing_mut().item_spacing.y = 2.;
        for (mode, homing, key) in SETUPS {
            let selected = draft.coordinate_mode == mode && draft.homing == homing;
            if ui
                .radio(selected, localization::text(ui.ctx(), key))
                .clicked()
            {
                draft.coordinate_mode = mode;
                draft.homing = homing;
            }
        }
        if setup_label(draft) == "devices.setup_custom" {
            ui.label(localization::text(ui.ctx(), "devices.setup_custom"));
        }
    });
}

/// The origin corner chosen on a small plan of the work area. The saved value
/// and its meaning are unchanged; each point is a named radio choice.
pub(super) fn origin_corner_selector(
    ui: &mut egui::Ui,
    origin: &mut OriginCorner,
) -> egui::Response {
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(76., 56.), egui::Sense::hover());
    let plan = rect.shrink(12.);
    let enabled = ui.is_enabled();
    let accent = super::icons::semantic_color(ui.visuals().dark_mode, super::ui::TOOL_BLUE);
    let ink = if enabled {
        accent
    } else {
        ui.visuals().weak_text_color()
    };
    ui.painter().rect_stroke(
        plan,
        2.,
        ui.visuals().widgets.inactive.bg_stroke,
        egui::StrokeKind::Middle,
    );
    for corner in OriginCorner::ALL {
        let centre = match corner {
            OriginCorner::UpperLeft => plan.left_top(),
            OriginCorner::UpperRight => plan.right_top(),
            OriginCorner::LowerLeft => plan.left_bottom(),
            OriginCorner::LowerRight => plan.right_bottom(),
        };
        // Resolve the caption before the accessibility callback runs.
        let label = localization::text(ui.ctx(), corner.label_key());
        let dot = ui.interact(
            egui::Rect::from_center_size(centre, egui::Vec2::splat(22.)),
            response.id.with(corner.label_key()),
            egui::Sense::click(),
        );
        let active = *origin == corner;
        let caption = label.clone();
        dot.widget_info(move || {
            egui::WidgetInfo::selected(
                egui::WidgetType::RadioButton,
                enabled,
                active,
                caption.clone(),
            )
        });
        if dot.clicked() && !active {
            *origin = corner;
            response.mark_changed();
        }
        let fill = if active {
            ink
        } else {
            super::form_controls::field_fill(ui)
        };
        ui.painter().circle_filled(centre, 7., fill);
        ui.painter().circle_stroke(
            centre,
            7.,
            egui::Stroke::new(if active { 1.5 } else { 1. }, ink),
        );
        if active {
            ui.painter()
                .circle_filled(centre, 1.8, ui.visuals().extreme_bg_color);
        }
        if dot.has_focus() || dot.hovered() {
            ui.painter()
                .circle_stroke(centre, 10., super::form_controls::focus_stroke(ui));
        }
        dot.on_hover_text(label);
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> MachineProfile {
        serde_json::from_str(r#"{"id":"fixture","name":"Fixture","serial_port":"virtual://grbl","baud":115200,"workspace_mm":[400,400],"s_max":1000,"version_prefix":"1.1h","coordinate_mode":"DeclaredBounds"}"#).unwrap()
    }

    #[test]
    fn origin_corner_selector_exposes_four_named_choices_and_keeps_the_saved_corner() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut origin = OriginCorner::LowerLeft;
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                origin_corner_selector(ui, &mut origin);
            });
        });
        assert_eq!(origin, OriginCorner::LowerLeft);
        let update = output.platform_output.accesskit_update.unwrap();
        let choices: Vec<_> = update
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == egui::accesskit::Role::RadioButton)
            .collect();
        assert_eq!(choices.len(), 4);
        assert!(choices
            .iter()
            .all(|(_, node)| node.label().is_some_and(|label| !label.is_empty())));
    }

    #[test]
    fn all_saved_combinations_render_without_migration() {
        for mode in [
            CoordinateMode::DeclaredBounds,
            CoordinateMode::ManualPositioning,
        ] {
            for homing in [
                HomingAssumption::Manual,
                HomingAssumption::ControllerConfigured,
            ] {
                let ctx = egui::Context::default();
                let mut draft = profile();
                draft.coordinate_mode = mode.clone();
                draft.homing = homing;
                let before = draft.clone();
                let _ = ctx.run(Default::default(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| positioning_setup(ui, &mut draft));
                });
                assert_eq!(draft, before);
                assert_eq!(
                    serde_json::from_str::<MachineProfile>(&serde_json::to_string(&draft).unwrap())
                        .unwrap(),
                    before
                );
            }
        }
    }

    #[test]
    fn explicit_manual_policy_crosses_zero_but_keeps_command_bounds() {
        let mut profile = profile();
        let before = profile.clone();
        assert!(
            crate::machine::build_incremental_jog(&profile, [0., 5.], [-5., 0.], 1000.).is_err()
        );
        profile.coordinate_mode = SETUPS[0].0.clone();
        profile.homing = SETUPS[0].1;
        assert_eq!(setup_label(&profile), "devices.setup_manual");
        assert_eq!(profile.origin, before.origin);
        assert_eq!(profile.workspace_mm, before.workspace_mm);
        assert!(
            crate::machine::build_incremental_jog(&profile, [0., 5.], [-5., 0.], 1000.).is_ok()
        );
        assert!(
            crate::machine::build_incremental_jog(&profile, [-5., 5.], [-5., -10.], 1000.).is_ok()
        );
        assert!(
            crate::machine::build_absolute_jog(&profile, [-5., 5.], [-10., -5.], 1000.).is_ok()
        );
        assert!(
            crate::machine::build_absolute_jog(&profile, [0., 0.], [-101., 0.], 1000.).is_err()
        );
        assert!(
            crate::machine::build_incremental_jog(&profile, [0., 0.], [-101., 0.], 1000.).is_err()
        );
    }
}
