//! Shared port presentation. Selection never opens a serial connection.
use super::{localization, *};
use crate::machine::SerialPortChoice;

pub(super) fn show(
    ui: &mut egui::Ui,
    id: &str,
    selected: &mut String,
    ports: &[SerialPortChoice],
    width: f32,
) -> egui::Rect {
    let ctx = ui.ctx().clone();
    ui.scope(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 2.;
        ui.spacing_mut().interact_size.y = 26.;
        ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
        egui::ScrollArea::vertical()
            .id_salt(id)
            .max_height(280.)
            .min_scrolled_height(280.)
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
            .show(ui, |ui| {
                ui.set_max_width((width - 24.).max(1.));
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
                let current = selected.clone();
                if !current.is_empty()
                    && current != "virtual://grbl"
                    && !ports.iter().any(|p| p.path == current)
                {
                    port_row(
                        ui,
                        selected,
                        &current,
                        &localization::text(&ctx, "connection.saved_port_missing"),
                    );
                    ui.separator();
                }
                for port in ports {
                    port_row(ui, selected, &port.path, &port.description);
                }
                ui.separator();
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(localization::text(&ctx, "devices.virtual_grbl"))
                                .color(if selected == "virtual://grbl" {
                                    ui.visuals().selection.stroke.color
                                } else {
                                    ui.visuals().text_color()
                                }),
                        )
                        .frame(false)
                        .selected(selected == "virtual://grbl")
                        .min_size(egui::vec2(ui.available_width(), 26.))
                        .truncate(),
                    )
                    .clicked()
                {
                    *selected = "virtual://grbl".into();
                }
            })
            .inner_rect
    })
    .inner
}

/// Current, unavailable and detected ports use the same full-width selection row.
fn port_row(ui: &mut egui::Ui, selected: &mut String, path: &str, description: &str) {
    let selected_row = selected == path;
    let response = ui.add_sized(
        egui::vec2(ui.available_width(), 26.),
        egui::Button::new("").frame(false).selected(selected_row),
    );
    let full_label = format!("{path} — {description}");
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), &full_label)
    });
    let content = response.rect.shrink2(egui::vec2(6., 0.));
    let selected_color = ui.visuals().selection.stroke.color;
    let text = |text: &str, font_id: egui::FontId, color, width: f32| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font_id, color);
        job.wrap.max_width = width.max(1.);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        ui.painter().layout_job(job)
    };
    let description = text(
        description,
        egui::FontId::proportional(12.),
        if selected_row {
            selected_color
        } else {
            ui.visuals().weak_text_color()
        },
        content.width() * 0.4,
    );
    let path_galley = text(
        path,
        egui::FontId::monospace(13.),
        if selected_row {
            selected_color
        } else {
            ui.visuals().text_color()
        },
        content.width() - description.size().x - 12.,
    );
    ui.painter().galley(
        egui::pos2(
            content.left(),
            content.center().y - path_galley.size().y / 2.,
        ),
        path_galley,
        ui.visuals().text_color(),
    );
    ui.painter().galley(
        egui::pos2(
            content.right() - description.size().x,
            content.center().y - description.size().y / 2.,
        ),
        description,
        ui.visuals().text_color(),
    );
    if response.on_hover_text(full_label).clicked() {
        *selected = path.to_owned();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn machine550_port_description_is_right_aligned_on_the_same_row() {
        let ctx = egui::Context::default();
        let mut selected = "virtual://grbl".to_owned();
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(440.);
                port_row(ui, &mut selected, "/dev/cu.H1", "PCI serial device");
            });
        });
        let texts = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>();
        let path = texts
            .iter()
            .find(|t| t.galley.text() == "/dev/cu.H1")
            .unwrap();
        let description = texts
            .iter()
            .find(|t| t.galley.text() == "PCI serial device")
            .unwrap();
        assert_eq!(path.galley.rows.len(), 1);
        assert_eq!(description.galley.rows.len(), 1);
        assert!(
            (path.pos.y + path.galley.size().y / 2.
                - description.pos.y
                - description.galley.size().y / 2.)
                .abs()
                < 0.1
        );
        assert!(description.pos.x > path.pos.x + path.galley.size().x);
        assert_eq!(selected, "virtual://grbl");
    }

    #[test]
    fn recovery457_long_port_list_scrolls_to_last_entry_without_implicit_selection() {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            localization::set_locale(&ctx, locale);
            let ports = (0..24)
                .map(|i| SerialPortChoice {
                    path: format!("/dev/tty.synthetic-{i:02}"),
                    description: "Synthetic USB serial device".into(),
                    usb: None,
                })
                .collect::<Vec<_>>();
            let mut selected = "virtual://grbl".to_owned();
            let mut button = egui::Rect::NOTHING;
            {
                let mut frame = |events| {
                    ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1000., 700.),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                button =
                                    show(ui, "synthetic-ports456", &mut selected, &ports, 320.);
                            });
                        },
                    )
                };
                for _ in 0..3 {
                    frame(vec![]);
                }
            }
            let click = |pos| {
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]
            };
            let pos = {
                let mut render = |events| {
                    ctx.run(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1000., 700.),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                show(ui, "synthetic-ports456", &mut selected, &ports, 320.);
                            });
                        },
                    )
                };
                render(vec![]);
                let mut last = None;
                for index in 0..30 {
                    let mut events = vec![egui::Event::PointerMoved(egui::pos2(
                        button.center().x,
                        button.center().y,
                    ))];
                    if index == 1 {
                        events.push(egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            delta: egui::vec2(0., -2500.),
                            modifiers: egui::Modifiers::NONE,
                        });
                    }
                    let output = render(events);
                    if let Some(update) = output.platform_output.accesskit_update {
                        for (_, node) in update.nodes {
                            if node
                                .label()
                                .is_some_and(|label| label.starts_with("/dev/tty.synthetic-23"))
                            {
                                let bounds = node.bounds().unwrap();
                                if bounds.y0 > f64::from(button.top())
                                    && bounds.y1 < f64::from(button.bottom())
                                {
                                    last = Some(egui::pos2(
                                        ((bounds.x0 + bounds.x1) * 0.5) as f32,
                                        ((bounds.y0 + bounds.y1) * 0.5) as f32,
                                    ));
                                }
                            }
                        }
                    }
                }
                last.expect("last port must be reachable within the bounded list")
            };
            assert_eq!(selected, "virtual://grbl");
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000., 700.),
                    )),
                    events: click(pos),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show(ui, "synthetic-ports456", &mut selected, &ports, 320.);
                    });
                },
            );
            assert_eq!(selected, "/dev/tty.synthetic-23");
        }
    }
}
