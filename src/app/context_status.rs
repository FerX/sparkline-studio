//! Context guidance is derived from existing draft ownership, never persisted.
use super::*;

impl Studio {
    fn editor_hint_key(&self) -> Option<&'static str> {
        if self.content_placement.is_some() {
            Some("content_placement.hint")
        } else if self.nesting_editor.is_some() {
            Some("status.nesting_hint")
        } else if self.box_editor.is_some()
            || self.carton_editor.is_some()
            || self.poly_editor.is_some()
        {
            Some("status.box_hint")
        } else if self.image_editor.is_some() {
            Some("status.image_hint")
        } else if self.text_editor.is_some() {
            Some("status.text_hint")
        } else if self.effect_editor.is_some() {
            Some("status.effects_hint")
        } else if self.measure_editor.is_some() {
            Some("status.measure_hint")
        } else if self.move_editor.is_some() {
            Some("status.precise_move")
        } else {
            None
        }
    }

    fn snap_override_hint_active(&self) -> bool {
        (self.tool == Tool::Cad && self.cad.snap_hint_active())
            || (matches!(self.tool, Tool::Drawing(_))
                && self
                    .drawing_session
                    .as_ref()
                    .and_then(|session| session.reference_point())
                    .is_some())
            || self.drag.is_some()
            || self.primitive_drag.is_some()
            || self.scale_handles.drag.is_some()
            || self
                .rotation_handles
                .drag
                .as_ref()
                .is_some_and(|drag| drag.snap_override_applies(&self.doc.snapping))
            || self.move_snap_override_active()
            || (self.measure_snap_active() && self.measure_reference().is_some())
    }

    fn snap_override_hint_key(&self, ctx: &egui::Context, held: bool) -> Option<&'static str> {
        if self.snap_override_hint_active()
            || (super::snap_modifier::allows_initial_override(ctx)
                && matches!(
                    self.tool,
                    Tool::Rectangle | Tool::Circle | Tool::Ellipse | Tool::Drawing(_)
                ))
        {
            Some(if held {
                if self.snap {
                    "status.snap_override_off"
                } else {
                    "status.snap_override_on"
                }
            } else {
                "status.snap_override_hint"
            })
        } else if matches!(
            self.tool,
            Tool::Rectangle | Tool::Circle | Tool::Ellipse | Tool::Drawing(_)
        ) || self.point_move_phase() == Some(super::move_editor::PickPhase::Start)
            || self.measure_snap_active()
        {
            Some("status.snap_override_start_hint")
        } else {
            None
        }
    }

    fn gesture_hint_key(&self) -> Option<&'static str> {
        if let Some(drag) = &self.scale_handles.drag {
            Some(drag.hint_key())
        } else if let Some(drag) = &self.rotation_handles.drag {
            Some(drag.hint_key())
        } else {
            self.drag
                .as_ref()
                .filter(|drag| self.artwork_drag_current(drag) && drag.started())
                .map(|drag| {
                    if drag.handle.is_some() {
                        "status.drag_curve_point"
                    } else {
                        "status.drag_selection"
                    }
                })
        }
    }

    pub(super) fn canvas_guidance_keys(&self, ctx: &egui::Context) -> [Option<&'static str>; 2] {
        [
            self.gesture_hint_key(),
            self.snap_override_hint_key(
                ctx,
                ctx.input(|input| super::snap_modifier::held(input.modifiers)),
            ),
        ]
    }

    fn page_zoom_percent(&self) -> Option<f64> {
        if !self.zoom.is_finite() || self.zoom <= 0. {
            return None;
        }
        let rect = self.view_zoom_rect?;
        let page = crate::workspace_canvas::WorkspaceLayout::from_document(&self.doc).active()?;
        let fit = crate::workspace_canvas::fit_rect(
            page.rect(),
            {
                let size = self
                    .view_zoom_reference
                    .map_or(rect.size(), |(_, reference)| reference);
                [f64::from(size.x), f64::from(size.y)]
            },
            super::canvas::PAGE_FIT_PADDING,
        )?;
        let percent = f64::from(self.zoom) / fit.zoom * 100.;
        (percent.is_finite() && percent > 0.).then_some(percent)
    }

    fn page_zoom_label(&self) -> String {
        match self.page_zoom_percent() {
            Some(value) if value < 1. => "<1%".into(),
            Some(value) => format!("{value:.0}%"),
            None => "—".into(),
        }
    }

    pub(super) fn context_status(&self, ui: &mut egui::Ui) {
        let metrics = localization::text_with(
            ui.ctx(),
            "status.metrics",
            &[
                ("zoom", self.page_zoom_label()),
                (
                    "objects",
                    localization::counted(ui.ctx(), "status.objects", self.doc.objects.len()),
                ),
            ],
        );
        let [gesture_hint, snap_hint] = self.canvas_guidance_keys(ui.ctx());
        let numeric_hint = super::numeric_stepper::interaction_hint_key(ui.ctx());
        let hint = numeric_hint
            .or(gesture_hint)
            .or_else(|| self.editor_hint_key())
            .or_else(|| matches!(self.tool, Tool::Select).then_some("status.select_hint"))
            .map(|key| localization::text(ui.ctx(), key));
        let notice = self.rendered_notice(ui.ctx());
        let notice_is_selection_hint = [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ]
        .iter()
        .any(|locale| notice == localization::text_for(*locale, "status.select_hint"));
        let mut content = match hint {
            Some(hint) if notice_is_selection_hint || notice.is_empty() => hint,
            Some(hint) => format!("{hint} · {notice}"),
            None if notice_is_selection_hint => localization::text(ui.ctx(), "status.select_hint"),
            None => notice,
        };
        if matches!(
            self.tool,
            Tool::Rectangle | Tool::Circle | Tool::Ellipse | Tool::Drawing(_)
        ) {
            if let Some(layer) = self.doc.layer(self.doc.active_layer_id()) {
                content = format!(
                    "{content} · {} {}",
                    localization::text(ui.ctx(), "cad.draw_on"),
                    layer.palette_label()
                );
            }
        }
        if let Some(key) = snap_hint.filter(|_| numeric_hint.is_none()) {
            content.push_str(" · ");
            content.push_str(
                &localization::text(ui.ctx(), key)
                    .replace("{key}", super::snap_modifier::label(ui.ctx())),
            );
        }
        let simulation = self.machine_ui.simulating().then(|| {
            let ink = if ui.visuals().dark_mode {
                super::ui::CREATE_ORANGE
            } else {
                super::ui::LIGHT_WARNING
            };
            ui.painter().layout_no_wrap(
                localization::text(ui.ctx(), "machine.simulation_short"),
                egui::FontId::proportional(12.),
                ink,
            )
        });
        let metrics_width = ui
            .painter()
            .layout_no_wrap(
                metrics.clone(),
                egui::TextStyle::Body.resolve(ui.style()),
                ui.visuals().text_color(),
            )
            .size()
            .x;
        let available = ui.available_width();
        let gap = ui.spacing().item_spacing.x;
        let metrics_width = metrics_width + simulation.as_ref().map_or(0., |s| s.size().x + gap);
        let machine = self.bottom_machine_feedback(ui.ctx());
        let natural_machine_width = machine.as_ref().map_or(0., |(status, _)| {
            super::machine_status::footer_width(ui, status)
        });
        let details_width = if self.has_notice_details() {
            ui.painter()
                .layout_no_wrap(
                    localization::text(ui.ctx(), "generator.details"),
                    egui::TextStyle::Button.resolve(ui.style()),
                    ui.visuals().text_color(),
                )
                .size()
                .x
                + 2. * ui.spacing().button_padding.x
        } else {
            0.
        };
        let secondary_width =
            metrics_width + natural_machine_width + if machine.is_some() { gap } else { 0. };
        let primary_gaps = gap * (1. + f32::from(details_width > 0.));
        // Keep guidance useful on narrow windows; secondary context can move down.
        let stacked = available - secondary_width - details_width - primary_gaps < 240.;
        let machine_width = natural_machine_width.min((available - metrics_width - gap).max(1.));
        let content_width = if stacked {
            available - details_width - if details_width > 0. { gap } else { 0. }
        } else {
            available - secondary_width - details_width - primary_gaps
        }
        .max(1.);
        let message = |ui: &mut egui::Ui| {
            ui.allocate_ui_with_layout(
                Vec2::new(content_width, 24.),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(Vec2::new(content_width, 24.));
                    ui.add(egui::Label::new(egui::RichText::new(&content).size(12.)).wrap());
                },
            );
            self.notice_details_menu(ui);
        };
        let secondary = |ui: &mut egui::Ui| {
            let metrics_response = ui
                .label(egui::RichText::new(&metrics))
                .on_hover_text(localization::text(ui.ctx(), "status.zoom_reference"));
            if let Some(label) = &simulation {
                ui.label(label.clone())
                    .on_hover_text(localization::text(ui.ctx(), "machine.simulation_banner"));
            }
            if let Some((status, failure)) = machine.as_ref() {
                let response = ui.allocate_ui_with_layout(
                    Vec2::new(machine_width, 24.),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.set_min_width(machine_width);
                        super::machine_status::footer(ui, status, *failure);
                    },
                );
                #[cfg(test)]
                ui.ctx().data_mut(|data| {
                    data.insert_temp(
                        egui::Id::new("context-status-machine-rect"),
                        response.response.rect,
                    )
                });
                #[cfg(not(test))]
                let _ = response;
            }
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    egui::Id::new("context-status-metrics-text"),
                    metrics.clone(),
                );
                data.insert_temp(
                    egui::Id::new("context-status-metrics"),
                    (metrics_response.rect, ui.max_rect()),
                );
            });
            #[cfg(not(test))]
            let _ = metrics_response;
        };
        ui.vertical(|ui| {
            if stacked {
                ui.horizontal(message);
                ui.allocate_ui_with_layout(
                    Vec2::new(available, 24.),
                    egui::Layout::right_to_left(egui::Align::Center),
                    secondary,
                );
            } else {
                ui.horizontal(|ui| {
                    message(ui);
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width(), 24.),
                        egui::Layout::right_to_left(egui::Align::Center),
                        secondary,
                    );
                });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom561_docked_rail_preserves_zoom_and_fit_still_means_one_hundred_percent() {
        for initial in [Vec2::new(900., 700.), Vec2::new(1800., 700.)] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.doc.pages[0].size = [100., 60.];
            let frame = |app: &mut Studio, size| {
                for _ in 0..3 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                            ..Default::default()
                        },
                        |ctx| {
                            app.tools(ctx);
                            app.canvas(ctx);
                        },
                    );
                }
            };
            frame(&mut app, initial);
            let before = app.doc.clone();
            let wide = app.view_zoom_rect.unwrap();
            assert_eq!(app.page_zoom_label(), "100%");
            for factor in [1., 1.37] {
                app.zoom *= factor;
                let zoom = app.zoom;
                let label = app.page_zoom_label();
                let offset = app.offset;
                let center_x = wide.width() * 0.5 - offset.x;
                for tool in [Tool::Rectangle, Tool::Circle, Tool::Cad, Tool::Select] {
                    if tool == Tool::Cad {
                        app.activate_cad(crate::cad::Mode::Through);
                    } else {
                        app.activate_tool(tool);
                    }
                    frame(&mut app, initial);
                    let current = app.view_zoom_rect.unwrap().width() * 0.5 - app.offset.x;
                    assert!((center_x - current).abs() < 0.001);
                    assert_eq!(app.zoom, zoom);
                    assert_eq!(app.page_zoom_label(), label);
                    if tool != Tool::Select {
                        assert!(app.view_zoom_rect.unwrap().width() < wide.width());
                    }
                }
            }
            app.activate_tool(Tool::Rectangle);
            frame(&mut app, initial);
            app.fit = true;
            frame(&mut app, initial);
            assert_eq!(app.page_zoom_label(), "100%");
            let zoom = app.zoom;
            app.activate_tool(Tool::Select);
            frame(&mut app, initial);
            assert_eq!(app.zoom, zoom);
            assert_eq!(app.page_zoom_label(), "100%");
            frame(&mut app, initial + Vec2::new(200., 200.));
            assert_eq!(app.zoom, zoom);
            assert!(app.page_zoom_percent().unwrap() < 100.);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn zoom_reference_tracks_current_page_and_available_canvas_without_mutation() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc.pages[0].size = [100., 60.];
        app.view_zoom_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1096., 696.)));
        let before = app.doc.clone();
        for (scale, label) in [(10., "100%"), (20., "200%"), (5., "50%")] {
            app.zoom = scale;
            assert_eq!(app.page_zoom_label(), label);
        }
        assert_eq!(app.doc, before);
        app.zoom = 10.;
        app.doc.pages[0].size = [200., 120.];
        assert_eq!(app.page_zoom_label(), "200%");
        app.doc.pages[0].origin = [300., -200.];
        assert_eq!(app.page_zoom_label(), "200%");
        app.doc.pages[0].size = [100., 60.];
        app.view_zoom_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(2096., 1296.)));
        assert_eq!(app.page_zoom_label(), "50%");
        assert_eq!(app.zoom, 10.);
    }

    #[test]
    fn rendered_metrics_follow_fit_page_switch_and_viewport_resize() {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            localization::set_locale(&ctx, locale);
            app.doc.pages[0].size = [100., 60.];
            let mut second = app.doc.pages[0].clone();
            second.id += 1;
            second.size = [200., 120.];
            second.origin = [120., 0.];
            app.doc.pages.push(second);
            let render = |app: &mut Studio, size: Vec2| {
                for _ in 0..3 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                            ..Default::default()
                        },
                        |ctx| {
                            app.workspace(ctx);
                        },
                    );
                }
                ctx.data_mut(|data| {
                    data.get_temp::<String>(egui::Id::new("context-status-metrics-text"))
                })
                .unwrap()
            };
            app.fit = true;
            assert!(render(&mut app, Vec2::new(1600., 900.)).starts_with("100%"));
            let before = app.doc.clone();
            app.zoom *= 0.5;
            assert!(render(&mut app, Vec2::new(1600., 900.)).starts_with("50%"));
            app.doc.active_page = app.doc.pages[1].id;
            assert!(render(&mut app, Vec2::new(1600., 900.)).starts_with("100%"));
            app.fit = true;
            assert!(render(&mut app, Vec2::new(1100., 700.)).starts_with("100%"));
            app.doc.active_page = before.active_page;
            assert_eq!(app.doc, before);
        }
    }

    #[test]
    fn zoom_reference_rejects_unavailable_values_and_preserves_small_positive_values() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        assert_eq!(app.page_zoom_label(), "—");
        app.doc.pages[0].size = [100., 60.];
        app.view_zoom_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1096., 696.)));
        app.zoom = 0.05;
        assert_eq!(app.page_zoom_label(), "<1%");
        for scale in [0., -1., f32::NAN, f32::INFINITY] {
            app.zoom = scale;
            assert_eq!(app.page_zoom_label(), "—");
        }
        app.zoom = 10.;
        app.view_zoom_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::splat(90.)));
        assert_eq!(app.page_zoom_label(), "—");
        app.doc.pages.clear();
        assert_eq!(app.page_zoom_label(), "—");
    }

    #[test]
    fn generator_hints_follow_draft_owner_without_mutating_artwork() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        app.begin_box_editor(&ctx);
        assert_eq!(app.editor_hint_key(), Some("status.box_hint"));
        assert_eq!(app.doc, before);
        app.cancel_box_editor();
        let id = app
            .doc
            .add("Piece", Geometry::Rectangle, [10., 10.], [40., 20.]);
        app.select_single(Some(id));
        let before = app.doc.clone();
        app.begin_nesting_editor(&ctx);
        assert_eq!(app.editor_hint_key(), Some("status.nesting_hint"));
        assert_eq!(app.doc, before);
        app.cancel_nesting_editor();
        assert_eq!(app.editor_hint_key(), None);
    }

    #[test]
    fn normal_desktop_metrics_stay_at_the_right_edge() {
        let ctx = egui::Context::default();
        let app = Studio::initialize(&ctx, false, None);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600., 900.))),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| app.context_status(ui));
            });
        });
        let (metrics, parent) = ctx
            .data_mut(|data| data.get_temp::<(Rect, Rect)>(egui::Id::new("context-status-metrics")))
            .unwrap();
        assert!((metrics.right() - parent.right()).abs() < 2.);
    }

    #[test]
    fn hints_follow_live_editor_ownership_and_do_not_consume_events() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 10.], [40., 20.]);
        app.select_single(Some(id));
        assert_eq!(app.editor_hint_key(), None);
        app.open_effect_editor();
        assert_eq!(app.editor_hint_key(), Some("status.effects_hint"));
        let before = app.doc.clone();
        app.notice = "Persistent operation failure".into();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.context_status(ui));
        });
        assert_eq!(app.notice, "Persistent operation failure");
        assert_eq!(app.doc, before);
        app.activate_tool(Tool::Select);
        assert_eq!(app.editor_hint_key(), None);
    }

    #[test]
    fn snap_override_hint_only_follows_gestures_with_control_binding() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);

        app.activate_tool(Tool::Rectangle);
        assert!(!app.snap_override_hint_active());
        app.start_drawing(crate::drawing::DrawingKind::Line);
        assert!(!app.snap_override_hint_active());
        app.drawing_session
            .as_mut()
            .unwrap()
            .handle(crate::drawing::DrawingEvent::Click {
                world: Point::new(10.0, 12.0),
                modifiers: crate::drawing::DrawingModifiers::default(),
            })
            .unwrap();
        assert!(app.snap_override_hint_active());

        app.activate_tool(Tool::Select);
        app.open_measure();
        assert!(app.measure_editor.is_some());
        assert!(!app.snap_override_hint_active());
        assert_eq!(
            app.snap_override_hint_key(&ctx, true),
            Some("status.snap_override_start_hint")
        );
        assert!(app.measure_pointer(Point::new(12.0, 8.0), true));
        assert!(app.snap_override_hint_active());
    }

    #[test]
    fn numeric_drag_renders_its_own_guidance_and_preserves_notice_and_document() {
        for (locale, theme, width) in [
            (localization::UiLocale::English, egui::Theme::Light, 1600.),
            (localization::UiLocale::Italian, egui::Theme::Dark, 800.),
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            ctx.set_theme(theme);
            let mut app = Studio::initialize(&ctx, false, None);
            localization::set_locale(&ctx, locale);
            app.notice = "Saved drawing notice".into();
            let before = app.doc.clone();
            let mut value = 40.;
            let mut field = Rect::NOTHING;
            let mut frame = |events, modifiers| {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 700.))),
                        events,
                        modifiers,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            field = ui
                                .add(
                                    super::super::numeric_stepper::DragValue::new(&mut value)
                                        .speed(0.25),
                                )
                                .rect;
                            app.context_status(ui);
                        });
                    },
                );
                let text = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) => Some(text.galley.text()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                (field, text)
            };
            let (field, _) = frame(vec![], egui::Modifiers::NONE);
            let start = field.left_center() + Vec2::new(25., 0.);
            let end = start + Vec2::new(38., 0.);
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            frame(
                vec![egui::Event::PointerMoved(start), button(start, true)],
                egui::Modifiers::NONE,
            );
            let (_, text) = frame(vec![egui::Event::PointerMoved(end)], egui::Modifiers::NONE);
            assert!(
                text.contains(&localization::text_for(locale, "numeric.drag_hint")),
                "{text}"
            );
            assert!(text.contains("Saved drawing notice"));
            let (_, text) = frame(vec![], egui::Modifiers::SHIFT);
            assert!(
                text.contains(&localization::text_for(locale, "numeric.drag_fine")),
                "{text}"
            );
            let (_, text) = frame(vec![], egui::Modifiers::SHIFT | egui::Modifiers::CTRL);
            assert!(
                text.contains(&localization::text_for(locale, "numeric.drag_fine")),
                "{text}"
            );
            let (_, text) = frame(vec![], egui::Modifiers::SHIFT | egui::Modifiers::COMMAND);
            assert!(
                text.contains(&localization::text_for(locale, "numeric.drag_hint")),
                "{text}"
            );
            let (_, text) = frame(vec![button(end, false)], egui::Modifiers::NONE);
            assert!(!text.contains(&localization::text_for(locale, "numeric.drag_hint")));
            assert!(
                text.contains(&localization::text_for(locale, "status.select_hint")),
                "{text}"
            );
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn precise_move_advertises_snap_only_after_its_first_point() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 10.], [20., 15.]);
        app.select_single(Some(id));
        let before = app.doc.clone();
        assert!(app.open_precise_move(&ctx));
        assert_eq!(app.editor_hint_key(), Some("status.precise_move"));
        assert_eq!(
            app.snap_override_hint_key(&ctx, true),
            Some("status.snap_override_start_hint")
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn drawing_snap_help_is_rendered_before_the_first_point_and_tracks_held_state_475() {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            ctx.set_os(egui::os::OperatingSystem::Mac);
            ctx.enable_accesskit();
            let mut app = Studio::initialize(&ctx, false, None);
            for tool in [
                Tool::Rectangle,
                Tool::Circle,
                Tool::Ellipse,
                Tool::Drawing(crate::drawing::DrawingKind::Line),
            ] {
                if let Tool::Drawing(kind) = tool {
                    app.start_drawing(kind);
                } else {
                    app.activate_tool(tool);
                }
                localization::set_locale(&ctx, locale);
                let before = app.doc.clone();
                let result = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
                            ui.horizontal(|ui| app.context_status(ui));
                        });
                    },
                );
                let instruction = localization::text_for(locale, "status.snap_override_start_hint")
                    .replace("{key}", super::super::snap_modifier::label(&ctx));
                assert!(result.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains(&instruction))), "{locale:?}/{tool:?}: missing first-point guidance");
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
            }
            app.drawing_session
                .as_mut()
                .unwrap()
                .handle(crate::drawing::DrawingEvent::Click {
                    world: Point::new(10., 10.),
                    modifiers: crate::drawing::DrawingModifiers::default(),
                })
                .unwrap();
            let before = app.doc.clone();
            for enabled in [true, false] {
                app.snap = enabled;
                for held in [false, true] {
                    let modifiers = if held {
                        super::super::snap_modifier::primary_test_modifiers()
                    } else {
                        egui::Modifiers::NONE
                    };
                    let output = ctx.run(
                        egui::RawInput {
                            modifiers,
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(1710., 1017.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                ui.horizontal(|ui| app.context_status(ui));
                            });
                        },
                    );
                    let key = match (held, enabled) {
                        (false, _) => "status.snap_override_hint",
                        (true, true) => "status.snap_override_off",
                        (true, false) => "status.snap_override_on",
                    };
                    let expected = localization::text_for(locale, key)
                        .replace("{key}", super::super::snap_modifier::label(&ctx));
                    assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text().contains(&expected))));
                    assert_eq!(app.doc, before);
                    assert!(app.history.undo.is_empty());
                }
            }
        }
    }
}
