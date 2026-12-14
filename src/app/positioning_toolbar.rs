//! Legacy positioning entrypoints; document and machine dispatch retain their owners.
use super::selection_transform::TransformSelection;
use super::*;
use crate::document::ArtworkLocation;
use crate::machine::PositionAnchor;
use std::rc::Rc;

const REFERENCE_ORDER: [usize; 9] = [4, 0, 2, 6, 8, 3, 5, 1, 7];
const HEAD_RED: Color32 = Color32::from_rgb(220, 65, 76);

impl Studio {
    fn positioning_selection(&self) -> Option<Rc<TransformSelection>> {
        if !self.selection_controls_available() {
            return None;
        }
        self.numeric_selection().filter(|selection| {
            matches!(selection.location, ArtworkLocation::Page(id) if id == self.doc.active_page)
        })
    }

    pub(super) fn place_selection_reference(
        &mut self,
        index: usize,
        observed_head: Option<[f64; 2]>,
    ) {
        let Some(selection) = self.positioning_selection() else {
            return;
        };
        let source = super::numeric_transforms::reference_point(selection.bounds, index);
        let target = match observed_head {
            Some(head) => self.page_device_point(selection.location, head, true),
            None => {
                let size = self.doc.page_size();
                super::numeric_transforms::reference_point(
                    kurbo::Rect::new(0., 0., size[0], size[1]),
                    index,
                )
            }
        };
        self.start_arrangement(crate::commands::ArtworkCommand::Translate {
            delta: [target[0] - source[0], target[1] - source[1]],
        });
        if observed_head.is_some() {
            let context = self
                .active_machine_profile()
                .map(|profile| (profile, self.machine_action_epoch()));
            if let Some(job) = &mut self.arrangement_job {
                job.positioning_context = context;
            }
        }
    }

    fn move_artwork_to_head(&mut self) {
        match self.positioning_work_position() {
            Ok(head) => self.place_selection_reference(self.selection_reference, Some(head)),
            Err(error) => self.fail_notice("command.notice.failed", error),
        }
    }

    fn positioning_reference_menu(&mut self, ui: &mut egui::Ui, head: bool) {
        let ctx = ui.ctx().clone();
        // Use the same native hit-testing/accessibility pattern as the numeric
        // anchor picker, with a rectangular reference instead of a button list.
        ui.set_min_width(168.);
        ui.label(localization::text(
            &ctx,
            if head {
                "positioning.selection_reference"
            } else {
                "positioning.page_reference"
            },
        ));
        let (rect, response) = ui.allocate_exact_size(Vec2::new(168., 108.), egui::Sense::hover());
        let outline = rect.shrink2(Vec2::new(14., 14.));
        let color = icons::semantic_color(
            ui.visuals().dark_mode,
            if head { HEAD_RED } else { super::ui::TOOL_BLUE },
        );
        ui.painter().rect_stroke(
            outline,
            0.,
            egui::Stroke::new(1., color),
            egui::epaint::StrokeKind::Inside,
        );
        for index in REFERENCE_ORDER {
            let anchor = PositionAnchor::ALL[index];
            let point = Pos2::new(
                outline.left() + outline.width() * (index % 3) as f32 * 0.5,
                outline.top() + outline.height() * (index / 3) as f32 * 0.5,
            );
            let target = ui.interact(
                Rect::from_center_size(point, Vec2::splat(26.)),
                response.id.with(index),
                egui::Sense::click(),
            );
            let label = super::machine_ui::localized_anchor(&ctx, anchor);
            target.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label.clone())
            });
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    egui::Id::new(("positioning-target", head, index)),
                    target.rect,
                )
            });
            if target.hovered() || target.has_focus() {
                ui.painter()
                    .circle_stroke(point, 8., egui::Stroke::new(1.5, color));
            }
            ui.painter().circle_filled(point, 3.5, color);
            let clicked = target.clicked();
            target.on_hover_text(label);
            if clicked {
                ui.close_menu();
                if head {
                    if self.positioning_selection().is_some() {
                        self.open_selection_anchor_review(&ctx, anchor);
                    }
                } else {
                    self.place_selection_reference(index, None);
                }
            }
        }
    }

    fn positioning_reference_button(&mut self, ui: &mut egui::Ui, head: bool, size: Vec2) {
        let ctx = ui.ctx().clone();
        let enabled = self.positioning_selection().is_some()
            && (!head || self.positioning_work_position().is_ok());
        let id = ui.id().with(if head {
            "head-reference"
        } else {
            "page-reference"
        });
        let response = icons::button(
            ui,
            "position-reference",
            &localization::text(
                &ctx,
                if head {
                    "positioning.head_to_selection"
                } else {
                    "positioning.selection_to_page"
                },
            ),
            enabled,
            ui.memory(|memory| memory.is_popup_open(id)),
            if head { HEAD_RED } else { super::ui::TOOL_BLUE },
            size,
        );
        // The dropdown affordance is part of the button, not a second action.
        let corner = response.rect.right_bottom() - Vec2::new(4., 5.);
        let arrow_color = if enabled {
            ui.visuals().text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        ui.painter().add(egui::Shape::convex_polygon(
            vec![
                corner - Vec2::new(5., 3.),
                corner - Vec2::new(0., 3.),
                corner - Vec2::new(2.5, 0.),
            ],
            arrow_color,
            egui::Stroke::NONE,
        ));
        if response.clicked() {
            ui.memory_mut(|memory| memory.toggle_popup(id));
        }
        egui::popup::popup_below_widget(
            ui,
            id,
            &response,
            egui::popup::PopupCloseBehavior::CloseOnClickOutside,
            |ui| self.positioning_reference_menu(ui, head),
        );
    }

    pub(super) fn positioning_toolbar_row(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        upper: bool,
        size: Vec2,
    ) {
        let blocked = self.node_editor.is_some() || self.chat_owns_project_input();
        if upper {
            ui.add_enabled_ui(!blocked, |ui| {
                self.positioning_reference_button(ui, false, size)
            });
            self.snap_toolbar(ui, ctx, size);
        } else {
            let enabled = !blocked
                && self.positioning_selection().is_some()
                && self.positioning_work_position().is_ok();
            if icons::button(
                ui,
                "artwork-to-head",
                &localization::text(ctx, "positioning.selection_to_head"),
                enabled,
                false,
                super::ui::TOOL_BLUE,
                size,
            )
            .clicked()
            {
                self.move_artwork_to_head();
            }
            ui.allocate_space(size);
        }
        ui.separator();
        if upper {
            let ready = !blocked
                && self.selection_controls_available()
                && self.positioning_work_position().is_ok();
            if icons::button(
                ui,
                "head-pin",
                &localization::text(ctx, "machine.position_laser"),
                ready,
                self.laser_targeting_active(),
                HEAD_RED,
                size,
            )
            .clicked()
            {
                self.begin_laser_targeting(ctx);
            }
        } else {
            ui.add_enabled_ui(!blocked, |ui| {
                self.positioning_reference_button(ui, true, size)
            });
        }
    }

    pub(super) fn positioning_overflow(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let selected = self.positioning_selection().is_some();
        let ready = self.positioning_work_position().is_ok();
        ui.add_enabled_ui(selected, |ui| {
            super::menu_style::disclosure(
                ui,
                &localization::text(ctx, "positioning.selection_to_page"),
                "overflow-page-reference",
                |ui| self.positioning_reference_menu(ui, false),
            );
        });
        if ui
            .add_enabled(
                selected && ready,
                egui::Button::new(localization::text(ctx, "positioning.selection_to_head")),
            )
            .clicked()
        {
            ui.close_menu();
            self.move_artwork_to_head();
        }
        if ui
            .add_enabled(
                ready && self.selection_controls_available(),
                egui::Button::new(localization::text(ctx, "machine.position_laser")),
            )
            .clicked()
        {
            ui.close_menu();
            self.begin_laser_targeting(ctx);
        }
        ui.add_enabled_ui(selected && ready, |ui| {
            super::menu_style::disclosure(
                ui,
                &localization::text(ctx, "positioning.head_to_selection"),
                "overflow-head-reference",
                |ui| self.positioning_reference_menu(ui, true),
            );
        });
        self.snap_toolbar(ui, ctx, Vec2::splat(ui_metrics::get(ctx).button));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Studio, egui::Context) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let a = app
            .doc
            .add("A", Geometry::Rectangle, [10., 20.], [30., 10.]);
        let b = app.doc.add("B", Geometry::Ellipse, [70., 50.], [20., 20.]);
        app.select_single(Some(a));
        app.selection.insert(b);
        (app, ctx)
    }
    fn settle(app: &mut Studio, ctx: &egui::Context) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while app.arrangement_job.is_some() {
            app.poll_arrangement(ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    #[test]
    fn all_nine_page_targets_preserve_spacing_and_one_undo_337() {
        for index in REFERENCE_ORDER {
            let (mut app, ctx) = fixture();
            app.doc.pages[0].origin = [-125., 208.];
            let before = app.doc.clone();
            let size = app.doc.page_size();
            let expected = super::super::numeric_transforms::reference_point(
                kurbo::Rect::new(0., 0., size[0], size[1]),
                index,
            );
            app.place_selection_reference(index, None);
            settle(&mut app, &ctx);
            let bounds = app.numeric_selection().unwrap().bounds;
            assert_eq!(
                super::super::numeric_transforms::reference_point(bounds, index),
                expected
            );
            assert_eq!(
                app.doc.objects[1].bounds().x0 - app.doc.objects[0].bounds().x0,
                60.
            );
            assert_eq!(
                app.doc.objects[1].bounds().y0 - app.doc.objects[0].bounds().y0,
                30.
            );
            assert_eq!(app.history.undo.len(), 1);
            app.undo_action();
            assert_eq!(app.doc, before);
            app.redo_action();
            assert_eq!(app.numeric_selection().unwrap().bounds, bounds);
        }
    }
    #[test]
    fn linked_artwork_keeps_source_and_supports_rigid_page_placement_337() {
        let (mut app, ctx) = fixture();
        let source = app.doc.objects[0].id;
        let proposal = crate::linked_artwork::create_in_document(
            &app.doc,
            source,
            crate::linked_artwork::LinkKind::Clone,
            [50., 0.],
            &AtomicBool::new(false),
        )
        .unwrap();
        let output = proposal.selection[0];
        app.doc = proposal.document;
        app.select_single(Some(output));
        let before = app.doc.clone();
        app.place_selection_reference(4, None);
        settle(&mut app, &ctx);
        assert_eq!(app.doc.objects[0], before.objects[0]);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }
    #[test]
    fn compact_diagram_all_nine_hit_targets_dispatch_correct_page_reference_337() {
        for index in 0..9 {
            let (mut app, ctx) = fixture();
            let frame = |app: &mut Studio, events: Vec<egui::Event>| {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600., 400.))),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default()
                            .show(ctx, |ui| app.positioning_reference_menu(ui, false));
                    },
                );
            };
            frame(&mut app, vec![]);
            let rect: Rect = ctx
                .data_mut(|data| data.get_temp(egui::Id::new(("positioning-target", false, index))))
                .unwrap();
            let point = rect.center();
            for pressed in [true, false] {
                frame(
                    &mut app,
                    vec![
                        egui::Event::PointerMoved(point),
                        egui::Event::PointerButton {
                            pos: point,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            settle(&mut app, &ctx);
            assert_eq!(app.history.undo.len(), 1, "target {index}");
            let size = app.doc.page_size();
            let expected = super::super::numeric_transforms::reference_point(
                kurbo::Rect::new(0., 0., size[0], size[1]),
                index,
            );
            assert_eq!(
                super::super::numeric_transforms::reference_point(
                    app.numeric_selection().unwrap().bounds,
                    index
                ),
                expected
            );
            let a: Rect = ctx
                .data_mut(|data| {
                    data.get_temp(egui::Id::new(("positioning-target", false, 0usize)))
                })
                .unwrap();
            let b: Rect = ctx
                .data_mut(|data| {
                    data.get_temp(egui::Id::new(("positioning-target", false, 8usize)))
                })
                .unwrap();
            let span = a.union(b);
            assert!(span.width() <= 168. && span.height() <= 108.);
        }
    }
    #[test]
    fn changed_document_rejects_pending_position_transaction_337() {
        let (mut app, ctx) = fixture();
        let before = app.doc.clone();
        app.place_selection_reference(4, None);
        app.revision += 1;
        settle(&mut app, &ctx);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn opening_both_reference_menus_never_changes_document_337() {
        let (mut app, ctx) = fixture();
        let before = app.doc.clone();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.positioning_reference_menu(ui, false);
                app.positioning_reference_menu(ui, true);
            });
        });
        assert_eq!(app.doc, before);
        assert!(app.arrangement_job.is_none());
        assert!(app.positioning_work_position().is_err());
    }
    #[test]
    fn machine_role_remains_red_in_both_themes_337() {
        for dark in [false, true] {
            let red = icons::semantic_color(dark, HEAD_RED);
            assert!(red.r() > red.g() * 2 && red.r() > red.b() * 2);
            assert_ne!(
                red,
                icons::semantic_color(dark, super::super::ui::TOOL_BLUE)
            );
        }
    }
}
