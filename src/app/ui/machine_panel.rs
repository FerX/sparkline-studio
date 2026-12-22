//! Placement of the Machine sidebar controls and its fixed navigation footer.
use crate::app::{
    localization::text,
    machine_ui::{MachineTab, MACHINE_SURFACE_ID},
    panel_tabs, Studio,
};
#[cfg(test)]
use eframe::egui::Rect;
use eframe::egui::{self, Vec2};

impl Studio {
    pub(super) fn show_machine_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let mut scroll_settings = false;
        if self.machine_ui.simulating() {
            egui::Frame::new()
                .fill(super::CREATE_ORANGE)
                .inner_margin(egui::Margin::symmetric(4, 3))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.set_min_height(18.);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new(text(ctx, "machine.simulation_banner"))
                                .size(12.)
                                .strong()
                                .color(egui::Color32::BLACK),
                        );
                    });
                });
        }
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("machine-panel-bottom-460"),
                ui.clip_rect().bottom(),
            )
        });
        ctx.data_mut(|data| data.insert_temp(egui::Id::new(MACHINE_SURFACE_ID), true));
        #[cfg(test)]
        let machine_controls_top = ui.next_widget_position();
        // Keep both coordinate rows visible above the stationary jog pad.
        let compact_position = self.machine_ui.sidebar_tab == MachineTab::Position
            && ui.available_height() < 310. + panel_tabs::HEIGHT;
        if compact_position {
            ui.spacing_mut().item_spacing.y = 2.;
        }
        if self.machine_ui.sidebar_tab == MachineTab::Processing {
            self.processing_machine_strip(ui, ctx);
            self.machine_controls(ui, ctx);
            let compact = ctx
                .data_mut(|data| data.get_temp::<bool>(egui::Id::new("processing-compact-473")))
                .unwrap_or(false);
            let row = 28. + ui.spacing().item_spacing.y;
            scroll_settings = compact && ui.available_height() < panel_tabs::HEIGHT + 3. * row + 3.;
            if !scroll_settings {
                self.processing_settings(ui, ctx);
            }
            if !compact {
                ui.separator();
            }
        } else if self.machine_ui.sidebar_tab == MachineTab::Position {
            self.position_machine_strip(ui);
        } else if self.machine_busy() {
            self.running_machine_strip(ui);
        }
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("machine-essential-test-rect"),
                (
                    Rect::from_min_max(machine_controls_top, ui.next_widget_position()),
                    ui.clip_rect(),
                ),
            )
        });
        let processing = self.machine_ui.sidebar_tab == MachineTab::Processing;
        let compact_processing = ctx
            .data_mut(|data| data.get_temp::<bool>(egui::Id::new("processing-compact-473")))
            .unwrap_or(false);
        let footer_height = panel_tabs::HEIGHT;
        let padding = if compact_position || (processing && compact_processing) {
            3.
        } else {
            8.
        };
        let body_height = (ui.available_height() - footer_height - padding).max(0.);
        if self.machine_ui.sidebar_tab == MachineTab::Position && body_height >= 130. {
            ui.allocate_ui_with_layout(
                Vec2::new(ui.available_width(), body_height),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_clip_rect(ui.clip_rect().intersect(ui.max_rect()));
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(
                            egui::Id::new("machine-auxiliary-test-rect"),
                            ui.clip_rect(),
                        )
                    });
                    self.machine_position_controls(ui);
                },
            );
        } else {
            if processing {
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            }
            egui::ScrollArea::vertical()
                .id_salt(("machine-sidebar-scroll", self.machine_ui.sidebar_tab as u8))
                .max_height(body_height)
                .min_scrolled_height(0.)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(
                            egui::Id::new("machine-auxiliary-test-rect"),
                            ui.clip_rect(),
                        )
                    });
                    match self.machine_ui.sidebar_tab {
                        MachineTab::Connection => {
                            ui.spacing_mut().item_spacing.y = 6.;
                            self.machine_connection_controls(ui, ctx);
                            ui.add_space(2.);
                            self.machine_tools_buttons(ui, ctx);
                        }
                        MachineTab::Position => self.machine_position_controls(ui),
                        MachineTab::Processing => {
                            if scroll_settings {
                                self.processing_settings(ui, ctx);
                            }
                            self.daily_processing_controls(ui, ctx);
                            self.processing_air(ui);
                        }
                    }
                });
        }
        ui.add_space((ui.available_height() - footer_height).max(0.));
        if panel_tabs::bottom_icons(
            ui,
            "machine-sections",
            &mut self.machine_ui.sidebar_tab,
            &[
                (MachineTab::Connection, text(ctx, "machine.tab_connection")),
                (MachineTab::Processing, text(ctx, "machine.tab_processing")),
                (MachineTab::Position, text(ctx, "machine.tab_position")),
            ],
            &["devices", "play", "move"],
        ) {
            self.finish_edit();
        }
    }
}
