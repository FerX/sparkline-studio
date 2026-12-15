//! Illustrated variants in the same secondary rail as the drawing tools.
use super::*;

fn description(mode: Mode) -> &'static str {
    match mode {
        Axes => "cad.help.axes",
        Through => "cad.help.through",
        Horizontal => "cad.help.horizontal",
        Vertical => "cad.help.vertical",
        Parallel => "cad.help.parallel",
        Perpendicular => "cad.help.perpendicular",
        Bisector => "cad.help.bisector",
        Angle => "cad.help.angle",
        Segment => "cad.help.segment",
        Radius => "cad.help.radius",
        Diameter => "cad.help.diameter",
        ThreePoints => "cad.help.three",
        Concentric => "cad.help.concentric",
        ArcThree => "cad.help.arc",
        Half => "cad.help.half",
        TangentPoint => "cad.help.tangent_point",
        TangentPair => "cad.help.tangent_pair",
        TangentThree => "cad.help.tangent_three",
        Common => "cad.help.common",
        Trace => "cad.help.trace",
        Region => "cad.help.region",
        Fingers => "cad.help.fingers",
        ResizeSlots => "cad.help.slots",
        ResizeTabs => "cad.help.tabs",
        CurvedSlot => "cad.help.curved",
    }
}

fn button(ui: &egui::Ui, rect: Rect, mode: Mode, active: bool) -> bool {
    let (key, shortcut) = info(mode);
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("cad-tool", key)),
        Sense::click(),
    );
    let accent = if active {
        ui::CREATE_ORANGE
    } else {
        ui::TOOL_BLUE
    };
    choice_tiles::frame_with_accent(ui, rect, &response, active, accent);
    sketches::diagram(ui, rect, mode, accent);
    let name = text(ui.ctx(), key);
    let help = text(ui.ctx(), description(mode));
    let keys = format!("G {}", shortcut.name());
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, enabled, active, &name)
    });
    ui.ctx().accesskit_node_builder(response.id, |node| {
        node.set_description(format!("{keys} · {help}"));
    });
    response
        .on_hover_ui(|ui| {
            ui.horizontal(|ui| {
                ui.label(typography::emphasis(ui, name));
                ui.weak(keys);
            });
            ui.label(help);
        })
        .clicked()
}

fn heading(ui: &mut egui::Ui, key: &str, active: bool) {
    let short = match key {
        "cad.lines" => "cad.lines_short",
        "cad.round" => "cad.round_short",
        _ => key,
    };
    let mut label = typography::emphasis(ui, text(ui.ctx(), short)).small();
    if active {
        label = label.color(icons::semantic_color(
            ui.visuals().dark_mode,
            ui::CREATE_ORANGE,
        ));
    }
    let size = Vec2::new(
        ui.available_width(),
        ui.text_style_height(&egui::TextStyle::Small).ceil(),
    );
    ui.add_sized(size, egui::Label::new(label).selectable(false))
        .on_hover_text(text(ui.ctx(), key));
}

pub(in crate::app) fn show(ui: &mut egui::Ui, first: Mode, active: Option<Mode>) -> Option<Mode> {
    let joinery = first.joint();
    let columns = if joinery { 1 } else { 2 };
    let metrics = ui_metrics::get(ui.ctx());
    let gap = ui_metrics::RAIL_ITEM_SPACING.y;
    let width = metrics.group_width(columns, gap);
    let mut chosen = None;
    for &(key, modes) in GROUPS {
        if modes[0].joint() != joinery {
            continue;
        }
        if !joinery {
            heading(ui, key, active.is_some_and(|mode| modes.contains(&mode)));
        }
        for row in modes.chunks(columns) {
            let (band, _) =
                ui.allocate_exact_size(Vec2::new(width, metrics.button), Sense::hover());
            for (i, &mode) in row.iter().enumerate() {
                let x = i as f32 * (metrics.button + gap);
                let rect =
                    Rect::from_min_size(band.min + Vec2::new(x, 0.), Vec2::splat(metrics.button));
                if button(ui, rect, mode, Some(mode) == active) {
                    chosen = Some(mode);
                }
            }
        }
    }
    chosen
}

#[cfg(test)]
mod tests;
