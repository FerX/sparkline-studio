//! Device/port selection drafts; no serial open or automatic connection.
use super::*;

pub(super) struct ConnectionPicker {
    catalog: ProfileCatalog,
    profile_id: Option<String>,
    port: String,
    error: Option<String>,
}

impl Studio {
    pub(in crate::app) fn open_connection_picker(&mut self) {
        if self.machine_ui.connected() || self.machine_ui.busy() {
            return;
        }
        self.machine_ui.retire_ended_connection();
        self.machine_ui.refresh_ports();
        let active = self.machine_ui.active();
        self.machine_ui.connection_picker = Some(ConnectionPicker {
            catalog: self.machine_ui.catalog.clone(),
            profile_id: active.map(|profile| profile.id.clone()),
            port: active
                .map(|profile| profile.serial_port.clone())
                .unwrap_or_default(),
            error: None,
        });
    }

    fn apply_connection_picker(&mut self, draft: &ConnectionPicker) -> Result<(), String> {
        if self.machine_ui.catalog != draft.catalog {
            return Err("Device catalog changed; reopen connection selection".into());
        }
        if draft.profile_id.is_none() || draft.port.is_empty() {
            return Err("Choose a device and port before applying".into());
        }
        self.save_connection_choice(draft.profile_id.clone(), Some(draft.port.clone()))
    }

    pub(in crate::app) fn machine_connection_picker_modal(&mut self, ctx: &egui::Context) {
        let Some(mut draft) = self.machine_ui.connection_picker.take() else {
            return;
        };
        let mut apply = false;
        let mut cancel = false;
        let mut manage = false;
        let response = egui::Modal::new(egui::Id::new("machine-connection-picker"))
            .frame(
                super::super::form_controls::dialog_frame(ctx)
                    .fill(super::super::ui::panel_fill(ctx)),
            )
            .show(ctx, |ui| {
                ui.set_width(720.);
                ui.heading(localization::text(ctx, "connection.choose_target"));
                ui.label(localization::text(ctx, "connection.selection_help"));
                ui.add_space(12.);
                if picker_headers(ui, ctx) {
                    self.machine_ui.refresh_ports();
                }
                if let Some(label) = self.machine_ui.port_search_label(ctx) {
                    ui.label(label);
                }
                if let Some(path) = self.machine_ui.port_suggestion(draft.profile_id.as_deref()) {
                    ui.label(localization::text_with(
                        ctx,
                        "devices.usb_suggestion",
                        &[("port", path.to_owned())],
                    ));
                }
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.;
                    ui.allocate_ui_with_layout(
                        Vec2::new(224., 294.),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(224.);
                            let list = egui::Frame::new()
                                .fill(super::super::form_controls::field_fill(ui))
                                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                                .inner_margin(6)
                                .show(ui, |ui| {
                                    ui.set_width(210.);
                                    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                                    egui::ScrollArea::vertical()
                                        .id_salt("connection-profile-list")
                                        .max_height(280.)
                                        .min_scrolled_height(280.)
                                        .auto_shrink([false, false])
                                        .show(ui, |ui| {
                                            ui.style_mut().wrap_mode =
                                                Some(egui::TextWrapMode::Truncate);
                                            for profile in &draft.catalog.profiles {
                                                if ui
                                                    .add(
                                                        egui::Button::new(
                                                            egui::RichText::new(&profile.name)
                                                                .color(
                                                                    if draft.profile_id.as_ref()
                                                                        == Some(&profile.id)
                                                                    {
                                                                        ui.visuals()
                                                                            .selection
                                                                            .stroke
                                                                            .color
                                                                    } else {
                                                                        ui.visuals().text_color()
                                                                    },
                                                                ),
                                                        )
                                                        .frame(false)
                                                        .selected(
                                                            draft.profile_id.as_ref()
                                                                == Some(&profile.id),
                                                        )
                                                        .min_size(Vec2::new(
                                                            ui.available_width(),
                                                            32.,
                                                        ))
                                                        .truncate(),
                                                    )
                                                    .on_hover_text(&profile.name)
                                                    .clicked()
                                                {
                                                    draft.profile_id = Some(profile.id.clone());
                                                    draft.port = profile.serial_port.clone();
                                                    draft.error = None;
                                                }
                                            }
                                            if draft.catalog.profiles.is_empty() {
                                                ui.label(localization::text(ctx, "devices.empty"));
                                            }
                                        });
                                });
                            #[cfg(test)]
                            ctx.data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new("connection-device-list-rect"),
                                    list.response.rect,
                                )
                            });
                            #[cfg(not(test))]
                            let _ = list;
                        },
                    );
                    // Fixed list/header allocations avoid auto-size feedback.
                    ui.allocate_ui_with_layout(
                        Vec2::new(480., 294.),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(480.);
                            let list = egui::Frame::new()
                                .fill(super::super::form_controls::field_fill(ui))
                                .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                                .inner_margin(6)
                                .show(ui, |ui| {
                                    ui.add_enabled_ui(draft.profile_id.is_some(), |ui| {
                                        super::super::machine_port_picker::show(
                                            ui,
                                            "connection-port-list",
                                            &mut draft.port,
                                            &self.machine_ui.detected_ports,
                                            466.,
                                        );
                                    });
                                });
                            #[cfg(test)]
                            ctx.data_mut(|data| {
                                data.insert_temp(
                                    egui::Id::new("connection-port-list-rect"),
                                    list.response.rect,
                                )
                            });
                            #[cfg(not(test))]
                            let _ = list;
                        },
                    );
                });
                if !self.machine_ui.port_discovery.timed_out {
                    if let Some(error) = &self.machine_ui.port_error {
                        super::super::form_controls::error_details(ui, "devices.port_error", error);
                    } else if let Some(error) = &self.machine_ui.usb_hint_store.error {
                        super::super::form_controls::error_details(
                            ui,
                            "devices.usb_memory_error",
                            error,
                        );
                    }
                }
                if let Some(error) = &draft.error {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        localization::text(ctx, "connection.selection_failed"),
                    );
                    super::super::form_controls::error_details(ui, "picker-apply-error", error);
                }
                ui.add_space(8.);
                ui.separator();
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 32.),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        apply = icons::sized_labeled_action(
                            ui,
                            "save",
                            &localization::text(ctx, "connection.use_selection"),
                            draft.profile_id.is_some() && !draft.port.is_empty(),
                            BLUE,
                            Vec2::new(144., 32.),
                            true,
                        )
                        .clicked();
                        cancel = icons::sized_labeled_action(
                            ui,
                            "action-close",
                            &localization::text(ctx, "cancel"),
                            true,
                            BLUE,
                            Vec2::new(100., 32.),
                            false,
                        )
                        .clicked();
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            manage = icons::sized_labeled_action(
                                ui,
                                "devices",
                                &localization::text(ctx, "connection.manage_devices"),
                                true,
                                BLUE,
                                Vec2::new(188., 32.),
                                false,
                            )
                            .clicked();
                        });
                    },
                );
            });
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("connection-picker-modal-rect"),
                response.response.rect,
            )
        });
        if response.should_close() {
            cancel = true;
        }
        if manage {
            self.open_devices_localized(ctx);
            return;
        }
        if apply && !cancel {
            match self.apply_connection_picker(&draft) {
                Ok(()) => {
                    self.machine_ui
                        .set_semantic_status(ctx, "connection.selection_saved", &[]);
                    return;
                }
                Err(error) => draft.error = Some(error),
            }
        }
        if !cancel {
            self.machine_ui.connection_picker = Some(draft);
        }
    }
}

/// One header row gives both lists the same vertical origin at every font/DPI.
fn picker_headers(ui: &mut egui::Ui, ctx: &egui::Context) -> bool {
    ui.allocate_ui_with_layout(
        Vec2::new(720., 32.),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.spacing_mut().item_spacing.x = 0.;
            let device = ui.strong(localization::text(ctx, "connection.device"));
            ui.add_space((224. - device.rect.width()).max(0.) + 16.);
            ui.strong(localization::text(ctx, "connection.port"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_sized(
                    Vec2::new(92., 28.),
                    egui::Button::new(localization::text(ctx, "devices.refresh")),
                )
                .clicked()
            })
            .inner
        },
    )
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Studio, egui::Context, tempfile::TempDir) {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        let directory = tempfile::tempdir().unwrap();
        app.machine_ui = MachineUi::load(directory.path().join("machines.json"));
        let profile = MachineProfile {
            id: "first".into(),
            name: "Virtual connection draft".into(),
            serial_port: "virtual://grbl".into(),
            baud: 115_200,
            workspace_mm: [400.; 2],
            s_max: 1000,
            version_prefix: "1.1h".into(),
            coordinate_mode: CoordinateMode::DeclaredBounds,
            origin: OriginCorner::LowerLeft,
            homing: HomingAssumption::Manual,
            control_lines: Default::default(),
        };
        let mut second = profile.clone();
        second.id = "second".into();
        second.name = "Second device".into();
        app.machine_ui.catalog = ProfileCatalog {
            version: 1,
            profiles: vec![profile, second],
            active_profile: Some("first".into()),
            default_profile: Some("first".into()),
        };
        app.machine_ui.store.save(&app.machine_ui.catalog).unwrap();
        (app, ctx, directory)
    }
    #[test]
    fn recovery457_modal_cancel_preserves_catalog_disk_document_and_connection() {
        let (mut app, ctx, directory) = fixture();
        let bytes = std::fs::read(directory.path().join("machines.json")).unwrap();
        let before = app.doc.clone();
        app.open_connection_picker();
        let draft = app.machine_ui.connection_picker.as_mut().unwrap();
        draft.profile_id = Some("second".into());
        draft.port = "/dev/tty.synthetic".into();
        // Escape targets a modal only after its first rendered frame establishes
        // the top modal layer, matching real keyboard input after opening it.
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1710., 1017.),
                )),
                ..Default::default()
            },
            |ctx| app.machine_connection_picker_modal(ctx),
        );
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.machine_connection_picker_modal(ctx),
        );
        assert!(app.machine_ui.connection_picker.is_none());
        assert_eq!(
            std::fs::read(directory.path().join("machines.json")).unwrap(),
            bytes
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.machine_ui.runtime.is_none());
    }
    #[test]
    fn recovery457_selection_is_one_persisted_catalog_update_without_connecting_and_rejects_stale()
    {
        let (mut app, _, directory) = fixture();
        app.open_connection_picker();
        let mut draft = app.machine_ui.connection_picker.take().unwrap();
        draft.profile_id = Some("second".into());
        draft.port = "/dev/tty.synthetic".into();
        app.apply_connection_picker(&draft).unwrap();
        let saved = CatalogStore::new(directory.path().join("machines.json"))
            .load()
            .unwrap();
        assert_eq!(saved.active_profile.as_deref(), Some("second"));
        assert_eq!(saved.profiles[1].serial_port, "/dev/tty.synthetic");
        assert_eq!(saved.profiles[0].serial_port, "virtual://grbl");
        assert!(app.machine_ui.runtime.is_none());
        let bytes = std::fs::read(directory.path().join("machines.json")).unwrap();
        assert!(app.apply_connection_picker(&draft).is_err());
        assert_eq!(
            std::fs::read(directory.path().join("machines.json")).unwrap(),
            bytes
        );
    }
    #[test]
    fn recovery457_modal_renders_bounded_device_and_port_lists_and_footer_bilingually() {
        for locale in [
            localization::UiLocale::Italian,
            localization::UiLocale::English,
        ] {
            let (mut app, ctx, _) = fixture();
            localization::set_locale(&ctx, locale);
            app.open_connection_picker();
            app.machine_ui.detected_ports = (0..24)
                .map(|i| SerialPortChoice {
                    path: format!("/dev/tty.synthetic-{i:02}"),
                    description: "Synthetic USB controller".into(),
                    usb: None,
                })
                .collect();
            let mut labels = Vec::new();
            for _ in 0..4 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1710., 1017.),
                        )),
                        ..Default::default()
                    },
                    |ctx| app.machine_connection_picker_modal(ctx),
                );
                labels = output
                    .platform_output
                    .accesskit_update
                    .unwrap()
                    .nodes
                    .into_iter()
                    .filter_map(|(_, node)| {
                        node.label().map(|label| (label.to_owned(), node.bounds()))
                    })
                    .collect();
            }
            for key in [
                "cancel",
                "connection.use_selection",
                "connection.manage_devices",
                "devices.refresh",
            ] {
                let label = localization::text(&ctx, key);
                let bounds = labels
                    .iter()
                    .find(|(name, _)| name == &label)
                    .unwrap()
                    .1
                    .unwrap();
                assert!(
                    bounds.x0 >= 0. && bounds.y0 >= 0. && bounds.x1 <= 1710. && bounds.y1 <= 1017.
                );
            }
            assert!(app.machine_ui.runtime.is_none());
        }
    }
    #[test]
    fn recovery458_modal_bounds_converge_and_stay_stable_over_180_frames() {
        for locale in [
            localization::UiLocale::Italian,
            localization::UiLocale::English,
        ] {
            for dark in [false, true] {
                let (mut app, ctx, _) = fixture();
                localization::set_locale(&ctx, locale);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                app.open_connection_picker();
                app.machine_ui.detected_ports = (0..24)
                    .map(|i| SerialPortChoice {
                        path: format!("/dev/tty.synthetic-{i:02}"),
                        description: "Synthetic USB controller".into(),
                        usb: None,
                    })
                    .collect();
                let mut stable = None;
                for frame in 0..180 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1710., 1017.),
                            )),
                            time: Some(frame as f64 / 60.),
                            ..Default::default()
                        },
                        |ctx| app.machine_connection_picker_modal(ctx),
                    );
                    let rect = ctx.data_mut(|data| {
                        data.get_temp::<egui::Rect>(egui::Id::new("connection-picker-modal-rect"))
                            .unwrap()
                    });
                    if frame >= 10 {
                        let [devices, ports] =
                            ["connection-device-list-rect", "connection-port-list-rect"].map(
                                |id| {
                                    ctx.data_mut(|data| {
                                        data.get_temp::<egui::Rect>(egui::Id::new(id)).unwrap()
                                    })
                                },
                            );
                        assert!(
                            (devices.top() - ports.top()).abs() <= 0.1,
                            "{devices:?} {ports:?}"
                        );
                        assert!(
                            (devices.bottom() - ports.bottom()).abs() <= 0.1,
                            "{devices:?} {ports:?}"
                        );
                        assert!(
                            rect.width() <= 800. && rect.height() <= 600.,
                            "frame {frame}: {rect:?}"
                        );
                        assert!(
                            rect.min.x >= 0.
                                && rect.min.y >= 0.
                                && rect.max.x <= 1710.
                                && rect.max.y <= 1017.,
                            "frame {frame}: {rect:?}"
                        );
                        if let Some(size) = stable {
                            assert!(
                                (rect.size() - size).length() <= 0.1,
                                "frame {frame}: {rect:?}"
                            );
                        }
                        stable = Some(rect.size());
                    }
                }
            }
        }
    }
}
