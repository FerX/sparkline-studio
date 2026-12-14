//! Compact legacy copy-family entrypoint; the menu snapshot owns admission/dispatch.
use super::*;

impl Studio {
    fn copies_section(&self, ctx: &egui::Context) -> Option<crate::native_menu::Section> {
        self.menu_snapshot(ctx)
            .sections
            .iter()
            .flat_map(|section| &section.items)
            .filter_map(|item| item.submenu.as_ref())
            .find(|section| section.key == "artwork.copies_links")
            .cloned()
    }

    pub(super) fn copies_menu(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, inline: bool) {
        ui.spacing_mut().item_spacing.y = 2.;
        ui.spacing_mut().button_padding.y = 3.;
        if let Some(section) = self.copies_section(ctx) {
            #[cfg(test)]
            ctx.data_mut(|data| {
                data.insert_temp(
                    egui::Id::new("copies-menu-linear-enabled"),
                    section.items.iter().any(|item| {
                        item.action == Some(crate::native_menu::Action::LinearArray) && item.enabled
                    }),
                )
            });
            self.window_menu_items_with_disclosure(ui, ctx, &section.items, inline);
        }
    }

    pub(super) fn copies_toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, size: Vec2) {
        let popup = ui.id().with("copies-repetitions-popup");
        let response = icons::button(
            ui,
            "clone",
            &super::localization::text(ctx, "copies.title"),
            true,
            ui.memory(|memory| memory.is_popup_open(popup)),
            super::ui::TOOL_BLUE,
            size,
        );
        let p = response.rect.right_bottom() - Vec2::new(4., 4.);
        ui.painter().add(egui::Shape::convex_polygon(
            vec![
                p + Vec2::new(-3., -2.),
                p + Vec2::new(2., -2.),
                p + Vec2::new(-0.5, 1.),
            ],
            ui.visuals().text_color(),
            Stroke::NONE,
        ));
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("copies-toolbar-button"), response.rect);
            data.insert_temp(egui::Id::new("copies-toolbar-id"), response.id);
        });
        if response.clicked() {
            self.finish_edit();
            // Transfer focus from numeric editing/trigger to the popup before admission.
            ui.memory_mut(|memory| {
                if let Some(focus) = memory.focused() {
                    memory.surrender_focus(focus);
                }
                memory.toggle_popup(popup);
            });
        }
        egui::popup::popup_below_widget(
            ui,
            popup,
            &response,
            egui::popup::PopupCloseBehavior::CloseOnClick,
            |ui| self.copies_menu(ui, ctx, false),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opening_copy_popup_transfers_old_text_focus_before_admission_341() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [10., 10.], [20., 10.]);
        app.select_single(Some(id));
        let frame = |app: &mut Studio, events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        app.copies_toolbar(ui, ctx, Vec2::splat(32.));
                    });
                },
            );
        };
        frame(&mut app, vec![]);
        let rect = ctx
            .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("copies-toolbar-button")))
            .unwrap();
        let trigger = ctx
            .data_mut(|data| data.get_temp::<egui::Id>(egui::Id::new("copies-toolbar-id")))
            .unwrap();
        egui::text_edit::TextEditState::default().store(&ctx, trigger);
        ctx.memory_mut(|memory| memory.request_focus(trigger));
        let before = app.doc.clone();
        frame(
            &mut app,
            vec![
                egui::Event::PointerMoved(rect.center()),
                egui::Event::PointerButton {
                    pos: rect.center(),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                },
                egui::Event::PointerButton {
                    pos: rect.center(),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Default::default(),
                },
            ],
        );
        assert_eq!(
            ctx.data_mut(|data| data.get_temp::<bool>(egui::Id::new("copies-menu-linear-enabled"))),
            Some(true)
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn copy_menu_reuses_canonical_actions_and_remains_discoverable_without_selection_341() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let _ = ctx.run(Default::default(), |_| {});
        let original = app.doc.clone();
        let section = app.copies_section(&ctx).unwrap();
        use crate::native_menu::Action;
        for action in [
            Action::Clone,
            Action::LinearArray,
            Action::RadialArray,
            Action::PathArray,
            Action::EditLink,
            Action::SelectSource,
            Action::MakeIndependent,
        ] {
            assert!(section.items.iter().any(|item| item.action == Some(action)));
        }
        assert!(
            !section
                .items
                .iter()
                .find(|item| item.action == Some(Action::Clone))
                .unwrap()
                .enabled
        );
        assert_eq!(app.doc, original);
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [10., 10.], [20., 10.]);
        app.select_single(Some(id));
        let section = app.copies_section(&ctx).unwrap();
        assert!(
            section
                .items
                .iter()
                .find(|item| item.action == Some(Action::Clone))
                .unwrap()
                .enabled
        );
        let before = app.doc.clone();
        assert!(app.dispatch_menu(&ctx, Action::CreateText));
        assert!(!app
            .copies_section(&ctx)
            .unwrap()
            .items
            .iter()
            .any(|item| item.enabled));
        assert!(!app.dispatch_menu(&ctx, Action::LinearArray));
        assert_eq!(
            app.content_placement,
            Some(super::super::content_placement::ContentPlacementKind::Text)
        );
        app.activate_tool(Tool::Select);
        assert!(app.dispatch_menu(&ctx, Action::LinearArray));
        assert_eq!(
            app.copy_editor.as_ref().unwrap().kind,
            super::super::copy_editor::CopyEditorKind::LinearArray
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
