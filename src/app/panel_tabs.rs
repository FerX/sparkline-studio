//! Shared section navigation. Tabs change visible content, never execute commands.
use eframe::egui::{self, Color32, Key, Modifiers, Rect, Sense, Stroke, Vec2};

pub(super) const HEIGHT: f32 = 28.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Placement {
    Top,
    Bottom,
}

fn tab_rect(bar: Rect, index: usize, count: usize) -> Rect {
    let width = bar.width() / count as f32;
    Rect::from_min_max(
        bar.min + Vec2::new(index as f32 * width, 0.),
        egui::pos2(bar.left() + (index + 1) as f32 * width, bar.bottom()),
    )
}

fn content_tab_rects(bar: Rect, desired: &[f32]) -> Vec<Rect> {
    let total: f32 = desired.iter().sum();
    if desired.is_empty() || !total.is_finite() || total <= 0.0 {
        return Vec::new();
    }
    let extra = (bar.width() - total).max(0.0) / desired.len() as f32;
    let shrink = (bar.width() / total).min(1.0);
    let mut left = bar.left();
    desired
        .iter()
        .enumerate()
        .map(|(index, wanted)| {
            let right = if index + 1 == desired.len() {
                bar.right()
            } else {
                left + wanted * shrink + extra
            };
            let rect =
                Rect::from_min_max(egui::pos2(left, bar.top()), egui::pos2(right, bar.bottom()));
            left = right;
            rect
        })
        .collect()
}

fn accent(ui: &egui::Ui) -> Color32 {
    if ui.visuals().dark_mode {
        Color32::from_rgb(38, 193, 239)
    } else {
        super::form_controls::LIGHT_CONTROL_BLUE
    }
}

pub(super) fn keyboard_target(
    ui: &egui::Ui,
    focused: egui::Id,
    index: usize,
    count: usize,
) -> Option<usize> {
    ui.memory_mut(|memory| {
        memory.set_focus_lock_filter(
            focused,
            egui::EventFilter {
                horizontal_arrows: true,
                ..Default::default()
            },
        )
    });
    ui.input_mut(|input| {
        if input.consume_key(Modifiers::NONE, Key::ArrowRight) {
            Some((index + 1) % count)
        } else if input.consume_key(Modifiers::NONE, Key::ArrowLeft) {
            Some((index + count - 1) % count)
        } else if input.consume_key(Modifiers::NONE, Key::Home) {
            Some(0)
        } else if input.consume_key(Modifiers::NONE, Key::End) {
            Some(count - 1)
        } else {
            None
        }
    })
}

pub(super) fn paint_focus_outline(ui: &egui::Ui, rect: Rect) {
    ui.painter().rect_stroke(
        rect.shrink(4.),
        2.,
        super::form_controls::focus_stroke(ui),
        egui::epaint::StrokeKind::Inside,
    );
}

fn content_edge(ui: &egui::Ui, rect: Rect, placement: Placement) -> f32 {
    let inset = 0.5 / ui.painter().pixels_per_point();
    ui.painter().round_to_pixel_center(match placement {
        Placement::Top => rect.bottom() - inset,
        Placement::Bottom => rect.top() + inset,
    })
}

/// One boundary for the entire strip, including unused space after stage tabs.
pub(super) fn paint_attachment(
    ui: &egui::Ui,
    bar: Rect,
    placement: Placement,
    active: Option<Rect>,
) {
    ui.painter().hline(
        bar.x_range(),
        content_edge(ui, bar, placement),
        ui.visuals().widgets.inactive.bg_stroke,
    );
    if let Some(active) = active {
        ui.painter().hline(
            active.x_range(),
            content_edge(ui, active, placement),
            Stroke::new(2., accent(ui)),
        );
    }
}

/// Keep inactive neighbors separated, without bordering the selected highlight.
pub(super) fn paint_divider(ui: &egui::Ui, cell: Rect, left_active: bool, right_active: bool) {
    if left_active || right_active {
        return;
    }
    ui.painter().vline(
        ui.painter().round_to_pixel_center(cell.left()),
        (cell.top() + 8.)..=(cell.bottom() - 8.),
        ui.visuals().widgets.inactive.bg_stroke,
    );
}

/// Content owns three borders; the strip owns the fourth, attached edge.
pub(super) fn attached_content<R>(
    ui: &mut egui::Ui,
    placement: Placement,
    margin: i8,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    let response = egui::Frame::new()
        .fill(super::ui::panel_fill(ui.ctx()))
        .inner_margin(egui::Margin::same(margin))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            add_contents(ui)
        });
    let rect = response.response.rect;
    let edge = ui.visuals().widgets.inactive.bg_stroke;
    for x in [rect.left() + 0.5, rect.right() - 0.5] {
        ui.painter().vline(x, rect.y_range(), edge);
    }
    let outer = match placement {
        Placement::Top => rect.bottom() - 0.5,
        Placement::Bottom => rect.top() + 0.5,
    };
    ui.painter().hline(rect.x_range(), outer, edge);
    response
}

/// Stable caller identity and typed values preserve focus across translated labels.
pub(super) fn strip<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &'static str,
    selected: &mut T,
    tabs: &[(T, String)],
) -> bool {
    on_surface(
        ui,
        id,
        selected,
        tabs,
        Placement::Top,
        super::ui::panel_fill(ui.ctx()),
    )
}

pub(super) fn on_surface<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &'static str,
    selected: &mut T,
    tabs: &[(T, String)],
    placement: Placement,
    surface: Color32,
) -> bool {
    on_surface_icons(ui, id, selected, tabs, placement, surface, None)
}

pub(super) fn bottom_icons<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &'static str,
    selected: &mut T,
    tabs: &[(T, String)],
    icons: &[&str],
) -> bool {
    on_surface_icons(
        ui,
        id,
        selected,
        tabs,
        Placement::Bottom,
        super::ui::panel_fill(ui.ctx()),
        Some(icons),
    )
}

/// Opt-in content-proportional tabs for uneven translated labels.
pub(super) fn content_strip<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &'static str,
    selected: &mut T,
    tabs: &[(T, String)],
) -> bool {
    sized_surface_icons(
        ui,
        id,
        selected,
        tabs,
        Placement::Top,
        super::ui::panel_fill(ui.ctx()),
        None,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn on_surface_icons<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &'static str,
    selected: &mut T,
    tabs: &[(T, String)],
    placement: Placement,
    surface: Color32,
    icons: Option<&[&str]>,
) -> bool {
    sized_surface_icons(ui, id, selected, tabs, placement, surface, icons, false)
}

#[allow(clippy::too_many_arguments)]
fn sized_surface_icons<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &'static str,
    selected: &mut T,
    tabs: &[(T, String)],
    placement: Placement,
    surface: Color32,
    icons: Option<&[&str]>,
    content_sized: bool,
) -> bool {
    if tabs.is_empty() {
        return false;
    }
    let before = *selected;
    ui.push_id(id, |ui| {
        let width = ui.available_width().max(1.);
        let (bar, _) = ui.allocate_exact_size(Vec2::new(width, HEIGHT), Sense::hover());
        let rects = if content_sized {
            let desired: Vec<_> = tabs
                .iter()
                .map(|(_, label)| {
                    egui::WidgetText::from(label.as_str())
                        .into_galley(
                            ui,
                            Some(egui::TextWrapMode::Extend),
                            f32::INFINITY,
                            egui::TextStyle::Button,
                        )
                        .size()
                        .x
                        + 24.0
                })
                .collect();
            content_tab_rects(bar, &desired)
        } else {
            (0..tabs.len())
                .map(|index| tab_rect(bar, index, tabs.len()))
                .collect()
        };
        let responses: Vec<_> = tabs
            .iter()
            .enumerate()
            .map(|(index, _)| {
                let rect = rects[index];
                ui.interact(rect, ui.id().with(index), Sense::click())
            })
            .collect();
        let focus_style_id = ui.id().with("keyboard-focus");
        let mut keyboard_focus = ui
            .ctx()
            .data_mut(|data| data.get_temp::<bool>(focus_style_id))
            .unwrap_or(false);
        for (index, response) in responses.iter().enumerate() {
            if response.clicked() {
                *selected = tabs[index].0;
                response.request_focus();
                keyboard_focus = false;
            }
            if response.has_focus() && ui.is_enabled() {
                if ui.input(|input| {
                    input
                        .events
                        .iter()
                        .any(|event| matches!(event, egui::Event::Key { pressed: true, .. }))
                }) {
                    keyboard_focus = true;
                }
                if let Some(next) = keyboard_target(ui, response.id, index, tabs.len()) {
                    *selected = tabs[next].0;
                    responses[next].request_focus();
                }
            }
        }
        for (index, ((value, label), response)) in tabs.iter().zip(&responses).enumerate() {
            let active = *selected == *value;
            paint_tab_icon(
                ui,
                response,
                rects[index],
                label,
                active,
                placement,
                surface,
                keyboard_focus,
                icons.and_then(|keys| keys.get(index)).copied(),
            );
        }
        for (index, rect) in rects.iter().enumerate().skip(1) {
            paint_divider(
                ui,
                *rect,
                tabs[index - 1].0 == *selected,
                tabs[index].0 == *selected,
            );
        }
        paint_attachment(
            ui,
            bar,
            placement,
            tabs.iter()
                .position(|(value, _)| value == selected)
                .map(|index| rects[index]),
        );
        ui.ctx()
            .data_mut(|data| data.insert_temp(focus_style_id, keyboard_focus));
        ui.ctx().accesskit_node_builder(ui.id(), |node| {
            node.set_role(egui::accesskit::Role::TabList)
        });
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                egui::Id::new(("tab-strip-test", id)),
                responses.iter().map(|r| (r.id, r.rect)).collect::<Vec<_>>(),
            )
        });
    });
    *selected != before
}

/// Same attached-tab surface for navigation and reorderable processing stages.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_tab(
    ui: &egui::Ui,
    response: &egui::Response,
    rect: Rect,
    label: &str,
    active: bool,
    _placement: Placement,
    surface: Color32,
    keyboard_focus: bool,
) {
    paint_tab_icon(
        ui,
        response,
        rect,
        label,
        active,
        _placement,
        surface,
        keyboard_focus,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn paint_tab_icon(
    ui: &egui::Ui,
    response: &egui::Response,
    rect: Rect,
    label: &str,
    active: bool,
    _placement: Placement,
    surface: Color32,
    keyboard_focus: bool,
    icon: Option<&str>,
) {
    let dark = ui.visuals().dark_mode;
    let fill = if active {
        // Tint the actual owning surface, retaining contrast in either theme.
        surface.blend(Color32::from_rgba_unmultiplied(
            0,
            155,
            215,
            if dark { 40 } else { 56 },
        ))
    } else if response.hovered() && ui.is_enabled() {
        ui.visuals().widgets.hovered.weak_bg_fill
    } else {
        surface
    };
    // Fixed cells and a single attachment edge: no raised active rectangle,
    // rounded button frame or paint-over masking of a second pane border.
    ui.painter().rect_filled(rect, 0., fill);
    let label_text = egui::RichText::new(label);
    let content = rect.intersect(response.rect);
    // Selection is conveyed by fill and attachment, not low-contrast accent ink.
    let ink = ui.visuals().text_color();
    let galley = egui::WidgetText::from(label_text.color(ink)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (content.width() - 16. - if icon.is_some() { 20. } else { 0. }).max(1.),
        egui::TextStyle::Button,
    );
    let icon_width = if icon.is_some() { 20. } else { 0. };
    let start = content.center() - Vec2::new(galley.size().x + icon_width, galley.size().y) * 0.5;
    if let Some(key) = icon {
        let color = if key == "play" {
            Color32::from_rgb(240, 75, 75)
        } else {
            super::ui::TOOL_BLUE
        };
        super::icons::paint(
            ui,
            key,
            Rect::from_center_size(egui::pos2(start.x + 8., rect.center().y), Vec2::splat(16.)),
            color,
        );
    }
    ui.painter()
        .galley(start + Vec2::new(icon_width, 0.), galley.clone(), ink);
    if response.has_focus() && keyboard_focus {
        paint_focus_outline(ui, content);
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            ui.is_enabled(),
            active,
            label,
        )
    });
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_role(egui::accesskit::Role::Tab);
        node.set_selected(active);
    });
    if galley.elided {
        response.clone().on_hover_text(label);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Id, PointerButton, Pos2, RawInput};

    #[test]
    fn content_sized_tabs_preserve_long_label_room_and_exact_bar_bounds() {
        let bar = Rect::from_min_size(egui::pos2(13., 9.), Vec2::new(380., HEIGHT));
        let rects = content_tab_rects(bar, &[50., 130., 120., 45.]);
        assert_eq!(rects.first().unwrap().left(), bar.left());
        assert_eq!(rects.last().unwrap().right(), bar.right());
        assert!(rects[1].width() >= 130.);
        assert!(rects[2].width() >= 120.);
        for pair in rects.windows(2) {
            assert_eq!(pair[0].right(), pair[1].left());
        }
        let narrow = content_tab_rects(
            Rect::from_min_size(bar.min, Vec2::new(120., HEIGHT)),
            &[50., 130., 120., 45.],
        );
        assert!(narrow
            .iter()
            .all(|rect| rect.width() > 0. && rect.height() == HEIGHT));
        assert_eq!(narrow.last().unwrap().right(), bar.left() + 120.);
    }

    fn frame(
        ctx: &egui::Context,
        selected: &mut u8,
        events: Vec<Event>,
        enabled: bool,
    ) -> egui::FullOutput {
        ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(320., 220.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.add_enabled_ui(enabled, |ui| {
                        strip(
                            ui,
                            "test-navigation",
                            selected,
                            &[
                                (0, "Connection".into()),
                                (1, "Processing".into()),
                                (2, "Position".into()),
                            ],
                        )
                    });
                });
            },
        )
    }
    fn geometry(ctx: &egui::Context) -> Vec<(Id, Rect)> {
        ctx.data_mut(|d| d.get_temp(Id::new(("tab-strip-test", "test-navigation"))))
            .unwrap()
    }
    fn key(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }
    #[test]
    fn selection_keeps_tab_cells_and_label_positions_identical() {
        for dark in [false, true] {
            for placement in [Placement::Top, Placement::Bottom] {
                for labels in [
                    ["Layers", "Materials", "AI"],
                    ["Livelli", "Materiali", "AI"],
                ] {
                    let ctx = egui::Context::default();
                    super::super::typography::configure(&ctx);
                    let mut preferences = crate::preferences::Preferences::default();
                    preferences.display.theme = if dark {
                        crate::preferences::ThemePreference::Dark
                    } else {
                        crate::preferences::ThemePreference::Light
                    };
                    super::super::ui::apply_visual_preferences(&ctx, &preferences);
                    let mut reference = None;
                    for active in 0..3_u8 {
                        let mut selected = active;
                        let output = ctx.run(
                            RawInput {
                                screen_rect: Some(Rect::from_min_size(
                                    Pos2::ZERO,
                                    Vec2::new(340., 240.),
                                )),
                                ..Default::default()
                            },
                            |ctx| {
                                egui::CentralPanel::default().show(ctx, |ui| {
                                    let tabs: Vec<_> = labels
                                        .iter()
                                        .enumerate()
                                        .map(|(i, s)| (i as u8, (*s).to_owned()))
                                        .collect();
                                    on_surface(
                                        ui,
                                        "stable-tabs",
                                        &mut selected,
                                        &tabs,
                                        placement,
                                        super::super::ui::panel_fill(ctx),
                                    );
                                });
                            },
                        );
                        let text: Vec<_> = output
                            .shapes
                            .iter()
                            .filter_map(|shape| {
                                if let egui::Shape::Text(text) = &shape.shape {
                                    labels.contains(&text.galley.text()).then(|| {
                                        (
                                            text.galley.text().to_owned(),
                                            text.pos,
                                            text.galley.size(),
                                        )
                                    })
                                } else {
                                    None
                                }
                            })
                            .collect();
                        assert_eq!(text.len(), 3);
                        if let Some(reference) = &reference {
                            assert_eq!(&text, reference);
                        } else {
                            reference = Some(text);
                        }
                        let cells: Vec<(Id, Rect)> = ctx
                            .data_mut(|d| d.get_temp(Id::new(("tab-strip-test", "stable-tabs"))))
                            .unwrap();
                        assert!(cells.iter().all(|(_, r)| r.height() == HEIGHT));
                        let lines: Vec<_> = output
                            .shapes
                            .iter()
                            .filter_map(|shape| {
                                if let egui::Shape::LineSegment { points, stroke } = &shape.shape {
                                    Some((points, stroke))
                                } else {
                                    None
                                }
                            })
                            .collect();
                        assert_eq!(
                            lines.len(),
                            if active == 1 { 2 } else { 3 },
                            "Only boundaries between inactive tabs remain beside baseline/accent"
                        );
                        let horizontal: Vec<_> =
                            lines.iter().filter(|(p, _)| p[0].y == p[1].y).collect();
                        assert_eq!(horizontal.len(), 2);
                        let baseline = horizontal
                            .iter()
                            .find(|(_, stroke)| stroke.width == 1.)
                            .unwrap();
                        assert_eq!(baseline.0[0].x, cells[0].1.left());
                        assert_eq!(baseline.0[1].x, cells[2].1.right());
                        let accent = horizontal
                            .iter()
                            .find(|(_, stroke)| stroke.width == 2.)
                            .unwrap();
                        assert_eq!(accent.0[0].x, cells[active as usize].1.left());
                        assert_eq!(accent.0[1].x, cells[active as usize].1.right());
                        assert_eq!(accent.0[0].y, baseline.0[0].y);
                        for (points, _) in lines.iter().filter(|(p, _)| p[0].x == p[1].x) {
                            let active_rect = cells[active as usize].1;
                            assert!((points[0].x - active_rect.left()).abs() > 1.);
                            assert!((points[0].x - active_rect.right()).abs() > 1.);
                            assert_eq!(points[0].y, cells[0].1.top() + 8.);
                            assert_eq!(points[1].y, cells[0].1.bottom() - 8.);
                        }
                        assert_eq!(
                            lines
                                .iter()
                                .filter(|(_, stroke)| stroke.width == 2.)
                                .count(),
                            1
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn attached_content_leaves_only_the_tab_facing_edge_open() {
        for placement in [Placement::Top, Placement::Bottom] {
            let ctx = egui::Context::default();
            let mut bounds = Rect::NOTHING;
            let output = ctx.run(RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    bounds = attached_content(ui, placement, 8, |ui| {
                        ui.label("Content");
                    })
                    .response
                    .rect;
                });
            });
            let lines: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::LineSegment { points, .. } => Some(points),
                    _ => None,
                })
                .collect();
            assert_eq!(lines.len(), 3);
            let horizontal = lines.iter().find(|p| p[0].y == p[1].y).unwrap();
            assert_eq!(horizontal[0].x, bounds.left());
            assert_eq!(horizontal[1].x, bounds.right());
            assert_eq!(
                horizontal[0].y,
                match placement {
                    Placement::Top => bounds.bottom() - 0.5,
                    Placement::Bottom => bounds.top() + 0.5,
                }
            );
        }
    }

    #[test]
    fn pointer_and_arrow_home_end_navigation_preserve_one_selected_tab() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        let mut selected = 1;
        frame(&ctx, &mut selected, vec![], true);
        let cells = geometry(&ctx);
        assert!(cells
            .windows(2)
            .all(|pair| (pair[0].1.right() - pair[1].1.left()).abs() < 0.01));
        let pos = cells[0].1.center();
        frame(
            &ctx,
            &mut selected,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            true,
        );
        frame(
            &ctx,
            &mut selected,
            vec![Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
            true,
        );
        assert_eq!(selected, 0);
        assert!(ctx.memory(|m| m.has_focus(cells[0].0)));
        frame(&ctx, &mut selected, vec![], true);
        frame(&ctx, &mut selected, vec![key(Key::ArrowLeft)], true);
        assert_eq!(selected, 2);
        frame(&ctx, &mut selected, vec![], true);
        frame(&ctx, &mut selected, vec![key(Key::Home)], true);
        assert_eq!(selected, 0);
        frame(&ctx, &mut selected, vec![], true);
        frame(&ctx, &mut selected, vec![key(Key::End)], true);
        assert_eq!(selected, 2);
        frame(&ctx, &mut selected, vec![], true);
        frame(&ctx, &mut selected, vec![key(Key::ArrowRight)], true);
        assert_eq!(selected, 0);
    }
    #[test]
    fn native_accessibility_exposes_tabs_not_action_buttons() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        ctx.enable_accesskit();
        let output = frame(&ctx, &mut 1, vec![], true);
        let update = output.platform_output.accesskit_update.unwrap();
        let tabs: Vec<_> = update
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == egui::accesskit::Role::Tab)
            .collect();
        assert_eq!(tabs.len(), 3);
        assert_eq!(
            tabs.iter()
                .filter(|(_, n)| n.is_selected() == Some(true))
                .count(),
            1
        );
        assert!(update
            .nodes
            .iter()
            .any(|(_, n)| n.role() == egui::accesskit::Role::TabList));
    }
    #[test]
    fn disabled_strip_cannot_change_content_with_pointer_or_keyboard() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        let mut selected = 1;
        frame(&ctx, &mut selected, vec![], false);
        let cells = geometry(&ctx);
        let pos = cells[0].1.center();
        frame(
            &ctx,
            &mut selected,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            false,
        );
        frame(
            &ctx,
            &mut selected,
            vec![
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
                key(Key::ArrowRight),
            ],
            false,
        );
        assert_eq!(selected, 1);
    }
}
