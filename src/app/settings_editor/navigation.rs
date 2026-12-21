//! Page navigation examples use only schematic shapes, never project content.
use super::*;
use crate::app::form_controls::{field_row, note, section_title};

pub(super) fn show(ui: &mut egui::Ui, preferences: &mut Preferences, target: Option<&str>) {
    let language = preferences.display.language;
    section_title(ui, tr(language, "prefs.pages"));
    ui.columns(2, |cols| {
        for (i, col) in cols.iter_mut().enumerate() {
            let single = i == 1;
            let name = tr(language, if single { "prefs.single" } else { "prefs.free" });
            let hint = tr(
                language,
                if single {
                    "prefs.single_hint"
                } else {
                    "prefs.free_hint"
                },
            );
            if view_choice(
                col,
                &name,
                &hint,
                single,
                preferences.display.single_page == single,
                preferences.display.page_bar_bottom,
            ) {
                preferences.display.single_page = single;
            }
        }
    });
    field_row(ui, 150., &tr(language, "focus.position"), |ui, caption| {
        ui.horizontal(|ui| {
            for (bottom, key) in [(false, "focus.top"), (true, "focus.bottom")] {
                ui.selectable_value(
                    &mut preferences.display.page_bar_bottom,
                    bottom,
                    tr(language, key),
                )
                .labelled_by(caption);
            }
        });
    });
    note(ui, tr(language, "prefs.page_hint"));
    ui.separator();
    search::anchor(ui, target, "settings_navigation");
    section_title(ui, tr(language, "prefs.mouse"));
    field_row(ui, 150., &tr(language, "prefs.scroll"), |ui, caption| {
        let selector = egui::ComboBox::from_id_salt("scroll-navigation")
            .width(ui.available_width())
            .selected_text(tr(
                language,
                match preferences.display.scroll_navigation {
                    crate::preferences::ScrollNavigation::Automatic => "navigation_auto",
                    crate::preferences::ScrollNavigation::Pan => "navigation_pan",
                    crate::preferences::ScrollNavigation::Zoom => "navigation_zoom",
                },
            ))
            .show_ui(ui, |ui| {
                for (value, key) in [
                    (
                        crate::preferences::ScrollNavigation::Automatic,
                        "navigation_auto",
                    ),
                    (crate::preferences::ScrollNavigation::Pan, "navigation_pan"),
                    (
                        crate::preferences::ScrollNavigation::Zoom,
                        "navigation_zoom",
                    ),
                ] {
                    ui.selectable_value(
                        &mut preferences.display.scroll_navigation,
                        value,
                        tr(language, key),
                    );
                }
            });
        selector.response.labelled_by(caption);
    });
    note(ui, tr(language, "navigation_help"));
    ui.separator();
    search::anchor(ui, target, "focus.save");
    section_title(ui, tr(language, "prefs.memory"));
    ui.checkbox(
        &mut preferences.display.save_page_views,
        tr(language, "focus.save"),
    );
    note(ui, tr(language, "prefs.save_hint"));
    note(ui, tr(language, "focus.compat"));
}

fn view_choice(
    ui: &mut egui::Ui,
    name: &str,
    hint: &str,
    single: bool,
    selected: bool,
    bottom: bool,
) -> bool {
    let height = ui.ctx().screen_rect().height();
    let compact = height < 570.;
    let illustration = if height < 680. { 68. } else { 94. };
    let (rect, mut response) = ui.allocate_exact_size(
        egui::vec2(
            ui.available_width(),
            illustration + if compact { 41. } else { 60. },
        ),
        egui::Sense::click(),
    );
    if response.clicked() && !selected {
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::RadioButton,
            ui.is_enabled(),
            selected,
            name,
        )
    });
    let visuals = ui.style().interact(&response);
    let accent =
        crate::app::icons::semantic_color(ui.visuals().dark_mode, crate::app::ui::TOOL_BLUE);
    let paint = ui.painter();
    let mut fill = crate::app::form_controls::field_fill(ui);
    if selected {
        fill = fill.blend(accent.gamma_multiply(0.17));
    } else if response.hovered() {
        fill = visuals.weak_bg_fill;
    }
    paint.rect_filled(rect, 4., fill);
    let border = if selected {
        egui::Stroke::new(1.5, accent)
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke
    };
    paint.rect_stroke(rect, 4., border, egui::StrokeKind::Inside);
    let mut canvas = rect.shrink(8.);
    canvas.set_height(illustration);
    diagram(ui, canvas, single, bottom);
    let origin = canvas.left_bottom() + egui::vec2(7., 16.);
    paint.circle_stroke(
        origin,
        6.,
        egui::Stroke::new(
            1.,
            if selected {
                accent
            } else {
                ui.visuals().text_color()
            },
        ),
    );
    if selected {
        paint.circle_filled(origin, 3.5, accent);
    }
    let ink = ui.visuals().text_color();
    let label = egui::WidgetText::from(crate::app::typography::emphasis(ui, name)).into_galley(
        ui,
        None,
        canvas.width() - 24.,
        egui::TextStyle::Button,
    );
    paint.galley(origin + egui::vec2(14., -label.size().y / 2.), label, ink);
    if !compact {
        paint.text(
            canvas.left_bottom() + egui::vec2(0., 31.),
            egui::Align2::LEFT_TOP,
            hint,
            egui::TextStyle::Small.resolve(ui.style()),
            ink,
        );
    }
    if response.has_focus() {
        crate::app::panel_tabs::paint_focus_outline(ui, rect.shrink(3.));
    }
    response.on_hover_text(hint).clicked()
}

fn diagram(ui: &egui::Ui, rect: Rect, single: bool, bottom: bool) {
    let p = ui.painter();
    let paper = Color32::WHITE;
    let blue = crate::app::BLUE;
    let pen = egui::Stroke::new(1., blue);
    p.rect_filled(
        rect,
        2.,
        crate::app::canvas::workspace_color(
            ui.visuals(),
            crate::preferences::WorkspaceBackground::Theme,
        ),
    );
    let mut area = rect;
    if single {
        let y = if bottom {
            rect.bottom() - 8.
        } else {
            rect.top() + 8.
        };
        let bar = Rect::from_center_size(
            egui::pos2(rect.center().x, y),
            egui::vec2(rect.width(), 16.),
        );
        p.rect_filled(
            bar,
            2.,
            crate::app::canvas::workspace_color(
                ui.visuals(),
                crate::preferences::WorkspaceBackground::Graphite,
            ),
        );
        for (i, n) in ["1", "2", "3"].iter().enumerate() {
            let center = bar.left_center() + egui::vec2(17. + i as f32 * 30., 0.);
            p.rect_filled(
                Rect::from_center_size(center, egui::vec2(27., 13.)),
                2.,
                if i == 0 {
                    blue
                } else {
                    crate::app::ui::DARK_ACTIVE_FILL
                },
            );
            p.text(
                center,
                egui::Align2::CENTER_CENTER,
                n,
                egui::FontId::proportional(10.),
                Color32::WHITE,
            );
        }
        for (offset, dir) in [(32., -1.), (12., 1.)] {
            let at = bar.right_center() - egui::vec2(offset, 0.);
            for dy in [-3., 3.] {
                p.line_segment(
                    [at, at + egui::vec2(-dir * 3., dy)],
                    egui::Stroke::new(1., paper),
                );
            }
        }
        if bottom {
            area.set_bottom(bar.top());
        } else {
            area.set_top(bar.bottom());
        }
    }
    let count = if single { 1 } else { 3 };
    let width = ((area.width() - 12.) / count as f32 - 8.).min((area.height() - 14.) * 1.45);
    for i in 0..count {
        let c = area.center() + egui::vec2((i as f32 - (count - 1) as f32 / 2.) * (width + 8.), 0.);
        let sheet = Rect::from_center_size(c, egui::vec2(width, width / 1.45));
        p.rect_filled(sheet, 1., paper);
        p.rect_stroke(sheet, 1., pen, egui::StrokeKind::Inside);
        let r = width * 0.27;
        match i {
            0 => {
                p.circle_stroke(c, r, pen);
                p.circle_stroke(c, r * 0.34, pen);
                for j in 0..10 {
                    let v = Vec2::angled(std::f32::consts::TAU * j as f32 / 10.);
                    p.circle_stroke(c + v * r * 0.67, r * 0.31, pen);
                }
            }
            1 => {
                for sign in [-1., 1.] {
                    let center = c + egui::vec2(0., sign * r * 0.52);
                    p.rect_stroke(
                        Rect::from_center_size(center, egui::vec2(width * 0.75, r * 0.78)),
                        0.,
                        pen,
                        egui::StrokeKind::Inside,
                    );
                    p.circle_stroke(center, r * 0.16, pen);
                }
            }
            _ => {
                for inset in [5., 10.] {
                    p.rect_stroke(sheet.shrink(inset), 1., pen, egui::StrokeKind::Inside);
                }
            }
        }
    }
}
