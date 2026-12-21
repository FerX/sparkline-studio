//! Fixed navigation and independently scrolling settings pane.
use super::*;
use crate::app::{icons, panel_tabs, typography};

impl SettingsTab {
    pub(super) const ALL: [Self; 8] = [
        Self::General,
        Self::Display,
        Self::Drawing,
        Self::Navigation,
        Self::Snap,
        Self::LayerDefaults,
        Self::Ai,
        Self::Backup,
    ];

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::General => "settings_general",
            Self::Display => "settings_appearance",
            Self::Drawing => "prefs.drawing",
            Self::Navigation => "prefs.navigation",
            Self::Snap => "settings_snapping",
            Self::LayerDefaults => "prefs.processing",
            Self::Ai => "prefs.ai",
            Self::Backup => "prefs.backup",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::General => "settings",
            Self::Display => "preview",
            Self::Drawing => "edit",
            Self::Navigation => "pan",
            Self::Snap => "snap",
            Self::LayerDefaults => "tab-layers",
            Self::Ai => "chat-sparkles",
            Self::Backup => "action-save",
        }
    }
}

pub(super) fn layout(ui: &mut egui::Ui, editor: &mut SettingsEditor, height: f32) -> egui::Ui {
    let (frame, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let width = (frame.width() - 520.).clamp(146., 174.);
    let split = frame.left() + width;
    let border = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter()
        .rect_filled(frame, 3., crate::app::ui::panel_fill(ui.ctx()));
    let mut rail = frame;
    rail.set_right(split);
    ui.painter()
        .rect_filled(rail, 3., crate::app::form_controls::field_fill(ui));
    ui.painter().vline(split, frame.y_range(), border);
    ui.painter()
        .rect_stroke(frame, 3., border, egui::StrokeKind::Inside);
    let mut pane = frame;
    pane.set_left(split);
    let mut child = |id, rect: Rect| {
        let mut area = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(id)
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        area.set_clip_rect(rect.intersect(ui.clip_rect()));
        area
    };
    let mut menu = child("settings-sections", rail.shrink(6.));
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(&mut menu, |ui| menu_items(ui, editor));
    child("settings-content", pane.shrink2(egui::vec2(14., 10.)))
}

fn menu_items(ui: &mut egui::Ui, editor: &mut SettingsEditor) {
    use SettingsTab::*;
    let tabs = SettingsTab::ALL;
    let available = ui.available_height();
    let gap = if available < 280. { 5. } else { 12. };
    let height = ((available - 3. * gap) / tabs.len() as f32)
        .floor()
        .clamp(25., 37.);
    ui.spacing_mut().item_spacing.y = 0.;
    let group = ui.id();
    ui.ctx()
        .accesskit_node_builder(group, |node| node.set_role(egui::accesskit::Role::TabList));
    for (index, tab) in tabs.into_iter().enumerate() {
        if matches!(tab, Drawing | LayerDefaults | Ai) {
            let (rule, _) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), gap), egui::Sense::hover());
            ui.painter().hline(
                rule.x_range(),
                rule.center().y,
                ui.visuals().widgets.noninteractive.bg_stroke,
            );
        }
        let (rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), height),
            egui::Sense::hover(),
        );
        let response = ui.interact(rect, group.with(tab), egui::Sense::click());
        let mut next = response.clicked().then_some(tab);
        if response.has_focus() && ui.is_enabled() {
            ui.memory_mut(|m| {
                m.set_focus_lock_filter(
                    response.id,
                    egui::EventFilter {
                        vertical_arrows: true,
                        horizontal_arrows: true,
                        ..Default::default()
                    },
                )
            });
            let pressed = |key| ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key));
            if pressed(Key::ArrowDown) || pressed(Key::ArrowRight) {
                next = Some(tabs[(index + 1) % tabs.len()]);
            } else if pressed(Key::ArrowUp) || pressed(Key::ArrowLeft) {
                next = Some(tabs[(index + tabs.len() - 1) % tabs.len()]);
            } else if pressed(Key::Home) {
                next = Some(General);
            } else if pressed(Key::End) {
                next = Some(Backup);
            }
        }
        if let Some(selected) = next {
            editor.tab = selected;
            editor.search = Default::default();
            ui.memory_mut(|m| m.request_focus(group.with(selected)));
            ui.ctx().request_repaint();
        }
        if response.gained_focus() {
            response.scroll_to_me(None);
        }
        let active = editor.tab == tab && !editor.search.active();
        let label = tr(editor.draft.display.language, tab.title());
        let mut ink = ui.visuals().text_color();
        let cell = rect.shrink2(egui::vec2(0., 1.));
        if active {
            ui.painter()
                .rect_filled(cell, 4., ui.visuals().selection.bg_fill);
            ink = ui.visuals().selection.stroke.color;
        } else if response.hovered() {
            ui.painter()
                .rect_filled(cell, 4., ui.visuals().widgets.hovered.weak_bg_fill);
        }
        let center = rect.left_center();
        icons::paint(
            ui,
            tab.icon(),
            Rect::from_center_size(center + egui::vec2(18., 0.), Vec2::splat(18.)),
            ink,
        );
        let text = if active {
            typography::emphasis(ui, &label)
        } else {
            egui::RichText::new(&label)
        };
        let galley = egui::WidgetText::from(text.color(ink)).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            rect.width() - 39.,
            egui::TextStyle::Button,
        );
        ui.painter()
            .galley(center + egui::vec2(34., -galley.size().y / 2.), galley, ink);
        if response.has_focus() {
            panel_tabs::paint_focus_outline(ui, cell);
        }
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                ui.is_enabled(),
                active,
                &label,
            )
        });
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_role(egui::accesskit::Role::Tab);
            node.set_selected(active);
        });
    }
}
