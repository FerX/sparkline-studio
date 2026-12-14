//! Host input boundary for the temporary snap override. Never changes preferences.
use eframe::egui::Modifiers;

pub(super) fn held(modifiers: Modifiers) -> bool {
    held_for_platform(modifiers, cfg!(target_os = "macos"))
}

fn held_for_platform(modifiers: Modifiers, macos: bool) -> bool {
    modifiers.ctrl || (macos && (modifiers.mac_cmd || modifiers.command))
}

pub(super) fn allows_initial_override(ctx: &eframe::egui::Context) -> bool {
    !matches!(
        ctx.os(),
        eframe::egui::os::OperatingSystem::Mac | eframe::egui::os::OperatingSystem::IOS
    )
}

pub(super) fn label(ctx: &eframe::egui::Context) -> &'static str {
    if matches!(
        ctx.os(),
        eframe::egui::os::OperatingSystem::Mac | eframe::egui::os::OperatingSystem::IOS
    ) {
        "⌘"
    } else {
        "Ctrl"
    }
}

#[cfg(test)]
pub(super) fn primary_test_modifiers() -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers::MAC_CMD | Modifiers::COMMAND
    } else {
        Modifiers::CTRL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_mapping_preserves_control_and_accepts_command_only_on_mac() {
        for macos in [false, true] {
            assert!(held_for_platform(Modifiers::CTRL, macos));
            assert_eq!(held_for_platform(Modifiers::MAC_CMD, macos), macos);
            assert_eq!(held_for_platform(Modifiers::COMMAND, macos), macos);
            assert!(!held_for_platform(Modifiers::SHIFT, macos));
            assert!(!held_for_platform(Modifiers::ALT, macos));
            assert!(!held_for_platform(Modifiers::NONE, macos));
            assert!(held_for_platform(Modifiers::CTRL | Modifiers::SHIFT, macos));
            assert_eq!(
                held_for_platform(Modifiers::MAC_CMD | Modifiers::SHIFT, macos),
                macos
            );
        }
    }
}
