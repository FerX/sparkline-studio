//! Port discovery presentation and optional remembered USB hints. Never opens a port.
use super::*;

impl MachineUi {
    pub(super) fn refresh_ports(&mut self) {
        self.port_discovery.refresh();
    }

    pub(super) fn poll_ports(&mut self, ctx: &egui::Context) {
        if let Some(ports) = self.port_discovery.poll(std::time::Instant::now()) {
            self.detected_ports = ports;
        }
        self.port_error = self.port_discovery.error.clone();
        if self.port_discovery.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    pub(super) fn port_search_label(&self, ctx: &egui::Context) -> Option<String> {
        if self.port_discovery.timed_out {
            Some(localization::text(ctx, "devices.search_slow"))
        } else if self.port_discovery.busy() {
            Some(localization::text(ctx, "devices.searching"))
        } else {
            None
        }
    }
    pub(super) fn remember_port_identity(&mut self, profile: &MachineProfile) {
        let Some(port) = self
            .detected_ports
            .iter()
            .find(|port| port.path == profile.serial_port)
        else {
            // No enumeration evidence is not evidence of a different adapter.
            return;
        };
        if let Some(identity) = port.usb.clone() {
            self.usb_bindings
                .insert(profile.id.clone(), (profile.serial_port.clone(), identity));
        } else {
            self.usb_bindings.remove(&profile.id);
        }
        let hint = self
            .usb_bindings
            .get(&profile.id)
            .filter(|(_, identity)| {
                identity.unique_serial()
                    && usb_candidates(&self.detected_ports, identity).count() == 1
            })
            .cloned();
        self.usb_hint_store.update(&profile.id, hint, &self.catalog);
    }
    pub(super) fn port_identity_changed(&self, profile: &MachineProfile) -> bool {
        let Some((path, known)) = self.usb_bindings.get(&profile.id) else {
            return false;
        };
        if path != &profile.serial_port {
            return false;
        }
        let Some(current) = self
            .detected_ports
            .iter()
            .find(|port| port.path == *path)
            .and_then(|port| port.usb.as_ref())
        else {
            return false;
        };
        known.vid != current.vid
            || known.pid != current.pid
            || (known.unique_serial() && current.unique_serial() && known.serial != current.serial)
    }
    pub(super) fn port_suggestion(&self, id: Option<&str>) -> Option<&str> {
        let id = id?;
        let (path, identity) = self.usb_bindings.get(id)?;
        if !self
            .catalog
            .profiles
            .iter()
            .any(|profile| profile.id == id && profile.serial_port == *path)
        {
            return None;
        }
        if !identity.unique_serial() {
            return None;
        }
        if self
            .detected_ports
            .iter()
            .any(|port| port.path == *path && port.usb.as_ref() == Some(identity))
        {
            return None;
        }
        let mut matches = usb_candidates(&self.detected_ports, identity);
        let candidate = matches.next()?;
        if matches.next().is_some() || candidate.path == *path {
            return None;
        }
        Some(&candidate.path)
    }
}

// macOS exposes callout and dial-in nodes for the same serial interface.
// Collapse only that exact paired path; all other duplicate identities stay ambiguous.
fn usb_candidates<'a>(
    ports: &'a [SerialPortChoice],
    identity: &'a crate::machine::UsbPortIdentity,
) -> impl Iterator<Item = &'a SerialPortChoice> {
    ports.iter().filter(move |port| {
        port.usb.as_ref() == Some(identity)
            && !port.path.strip_prefix("/dev/tty.").is_some_and(|suffix| {
                ports.iter().any(|other| {
                    other.path.strip_prefix("/dev/cu.") == Some(suffix)
                        && other.usb.as_ref() == Some(identity)
                })
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::machine::UsbPortIdentity;
    #[test]
    fn communication548_usb_hints_require_unique_serial_and_explicit_reselection_for_conflicts() {
        let directory = tempfile::tempdir().unwrap();
        let mut ui = MachineUi::load(directory.path().join("machines.json"));
        let profile = MachineProfile {
            id: "fixture".into(),
            name: "Fixture".into(),
            serial_port: "COM4".into(),
            baud: 115_200,
            workspace_mm: [400.; 2],
            s_max: 1000,
            version_prefix: "auto".into(),
            coordinate_mode: CoordinateMode::ManualPositioning,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        };
        ui.catalog.profiles.push(profile.clone());
        let id = UsbPortIdentity {
            vid: 1,
            pid: 2,
            serial: Some("one".into()),
        };
        ui.detected_ports = vec![SerialPortChoice {
            path: "COM4".into(),
            description: "test".into(),
            usb: Some(id),
        }];
        ui.remember_port_identity(&profile);
        ui.detected_ports[0].path = "COM6".into();
        assert_eq!(ui.port_suggestion(Some(&profile.id)), Some("COM6"));
        ui.detected_ports.push(ui.detected_ports[0].clone());
        assert!(ui.port_suggestion(Some(&profile.id)).is_none());
        ui.detected_ports.pop();
        ui.detected_ports[0].path = "COM4".into();
        ui.detected_ports[0].usb.as_mut().unwrap().serial = Some("different".into());
        assert!(ui.port_identity_changed(&profile));
        ui.remember_port_identity(&profile); // only explicit Apply/Connect calls this
        assert!(!ui.port_identity_changed(&profile));
        ui.detected_ports[0].usb.as_mut().unwrap().serial = None;
        ui.remember_port_identity(&profile);
        ui.detected_ports[0].path = "COM7".into();
        assert!(ui.port_suggestion(Some(&profile.id)).is_none());
        assert!(ui.runtime.is_none());
    }
}

#[cfg(test)]
mod persistence_tests {
    use super::*;
    use crate::machine::UsbPortIdentity;
    fn port(path: &str) -> SerialPortChoice {
        SerialPortChoice {
            path: path.into(),
            description: "Synthetic USB".into(),
            usb: Some(UsbPortIdentity {
                vid: 1,
                pid: 2,
                serial: Some("unique559".into()),
            }),
        }
    }
    fn profile() -> MachineProfile {
        MachineProfile {
            id: "usb559".into(),
            name: "USB fixture".into(),
            serial_port: "COM4".into(),
            baud: 115200,
            workspace_mm: [400.; 2],
            s_max: 1000,
            version_prefix: "auto".into(),
            coordinate_mode: CoordinateMode::ManualPositioning,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        }
    }
    #[test]
    fn usb559_restart_suggests_moved_port_without_changing_profile_or_connecting() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("machines.json");
        let mut ui = MachineUi::load(path.clone());
        let profile = profile();
        ui.catalog.profiles.push(profile.clone());
        ui.store.save(&ui.catalog).unwrap();
        let catalog_bytes = std::fs::read(&path).unwrap();
        ui.detected_ports = vec![port("COM4")];
        ui.remember_port_identity(&profile);
        drop(ui);
        let mut ui = MachineUi::load(path.clone());
        ui.remember_port_identity(&profile); // Connect before enumeration must preserve the remembered hint.
        ui.detected_ports = vec![port("COM6")];
        assert_eq!(ui.port_suggestion(Some(&profile.id)), Some("COM6"));
        assert_eq!(ui.catalog.profiles[0], profile);
        assert!(ui.runtime.is_none());
        let mut duplicate = port("COM7");
        ui.detected_ports.push(duplicate.clone());
        assert!(ui.port_suggestion(Some(&profile.id)).is_none());
        ui.detected_ports.pop();
        duplicate.usb.as_mut().unwrap().pid = 9;
        ui.detected_ports = vec![duplicate];
        assert!(ui.port_suggestion(Some(&profile.id)).is_none());
        ui.catalog.profiles[0].serial_port = "manual-other".into();
        ui.detected_ports = vec![port("COM6")];
        assert!(ui.port_suggestion(Some(&profile.id)).is_none());
        assert_eq!(std::fs::read(path).unwrap(), catalog_bytes);
    }
    #[test]
    fn usb559_an_ambiguous_session_hint_cannot_leak_through_another_profile_save() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("machines.json");
        let mut ui = MachineUi::load(path.clone());
        let first = profile();
        let mut second = first.clone();
        second.id = "other".into();
        second.serial_port = "COM8".into();
        ui.catalog.profiles = vec![first.clone(), second.clone()];
        ui.store.save(&ui.catalog).unwrap();
        ui.detected_ports = vec![port("COM4"), port("COM5")];
        ui.remember_port_identity(&first);
        let mut other = port("COM8");
        other.usb.as_mut().unwrap().serial = Some("other559".into());
        ui.detected_ports.push(other);
        ui.remember_port_identity(&second);
        let restored = MachineUi::load(path);
        assert!(!restored.usb_bindings.contains_key(&first.id));
        assert!(restored.usb_bindings.contains_key(&second.id));
    }
    #[test]
    fn usb559_bad_cache_never_blocks_manual_selection_or_mutates_the_document() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("machines.json");
        let mut ui = MachineUi::load(path.clone());
        let profile = profile();
        ui.catalog.profiles.push(profile.clone());
        ui.catalog.active_profile = Some(profile.id.clone());
        ui.store.save(&ui.catalog).unwrap();
        std::fs::write(path.with_extension("usb-hints.json"), b"{broken").unwrap();
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.machine_ui = MachineUi::load(path.clone());
        app.machine_ui.detected_ports = vec![port("COM6")];
        let document = app.doc.clone();
        app.save_connection_choice(Some(profile.id), Some("COM6".into()))
            .unwrap();
        assert_eq!(app.machine_ui.catalog.profiles[0].serial_port, "COM6");
        assert!(app.machine_ui.usb_hint_store.error.is_some());
        assert_eq!(
            std::fs::read(path.with_extension("usb-hints.json")).unwrap(),
            b"{broken"
        );
        assert_eq!(app.doc, document);
        assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
        assert!(app.machine_ui.runtime.is_none());
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            localization::set_locale(&ctx, locale);
            assert!(!localization::text(&ctx, "devices.usb_memory_error").contains("[missing:"));
        }
    }
    #[test]
    fn usb559_ambiguous_or_missing_serial_is_not_saved_and_exact_macos_aliases_are_collapsed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("machines.json");
        let mut ui = MachineUi::load(path.clone());
        let mut profile = profile();
        ui.catalog.profiles.push(profile.clone());
        ui.store.save(&ui.catalog).unwrap();
        ui.detected_ports = vec![port("COM4"), port("COM5")];
        ui.remember_port_identity(&profile);
        drop(ui);
        let mut ui = MachineUi::load(path.clone());
        assert!(ui.usb_bindings.is_empty());
        ui.detected_ports = vec![port("COM4")];
        ui.detected_ports[0].usb.as_mut().unwrap().serial = None;
        ui.remember_port_identity(&profile);
        drop(ui);
        let mut ui = MachineUi::load(path.clone());
        assert!(ui.usb_bindings.is_empty());
        profile.serial_port = "/dev/cu.fixture".into();
        ui.catalog.profiles[0] = profile.clone();
        ui.store.save(&ui.catalog).unwrap();
        ui.detected_ports = vec![port("/dev/cu.fixture"), port("/dev/tty.fixture")];
        ui.remember_port_identity(&profile);
        drop(ui);
        let mut ui = MachineUi::load(path);
        ui.detected_ports = vec![port("/dev/cu.new"), port("/dev/tty.new")];
        assert_eq!(ui.port_suggestion(Some(&profile.id)), Some("/dev/cu.new"));
        ui.catalog.profiles[0].serial_port = "/dev/tty.fixture".into();
        ui.usb_bindings.get_mut(&profile.id).unwrap().0 = "/dev/tty.fixture".into();
        ui.detected_ports = vec![port("/dev/cu.fixture"), port("/dev/tty.fixture")];
        assert!(ui.port_suggestion(Some(&profile.id)).is_none());
        ui.detected_ports.push(port("/dev/cu.other"));
        assert!(ui.port_suggestion(Some(&profile.id)).is_none());
        assert!(ui.runtime.is_none());
    }
}
