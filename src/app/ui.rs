use super::localization::{locale, set_locale, system_locale, text, UiLocale};
use super::menu_commands::editor_actions::EditorAction;
use super::menu_commands::selection_actions::{SelectionAction, SelectionButton, NODES};
#[cfg(test)]
use super::selection_transform::{MIRROR_HORIZONTAL, MIRROR_VERTICAL, PRECISE_MOVE};
use super::*;
#[cfg(test)]
use crate::document::LayerMode;

mod layer_table;
pub(super) use layer_table::processing_mode_label;
pub(super) const DELETE_RED: Color32 = Color32::from_rgb(210, 65, 55);
mod machine_panel;
mod preparation;
mod toolbar;

#[cfg(test)]
use toolbar::toolbar_visible_groups;

pub(super) const TOOL_BLUE: Color32 = Color32::from_rgb(89, 189, 244);
pub(super) const DARK_ACTIVE_FILL: Color32 = Color32::from_rgb(41, 92, 117);

const TEXT_OWNED_PRESS: &str = "document-toolbar-text-owned-press";

pub(super) fn text_owned_primary_press(ctx: &egui::Context) -> bool {
    ctx.input(|input| {
        input.pointer.primary_down() || input.pointer.button_released(egui::PointerButton::Primary)
    }) && ctx.data(|data| {
        data.get_temp::<bool>(egui::Id::new(TEXT_OWNED_PRESS))
            .unwrap_or(false)
    })
}

pub(super) const LIGHT_WARNING: Color32 = Color32::from_rgb(150, 76, 0);
pub(super) const CREATE_ORANGE: Color32 = Color32::from_rgb(255, 147, 79);
const DOCK_BLUE: Color32 = Color32::from_rgb(35, 120, 168);
const MUTED: Color32 = Color32::from_rgb(115, 119, 124);
pub(super) const ASPECT_LOCK_ID: &str = "sparkline-aspect-lock";
#[cfg(test)]
const RAIL_BUTTON_SIZE: f32 = 32.;
pub(super) const TOOLBAR_ROW_HEIGHT: f32 = 26.;
pub(super) const TRANSFORM_LABEL_WIDTH: f32 = 12.;
pub(super) const TRANSFORM_MM_WIDTH: f32 = 96.;
pub(super) const TRANSFORM_PERCENT_WIDTH: f32 = 78.;
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum RailAction {
    Rectangle,
    Triangle,
    Polygon,
    Hexagon,
    Octagon,
    Star,
    DualStar,
    Circle,
    CircleDiameter,
    CircleThree,
    Ellipse,
    EllipseAxis,
    EllipseCenterAxes,
    Line,
    Polyline,
    ArcThreePoint,
    ArcCenter,
    Bezier,
    BSpline,
}

impl RailAction {
    pub(super) fn icon(self) -> &'static str {
        match self {
            Self::Rectangle => "rectangle",
            Self::Triangle => "triangle",
            Self::Polygon => "polygon",
            Self::Hexagon => "hexagon",
            Self::Octagon => "octagon",
            Self::Star => "star",
            Self::DualStar => "dual-star",
            Self::Circle => "circle",
            Self::CircleDiameter => "circle-diameter",
            Self::CircleThree => "circle-three",
            Self::Ellipse => "ellipse",
            Self::EllipseAxis => "ellipse-axis",
            Self::EllipseCenterAxes => "ellipse-center-axes",
            Self::Line => "line",
            Self::Polyline => "polyline",
            Self::ArcThreePoint => "arc",
            Self::ArcCenter => "arc-center",
            Self::Bezier => "bezier",
            Self::BSpline => "bspline",
        }
    }

    pub(super) fn label(self, ctx: &egui::Context) -> String {
        text(
            ctx,
            match self {
                Self::Rectangle => "rail.rectangle",
                Self::Triangle => "rail.triangle",
                Self::Polygon => "rail.polygon",
                Self::Hexagon => "rail.hexagon",
                Self::Octagon => "rail.octagon",
                Self::Star => "rail.star",
                Self::DualStar => "rail.dual_star",
                Self::Circle => "rail.circle",
                Self::CircleDiameter => "rail.circle_diameter",
                Self::CircleThree => "rail.circle_three",
                Self::Ellipse => "rail.ellipse",
                Self::EllipseAxis => "rail.ellipse_axis",
                Self::EllipseCenterAxes => "rail.ellipse_center_axes",
                Self::Line => "rail.line",
                Self::Polyline => "rail.polyline",
                Self::ArcThreePoint => "rail.arc_three",
                Self::ArcCenter => "rail.arc_center",
                Self::Bezier => "rail.bezier",
                Self::BSpline => "rail.bspline",
            },
        )
    }
}

pub(super) fn toolbar_action_tooltip(
    ctx: &egui::Context,
    label: &str,
    enabled: bool,
    reason: &str,
) -> String {
    let title = text(ctx, label);
    if enabled {
        title
    } else {
        format!("{}\n{}", title, text(ctx, reason))
    }
}

pub(super) fn panel_fill(ctx: &egui::Context) -> Color32 {
    if high_contrast(ctx) {
        return ctx.style().visuals.panel_fill;
    }
    if ctx.style().visuals.dark_mode {
        Color32::from_rgb(43, 47, 52)
    } else {
        Color32::from_rgb(244, 246, 247)
    }
}

pub(super) fn decimal_places(ctx: &egui::Context) -> usize {
    ctx.data_mut(|data| data.get_temp::<usize>(egui::Id::new("sparkline-decimal-places")))
        .unwrap_or(2)
}

/// Keep at least the plan's tenths of a percent, even at zero display decimals.
/// A smaller positive draft must never look like the explicit off setting.
pub(super) fn format_power(value: f64, decimals: std::ops::RangeInclusive<usize>) -> String {
    let max = (*decimals.end()).max(1);
    if value > 0. && value < 10_f64.powi(-(max as i32)) {
        return value.to_string();
    }
    egui::emath::format_with_decimals_in_range(value, *decimals.start()..=max)
}

/// Format a presentation value without changing its stored or calculated precision.
pub(super) fn format_measurement(ctx: &egui::Context, value: f64) -> String {
    let precision = decimal_places(ctx).min(6);
    let display = if value.abs() < 0.5 * 10_f64.powi(-(precision as i32)) {
        0.0
    } else {
        value
    };
    format!("{display:.precision$}")
}
pub(super) fn side_panel(
    ctx: &egui::Context,
    prefs: &crate::preferences::PanelPreferences,
    id: &'static str,
) -> egui::SidePanel {
    let panel = match prefs.right_panel_placement {
        crate::preferences::PanelPlacement::Left => egui::SidePanel::left(id),
        crate::preferences::PanelPlacement::Right => egui::SidePanel::right(id),
    };
    panel
        .frame(
            egui::Frame::new()
                .fill(panel_fill(ctx))
                .inner_margin(egui::Margin::same(8)),
        )
        .default_width(prefs.right_panel_width)
        .width_range(220. ..=(ctx.screen_rect().width() - 300.).clamp(220., 1200.))
}
pub(super) fn apply_ui_preferences(ctx: &egui::Context, p: &crate::preferences::Preferences) {
    apply_scalar_preferences(ctx, p);
    ctx.data_mut(|data| {
        for id in ["sparkline-sidebar", "preparation"] {
            data.remove::<egui::containers::panel::PanelState>(egui::Id::new(id));
        }
    });
    apply_visual_preferences(ctx, p);
}
pub(super) fn apply_scalar_preferences(ctx: &egui::Context, p: &crate::preferences::Preferences) {
    ctx.data_mut(|data| {
        data.insert_temp(
            egui::Id::new("sparkline-scroll-navigation"),
            p.display.scroll_navigation,
        );
        data.insert_temp(
            egui::Id::new("sparkline-decimal-places"),
            p.display.decimal_places as usize,
        );
    });
}

pub(super) fn apply_visual_preferences(ctx: &egui::Context, p: &crate::preferences::Preferences) {
    use crate::preferences::{LanguagePreference, ThemePreference};
    let language = match p.display.language {
        LanguagePreference::Italian => UiLocale::Italian,
        LanguagePreference::English => UiLocale::English,
        LanguagePreference::System => system_locale(),
    };
    set_locale(ctx, language);
    ctx.options_mut(|options| {
        options.theme_preference = match p.display.theme {
            ThemePreference::System => egui::ThemePreference::System,
            ThemePreference::Light => egui::ThemePreference::Light,
            ThemePreference::Dark => egui::ThemePreference::Dark,
        };
    });
    let strong = p.display.high_contrast;
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("sparkline-high-contrast"), strong));
    // Keep the custom palette when the operating system changes appearance.
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        ctx.set_visuals_of(theme, theme_visuals(theme == egui::Theme::Dark, strong));
    }
}

pub(super) fn high_contrast(ctx: &egui::Context) -> bool {
    ctx.data(|d| {
        d.get_temp::<bool>(egui::Id::new("sparkline-high-contrast"))
            .unwrap_or_default()
    })
}

#[cfg(test)]
fn set_theme(ctx: &egui::Context, dark: bool) {
    ctx.set_visuals(theme_visuals(dark, false));
}

fn theme_visuals(dark: bool, strong: bool) -> egui::Visuals {
    let mut visuals = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    visuals.selection.bg_fill = BLUE;
    visuals.selection.stroke = Stroke::new(1., Color32::WHITE);
    if !dark {
        // The framework's bright orange is hard to read on light surfaces.
        visuals.warn_fg_color = LIGHT_WARNING;
    }
    visuals.widgets.active.bg_fill = if dark {
        DARK_ACTIVE_FILL
    } else {
        Color32::from_rgb(220, 239, 246)
    };
    let field = if dark {
        Color32::from_rgb(29, 32, 36)
    } else {
        Color32::WHITE
    };
    let edge = if dark {
        Color32::from_rgb(139, 149, 160)
    } else {
        Color32::from_rgb(115, 123, 133)
    };
    // Solid widget parts (slider rails/check boxes) need their own contrast;
    // the weak fill below remains the neutral numeric/button field surface.
    visuals.widgets.inactive.bg_fill = if dark {
        Color32::from_rgb(65, 70, 75)
    } else {
        Color32::from_rgb(205, 214, 221)
    };
    visuals.widgets.inactive.weak_bg_fill = if dark {
        Color32::from_rgb(58, 65, 73)
    } else {
        Color32::from_rgb(231, 236, 240)
    };
    visuals.widgets.inactive.bg_stroke = Stroke::new(1., edge);
    visuals.widgets.inactive.corner_radius = egui::CornerRadius::same(4);
    visuals.widgets.hovered.corner_radius = egui::CornerRadius::same(4);
    visuals.widgets.active.corner_radius = egui::CornerRadius::same(4);
    if dark {
        // Body labels must not inherit egui's low-contrast secondary gray.
        // Keep framework fading for weak/disabled text instead of overriding it.
        visuals.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(226, 229, 233);
        visuals.widgets.inactive.fg_stroke.color = Color32::from_rgb(235, 237, 240);
        visuals.widgets.open.fg_stroke.color = Color32::from_rgb(235, 237, 240);
    }
    visuals.extreme_bg_color = field;
    let focus = if dark {
        TOOL_BLUE
    } else {
        super::form_controls::LIGHT_CONTROL_BLUE
    };
    visuals.widgets.hovered.bg_stroke = Stroke::new(1., focus);
    visuals.widgets.active.bg_stroke = Stroke::new(1.5, focus);
    visuals.widgets.open.bg_stroke = visuals.widgets.active.bg_stroke;
    if strong {
        let (paper, ink, outline, tint, selection) = if dark {
            (
                Color32::from_gray(15),
                Color32::WHITE,
                Color32::from_gray(201),
                Color32::from_rgb(16, 54, 76),
                Color32::from_rgb(0, 81, 111),
            )
        } else {
            (
                Color32::WHITE,
                Color32::BLACK,
                Color32::from_gray(60),
                Color32::from_rgb(205, 234, 244),
                Color32::from_rgb(162, 219, 239),
            )
        };
        visuals.panel_fill = paper;
        visuals.window_fill = paper;
        visuals.window_stroke = Stroke::new(1., outline);
        visuals.extreme_bg_color = paper;
        visuals.faint_bg_color = if dark {
            Color32::from_gray(33)
        } else {
            Color32::from_gray(238)
        };
        visuals.selection.bg_fill = selection;
        visuals.selection.stroke = Stroke::new(2., ink);
        visuals.widgets.noninteractive.fg_stroke.color = ink;
        visuals.widgets.noninteractive.bg_stroke = Stroke::new(1., outline);
        let w = &mut visuals.widgets;
        for state in [&mut w.active, &mut w.hovered, &mut w.open] {
            state.fg_stroke.color = ink;
            state.weak_bg_fill = tint;
            state.bg_fill = tint;
            state.bg_stroke = Stroke::new(2., focus);
        }
        w.inactive.fg_stroke.color = ink;
        w.inactive.bg_stroke = Stroke::new(1.25, outline);
        w.inactive.weak_bg_fill = visuals.faint_bg_color;
        w.inactive.bg_fill = paper;
    }
    visuals
}

pub(super) fn header(ui: &mut egui::Ui, title: &str) {
    let width = ui.available_width();
    egui::Frame::new()
        .fill(DOCK_BLUE)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_min_width((width - 20.).max(0.));
            ui.horizontal(|ui| {
                icons::image(ui, "sparkline", "SparkLine", Vec2::splat(20.));
                ui.label(
                    super::typography::emphasis(ui, title)
                        .color(Color32::WHITE)
                        .size(super::typography::PANEL_TITLE_SIZE),
                );
            });
        });
}

/// Static daily sections fill only their owning sidebar's eight-pixel gutters.
/// Editors retain the existing branded header and their own content clipping.
fn static_panel_header(ui: &mut egui::Ui, title: &str) -> Rect {
    let (content, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 24.), egui::Sense::hover());
    let rect = content.expand2(Vec2::new(8., 0.));
    let painter = ui
        .painter()
        .with_clip_rect(ui.clip_rect().expand2(Vec2::new(8., 0.)).intersect(rect));
    painter.rect_filled(rect, 0., DOCK_BLUE);
    let galley = egui::WidgetText::from(
        super::typography::emphasis(ui, title)
            .color(Color32::WHITE)
            .size(super::typography::PANEL_TITLE_SIZE),
    )
    .into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        content.width(),
        egui::TextStyle::Button,
    );
    painter.galley(
        egui::pos2(content.left(), content.center().y - galley.size().y * 0.5),
        galley,
        Color32::WHITE,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, title));
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::new(("static-panel-heading", title)),
            (content, rect),
        )
    });
    content
}

pub(super) fn anchor_selector(
    ui: &mut egui::Ui,
    selected: &mut usize,
    enabled: bool,
) -> egui::Response {
    let (slot, _) = ui.allocate_exact_size(Vec2::new(54., 26.), Sense::hover());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("toolbar-reference")
            .max_rect(Rect::from_min_size(slot.min, Vec2::splat(54.))),
    );
    anchor_selector_sized(&mut child, selected, enabled, Vec2::splat(54.))
}

pub(super) fn job_anchor_selector(
    ui: &mut egui::Ui,
    selected: &mut usize,
    enabled: bool,
) -> egui::Response {
    anchor_selector_sized(ui, selected, enabled, Vec2::splat(78.))
}

fn anchor_selector_sized(
    ui: &mut egui::Ui,
    selected: &mut usize,
    enabled: bool,
    size: Vec2,
) -> egui::Response {
    let large = size.x > 38.;
    let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::hover());

    let keys = [
        "top_left",
        "top_center",
        "top_right",
        "middle_left",
        "center",
        "middle_right",
        "bottom_left",
        "bottom_center",
        "bottom_right",
    ];
    for (index, key) in keys.iter().enumerate() {
        let centre = Pos2::new(
            rect.left()
                + if large {
                    ((index % 3) as f32 + 0.5) * size.x / 3.
                } else {
                    8. + (index % 3) as f32 * 10.
                },
            rect.top()
                + if large {
                    ((index / 3) as f32 + 0.5) * size.y / 3.
                } else {
                    5. + (index / 3) as f32 * 8.
                },
        );
        let label = text(ui.ctx(), &format!("transform.anchor.{key}"));
        let dot = ui.interact(
            Rect::from_center_size(
                centre,
                if large {
                    Vec2::new(size.x / 3. - 2., size.y / 3. - 2.)
                } else {
                    Vec2::new(9., 7.)
                },
            ),
            response.id.with(index),
            if enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            },
        );
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.insert_temp(egui::Id::new(("anchor-field-test", index)), dot.rect)
        });
        let active = *selected == index;
        dot.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::RadioButton,
                enabled,
                active,
                label.clone(),
            )
        });
        if enabled && dot.clicked() {
            *selected = index;
            response.mark_changed();
        }
        if large {
            let accent = icons::semantic_color(ui.visuals().dark_mode, TOOL_BLUE);
            let ink = if enabled {
                accent
            } else {
                ui.visuals().weak_text_color()
            };
            let fill = if active {
                ink
            } else {
                ui.visuals().widgets.inactive.weak_bg_fill
            };
            let radius = (size.x.min(size.y) / 3. * 0.31).min(8.);
            ui.painter().circle_filled(centre, radius, fill);
            ui.painter().circle_stroke(
                centre,
                radius,
                Stroke::new(if active { 1.5 } else { 1. }, ink),
            );
            if active {
                ui.painter()
                    .circle_filled(centre, 1.6, ui.visuals().extreme_bg_color);
            }
        } else {
            if dot.has_focus() || dot.hovered() {
                ui.painter()
                    .circle_stroke(centre, 3.6, Stroke::new(1., TOOL_BLUE));
            }
            ui.painter()
                .circle_filled(centre, 2.6, if active { TOOL_BLUE } else { MUTED });
        }
        if large && (dot.has_focus() || dot.hovered()) {
            ui.painter().circle_stroke(
                centre,
                10.5,
                Stroke::new(1., ui.visuals().selection.stroke.color),
            );
        }
        dot.on_hover_text(label);
    }
    response
}

impl Studio {
    pub(super) fn finish_document_action(&mut self, before: Document, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.commit_change(before);
            }
            Err(error) => {
                self.doc = before;
                self.geometry_reads.borrow_mut().clear();
                self.fail_notice("command.notice.failed", error);
            }
        }
    }

    fn selection_icon_button(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        entry: SelectionButton,
        hint: Option<&str>,
        active: bool,
        size: Vec2,
    ) {
        if icons::button(
            ui,
            entry.icon,
            &toolbar_action_tooltip(ctx, entry.title, hint.is_none(), hint.unwrap_or_default()),
            hint.is_none(),
            active,
            TOOL_BLUE,
            size,
        )
        .clicked()
        {
            self.dispatch_menu(ctx, entry.action);
        }
    }

    /// Panel order gives the inspector the full height below the toolbar.
    pub(super) fn workspace(&mut self, ctx: &egui::Context) {
        // egui rescales the previous viewport on zoom. Wait for the first real
        // input rectangle before fitting a document at a saved non-default scale.
        if self.interface_zoom(ctx) && self.view_zoom_rect.is_none() {
            ctx.request_discard("Resolve interface zoom before fitting the first page");
            return;
        }
        self.top(ctx);
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new(super::machine_ui::MACHINE_SURFACE_ID), false)
        });
        self.inspector(ctx);
        // Only the primary rail extends beside the footer. The layer palette
        // stays put when a family opens or switches between one and two columns.
        self.primary_tools(ctx);
        self.processing_palette(ctx);
        let canvas_guidance = self.canvas_guidance_keys(ctx);
        self.workspace_status(ctx);
        self.secondary_tools(ctx);
        let machine_surface = ctx
            .data_mut(|data| {
                data.get_temp::<bool>(egui::Id::new(super::machine_ui::MACHINE_SURFACE_ID))
            })
            .unwrap_or(false);
        if self.running_design_job() {
            egui::TopBottomPanel::bottom("live-job-controls").show(ctx, |ui| self.job_bar(ui));
        } else if self.machine_busy() && !machine_surface {
            egui::TopBottomPanel::bottom("machine-running-strip")
                .show(ctx, |ui| self.running_machine_strip(ui));
        }
        self.canvas(ctx);
        self.cad_quick_menu(ctx);
        if canvas_guidance != self.canvas_guidance_keys(ctx) {
            ctx.request_repaint();
        }
        if self
            .node_editor
            .as_ref()
            .is_some_and(|e| e.background_pending())
        {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        }
    }

    fn workspace_status(&mut self, ctx: &egui::Context) {
        let response = egui::TopBottomPanel::bottom("status")
            .resizable(false)
            .default_height(32.)
            .min_height(32.)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    self.project_io.show_status(ui);
                    self.import_status_ui(ui);
                    // Fit group buttons into a single 32-point status row. Longer
                    // notices can still wrap and increase the panel height.
                    let padding = ui.spacing().button_padding.y;
                    ui.spacing_mut().button_padding.y = padding.min(5.);
                    self.group_navigation_ui(ui);
                    ui.spacing_mut().button_padding.y = padding;
                    if self.independence_job.is_some() {
                        ui.spinner();
                        if ui
                            .small_button(localization::text(
                                ctx,
                                "copy_editor.cancel_independence",
                            ))
                            .clicked()
                        {
                            self.cancel_independence();
                            self.notice =
                                localization::text(ctx, "copy_editor.independent_cancelled");
                        }
                    }
                    self.context_status(ui);
                });
            });
        // The panel clips to its previous height during content-driven resizing.
        let height = response.response.rect.height();
        let id = egui::Id::new("workspace-status-height479");
        let previous = ctx.data_mut(|data| data.get_temp::<f32>(id));
        if previous.is_none_or(|previous| (height - previous).abs() > 0.5) {
            ctx.data_mut(|data| data.insert_temp(id, height));
            ctx.request_repaint();
        }
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(
                egui::Id::new("workspace-status-rect479"),
                response.response.rect,
            )
        });
    }

    pub(super) fn processing_palette(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("processing-palette")
            .exact_height(46.)
            .frame(
                egui::Frame::new()
                    .fill(panel_fill(ctx))
                    .inner_margin(egui::Margin {
                        left: 10,
                        right: 10,
                        top: 4,
                        bottom: 8,
                    }),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.x = 3.;
                ui.spacing_mut().button_padding = Vec2::new(4., 3.);
                ui.spacing_mut().interact_size.y = 28.;
                egui::ScrollArea::horizontal()
                    .id_salt("palette-scroll")
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let hint = self.palette_disabled_hint(ctx);
                            if hint.is_some() {
                                ui.disable();
                            }
                            let mut entries = crate::palette::PaletteKey::ALL
                                .into_iter()
                                .map(|key| {
                                    let layer = self
                                        .doc
                                        .active_job_layers()
                                        .find(|layer| layer.palette_key == Some(key));
                                    let label = key.processing_index().map_or_else(
                                        || key.stable_name().to_owned(),
                                        |index| format!("{index:02}"),
                                    );
                                    (
                                        Some(key),
                                        layer.map(|layer| layer.id),
                                        label,
                                        key.stable_name().to_owned(),
                                        key.display_rgb(),
                                    )
                                })
                                .collect::<Vec<_>>();
                            entries.extend(self.existing_palette_layers().map(|layer| {
                                (
                                    None,
                                    Some(layer.id),
                                    layer.palette_label(),
                                    layer.name.clone(),
                                    layer.color,
                                )
                            }));
                            for (key, id, label, name, color) in entries {
                                let identity = id
                                    .and_then(|id| {
                                        self.doc.layers.iter().find(|layer| layer.id == id)
                                    })
                                    .map(|layer| super::layers::identity_description(ctx, layer))
                                    .unwrap_or_else(|| name.clone());
                                let fill = Color32::from_rgb(color[0], color[1], color[2]);
                                let active = self
                                    .scissors_palette_active(key, id)
                                    .unwrap_or(Some(self.doc.active_layer_id()) == id);
                                let mut response = ui
                                    .add_sized(
                                        [35., 28.],
                                        egui::Button::new(
                                            egui::RichText::new(label)
                                                .color(
                                                    if color.iter().map(|v| *v as u16).sum::<u16>()
                                                        < 360
                                                    {
                                                        Color32::WHITE
                                                    } else {
                                                        Color32::BLACK
                                                    },
                                                )
                                                .strong(),
                                        )
                                        .truncate()
                                        .fill(fill)
                                        .stroke(
                                            if active {
                                                Stroke::new(2., TOOL_BLUE)
                                            } else {
                                                Stroke::new(
                                                    if id.is_some() { 1.5 } else { 0.5 },
                                                    MUTED,
                                                )
                                            },
                                        ),
                                    )
                                    .on_hover_text(format!(
                                        "{identity}\n{}",
                                        text(
                                            ctx,
                                            if self.scissors_editor.is_some() {
                                                "scissors.destination_hint"
                                            } else {
                                                "palette_assign_help"
                                            }
                                        )
                                    ));
                                if let Some(hint) = hint {
                                    response = response.on_disabled_hover_text(text(ctx, hint));
                                }
                                #[cfg(test)]
                                ctx.data_mut(|data| {
                                    data.insert_temp(
                                        egui::Id::new(("palette-swatch-test", key)),
                                        (response.rect, ui.clip_rect()),
                                    )
                                });
                                if response.clicked() {
                                    self.request_palette_entry(ctx, key, id);
                                }
                            }
                        })
                    });
            });
    }

    pub(super) fn rail_action_active(&self, action: RailAction) -> bool {
        match action {
            RailAction::Rectangle => self.tool == Tool::Rectangle,
            RailAction::Circle => {
                self.tool == Tool::Circle && !self.circle_diameter && self.conic_mode().is_none()
            }
            RailAction::CircleThree => {
                self.conic_mode() == Some(crate::conic_construction::Mode::CircleThreePoints)
            }
            RailAction::CircleDiameter => self.tool == Tool::Circle && self.circle_diameter,
            RailAction::Ellipse => {
                self.tool == Tool::Ellipse
                    && self.ellipse_axis_ratio.is_none()
                    && self.conic_mode().is_none()
            }
            RailAction::EllipseCenterAxes => {
                self.conic_mode() == Some(crate::conic_construction::Mode::EllipseCenterAxes)
            }
            RailAction::EllipseAxis => {
                self.tool == Tool::Ellipse && self.ellipse_axis_ratio.is_some()
            }
            RailAction::Star => matches!(
                self.tool,
                Tool::Drawing(crate::drawing::DrawingKind::Star { .. })
            ),
            RailAction::DualStar => matches!(
                self.tool,
                Tool::Drawing(crate::drawing::DrawingKind::DualStar { .. })
            ),
            RailAction::Polygon => matches!(
                self.tool,
                Tool::Drawing(crate::drawing::DrawingKind::RegularPolygon { sides }) if ![3,6,8].contains(&sides)
            ),
            RailAction::Triangle => {
                self.tool == Tool::Drawing(crate::drawing::DrawingKind::RegularPolygon { sides: 3 })
            }
            RailAction::Hexagon => {
                self.tool == Tool::Drawing(crate::drawing::DrawingKind::RegularPolygon { sides: 6 })
            }
            RailAction::Octagon => {
                self.tool == Tool::Drawing(crate::drawing::DrawingKind::RegularPolygon { sides: 8 })
            }
            RailAction::Line => self.tool == Tool::Drawing(crate::drawing::DrawingKind::Line),
            RailAction::Polyline => {
                self.tool == Tool::Drawing(crate::drawing::DrawingKind::Polyline)
            }
            RailAction::ArcThreePoint => {
                self.tool == Tool::Drawing(crate::drawing::DrawingKind::ArcThreePoint)
            }
            RailAction::ArcCenter => matches!(
                self.tool,
                Tool::Drawing(crate::drawing::DrawingKind::ArcCenterStartEnd { .. })
            ),
            RailAction::Bezier => {
                self.tool == Tool::Drawing(crate::drawing::DrawingKind::BezierPath)
            }
            RailAction::BSpline => matches!(
                self.tool,
                Tool::Drawing(crate::drawing::DrawingKind::BSpline { .. })
            ),
        }
    }

    pub(super) fn dispatch_rail_action(&mut self, action: RailAction) {
        use crate::drawing::{ArcDirection, DrawingKind};
        match action {
            RailAction::Rectangle => self.activate_tool(Tool::Rectangle),
            RailAction::Triangle => self.start_drawing(DrawingKind::RegularPolygon { sides: 3 }),
            RailAction::Hexagon => self.start_drawing(DrawingKind::RegularPolygon { sides: 6 }),
            RailAction::Octagon => self.start_drawing(DrawingKind::RegularPolygon { sides: 8 }),
            RailAction::Polygon => self.start_drawing(DrawingKind::RegularPolygon { sides: 5 }),
            RailAction::Star => self.start_drawing(DrawingKind::Star {
                tips: 5,
                inner_ratio: 0.5,
            }),
            RailAction::DualStar => self.start_drawing(DrawingKind::DualStar {
                pairs: 5,
                inner_ratio: 0.35,
                secondary_ratio: 0.7,
            }),
            RailAction::Circle => self.activate_tool(Tool::Circle),
            RailAction::CircleThree => {
                self.start_conic(crate::conic_construction::Mode::CircleThreePoints)
            }
            RailAction::CircleDiameter => {
                self.activate_tool(Tool::Circle);
                self.circle_diameter = true;
                self.notice = self.notice_text("drawing.circle_diameter.hint");
            }
            RailAction::Ellipse => self.activate_tool(Tool::Ellipse),
            RailAction::EllipseCenterAxes => {
                self.start_conic(crate::conic_construction::Mode::EllipseCenterAxes)
            }
            RailAction::EllipseAxis => {
                self.activate_tool(Tool::Ellipse);
                self.ellipse_axis_ratio = Some(0.5);
                self.notice = self.notice_text("drawing.ellipse_axis.hint");
            }
            RailAction::Line => self.start_drawing(DrawingKind::Line),
            RailAction::Polyline => self.start_drawing(DrawingKind::Polyline),
            RailAction::ArcThreePoint => self.start_drawing(DrawingKind::ArcThreePoint),
            RailAction::ArcCenter => self.start_drawing(DrawingKind::ArcCenterStartEnd {
                direction: ArcDirection::Clockwise,
            }),
            RailAction::Bezier => self.start_drawing(DrawingKind::BezierPath),
            RailAction::BSpline => self.start_drawing(DrawingKind::BSpline { periodic: false }),
        }
    }

    pub(super) fn primary_selection_tool_active(&self) -> bool {
        self.tool == Tool::Select
            && self.contextual_family.is_none()
            && self.scissors_editor.is_none()
            && self.node_editor.is_none()
    }

    #[cfg(test)]
    pub(super) fn tools(&mut self, ctx: &egui::Context) {
        self.primary_tools(ctx);
        self.secondary_tools(ctx);
    }

    fn primary_tools(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sparkline-drawing-tools")
            .exact_width(ui_metrics::get(ctx).rail_width)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(panel_fill(ctx))
                    .inner_margin(ui_metrics::RAIL_MARGIN),
            )
            .show(ctx, |ui| {
                if self.chat_owns_project_input()
                    || self
                        .node_editor
                        .as_ref()
                        .is_some_and(|e| e.background_pending())
                {
                    ui.disable();
                }
                egui::ScrollArea::vertical()
                    .id_salt("drawing-tools-scroll")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = ui_metrics::RAIL_ITEM_SPACING;
                        let divider =
                            || egui::Separator::default().spacing(form_controls::FOCUS_CLEARANCE);
                        let text_owned = text_owned_primary_press(ctx);
                        let document = self.document_commands_available(ctx) && !text_owned;
                        let tool_switch = self.tool_switch_available(ctx) && !text_owned;
                        let selection = self.selection_actions(document);
                        let size = Vec2::splat(ui_metrics::get(ctx).button);
                        if icons::button(
                            ui,
                            "select",
                            &text(ctx, "select_shortcut"),
                            tool_switch,
                            self.primary_selection_tool_active(),
                            TOOL_BLUE,
                            size,
                        )
                        .clicked()
                            && self.tool_switch_available(ctx)
                        {
                            self.activate_tool(Tool::Select);
                        }
                        self.selection_icon_button(
                            ui,
                            ctx,
                            NODES,
                            selection.disabled_hint(SelectionAction::Nodes),
                            self.node_editor.is_some(),
                            size,
                        );
                        if icons::button(
                            ui,
                            "trim",
                            &text(ctx, "trim_shapes"),
                            self.selection_commands_idle(document)
                                && self.continuous_scissors_available(),
                            self.scissors_editor.is_some(),
                            TOOL_BLUE,
                            Vec2::splat(ui_metrics::get(ctx).button),
                        )
                        .clicked()
                        {
                            self.dispatch_menu(ctx, crate::native_menu::Action::ContinuousScissors);
                        }
                        ui.add(divider());
                        for family in super::contextual_rail::Family::DRAWING {
                            self.contextual_family_button(ui, family);
                        }
                        ui.add(divider());
                        self.contextual_family_button(ui, super::contextual_rail::Family::Text);
                        self.contextual_family_button(ui, super::contextual_rail::Family::Image);
                        use crate::native_menu::Action;
                        let input = self.editor_input(ctx);
                        for (icon, label, action) in [
                            ("symbols", "symbols", Action::Symbols),
                            ("box", "box.title", Action::BoxDesigner),
                            ("codes", "codes", Action::CodeGenerator),
                            ("test", "tests_calibration", Action::Calibration),
                        ] {
                            if action == Action::BoxDesigner {
                                ui.add(divider());
                            }
                            let entry = EditorAction::for_action(action).expect("generator action");
                            let enabled = self.editor_input_admits(input, entry);
                            if icons::button(
                                ui,
                                icon,
                                &toolbar_action_tooltip(
                                    ctx,
                                    label,
                                    enabled,
                                    "toolbar.finish_operation",
                                ),
                                enabled,
                                false,
                                CREATE_ORANGE,
                                size,
                            )
                            .clicked()
                            {
                                self.dispatch_menu(ctx, action);
                            }
                        }
                    });
            });
    }

    fn secondary_tools(&mut self, ctx: &egui::Context) {
        if self.node_editor.is_some() {
            self.node_workbench_rail(ctx);
        } else {
            self.contextual_tools_rail(ctx);
        }
    }

    pub(super) fn inspector(&mut self, ctx: &egui::Context) {
        self.scissors_tick(ctx);
        if self.chat.visible {
            self.chat_sidebar(ctx);
            return;
        }
        if self.snap_panel_open {
            self.snap_sidebar(ctx);
            return;
        }
        if self.tool == Tool::Cad {
            self.cad_sidebar(ctx);
            return;
        }
        if self.live_shape_sidebar(ctx) {
            return;
        }
        if self.tool == Tool::Rectangle && self.editing_pool.is_none() {
            self.rectangle_sidebar(ctx);
            return;
        }
        if self.conic_sidebar(ctx) {
            return;
        }
        if self.ellipse_axis_options(ctx) {
            return;
        }
        if self.drawing_session.is_some() {
            self.drawing_options_sidebar(ctx);
            return;
        }
        if self.copy_editor.is_some() {
            self.copy_editor_sidebar(ctx);
            return;
        }
        if self.path_editing_editor.is_some() {
            self.path_editor_sidebar(ctx);
            return;
        }
        if self.text_path_editor.is_some() {
            self.text_path_editor_sidebar(ctx);
            return;
        }
        if self.code_editor.is_some() {
            self.code_editor_sidebar(ctx);
            return;
        }
        if self.image_editor.is_some() {
            self.image_editor_sidebar(ctx);
            return;
        }
        if self.arrangement_panel_open {
            self.arrangement_sidebar(ctx);
            return;
        }
        if self.move_editor.is_some() {
            self.move_sidebar(ctx);
            return;
        }
        if self.measure_editor.is_some() {
            self.measure_sidebar(ctx);
            return;
        }
        if self.effect_editor.is_some() {
            self.effect_editor_sidebar(ctx);
            return;
        }
        if self.text_editor.is_some() {
            self.text_editor_sidebar(ctx);
            return;
        }
        if self.modifier.is_some() {
            self.modifier_sidebar(ctx);
            return;
        }
        side_panel(ctx, &self.preferences.panels, "sparkline-sidebar")
            .frame(
                egui::Frame::new()
                    .fill(panel_fill(ctx))
                    .inner_margin(egui::Margin {
                        left: 8,
                        right: 8,
                        top: 0,
                        bottom: 8,
                    }),
            )
            .show(ctx, |ui| {
                #[cfg(test)]
                ctx.data_mut(|data| {
                    data.insert_temp(egui::Id::new("sidebar-content-test-rect"), ui.max_rect())
                });
                if self.editing_pool.is_some() {
                    ui.label(egui::RichText::new(text(ctx, "unplaced.context")).color(TOOL_BLUE));
                    if ui.small_button(text(ctx, "unplaced.return_page")).clicked() {
                        self.return_to_page_editing();
                    }
                    ui.separator();
                }
                let short = ctx.screen_rect().height() < 760.;
                ui.spacing_mut().item_spacing = Vec2::new(6., if short { 2. } else { 7. });
                super::form_controls::compact_fields(ui);
                ui.spacing_mut().button_padding.x = 4.;
                self.daily_panels(ui, ctx, short);
            });
        if self.continuous_edit_active()
            && !ctx.input(|i| i.pointer.any_down())
            && !ctx.wants_keyboard_input()
        {
            self.finish_edit();
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn warnings_stay_readable_on_light_surfaces_and_dark_is_unchanged() {
        fn luminance(color: Color32) -> f32 {
            let channel = |value: u8| {
                let value = f32::from(value) / 255.;
                if value <= 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
        }
        let ctx = egui::Context::default();
        super::set_theme(&ctx, false);
        let visuals = ctx.style().visuals.clone();
        for surface in [visuals.panel_fill, visuals.window_fill] {
            let ratio = (luminance(surface) + 0.05) / (luminance(visuals.warn_fg_color) + 0.05);
            assert!(ratio >= 4.5, "{ratio} on {surface:?}");
        }
        super::set_theme(&ctx, true);
        assert_eq!(
            ctx.style().visuals.warn_fg_color,
            egui::Visuals::dark().warn_fg_color
        );
    }

    #[test]
    fn toolbar_cut_started_during_text_edit_never_cuts_artwork() {
        use super::*;
        use crate::native_menu::Action;
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Sample", Geometry::Rectangle, [10., 10.], [20., 30.]);
        app.select_single(Some(id));
        let before = app.doc.clone();
        let field = egui::Id::new("toolbar-cut-focus-fixture");
        let mut value = "Numeric draft".to_string();
        let mut frame = |app: &mut Studio, events, focus| {
            ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1400., 900.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.artwork_clipboard_events(ctx);
                    app.shortcuts(ctx);
                    app.top(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let field = ui.add(egui::TextEdit::singleline(&mut value).id(field));
                        if focus {
                            field.request_focus();
                        }
                    });
                },
            )
        };
        frame(&mut app, vec![], true);
        assert!(ctx.memory(|memory| memory.has_focus(field)));
        let cut: Rect = ctx
            .data(|data| {
                data.get_temp(egui::Id::new((
                    "everyday-toolbar-action",
                    Action::Cut as isize,
                )))
            })
            .unwrap();
        let pos = cut.center();
        let click = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            vec![egui::Event::PointerMoved(pos), click(true)],
            false,
        );
        let release = frame(&mut app, vec![click(false)], false);
        if release.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .iter()
            .any(|command| matches!(command, egui::ViewportCommand::RequestCut))
        {
            frame(&mut app, vec![egui::Event::Cut], false);
        }
        assert!(!app.artwork_clipboard.busy());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(!ctx.memory(|memory| memory.has_focus(field)));

        frame(&mut app, vec![click(true)], false);
        frame(&mut app, vec![click(false)], false);
        assert!(app.artwork_clipboard.busy());
    }

    #[test]
    fn mirror_waits_for_the_text_owned_press_to_end() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 20.], [20., 30.]);
        app.select_single(Some(id));
        let before = app.doc.clone();
        let field = egui::Id::new("mirror-text-focus");
        let mut caption = String::new();
        let mut frame = |app: &mut Studio, events, focus| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 985.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.top(ctx);
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let input = ui.add(egui::TextEdit::singleline(&mut caption).id(field));
                        if focus {
                            input.request_focus();
                        }
                    });
                },
            );
        };
        frame(&mut app, vec![], true);
        assert!(ctx.memory(|memory| memory.has_focus(field)));
        let pos = ctx
            .data(|data| {
                data.get_temp::<(Rect, Rect)>(egui::Id::new((
                    "toolbar-icon-rect",
                    MIRROR_HORIZONTAL.icon,
                )))
            })
            .unwrap()
            .0
            .center();
        let click = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut app,
            vec![egui::Event::PointerMoved(pos), click(true)],
            false,
        );
        frame(&mut app, vec![click(false)], false);
        assert!(!ctx.memory(|memory| memory.has_focus(field)));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        frame(&mut app, vec![], false);
        frame(&mut app, vec![click(true)], false);
        frame(&mut app, vec![click(false)], false);
        assert_eq!(app.history.undo.len(), 1);
        assert_ne!(app.doc, before);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn toolbar_and_left_rail_show_localized_tooltips_after_stationary_hover_577() {
        fn text_shapes(shape: &egui::Shape, text: &mut String) {
            match shape {
                egui::Shape::Text(t) => {
                    text.push_str(&t.galley.job.text);
                    text.push('\n');
                }
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        text_shapes(shape, text);
                    }
                }
                _ => {}
            }
        }
        for (icon, key) in [
            ("group", "arrange.group"),
            ("ungroup", "arrange.ungroup"),
            ("rectangle", "rail.group.shapes"),
        ] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            set_locale(&ctx, UiLocale::Italian);
            let mut pointer = None;
            let mut visible = String::new();
            for frame in 0..100 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        time: Some(frame as f64 / 60.),
                        events: if frame == 6 {
                            vec![egui::Event::PointerMoved(pointer.unwrap())]
                        } else {
                            vec![]
                        },
                        ..Default::default()
                    },
                    |ctx| app.workspace(ctx),
                );
                if frame == 5 {
                    pointer = Some(
                        ctx.data_mut(|d| {
                            d.get_temp::<(Rect, Rect)>(egui::Id::new(("toolbar-icon-rect", icon)))
                        })
                        .unwrap()
                        .0
                        .center(),
                    );
                }
                if frame > 60 {
                    visible.clear();
                    for shape in &output.shapes {
                        text_shapes(&shape.shape, &mut visible);
                    }
                }
            }
            assert!(
                visible.contains(&text(&ctx, key)),
                "missing tooltip for {icon}; pointer={pointer:?}; drawn={visible}"
            );
        }
    }
    #[test]
    fn disabled_selection_tooltips_keep_enabled_titles_and_add_localized_requirements_270() {
        let ctx = egui::Context::default();
        for locale in [UiLocale::English, UiLocale::Italian] {
            set_locale(&ctx, locale);
            for (label, reason) in [
                ("rotate", "toolbar.need_selection"),
                ("arrange.group", "arrange.need_ungrouped"),
                ("arrange.ungroup", "arrange.need_group"),
                ("boolean_tools", "toolbar.need_two"),
                ("offset", "toolbar.need_selection"),
                ("toolbar.effects", "toolbar.need_one"),
                ("move.menu", "move.select"),
                ("duplicate_action", "toolbar.need_selection"),
                ("mirror_horizontal", "toolbar.need_selection"),
                ("mirror_vertical", "toolbar.need_selection"),
                ("edit_nodes", "toolbar.need_one"),
            ] {
                assert_eq!(
                    toolbar_action_tooltip(&ctx, label, true, reason),
                    text(&ctx, label)
                );
                assert_eq!(
                    toolbar_action_tooltip(&ctx, label, false, reason),
                    format!("{}\n{}", text(&ctx, label), text(&ctx, reason))
                );
            }
        }
    }
    use super::*;

    // Geometry fixtures retained for historical precision and transaction regressions.
    fn resize_dimension(size: &mut [f64; 2], axis: usize, value: f64, locked: bool) {
        let other = 1 - axis;
        let previous = *size;
        size[axis] = value;
        if locked && previous[axis].abs() > f64::EPSILON {
            size[other] = previous[other] * value / previous[axis];
        }
    }

    fn move_world_axis(
        object: &mut crate::document::Object,
        axis: usize,
        target: f64,
    ) -> Result<(), String> {
        if axis > 1 || !target.is_finite() {
            return Err("Position must be a finite page coordinate".into());
        }
        let bounds = object.bounds();
        let current = if axis == 0 { bounds.x0 } else { bounds.y0 };
        let mut delta = [0.0, 0.0];
        delta[axis] = target - current;
        object.placement = object.placement.translate_world(delta)?;
        Ok(())
    }

    fn resize_world_axis(
        object: &mut crate::document::Object,
        axis: usize,
        target: f64,
        locked: bool,
    ) -> Result<(), String> {
        if axis > 1 || !target.is_finite() || target <= 0.0 {
            return Err("Artwork dimensions must be positive finite values".into());
        }
        let bounds = object.bounds();
        let mut next = [bounds.width(), bounds.height()];
        resize_dimension(&mut next, axis, target, locked);
        resize_world_to(object, next)
    }

    fn resize_world_to(
        object: &mut crate::document::Object,
        target: [f64; 2],
    ) -> Result<(), String> {
        if target
            .iter()
            .any(|value| !value.is_finite() || *value <= 0.0)
        {
            return Err("Artwork dimensions must be positive finite values".into());
        }
        let bounds = object.bounds();
        let next = kurbo::Rect::new(
            bounds.x0,
            bounds.y0,
            bounds.x0 + target[0],
            bounds.y0 + target[1],
        );
        object.placement = object.placement.resize_world_bounds(bounds, next)?;
        Ok(())
    }

    #[test]
    fn preparation_destinations_keep_machine_heading_and_tabs_stationary() {
        for dark in [false, true] {
            for language in [UiLocale::English, UiLocale::Italian] {
                let ctx = egui::Context::default();
                let mut app = Studio::initialize(&ctx, false, None);
                set_locale(&ctx, language);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let before = app.doc.clone();
                let mut reference = None;
                for section in [0, 1, 2, 0] {
                    app.set_preparation_section(section);
                    for _ in 0..3 {
                        let _ = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(Rect::from_min_size(
                                    Pos2::ZERO,
                                    Vec2::new(1710., 1017.),
                                )),
                                ..Default::default()
                            },
                            |ctx| app.inspector(ctx),
                        );
                    }
                    let title = text(&ctx, "machine");
                    let heading: (Rect, Rect) = ctx
                        .data_mut(|d| {
                            d.get_temp(egui::Id::new(("static-panel-heading", title.as_str())))
                        })
                        .unwrap();
                    let tabs: Vec<(egui::Id, Rect)> = ctx
                        .data_mut(|d| {
                            d.get_temp(egui::Id::new(("tab-strip-test", "preparation-sections")))
                        })
                        .unwrap();
                    let geometry = (
                        heading.0,
                        tabs.iter().map(|(_, rect)| *rect).collect::<Vec<_>>(),
                    );
                    if let Some(reference) = &reference {
                        assert_eq!(&geometry, reference, "section{section}/{language:?}/{dark}");
                    } else {
                        reference = Some(geometry);
                    }
                }
                assert_eq!(app.doc, before);
            }
        }
    }

    #[test]
    fn static_headings_fill_sidebar_gutters_without_widening_content() {
        for dark in [false, true] {
            for language in [UiLocale::English, UiLocale::Italian] {
                let ctx = egui::Context::default();
                let mut app = Studio::initialize(&ctx, false, None);
                set_locale(&ctx, language);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                let before = app.doc.clone();
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| {
                        app.inspector(ctx);
                    },
                );
                let panel = egui::containers::panel::PanelState::load(
                    &ctx,
                    egui::Id::new("sparkline-sidebar"),
                )
                .unwrap()
                .rect;
                let content: Rect = ctx
                    .data_mut(|d| d.get_temp(egui::Id::new("sidebar-content-test-rect")))
                    .unwrap();
                for key in ["preparation", "machine"] {
                    let title = text(&ctx, key);
                    let (inner, painted): (Rect, Rect) = ctx
                        .data_mut(|d| {
                            d.get_temp(egui::Id::new(("static-panel-heading", title.as_str())))
                        })
                        .unwrap();
                    assert!((painted.left() - panel.left()).abs() < 0.1);
                    assert!((painted.right() - panel.right()).abs() < 0.1);
                    assert_eq!(painted.height(), 24.);
                    assert_eq!(inner.left(), content.left());
                    assert_eq!(inner.right(), content.right());
                }
                assert_eq!(app.doc, before);
            }
        }
    }

    #[test]
    fn content_menu_rejects_mixed_and_hidden_image_selection() {
        use crate::app::menu_commands::editor_actions::EditorInput;
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let image = app.doc.add(
            "Image",
            Geometry::Image {
                width: 1,
                height: 1,
                rgba: std::sync::Arc::new(vec![1, 2, 3, 255]),
            },
            [10., 10.],
            [20., 20.],
        );
        let other = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [40., 10.], [20., 20.]);
        app.selected = Some(image);
        app.selection = [image].into_iter().collect();
        let can_edit_image = |app: &Studio| {
            app.editor_actions(EditorInput::Idle)
                .disabled_hint(EditorAction::Image)
                .is_none()
        };
        assert!(can_edit_image(&app));
        app.selection.insert(other);
        assert!(!can_edit_image(&app));
        app.selection.remove(&other);
        app.doc
            .objects
            .iter_mut()
            .find(|o| o.id == image)
            .unwrap()
            .visible = false;
        assert!(!can_edit_image(&app));
        app.selection.clear();
        app.selected = None;
        assert!(!can_edit_image(&app));
    }

    #[test]
    fn toolbar_capacity_preserves_whole_paired_groups_and_more_space() {
        use crate::preferences::ToolbarIconSize;
        for choice in [
            ToolbarIconSize::Small,
            ToolbarIconSize::Medium,
            ToolbarIconSize::Large,
        ] {
            let metrics = ui_metrics::UiMetrics::for_size(choice);
            assert_eq!(toolbar_visible_groups(0., metrics, 6.), 0);
            assert_eq!(toolbar_visible_groups(1000., metrics, 6.), 3);
            let mut previous = 0;
            for width in 0..1000 {
                let groups = toolbar_visible_groups(width as f32, metrics, 6.);
                assert!(groups >= previous && groups <= 3);
                previous = groups;
            }
            assert_eq!(
                toolbar_visible_groups(metrics.group_width(3, 6.) + 90., metrics, 6.),
                1
            );
        }
    }

    #[test]
    fn drawing_rail_hit_target_remains_screen_sized() {
        for scale in [1., 2.] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(scale);
            let mut target = Vec2::ZERO;
            let _ = ctx.run(frame_input(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    target = icons::button(
                        ui,
                        "select",
                        "Select",
                        true,
                        false,
                        TOOL_BLUE,
                        Vec2::splat(RAIL_BUTTON_SIZE),
                    )
                    .rect
                    .size();
                });
            });
            assert!(target.x >= 30. && target.y >= 30.);
            assert!(target.x < 38. && target.y < 38.);
        }
    }

    #[test]
    fn toolbar_and_rail_surface_colors_follow_both_themes() {
        let ctx = egui::Context::default();
        set_theme(&ctx, false);
        let light = panel_fill(&ctx);
        set_theme(&ctx, true);
        let dark = panel_fill(&ctx);
        assert_ne!(light, dark);
        assert!(u16::from(light.r()) + u16::from(light.g()) + u16::from(light.b()) > 600);
        assert!(u16::from(dark.r()) + u16::from(dark.g()) + u16::from(dark.b()) < 200);
    }

    fn luminance(c: Color32) -> f32 {
        let linear = |v: u8| {
            let v = f32::from(v) / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(c.r()) + 0.7152 * linear(c.g()) + 0.0722 * linear(c.b())
    }

    fn contrast(first: Color32, second: Color32) -> f32 {
        let first = luminance(first) + 0.05;
        let second = luminance(second) + 0.05;
        first.max(second) / first.min(second)
    }

    #[test]
    fn contrast811_legacy_load_and_parallel_background_choice() {
        use crate::preferences::{DisplayPreferences, WorkspaceBackground};
        let old: DisplayPreferences = serde_json::from_str(r#"{"white_page":false}"#).unwrap();
        assert_eq!(old.background, WorkspaceBackground::Theme);
        assert!(!old.high_contrast && !old.white_page);
        let mut p = crate::preferences::Preferences::default();
        p.display.high_contrast = true;
        for theme in [
            crate::preferences::ThemePreference::Dark,
            crate::preferences::ThemePreference::Light,
        ] {
            let ctx = egui::Context::default();
            p.display.theme = theme;
            for backdrop in [
                WorkspaceBackground::Theme,
                WorkspaceBackground::Light,
                WorkspaceBackground::Graphite,
            ] {
                p.display.background = backdrop;
                let b = serde_json::to_string(&p.display).unwrap();
                assert_eq!(
                    serde_json::from_str::<DisplayPreferences>(&b).unwrap(),
                    p.display
                );
                apply_visual_preferences(&ctx, &p);
                let v = ctx.style().visuals.clone();
                assert_eq!(
                    v.dark_mode,
                    theme == crate::preferences::ThemePreference::Dark
                );
                assert!(contrast(v.text_color(), panel_fill(&ctx)) >= 7.);
                for widget in [
                    v.widgets.inactive,
                    v.widgets.active,
                    v.widgets.hovered,
                    v.widgets.open,
                ] {
                    assert!(contrast(widget.text_color(), widget.weak_bg_fill) >= 7.);
                    assert!(contrast(widget.bg_stroke.color, widget.weak_bg_fill) >= 3.);
                }
                let bg = super::super::canvas::workspace_color(&v, backdrop);
                if backdrop != WorkspaceBackground::Theme {
                    assert_eq!(luminance(bg) > 0.5, backdrop == WorkspaceBackground::Light);
                }
                assert!(contrast(bg, super::super::canvas::page_ink(bg, true)) >= 4.5);
                assert!(contrast(bg, super::super::canvas::page_ink(bg, false)) >= 4.5);
            }
        }
    }

    #[test]
    fn dark_form_roles_separate_readable_text_fields_and_disabled_text() {
        let ctx = egui::Context::default();
        set_theme(&ctx, true);
        let v = ctx.style().visuals.clone();
        let panel = luminance(panel_fill(&ctx));
        let text = luminance(v.text_color());
        let field = luminance(v.extreme_bg_color);
        assert!((text + 0.05) / (panel + 0.05) > 9.);
        assert!((luminance(v.widgets.inactive.text_color()) + 0.05) / (field + 0.05) > 10.);
        assert!((panel + 0.05) / (field + 0.05) > 1.15);
        assert!(luminance(v.widgets.inactive.bg_stroke.color) > panel * 3.);
        assert!(luminance(v.weak_text_color()) < text);
        assert!(v.override_text_color.is_none());
    }

    #[test]
    fn recipe_field_and_focus_strokes_contrast_in_both_themes() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            set_theme(&ctx, dark);
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let parent_border = ui.visuals().widgets.inactive.bg_stroke;
                    ui.scope(|ui| {
                        super::super::form_controls::outline_editable_controls(ui);
                        let visuals = ui.visuals();
                        let panel = panel_fill(ctx);
                        let resting = visuals.widgets.inactive;
                        for background in [
                            visuals.window_fill(),
                            panel,
                            visuals.extreme_bg_color,
                            resting.bg_fill,
                            resting.weak_bg_fill,
                        ] {
                            assert!(contrast(resting.bg_stroke.color, background) >= 3.);
                        }
                        let focus = super::super::form_controls::focus_stroke(ui);
                        assert!(contrast(focus.color, visuals.extreme_bg_color) >= 3.);
                        for state in [
                            visuals.widgets.hovered,
                            visuals.widgets.active,
                            visuals.widgets.open,
                        ] {
                            assert!(contrast(state.bg_stroke.color, panel) >= 3.);
                            assert!(
                                contrast(state.bg_stroke.color, state.weak_bg_fill) >= 3.,
                                "dark={dark}, stroke {:?}, fill {:?}",
                                state.bg_stroke.color,
                                state.weak_bg_fill
                            );
                        }
                        assert_eq!(visuals.widgets.active.bg_stroke, focus);
                        assert_eq!(visuals.widgets.open.bg_stroke, focus);
                    });
                    assert_eq!(ui.visuals().widgets.inactive.bg_stroke, parent_border);
                });
            });
        }
    }

    #[test]
    fn selected_editing_text_and_caret_contrast_in_both_themes() {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            set_theme(&ctx, dark);
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let surrounding_selection = ui.visuals().selection;
                    ui.scope(|ui| {
                        super::super::form_controls::apply_text_edit_style(ui);
                        let visuals = ui.visuals();
                        let highlight = visuals.selection.bg_fill;
                        assert!(contrast(highlight, visuals.widgets.inactive.text_color()) >= 4.5);
                        assert!(contrast(highlight, visuals.text_cursor.stroke.color) >= 3.);
                        assert_ne!(highlight, surrounding_selection.bg_fill);
                        let focus = visuals.selection.stroke.color;
                        for surface in [
                            visuals.extreme_bg_color,
                            visuals.panel_fill,
                            visuals.window_fill,
                        ] {
                            assert!(contrast(focus, surface) >= 3.);
                        }
                    });
                    assert_eq!(ui.visuals().selection, surrounding_selection);
                });
            });
        }
    }

    #[test]
    fn audit_machine_surface_tracks_actual_sidebar_route_without_previous_frame_leak() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        for overridden in [false, true, false, true, false] {
            app.snap_panel_open = overridden;
            for tab in [
                super::super::machine_ui::MachineTab::Processing,
                super::super::machine_ui::MachineTab::Connection,
                super::super::machine_ui::MachineTab::Position,
            ] {
                app.machine_ui.sidebar_tab = tab;
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| {
                        let id = egui::Id::new(super::super::machine_ui::MACHINE_SURFACE_ID);
                        ctx.data_mut(|data| data.insert_temp(id, false));
                        app.inspector(ctx);
                        let shown = ctx.data_mut(|data| data.get_temp::<bool>(id)).unwrap();
                        assert_eq!(shown, !overridden);
                        egui::CentralPanel::default().show(ctx, |_| {});
                    },
                );
            }
        }
        assert_eq!(app.doc, before);
    }

    #[test]
    fn compact_full_shell_restores_panel_preferences_without_hiding_work_306() {
        use crate::preferences::{LanguagePreference, PanelPlacement, ToolbarIconSize};
        for language in [LanguagePreference::English, LanguagePreference::Italian] {
            for dark in [false, true] {
                for icons in [
                    ToolbarIconSize::Small,
                    ToolbarIconSize::Medium,
                    ToolbarIconSize::Large,
                ] {
                    for placement in [PanelPlacement::Left, PanelPlacement::Right] {
                        let ctx = egui::Context::default();
                        let mut app = Studio::initialize(&ctx, true, None);
                        app.preferences.display.language = language;
                        app.preferences.display.toolbar_icon_size = icons;
                        app.preferences.panels.right_panel_placement = placement;
                        app.preferences.panels.right_panel_width = 370.;
                        let serialized = serde_json::to_vec(&app.preferences).unwrap();
                        app.preferences = serde_json::from_slice(&serialized).unwrap();
                        apply_ui_preferences(&ctx, &app.preferences);
                        set_theme(&ctx, dark);
                        let before = app.doc.clone();
                        let mut work = Rect::NOTHING;
                        for _ in 0..3 {
                            let _ = ctx.run(
                                egui::RawInput {
                                    screen_rect: Some(Rect::from_min_size(
                                        Pos2::ZERO,
                                        Vec2::new(1000., 700.),
                                    )),
                                    ..Default::default()
                                },
                                |ctx| {
                                    app.workspace(ctx);
                                    work = app.view_zoom_rect.unwrap();
                                },
                            );
                        }
                        assert!(
                            work.width() >= 280. && work.height() >= 100.,
                            "{language:?}/{dark}/{icons:?}/{placement:?}: {work:?}"
                        );
                        for id in [
                            "sparkline-toolbar",
                            "sparkline-drawing-tools",
                            "sparkline-sidebar",
                        ] {
                            let rect =
                                egui::containers::panel::PanelState::load(&ctx, egui::Id::new(id))
                                    .unwrap()
                                    .rect;
                            assert!(
                                rect.left() >= -0.1
                                    && rect.top() >= -0.1
                                    && rect.right() <= 1000.1
                                    && rect.bottom() <= 700.1,
                                "{id}: {rect:?}"
                            );
                        }
                        let sidebar = egui::containers::panel::PanelState::load(
                            &ctx,
                            egui::Id::new("sparkline-sidebar"),
                        )
                        .unwrap()
                        .rect;
                        assert!(
                            (sidebar.width() - 370.).abs() <= 2.,
                            "{placement:?}: {sidebar:?}"
                        );
                        assert_eq!(app.doc, before);
                        assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
                    }
                }
            }
        }
    }

    fn assert_utility_button_geometry(ctx: &egui::Context, utility: Rect) {
        let button = ui_metrics::get(ctx).button;
        let [chat, settings, devices] = ["chat", "settings", "devices"].map(|name| {
            ctx.data_mut(|data| {
                data.get_temp::<Rect>(egui::Id::new(("toolbar-utility-button", name)))
            })
            .expect("rendered utility button")
        });
        for rect in [chat, settings, devices] {
            assert!((rect.width() - button).abs() < 0.01, "{rect:?}");
            assert!(utility.expand(0.01).contains_rect(rect));
        }
        for rect in [settings, devices] {
            assert!((rect.height() - button).abs() < 0.01, "{rect:?}");
        }
        assert!((chat.top() - settings.top()).abs() < 0.01);
        assert!((chat.bottom() - devices.bottom()).abs() < 0.01);
        assert!((settings.left() - devices.left()).abs() < 0.01);
        assert!((settings.left() - chat.right() - 6.).abs() < 0.01);
        assert!((devices.top() - settings.bottom() - 2.).abs() < 0.01);
        assert!((utility.width() - (button * 2. + 6.)).abs() < 0.01);
    }

    #[test]
    fn chat_toggle_accepts_both_rows_and_the_gap_without_editing_the_document() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        let frame = |app: &mut Studio, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 700.))),
                    events,
                    ..Default::default()
                },
                |ctx| app.top(ctx),
            );
        };
        frame(&mut app, vec![]);
        frame(&mut app, vec![]);
        let button = |name: &'static str| {
            ctx.data(|data| data.get_temp::<Rect>(egui::Id::new(("toolbar-utility-button", name))))
                .unwrap()
        };
        let x = button("chat").center().x;
        for name in ["devices", "settings", "chat"] {
            let pos = Pos2::new(x, button(name).center().y);
            let visible = app.chat.visible;
            frame(&mut app, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                frame(
                    &mut app,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
            assert_eq!(app.chat.visible, !visible, "{name}");
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
        }
    }

    #[test]
    fn initialized_studio_toolbar_and_rail_fit_real_global_padding() {
        for (width, dark) in [
            (1280.0, false),
            (1000.0, false),
            (1280.0, true),
            (1000.0, true),
        ] {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            set_theme(&ctx, dark);
            let mut style = (*ctx.style()).clone();
            style.spacing.button_padding = Vec2::new(12., 7.);
            ctx.set_style(style);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 700.))),
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                studio.top(ctx);
                studio.tools(ctx);
                egui::CentralPanel::default().show(ctx, |_| {});
            });

            let top =
                egui::containers::panel::PanelState::load(&ctx, egui::Id::new("sparkline-toolbar"))
                    .expect("top panel state");
            let rail = egui::containers::panel::PanelState::load(
                &ctx,
                egui::Id::new("sparkline-drawing-tools"),
            )
            .expect("rail panel state");
            let utility = ctx
                .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("toolbar-utility-test-rect")))
                .expect("utility column rect");

            assert!(top.rect.height() >= 108.);
            assert!(rail.rect.width() <= 42.01);
            assert_utility_button_geometry(&ctx, utility);
            assert!(utility.right() >= width - 7.0);
        }
    }

    fn toolbar_geometry(width: f32, selected: bool) -> (Rect, [Rect; 2]) {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        let mut studio = Studio::initialize(&ctx, false, None);
        if selected {
            let id = studio.doc.add(
                "Toolbar geometry fixture",
                Geometry::Rectangle,
                [-99_999.125, -88_888.875],
                [9_999.75, 8_888.625],
            );
            studio.selected = Some(id);
            studio.selection.insert(id);
        }
        let input = || egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 700.))),
            ..Default::default()
        };
        for _ in 0..2 {
            let _ = ctx.run(input(), |ctx| {
                studio.top(ctx);
                egui::CentralPanel::default().show(ctx, |_| {});
            });
        }
        let panel =
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("sparkline-toolbar"))
                .expect("top panel state")
                .rect;
        let actions = std::array::from_fn(|axis| {
            ctx.data_mut(|data| {
                data.get_temp::<Rect>(egui::Id::new(("toolbar-action-test-rect", axis)))
            })
            .expect("toolbar action rect")
        });
        (panel, actions)
    }

    #[test]
    fn chosen_icon_sizes_keep_toolbar_and_rail_inside_their_reserved_geometry() {
        use crate::preferences::{LanguagePreference, ToolbarIconSize};
        for choice in [
            ToolbarIconSize::Small,
            ToolbarIconSize::Medium,
            ToolbarIconSize::Large,
        ] {
            for width in [1000., 1280., 1710.] {
                for dark in [false, true] {
                    for language in [LanguagePreference::English, LanguagePreference::Italian] {
                        for scale in [1., 2.] {
                            let ctx = egui::Context::default();
                            ctx.set_pixels_per_point(scale);
                            let mut studio = Studio::initialize(&ctx, false, None);
                            studio.preferences.display.toolbar_icon_size = choice;
                            studio.preferences.display.language = language;
                            set_locale(
                                &ctx,
                                if language == LanguagePreference::Italian {
                                    UiLocale::Italian
                                } else {
                                    UiLocale::English
                                },
                            );
                            set_theme(&ctx, dark);
                            let before = studio.doc.clone();
                            for _ in 0..2 {
                                let _ = ctx.run(
                                    egui::RawInput {
                                        screen_rect: Some(Rect::from_min_size(
                                            Pos2::ZERO,
                                            Vec2::new(width, 1017.),
                                        )),
                                        ..Default::default()
                                    },
                                    |ctx| {
                                        studio.top(ctx);
                                        studio.tools(ctx);
                                        egui::CentralPanel::default().show(ctx, |_| {});
                                    },
                                );
                            }
                            let metrics = ui_metrics::get(&ctx);
                            let utility = ctx
                                .data_mut(|d| {
                                    d.get_temp::<Rect>(egui::Id::new("toolbar-utility-test-rect"))
                                })
                                .unwrap();
                            assert!(
                                utility.right() <= width + 1.
                                    && utility.left() >= width - (metrics.button * 2. + 6.) - 14.,
                                "{choice:?}/{width}/{dark}/{language:?}/{scale}: {utility:?}"
                            );
                            assert_utility_button_geometry(&ctx, utility);
                            let actions: [Rect; 2] = std::array::from_fn(|axis| {
                                ctx.data_mut(|d| {
                                    d.get_temp(egui::Id::new(("toolbar-action-test-rect", axis)))
                                })
                                .unwrap()
                            });
                            assert!((actions[0].left() - actions[1].left()).abs() < 1.);
                            assert!(actions.iter().all(|rect| rect.right() < utility.left()+1.), "actions={actions:?} utility={utility:?} choice={choice:?} width={width}");
                            let rail = egui::containers::panel::PanelState::load(
                                &ctx,
                                egui::Id::new("sparkline-drawing-tools"),
                            )
                            .unwrap()
                            .rect;
                            assert!((rail.width() - metrics.rail_width).abs() < 1.);
                            assert_eq!(studio.doc, before);
                            assert!(studio.history.undo.is_empty());
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn everyday_actions_align_in_five_columns_before_numeric_fields() {
        use crate::native_menu::Action;
        for width in [1000., 1280., 1710.] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let before = app.doc.clone();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 1017.))),
                    ..Default::default()
                },
                |ctx| app.top(ctx),
            );
            for (upper, lower) in [
                (Action::New, Action::ImportSvg),
                (Action::Open, Action::CloseWindow),
                (Action::Save, Action::Cut),
                (Action::Undo, Action::Copy),
                (Action::Redo, Action::Paste),
            ] {
                let rect = |action| {
                    ctx.data(|data| {
                        data.get_temp::<Rect>(egui::Id::new((
                            "everyday-toolbar-action",
                            action as isize,
                        )))
                    })
                    .unwrap()
                };
                let (a, b) = (rect(upper), rect(lower));
                assert_eq!(a.left(), b.left());
                assert_eq!(a.size(), b.size());
                assert!(a.top() < b.top() && a.left() >= 0. && b.bottom() <= 108.);
                let numeric_actions = ctx
                    .data(|data| {
                        data.get_temp::<Rect>(egui::Id::new(("toolbar-action-test-rect", 0)))
                    })
                    .unwrap();
                assert!(a.right() < numeric_actions.left());
            }
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn compact_overflow_grouping_remains_reachable_and_dispatches_once() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let a = app.doc.add(
            "A",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [10., 10.],
        );
        let b = app.doc.add(
            "B",
            crate::document::Geometry::Rectangle,
            [30., 10.],
            [10., 10.],
        );
        app.select_single(Some(a));
        app.selection.insert(b);
        let before = app.doc.clone();
        let frame = |app: &mut Studio, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 700.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let actions = app.document_actions(ctx);
                        let toolbar = app.toolbar_actions(&actions, actions.document);
                        app.toolbar_overflow(ui, ctx, 2, &toolbar);
                    });
                },
            );
        };
        frame(&mut app, vec![]);
        for ungroup in [false, true] {
            let rect = ctx
                .data(|data| {
                    data.get_temp::<Rect>(egui::Id::new(("grouping-overflow-test", ungroup)))
                })
                .unwrap();
            assert!(rect.right() <= 1000. && rect.bottom() <= 700.);
            frame(&mut app, vec![egui::Event::PointerMoved(rect.center())]);
            for pressed in [true, false] {
                frame(
                    &mut app,
                    vec![egui::Event::PointerButton {
                        pos: rect.center(),
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
            assert_eq!(app.history.undo.len(), if ungroup { 2 } else { 1 });
            assert_eq!(app.doc.objects, before.objects);
        }
        assert!(app.doc.groups.is_empty());
    }

    #[test]
    fn mirror_in_toolbar_and_overflow_matches_the_menu_and_refuses_a_hidden_member() {
        for (overflow, entry) in [(false, MIRROR_HORIZONTAL), (true, MIRROR_VERTICAL)] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let first = app
                .doc
                .add("First", Geometry::Rectangle, [10., 20.], [10., 30.]);
            let second = app
                .doc
                .add("Second", Geometry::Rectangle, [80., 75.], [20., 10.]);
            if overflow {
                app.doc.move_objects_to_unplaced(&[first, second]).unwrap();
                app.activate_unplaced(app.doc.active_job).unwrap();
            }
            app.doc
                .create_group(app.editing_location(), "Pair", &[first, second])
                .unwrap();
            app.select_hit(Some(first), false);
            let frame = |app: &mut Studio, events| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1460., 820.))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let actions = app.document_actions(ctx);
                            let toolbar = app.toolbar_actions(&actions, actions.document);
                            if overflow {
                                app.toolbar_overflow(ui, ctx, 2, &toolbar);
                            } else {
                                app.toolbar_action_row(ui, ctx, true, 3, &toolbar);
                            }
                        });
                    },
                );
            };
            let click = |app: &mut Studio| {
                frame(app, vec![]);
                let pos = ctx
                    .data(|data| {
                        if overflow {
                            data.get_temp::<Rect>(egui::Id::new((
                                "selection-overflow-button",
                                entry.icon,
                            )))
                        } else {
                            data.get_temp::<(Rect, Rect)>(egui::Id::new((
                                "toolbar-icon-rect",
                                entry.icon,
                            )))
                            .map(|(rect, _)| rect)
                        }
                    })
                    .unwrap()
                    .center();
                frame(app, vec![egui::Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    frame(
                        app,
                        vec![egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        }],
                    );
                }
            };

            app.doc.objects[1].visible = false;
            let hidden = app.doc.clone();
            click(&mut app);
            assert_eq!(app.doc, hidden);
            assert!(app.history.undo.is_empty());

            app.doc.objects[1].visible = true;
            let original = app.doc.clone();
            assert!(app.dispatch_menu(&ctx, entry.action));
            let mirrored = app.doc.clone();
            assert_ne!(mirrored, original);
            assert_eq!(app.history.undo.len(), 1);
            app.undo_action();
            assert_eq!(app.doc, original);

            click(&mut app);
            assert_eq!(app.doc, mirrored);
            assert_eq!(app.history.undo.len(), 1);
            app.undo_action();
            assert_eq!(app.doc, original);
        }
    }

    #[test]
    fn effects_button_opens_one_vector_draft_in_both_toolbar_layouts_707() {
        for overflow in [false, true] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let first = app
                .doc
                .add("First", Geometry::Rectangle, [10., 20.], [10., 30.]);
            let second = app
                .doc
                .add("Second", Geometry::Rectangle, [80., 75.], [20., 10.]);
            let frame = |app: &mut Studio, events| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1460., 820.))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let actions = app.document_actions(ctx);
                            let toolbar = app.toolbar_actions(&actions, actions.document);
                            if overflow {
                                app.toolbar_overflow(ui, ctx, 1, &toolbar);
                            } else {
                                app.toolbar_action_row(ui, ctx, true, 3, &toolbar);
                            }
                        });
                    },
                );
            };
            let click = |app: &mut Studio| {
                frame(app, vec![]);
                let pos = ctx
                    .data(|data| {
                        if overflow {
                            data.get_temp::<Rect>(egui::Id::new((
                                "selection-overflow-button",
                                "deform",
                            )))
                        } else {
                            data.get_temp::<(Rect, Rect)>(egui::Id::new((
                                "toolbar-icon-rect",
                                "deform",
                            )))
                            .map(|(rect, _)| rect)
                        }
                    })
                    .unwrap()
                    .center();
                frame(app, vec![egui::Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    frame(
                        app,
                        vec![egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        }],
                    );
                }
            };
            let before = app.doc.clone();

            app.select_hit(None, false);
            click(&mut app);
            assert!(app.effect_editor.is_none());
            app.select_hit(Some(first), false);
            app.select_hit(Some(second), true);
            assert_eq!(app.selected_ids().len(), 2);
            click(&mut app);
            assert!(app.effect_editor.is_none());

            app.select_hit(None, false);
            app.select_hit(Some(first), false);
            assert_eq!(app.selected_ids(), [first]);
            click(&mut app);
            let draft = app.effect_draft_identity().unwrap();
            assert_eq!(draft.0, first);
            // The lit button keeps the open draft instead of restarting it.
            click(&mut app);
            assert_eq!(app.effect_draft_identity(), Some(draft));
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn measure_and_offset_buttons_wait_for_move_in_both_toolbar_layouts() {
        for overflow in [false, true] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let first = app
                .doc
                .add("First", Geometry::Rectangle, [10., 20.], [10., 30.]);
            let second = app
                .doc
                .add("Second", Geometry::Rectangle, [80., 75.], [20., 10.]);
            app.doc
                .create_group(app.editing_location(), "Pair", &[first, second])
                .unwrap();
            app.select_hit(Some(first), false);
            let before = app.doc.clone();
            let frame = |app: &mut Studio, events| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1460., 820.))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            let actions = app.document_actions(ctx);
                            let toolbar = app.toolbar_actions(&actions, actions.document);
                            if overflow {
                                app.toolbar_overflow(ui, ctx, 0, &toolbar);
                            } else {
                                app.toolbar_action_row(ui, ctx, false, 3, &toolbar);
                            }
                        });
                    },
                );
            };
            let click = |app: &mut Studio, icon| {
                frame(app, vec![]);
                let pos = ctx
                    .data(|data| {
                        if overflow {
                            data.get_temp::<Rect>(egui::Id::new((
                                "selection-overflow-button",
                                icon,
                            )))
                        } else {
                            data.get_temp::<(Rect, Rect)>(egui::Id::new((
                                "toolbar-icon-rect",
                                icon,
                            )))
                            .map(|(rect, _)| rect)
                        }
                    })
                    .unwrap()
                    .center();
                frame(app, vec![egui::Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    frame(
                        app,
                        vec![egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        }],
                    );
                }
            };
            frame(&mut app, vec![]);
            assert!(app.dispatch_menu(&ctx, PRECISE_MOVE.action));
            click(&mut app, "measure");
            assert!(app.measure_editor.is_none());
            click(&mut app, "offset");
            assert!(app.move_editor.is_some());
            assert!(app.modifier.is_none());
            app.cancel_precise_move();
            click(&mut app, "offset");
            assert!(app.modifier.is_some());
            assert_eq!(app.selected_ids(), [first, second]);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn toolbar_groups_do_not_move_or_change_height_with_selection_or_long_values() {
        for width in [1_000., 1_280.] {
            let (idle_panel, idle_actions) = toolbar_geometry(width, false);
            let (selected_panel, selected_actions) = toolbar_geometry(width, true);
            assert!(
                (108. ..=114.).contains(&idle_panel.height()),
                "toolbar height escaped its compact contract: {idle_panel:?}"
            );
            assert_eq!(selected_panel.height(), idle_panel.height());
            for axis in 0..2 {
                assert!(
                    (idle_actions[axis].left() - selected_actions[axis].left()).abs()
                        < f32::EPSILON,
                    "axis {axis} moved at width {width}: idle {:?}, selected {:?}",
                    idle_actions[axis],
                    selected_actions[axis]
                );
                assert!(idle_actions[axis].right() < width - 35.);
                assert!(selected_actions[axis].right() < width - 35.);
            }
            assert_eq!(idle_actions[0].left(), idle_actions[1].left());
            assert_eq!(selected_actions[0].left(), selected_actions[1].left());
        }
    }

    #[test]
    fn toolbar_rows_and_palette_are_aligned_and_unclipped_in_both_locales() {
        use crate::palette::PaletteKey;
        for width in [1280., 1710.] {
            for (language, dark) in [(UiLocale::English, false), (UiLocale::Italian, true)] {
                let ctx = egui::Context::default();
                super::super::typography::configure(&ctx);
                let mut app = Studio::initialize(&ctx, false, None);
                set_locale(&ctx, language);
                set_theme(&ctx, dark);
                // Existing unkeyed work must survive shell rendering unchanged.
                app.doc
                    .add_layer(
                        "Renamed engraving with a very long existing layer name",
                        [12, 34, 56],
                        LayerMode::Line,
                        987.,
                        31.,
                    )
                    .unwrap();
                let before = app.doc.clone();
                let mut style = (*ctx.style()).clone();
                style.spacing.button_padding = Vec2::new(12., 7.);
                ctx.set_style(style);
                for _ in 0..3 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(width, 1017.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            app.top(ctx);
                            app.processing_palette(ctx);
                            egui::CentralPanel::default().show(ctx, |_| {});
                        },
                    );
                }
                for group in ["view-tools", "creation-tools", "editing-tools"] {
                    let get = |upper| {
                        ctx.data_mut(|data| {
                            data.get_temp::<Rect>(egui::Id::new((
                                "toolbar-group-test",
                                (group, upper),
                            )))
                        })
                        .unwrap()
                    };
                    let (top, bottom) = (get(true), get(false));
                    assert_eq!(top.left(), bottom.left(), "{group}");
                    assert_eq!(top.width(), bottom.width(), "{group}");
                    assert_eq!(top.height(), 32.);
                    assert_eq!(bottom.height(), 32.);
                    assert!(
                        (bottom.top() - top.bottom() - 2.).abs() < 0.1,
                        "{top:?} {bottom:?}"
                    );
                }
                let icon = |key| {
                    ctx.data_mut(|data| {
                        data.get_temp::<(Rect, Rect)>(egui::Id::new(("toolbar-icon-rect", key)))
                    })
                    .unwrap()
                    .0
                };
                assert_eq!(icon("zoom-in").center().x, icon("zoom-out").center().x);
                for (above, below) in [
                    ("deform", "nesting"),
                    ("boolean", "offset"),
                    ("move", "duplicate"),
                    ("duplicate-advanced", "clone"),
                    ("mirror-horizontal", "mirror-vertical"),
                    ("group", "align"),
                    ("ungroup", "distribute"),
                ] {
                    assert_eq!(
                        icon(above).center().x,
                        icon(below).center().x,
                        "{above}/{below}"
                    );
                    assert!(icon(above).bottom() < icon(below).top());
                }

                let duplicate = icon("duplicate");
                let copies = icon("clone");
                let mirror = icon("mirror-vertical");
                assert!(duplicate.right() < copies.left() && copies.right() < mirror.left());
                assert_eq!(copies.center().y, duplicate.center().y);
                assert_eq!(copies.size(), duplicate.size());

                for key in ["fit-page", "pan", "zoom-in", "settings", "snap"] {
                    assert_eq!(icon(key).center().y, icon("zoom-in").center().y, "{key}");
                }
                for key in ["measure", "zoom-out", "offset", "devices", "distribute"] {
                    assert_eq!(icon(key).center().y, icon("zoom-out").center().y, "{key}");
                }
                for key in PaletteKey::ALL {
                    let (rect, clip) = ctx
                        .data_mut(|data| {
                            data.get_temp::<(Rect, Rect)>(egui::Id::new((
                                "palette-swatch-test",
                                Some(key),
                            )))
                        })
                        .unwrap();
                    assert!(
                        clip.contains_rect(rect),
                        "{width} {key:?}: {rect:?} clip {clip:?}"
                    );
                    assert!(rect.bottom() <= 1017. - 8., "bottom gutter: {rect:?}");
                }
                let (custom, clip) = ctx
                    .data_mut(|data| {
                        data.get_temp::<(Rect, Rect)>(egui::Id::new((
                            "palette-swatch-test",
                            None::<crate::palette::PaletteKey>,
                        )))
                    })
                    .unwrap();
                assert!(custom.height() <= 28.1, "long renamed swatch: {custom:?}");
                assert!(custom.top() >= clip.top() && custom.bottom() <= clip.bottom());
                assert_eq!(app.doc, before);
            }
        }
    }

    #[test]
    fn preparation_sidebar_keeps_an_outer_gutter_at_small_window_size() {
        let ctx = egui::Context::default();
        super::super::typography::configure(&ctx);
        let mut studio = Studio::initialize(&ctx, false, None);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1_000., 700.))),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            studio.inspector(ctx);
            egui::CentralPanel::default().show(ctx, |_| {});
        });
        let panel =
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("sparkline-sidebar"))
                .expect("sidebar panel state")
                .rect;
        let content = ctx
            .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("sidebar-content-test-rect")))
            .expect("sidebar content rect");
        assert!(content.left() >= panel.left() + 7.9);
        assert!(content.right() <= panel.right() - 7.9);
        assert!(content.width() >= 220. - 16.);
    }

    #[test]
    fn machine_daily_controls_remain_inside_sidebar_viewport() {
        for language in [UiLocale::English, UiLocale::Italian] {
            for size in [
                Vec2::new(1000., 700.),
                Vec2::new(1280., 820.),
                Vec2::new(1710., 1017.),
            ] {
                let ctx = egui::Context::default();
                let mut studio = Studio::initialize(&ctx, true, None);
                set_locale(&ctx, language);
                studio.daily.show_head = true;
                studio.daily.error = Some("Changed captured position. ".repeat(16));
                let mut render = |events| {
                    let _ = ctx.run(
                        egui::RawInput {
                            events,
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                            ..Default::default()
                        },
                        |ctx| {
                            studio.top(ctx);
                            studio.inspector(ctx);
                            egui::CentralPanel::default().show(ctx, |_| {});
                        },
                    );
                };
                for _ in 0..4 {
                    render(Vec::new());
                }
                let preview = ctx
                    .data_mut(|data| {
                        data.get_temp::<Rect>(egui::Id::new(("daily-action-test-rect", "preview")))
                    })
                    .unwrap();
                let frame = ctx
                    .data_mut(|data| {
                        data.get_temp::<Rect>(egui::Id::new(("daily-action-test-rect", "frame")))
                    })
                    .unwrap();
                let start = ctx
                    .data_mut(|data| {
                        data.get_temp::<Rect>(egui::Id::new("machine-start-test-rect"))
                    })
                    .unwrap();
                let compact = ctx
                    .data_mut(|data| data.get_temp::<bool>(egui::Id::new("processing-compact-473")))
                    .unwrap_or(false);
                assert_eq!(preview.top(), frame.top());
                assert_eq!(
                    preview.bottom() + if compact { 4. } else { 8. },
                    start.top(),
                    "{language:?}: Start left its fixed action row"
                );
                assert_eq!(preview.height(), if compact { 28. } else { 32. });
                assert_eq!(start.height(), preview.height());
                let (controls, clip) = ctx
                    .data_mut(|data| {
                        data.get_temp::<(Rect, Rect)>(egui::Id::new("machine-essential-test-rect"))
                    })
                    .expect("daily machine controls geometry");
                assert!(
                    controls.top() >= clip.top(),
                    "{language:?} {size:?}: {controls:?} {clip:?}"
                );
                assert!(
                    controls.bottom() <= clip.bottom(),
                    "{language:?} {size:?}: {controls:?} {clip:?}"
                );
                let tabs = ctx
                    .data_mut(|data| {
                        data.get_temp::<Vec<(egui::Id, Rect)>>(egui::Id::new((
                            "tab-strip-test",
                            "machine-sections",
                        )))
                    })
                    .expect("machine tab strip");
                assert_eq!(tabs.len(), 3);
                for (_, rect) in tabs {
                    assert!(
                        rect.top() >= clip.top() && rect.bottom() <= clip.bottom(),
                        "{language:?} {size:?}: tabs clipped by error/options: {rect:?} {clip:?}"
                    );
                }
                // In the tabbed layout the recipe is only drawn after selecting Preparation.
                let inspector = ctx.data(|data| {
                    data.get_temp::<Vec<(egui::Id, Rect)>>(egui::Id::new((
                        "tab-strip-test",
                        "compact-inspector",
                    )))
                });
                if let Some(tabs) = inspector {
                    assert_eq!(tabs.len(), 2);
                    let pos = tabs[0].1.center();
                    render(vec![egui::Event::PointerMoved(pos)]);
                    for pressed in [true, false] {
                        render(vec![egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        }]);
                    }
                    render(Vec::new());
                }
                let (recipe, recipe_clip) = ctx
                    .data_mut(|data| {
                        data.get_temp::<(Rect, Rect)>(egui::Id::new("layer-recipe-test-rect"))
                    })
                    .expect("basic layer recipe geometry");
                assert!(
                    recipe.top() >= recipe_clip.top() && recipe.bottom() <= recipe_clip.bottom(),
                    "{language:?} {size:?}: recipe {recipe:?}, clip {recipe_clip:?}"
                );
            }
        }
    }

    #[test]
    fn geometry_fixture_selection_does_not_expand_preparation_sidebar() {
        let directory = tempfile::tempdir().unwrap();
        let fixtures = directory.path().join("scenes");
        crate::native_fixtures::write(&fixtures).unwrap();
        let loaded = crate::project_storage::load(
            &fixtures.join("tg07-boolean-current.spark"),
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        for language in [UiLocale::English, UiLocale::Italian] {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, false, None);
            set_locale(&ctx, language);
            studio.doc = loaded.document.clone();
            studio.saved = studio.doc.clone();
            let width = studio.preferences.panels.right_panel_width;
            for selected in [None, Some(4), Some(3)] {
                studio.selected = selected;
                studio.selection = selected.into_iter().collect();
                for _ in 0..20 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(1280., 820.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            studio.top(ctx);
                            studio.inspector(ctx);
                            egui::CentralPanel::default().show(ctx, |_| {});
                        },
                    );
                }
                let panel = egui::containers::panel::PanelState::load(
                    &ctx,
                    egui::Id::new("sparkline-sidebar"),
                )
                .unwrap()
                .rect;
                assert!(
                    panel.width() <= width + 2.,
                    "selection {selected:?}: width {} exceeds configured {width}",
                    panel.width()
                );
            }
        }
    }

    #[test]
    fn eye_column_stays_in_the_approved_sidebar_in_both_languages() {
        for language in [UiLocale::English, UiLocale::Italian] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            set_locale(&ctx, language);
            let id = app.doc.active_layer_id();
            for _ in 0..10 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| {
                        app.top(ctx);
                        app.inspector(ctx);
                    },
                );
            }
            let (eye, clip) = ctx
                .data_mut(|data| {
                    data.get_temp::<(Rect, Rect)>(egui::Id::new(("layer-visibility-test-rect", id)))
                })
                .unwrap();
            assert!(
                clip.contains_rect(eye),
                "{language:?}: {eye:?} outside {clip:?}"
            );
            let panel =
                egui::containers::panel::PanelState::load(&ctx, egui::Id::new("sparkline-sidebar"))
                    .unwrap()
                    .rect;
            assert!(
                panel.width() <= app.preferences.panels.right_panel_width + 2.,
                "{language:?}: sidebar width {}",
                panel.width()
            );
        }
    }

    #[test]
    fn two_layer_table_starts_with_both_rows_fully_inside_its_clip() {
        for language in [UiLocale::English, UiLocale::Italian] {
            for size in [Vec2::new(1000., 700.), Vec2::new(1280., 820.)] {
                let ctx = egui::Context::default();
                let mut studio = Studio::initialize(&ctx, true, None);
                set_locale(&ctx, language);
                for _ in 0..4 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                            ..Default::default()
                        },
                        |ctx| {
                            studio.inspector(ctx);
                            egui::CentralPanel::default().show(ctx, |_| {});
                        },
                    );
                }
                let rows = ctx
                    .data_mut(|data| {
                        data.get_temp::<Vec<(u64, Rect, Rect)>>(egui::Id::new(
                            "layer-table-row-test-rects",
                        ))
                    })
                    .unwrap();
                assert_eq!(rows.len(), 2);
                for (id, row, clip) in rows {
                    assert!(
                        row.top() >= clip.top() && row.bottom() <= clip.bottom(),
                        "{language:?}/{size:?}: layer{id} clipped: {row:?} / {clip:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn layer_table_scroll_keeps_header_fixed_and_document_unchanged() {
        for language in [UiLocale::English, UiLocale::Italian] {
            let ctx = egui::Context::default();
            let mut studio = Studio::initialize(&ctx, true, None);
            set_locale(&ctx, language);
            for index in 0..20 {
                studio
                    .doc
                    .add_layer(
                        &format!("Layer {index}"),
                        [80, 90, 100],
                        LayerMode::Line,
                        1000.,
                        20.,
                    )
                    .unwrap();
            }
            let original = serde_json::to_value(&studio.doc).unwrap();
            let mut frame = |events| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        studio.inspector(ctx);
                        egui::CentralPanel::default().show(ctx, |_| {});
                    },
                );
            };
            for _ in 0..4 {
                frame(Vec::new());
            }
            let header = || {
                ctx.data_mut(|data| data.get_temp::<Rect>(egui::Id::new("layer-header-test-rect")))
                    .unwrap()
            };
            let rows = || {
                ctx.data_mut(|data| {
                    data.get_temp::<Vec<(u64, Rect, Rect)>>(egui::Id::new(
                        "layer-table-row-test-rects",
                    ))
                })
                .unwrap()
            };
            let initial_header = header();
            let initial_rows = rows();
            let pointer = initial_rows[0].2.center();
            frame(vec![egui::Event::PointerMoved(pointer)]);
            frame(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: Vec2::new(0., -180.),
                modifiers: egui::Modifiers::NONE,
            }]);
            for _ in 0..12 {
                frame(Vec::new());
            }
            assert_eq!(header(), initial_header);
            let scrolled = rows();
            assert!(
                scrolled[0].1.top() < initial_rows[0].1.top() - 50.,
                "list did not scroll: {language:?}"
            );
            assert!(scrolled[0].2.top() >= initial_header.bottom());
            assert_eq!(serde_json::to_value(&studio.doc).unwrap(), original);
        }
    }

    #[test]
    fn processing_optimization_stays_between_run_controls_and_scrolling_options_470() {
        for language in [UiLocale::English, UiLocale::Italian] {
            for dark in [false, true] {
                let ctx = egui::Context::default();
                let mut app = Studio::initialize(&ctx, true, None);
                set_locale(&ctx, language);
                ctx.set_visuals(if dark {
                    egui::Visuals::dark()
                } else {
                    egui::Visuals::light()
                });
                app.daily.error = Some("A bounded diagnostic ".repeat(80));
                let before = app.doc.clone();
                let mut frame = |events| {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(1710., 1017.),
                            )),
                            events,
                            ..Default::default()
                        },
                        |ctx| {
                            app.top(ctx);
                            app.inspector(ctx);
                            egui::CentralPanel::default().show(ctx, |_| {});
                        },
                    );
                };
                for _ in 0..3 {
                    frame(vec![]);
                }
                let tools = || {
                    ctx.data_mut(|data| {
                        data.get_temp::<(Rect, Rect)>(egui::Id::new(
                            "machine-processing-tools-test",
                        ))
                    })
                    .unwrap()
                };
                let initial = tools();
                let body = ctx
                    .data_mut(|data| {
                        data.get_temp::<Rect>(egui::Id::new("machine-auxiliary-test-rect"))
                    })
                    .unwrap();
                let optimization = || {
                    ctx.data_mut(|data| {
                        data.get_temp::<(Rect, Rect)>(egui::Id::new("processing-optimization-470"))
                    })
                    .unwrap()
                };
                let button = optimization();
                let automation = || {
                    ctx.data_mut(|data| {
                        data.get_temp::<Rect>(egui::Id::new("processing-automation"))
                    })
                    .unwrap()
                };
                let actions = automation();
                assert_eq!(actions.size(), button.0.size());
                assert_eq!(actions.top(), button.0.top());
                assert!(actions.left() > button.0.right());
                assert!((actions.right() - initial.0.right()).abs() < 1.);
                assert!(button.1.contains_rect(actions));
                assert_eq!(initial.0.width(), 40.);
                assert_eq!(initial.0.height(), 32.);
                assert!(initial.1.contains_rect(initial.0));
                assert_eq!(button.0.height(), 32.);
                assert!(button.1.contains_rect(button.0));
                assert!(button.0.bottom() <= body.top());
                let tabs = ctx
                    .data_mut(|data| {
                        data.get_temp::<Vec<(egui::Id, Rect)>>(egui::Id::new((
                            "tab-strip-test",
                            "machine-sections",
                        )))
                    })
                    .unwrap();
                assert!(button.0.bottom() <= tabs[0].1.top());
                let status = ctx
                    .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("processing-status-467")))
                    .unwrap();
                let controls = ctx
                    .data_mut(|data| {
                        data.get_temp::<Rect>(egui::Id::new("processing-controls-469"))
                    })
                    .unwrap();
                assert!(initial.0.top() >= status.bottom());
                assert!(controls.bottom() <= button.0.top());
                assert!(controls.contains_rect(initial.0));
                frame(vec![egui::Event::PointerMoved(body.center())]);
                frame(vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: Vec2::new(0., -500.),
                    modifiers: egui::Modifiers::NONE,
                }]);
                for _ in 0..4 {
                    frame(vec![]);
                }
                assert_eq!(tools(), initial);
                assert_eq!(optimization(), button);
                assert_eq!(automation(), actions);
                let pos = button.0.center();
                for pressed in [true, false] {
                    frame(vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]);
                }
                assert!(app.optimization_editor.is_some());
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
            }
        }
    }

    #[test]
    fn job_anchor_targets_are_large_disjoint_and_preserve_compact_toolbar_geometry() {
        for enabled in [false, true] {
            let ctx = egui::Context::default();
            let mut selected = 6;
            let mut rect = Rect::NOTHING;
            let mut frame = |events, selected: &mut usize| {
                let _ = ctx.run(
                    egui::RawInput {
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            rect = job_anchor_selector(ui, selected, enabled).rect;
                        });
                    },
                );
            };
            frame(vec![], &mut selected);
            let targets: Vec<Rect> = (0usize..9)
                .map(|index| {
                    ctx.data_mut(|data| {
                        data.get_temp::<Rect>(egui::Id::new(("anchor-field-test", index)))
                    })
                    .unwrap()
                })
                .collect();
            for (i, target) in targets.iter().enumerate() {
                assert_eq!(target.size(), Vec2::splat(24.));
                for other in targets.iter().skip(i + 1) {
                    assert!(!target.intersects(*other));
                }
            }
            for (index, target) in targets.iter().enumerate() {
                let point = target.center();
                frame(
                    vec![
                        egui::Event::PointerMoved(point),
                        egui::Event::PointerButton {
                            pos: point,
                            button: PointerButton::Primary,
                            pressed: true,
                            modifiers: egui::Modifiers::NONE,
                        },
                        egui::Event::PointerButton {
                            pos: point,
                            button: PointerButton::Primary,
                            pressed: false,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    &mut selected,
                );
                assert_eq!(selected, if enabled { index } else { 6 });
            }
            assert_eq!(rect.size(), Vec2::splat(78.));
            let mut compact = Rect::NOTHING;
            let _ = ctx.run(Default::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    compact = anchor_selector(ui, &mut selected, true).rect;
                });
            });
            assert_eq!(compact.size(), Vec2::splat(54.));
        }
    }

    #[test]
    fn preference_theme_switch_keeps_shared_control_geometry() {
        let ctx = egui::Context::default();
        let app = Studio::initialize(&ctx, false, None);
        let mut preferences = app.preferences.clone();
        preferences.display.theme = crate::preferences::ThemePreference::Light;
        apply_ui_preferences(&ctx, &preferences);
        let light = ctx.style();
        preferences.display.theme = crate::preferences::ThemePreference::Dark;
        apply_ui_preferences(&ctx, &preferences);
        let dark = ctx.style();
        assert!(!light.visuals.dark_mode);
        assert!(dark.visuals.dark_mode);
        assert_eq!(light.spacing, dark.spacing);
        assert_eq!(light.text_styles, dark.text_styles);
    }

    #[test]
    fn passive_layer_inspector_preserves_loaded_recipe_values() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.add_custom_layer(LayerMode::Image, [30, 60, 90]);
        let id = app.doc.active_layer_id();
        let mut layer = app.doc.layer(id).unwrap().clone();
        let mut first = layer.program.stages()[0].clone();
        first.recipe.speed_mm_min = 125_000.25;
        first.recipe.passes = 150;
        first.recipe.sample_interval_mm = 25.125;
        layer.replace_stage(first).unwrap();
        app.doc.replace_layer_program(id, layer.program).unwrap();
        app.doc.validate().unwrap();
        app.saved = app.doc.clone();
        let existing_history = app.history.undo.len();
        let revision = app.revision;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600., 1000.))),
                ..Default::default()
            },
            |ctx| app.inspector(ctx),
        );
        let recipe = app.doc.layer(id).unwrap().primary_stage();
        assert_eq!(
            (
                recipe.speed_mm_min,
                recipe.passes,
                recipe.sample_interval_mm
            ),
            (125_000.25, 150, 25.125),
        );
        assert_eq!(app.revision, revision);
        assert!(!app.dirty());
        assert_eq!(app.history.undo.len(), existing_history);
    }

    #[test]
    fn preparation_mode_controls_do_not_force_sidebar_wider() {
        for language in [UiLocale::English, UiLocale::Italian] {
            for mode in [LayerMode::Line, LayerMode::Image, LayerMode::Fill] {
                let ctx = egui::Context::default();
                ctx.enable_accesskit();
                let mut studio = Studio::initialize(&ctx, false, None);
                set_locale(&ctx, language);
                studio.add_custom_layer(mode, [30, 60, 90]);
                for _ in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 700.))),
                        ..Default::default()
                    };
                    let _ = ctx.run(input, |ctx| {
                        studio.inspector(ctx);
                        egui::CentralPanel::default().show(ctx, |_| {});
                    });
                }
                let panel = egui::containers::panel::PanelState::load(
                    &ctx,
                    egui::Id::new("sparkline-sidebar"),
                )
                .unwrap()
                .rect;
                assert!(
                    panel.width() <= studio.preferences.panels.right_panel_width + 1.,
                    "{language:?}/{mode:?} forced sidebar to {} (requested {})",
                    panel.width(),
                    studio.preferences.panels.right_panel_width
                );
            }
        }
    }

    #[test]
    fn fixed_icon_and_anchor_bounds_ignore_dialog_button_padding() {
        let ctx = egui::Context::default();
        let mut icon_rect = Rect::NOTHING;
        let mut anchor_rect = Rect::NOTHING;
        let mut disabled_is_enabled = true;
        let mut disabled_clicked = true;
        let mut inherited_disabled_is_enabled = true;
        let mut style = (*ctx.style()).clone();
        style.spacing.button_padding = Vec2::new(12., 7.);
        ctx.set_style(style);
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                icon_rect = icons::button(
                    ui,
                    "select",
                    "Select",
                    true,
                    false,
                    TOOL_BLUE,
                    Vec2::splat(RAIL_BUTTON_SIZE),
                )
                .rect;
                let disabled = icons::button(
                    ui,
                    "box",
                    "Unavailable",
                    false,
                    true,
                    CREATE_ORANGE,
                    Vec2::splat(RAIL_BUTTON_SIZE),
                );
                disabled_is_enabled = disabled.enabled();
                disabled_clicked = disabled.clicked();
                inherited_disabled_is_enabled = ui
                    .add_enabled_ui(false, |ui| {
                        icons::button(
                            ui,
                            "select",
                            "Inherited disabled",
                            true,
                            true,
                            TOOL_BLUE,
                            Vec2::splat(RAIL_BUTTON_SIZE),
                        )
                    })
                    .inner
                    .enabled();
                anchor_rect = anchor_selector(ui, &mut 4, true).rect;
            });
        });
        assert_eq!(icon_rect.size(), Vec2::splat(RAIL_BUTTON_SIZE));
        assert_eq!(anchor_rect.size(), Vec2::splat(54.));
        assert!(!disabled_is_enabled);
        assert!(!disabled_clicked);
        assert!(!inherited_disabled_is_enabled);
    }

    #[test]
    fn actual_keyboard_focus_is_visible_and_reports_selected_accessibility_state() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let _studio = Studio::initialize(&ctx, false, None);
        let mut focused = false;
        let mut response_id = None;
        let _first = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = icons::button(
                    ui,
                    "select",
                    "Selected tool",
                    true,
                    true,
                    TOOL_BLUE,
                    Vec2::splat(RAIL_BUTTON_SIZE),
                );
                response.request_focus();
                focused = response.has_focus();
            });
        });
        // `request_focus` updates memory immediately, while the accessibility
        // event is emitted when the same widget registers its metadata on the
        // following egui frame.
        let second = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = icons::button(
                    ui,
                    "select",
                    "Selected tool",
                    true,
                    true,
                    TOOL_BLUE,
                    Vec2::splat(RAIL_BUTTON_SIZE),
                );
                focused = response.has_focus();
                response_id = Some(response.id);
            });
        });
        assert!(focused);
        let (selected_stroke, focus_stroke) =
            icons::test_paint_state(&ctx, response_id.expect("button response id"))
                .expect("button paint state");
        assert!(selected_stroke.width > 0.);
        assert!(focus_stroke.width > 0.);
        let accesskit = second
            .platform_output
            .accesskit_update
            .expect("AccessKit tree update");
        let selected_tool = accesskit
            .nodes
            .iter()
            .map(|(_, node)| node)
            .find(|node| node.label() == Some("Selected tool"))
            .expect("selected tool accessibility node");
        assert_eq!(
            selected_tool.toggled(),
            Some(egui::accesskit::Toggled::True)
        );
    }

    fn frame_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1_000., 700.))),
            ..Default::default()
        }
    }

    #[test]
    fn dragging_page_x_ignores_workspace_origin_and_one_undo_restores_source() {
        for page_x in [-37.25, 100_000., -100_000.] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut studio = Studio::initialize(&ctx, false, None);
            studio.doc.pages[0].origin = [page_x, 215.125];
            let id = studio
                .doc
                .add("Position", Geometry::Rectangle, [12.5, -3.25], [20., 40.]);
            studio.select_single(Some(id));
            let before = studio.doc.clone();
            let frame = |studio: &mut Studio, events, time| {
                let mut input = frame_input();
                input.events = events;
                input.time = Some(time);
                let _ = ctx.run(input, |ctx| studio.top(ctx));
            };
            frame(&mut studio, vec![], 1.);
            let p = ctx
                .data_mut(|d| d.get_temp::<Rect>(egui::Id::new(("position-field-test", 0usize))))
                .unwrap()
                .center();
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(
                &mut studio,
                vec![egui::Event::PointerMoved(p), button(p, true)],
                2.,
            );
            frame(
                &mut studio,
                vec![egui::Event::PointerMoved(p + Vec2::new(32., 0.))],
                2.1,
            );
            frame(
                &mut studio,
                vec![button(p + Vec2::new(32., 0.), false)],
                2.2,
            );
            studio.finish_edit();
            let bounds = studio.doc.objects[0].bounds();
            assert!(bounds.x0 > 12.5 && bounds.x0 < 30., "{bounds:?}");
            assert_eq!(studio.doc.objects[0].geometry, before.objects[0].geometry);
            assert_eq!(studio.doc.objects[0].origin, before.objects[0].origin);
            assert_eq!(studio.history.undo.len(), 1);
            studio.undo_action();
            assert_eq!(studio.doc, before);
            assert_eq!(
                studio.position_display_offset(studio.doc.active_page),
                [0., 0.]
            );
        }
    }

    #[test]
    fn position_fields_always_render_page_local_values_without_mutation() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut studio = Studio::initialize(&ctx, false, None);
        studio.doc.pages[0].origin = [-37.25, 215.125];
        let id = studio
            .doc
            .add("Position", Geometry::Rectangle, [12.5, -3.25], [20., 40.]);
        studio.select_single(Some(id));
        let exact = studio.doc.clone();
        for (reference, expected) in [(0, [12.5, -3.25]), (4, [22.5, 16.75]), (8, [32.5, 36.75])] {
            studio.choose_transform_reference(reference);
            let _ = ctx.run(frame_input(), |ctx| studio.top(ctx));
            let output = ctx.run(frame_input(), |ctx| studio.top(ctx));
            let values = output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .iter()
                .filter_map(|(_, node)| node.numeric_value())
                .collect::<Vec<_>>();
            for value in expected {
                assert!(values.contains(&value), "missing {value}: {values:?}");
            }
            assert_eq!(studio.doc, exact);
            assert!(studio.history.undo.is_empty());
        }
    }

    #[test]
    fn numeric_display_does_not_round_document_values_without_input() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio.doc.add(
            "Precision fixture",
            Geometry::Rectangle,
            [12.345_678_901, -98.765_432_109],
            [0.012_345_678, 0.045_678_901],
        );
        studio.selected = Some(id);
        let exact = studio.doc.clone();

        for _ in 0..4 {
            let _ = ctx.run(frame_input(), |ctx| studio.top(ctx));
        }

        assert_eq!(studio.doc, exact);
        assert!(studio.history.undo.is_empty());
    }

    #[test]
    fn no_input_large_path_does_not_create_an_undo_snapshot() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let mut ops = Vec::with_capacity(10_000);
        ops.push(crate::document::Op::M([0.0, 0.0]));
        for index in 1..10_000 {
            let x = (index % 100) as f64 / 100.0;
            let y = (index / 100) as f64 / 100.0;
            ops.push(crate::document::Op::L([x, y]));
        }
        let id = studio.doc.add(
            "10k-op fixture",
            Geometry::Path { ops },
            [0.0, 0.0],
            [100.0, 100.0],
        );
        studio.selected = Some(id);
        studio.selection = [id].into_iter().collect();
        let exact = studio.doc.clone();

        let clone_started = std::time::Instant::now();
        for _ in 0..4 {
            std::hint::black_box(studio.doc.clone());
        }
        let four_clone_elapsed = clone_started.elapsed();
        let frame_started = std::time::Instant::now();
        for _ in 0..4 {
            let _ = ctx.run(frame_input(), |ctx| {
                studio.top(ctx);
                studio.inspector(ctx);
            });
        }
        let four_frame_elapsed = frame_started.elapsed();

        eprintln!(
            "UI clone audit: 10k ops, four document clones {four_clone_elapsed:?}, four no-input UI frames {four_frame_elapsed:?}"
        );
        assert_eq!(studio.doc, exact);
        assert!(!studio.continuous_edit_active());
        assert!(studio.history.undo.is_empty());
    }

    #[test]
    fn locked_resize_preserves_ratio_and_unlocked_resize_preserves_other_axis() {
        let original = [123.456_789, 37.25];
        let expected_height = original[1] * 250. / original[0];
        let mut locked = original;
        resize_dimension(&mut locked, 0, 250., true);
        assert_eq!(locked[0], 250.);
        assert!((locked[1] - expected_height).abs() < 1e-12);

        let mut unlocked = original;
        resize_dimension(&mut unlocked, 0, 250., false);
        assert_eq!(unlocked, [250., original[1]]);
    }

    #[test]
    fn rotated_text_world_width_edit_preserves_source_and_records_one_undo() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio
            .doc
            .add("Text", Geometry::Rectangle, [10.0, 20.0], [80.0, 20.0]);
        let bytes = std::sync::Arc::new(vec![1, 2, 3, 4]);
        let (source_path, source_metadata, old_bounds) = {
            let object = studio
                .doc
                .objects
                .iter_mut()
                .find(|object| object.id == id)
                .unwrap();
            object.content_source = Some(crate::document::ContentSource::Text(
                crate::document::TextSource {
                    font_style: "Regular".into(),
                    font_weight: 400,
                    italic: false,
                    welded: false,
                    bend_angle_degrees: 0.0,
                    content: "SparkLine".into(),
                    font_family: "Fixture".into(),
                    font_data: std::sync::Arc::clone(&bytes),
                    face_index: 0,
                    monoline: false,
                    height_mm: 10.0,
                    line_height_mm: 12.0,
                    letter_spacing_mm: 0.0,
                    horizontal_align: 0,
                    vertical_align: 0,
                    uppercase: false,
                },
            ));
            let center = object.bounds().center();
            object.placement = object.placement.rotate_about_world(0.4, center).unwrap();
            (
                object.local_path(),
                object.content_source.clone(),
                object.bounds(),
            )
        };
        let before = studio.doc.clone();

        resize_world_axis(
            studio
                .doc
                .objects
                .iter_mut()
                .find(|object| object.id == id)
                .unwrap(),
            0,
            200.0,
            true,
        )
        .unwrap();
        assert!(studio.commit_change(before));

        let object = studio
            .doc
            .objects
            .iter()
            .find(|object| object.id == id)
            .unwrap();
        let bounds = object.bounds();
        assert!((bounds.width() - 200.0).abs() < 1e-9);
        assert!((bounds.height() - old_bounds.height() * 200.0 / old_bounds.width()).abs() < 1e-9);
        assert_eq!(object.local_path(), source_path);
        assert_eq!(object.content_source, source_metadata);
        let crate::document::ContentSource::Text(source) = object.content_source.as_ref().unwrap()
        else {
            panic!("expected text source")
        };
        assert!(std::sync::Arc::ptr_eq(&source.font_data, &bytes));
        assert_eq!(studio.history.undo.len(), 1);
    }

    #[test]
    fn mirrored_image_world_position_edit_keeps_pixels_and_mirror() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let pixels = std::sync::Arc::new(vec![255, 0, 0, 255]);
        let id = studio.doc.add(
            "Image",
            Geometry::Image {
                width: 1,
                height: 1,
                rgba: std::sync::Arc::clone(&pixels),
            },
            [5.0, 8.0],
            [40.0, 30.0],
        );
        let object = studio
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap();
        object.placement = object
            .placement
            .mirror_about_world(
                crate::placement::MirrorAxis::Vertical,
                object.bounds().center(),
            )
            .unwrap();

        move_world_axis(object, 0, 123.0).unwrap();
        move_world_axis(object, 1, -17.0).unwrap();

        let bounds = object.bounds();
        assert!((bounds.x0 - 123.0).abs() < 1e-9);
        assert!((bounds.y0 + 17.0).abs() < 1e-9);
        assert!(object.placement.determinant() < 0.0);
        let Geometry::Image { rgba, .. } = &object.geometry else {
            panic!("expected image geometry")
        };
        assert!(std::sync::Arc::ptr_eq(rgba, &pixels));
    }

    #[test]
    fn repeated_world_scale_uses_absolute_target_without_accumulation() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio
            .doc
            .add("Scale", Geometry::Rectangle, [1.0, 2.0], [83.0, 27.0]);
        let object = studio
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap();
        let local = object.local_path();
        let target = [114.125, 37.125];

        for _ in 0..20 {
            resize_world_to(object, target).unwrap();
            let bounds = object.bounds();
            assert!((bounds.width() - target[0]).abs() < 1e-10);
            assert!((bounds.height() - target[1]).abs() < 1e-10);
        }
        assert_eq!(object.local_path(), local);
    }
    #[test]
    fn metrics_cache_invalidates_after_commit_undo_and_replaced_ids() {
        let ctx = egui::Context::default();
        let mut studio = Studio::initialize(&ctx, false, None);
        let id = studio
            .doc
            .add("Bounds", Geometry::Rectangle, [10., 20.], [30., 40.]);
        let metrics = |app: &Studio| {
            app.object_metrics(
                app.doc
                    .objects
                    .iter()
                    .find(|object| object.id == id)
                    .unwrap(),
            )
        };
        let original = metrics(&studio);
        assert_eq!(metrics(&studio), original);
        assert_eq!(studio.geometry_reads.borrow().stats().misses, 1);
        let before = studio.doc.clone();
        studio.doc.objects[0].origin[0] += 5.;
        assert!(studio.commit_change(before));
        assert_eq!(metrics(&studio).world.x0, original.world.x0 + 5.);
        studio.undo_action();
        assert_eq!(metrics(&studio), original);
        studio
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap()
            .size = [9., 8.];
        studio.changed();
        assert_eq!(metrics(&studio).world_size, [9., 8.]);
    }
    #[test]
    fn explicit_startup_theme_sets_egui_preference_as_well_as_visuals() {
        use crate::preferences::ThemePreference;
        let context = egui::Context::default();
        let mut preferences = crate::preferences::Preferences::default();
        preferences.display.theme = ThemePreference::Dark;
        apply_ui_preferences(&context, &preferences);
        assert_eq!(
            context.options(|o| o.theme_preference),
            egui::ThemePreference::Dark
        );
        assert!(context.style().visuals.dark_mode);
        preferences.display.theme = ThemePreference::Light;
        apply_ui_preferences(&context, &preferences);
        assert_eq!(
            context.options(|o| o.theme_preference),
            egui::ThemePreference::Light
        );
        assert!(!context.style().visuals.dark_mode);
    }
}

#[cfg(test)]
mod measurement_presentation_tests {
    use super::*;

    #[test]
    fn configured_precision_formats_only_display_and_suppresses_negative_zero() {
        let ctx = egui::Context::default();
        let source = 12.345_678_9_f64;
        let bits = source.to_bits();
        for (decimals, expected) in [(0, "12"), (2, "12.35"), (6, "12.345679")] {
            ctx.data_mut(|data| {
                data.insert_temp(egui::Id::new("sparkline-decimal-places"), decimals as usize)
            });
            assert_eq!(format_measurement(&ctx, source), expected);
            assert_eq!(source.to_bits(), bits);
            assert!(!format_measurement(&ctx, -0.000_000_01).starts_with('-'));
        }
    }
}

#[cfg(test)]
mod node_rail_state_tests {
    use super::*;
    #[test]
    fn primary_select_is_inactive_while_node_mode_owns_the_canvas() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        assert!(app.primary_selection_tool_active());
        let id = app.doc.add(
            "Path",
            crate::document::Geometry::Rectangle,
            [0., 0.],
            [20., 20.],
        );
        app.select_single(Some(id));
        app.open_node_editor();
        assert!(!app.primary_selection_tool_active());
        app.activate_tool(Tool::Select);
        assert!(app.primary_selection_tool_active());
    }
}

#[cfg(test)]
mod node_snap_toolbar_tests {
    use super::*;
    #[test]
    fn node_mode_snap_button_opens_options_and_keeps_editor_after_setting_change() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app.doc.add(
            "Path",
            crate::document::Geometry::Rectangle,
            [0., 0.],
            [20., 20.],
        );
        app.select_single(Some(id));
        app.open_node_editor();
        let geometry = app.doc.objects[0].clone();
        let frame = |app: &mut Studio, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1700., 1000.))),
                    events,
                    ..Default::default()
                },
                |ctx| app.workspace(ctx),
            );
        };
        frame(&mut app, vec![]);
        frame(&mut app, vec![]);
        let (snap, _) = ctx
            .data_mut(|d| d.get_temp::<(Rect, Rect)>(egui::Id::new(("toolbar-icon-rect", "snap"))))
            .unwrap();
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
        frame(&mut app, click(snap.center()));
        assert!(app.snap_panel_open);
        assert!(app.node_editor.is_some());
        frame(&mut app, vec![]);
        let master = ctx
            .data_mut(|d| d.get_temp::<Rect>(egui::Id::new("snap-master-test")))
            .unwrap();
        let was = app.snap;
        frame(&mut app, click(master.center()));
        assert_eq!(app.snap, !was);
        assert!(app.node_editor.is_some());
        app.node_workbench_sync();
        app.finish_node_jobs();
        assert!(app.node_editor.is_some());
        assert_eq!(app.doc.objects[0], geometry);
    }
}
