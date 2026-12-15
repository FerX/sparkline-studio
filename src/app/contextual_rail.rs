//! Transient tool-family presentation; document mutations retain existing commands.
use super::menu_commands::editor_actions::{EditorAction, EditorInput};
use super::ui::{self, RailAction};
use super::*;
use crate::cad::Mode;
use crate::native_menu::Action;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Family {
    Rectangle,
    Ellipse,
    Line,
    Arc,
    Curve,
    Joinery,
    Cad,
    Text,
    Image,
}
impl Family {
    pub(super) const DRAWING: [Self; 7] = [
        Self::Rectangle,
        Self::Ellipse,
        Self::Line,
        Self::Arc,
        Self::Curve,
        Self::Joinery,
        Self::Cad,
    ];
    pub(super) fn from_cad(mode: Mode) -> Self {
        if mode.joint() {
            Self::Joinery
        } else {
            Self::Cad
        }
    }

    fn cad_default(self) -> Option<Mode> {
        match self {
            Self::Cad => Some(Mode::Axes),
            Self::Joinery => Some(Mode::Fingers),
            _ => None,
        }
    }
    pub(super) fn for_tool(tool: Tool) -> Option<Self> {
        use crate::drawing::DrawingKind;
        match tool {
            Tool::Rectangle
            | Tool::Drawing(
                DrawingKind::RegularPolygon { .. }
                | DrawingKind::Star { .. }
                | DrawingKind::DualStar { .. },
            ) => Some(Self::Rectangle),
            Tool::Circle | Tool::Ellipse => Some(Self::Ellipse),
            Tool::Drawing(DrawingKind::Line | DrawingKind::Polyline) => Some(Self::Line),
            Tool::Drawing(DrawingKind::ArcThreePoint | DrawingKind::ArcCenterStartEnd { .. }) => {
                Some(Self::Arc)
            }
            Tool::Drawing(DrawingKind::BezierPath | DrawingKind::BSpline { .. }) => {
                Some(Self::Curve)
            }
            _ => None,
        }
    }
    fn variants(self) -> &'static [RailAction] {
        match self {
            Self::Rectangle => &[
                RailAction::Rectangle,
                RailAction::Triangle,
                RailAction::Polygon,
                RailAction::Hexagon,
                RailAction::Octagon,
                RailAction::Star,
                RailAction::DualStar,
            ],
            Self::Ellipse => &[
                RailAction::Circle,
                RailAction::CircleDiameter,
                RailAction::CircleThree,
                RailAction::Ellipse,
                RailAction::EllipseAxis,
                RailAction::EllipseCenterAxes,
            ],
            Self::Line => &[RailAction::Line, RailAction::Polyline],
            Self::Arc => &[RailAction::ArcThreePoint, RailAction::ArcCenter],
            Self::Curve => &[RailAction::Bezier, RailAction::BSpline],
            Self::Text | Self::Image | Self::Joinery | Self::Cad => &[],
        }
    }
    fn icon(self) -> &'static str {
        self.variants().first().map_or(
            match self {
                Self::Joinery => "joinery",
                Self::Cad => "cad",
                Self::Text => "text",
                _ => "import-image",
            },
            |action| action.icon(),
        )
    }
    fn label(self, ctx: &egui::Context) -> String {
        localization::text(
            ctx,
            match self {
                Self::Rectangle => "rail.group.shapes",
                Self::Ellipse => "rail.group.ellipses",
                Self::Line => "rail.group.lines",
                Self::Arc => "rail.group.arcs",
                Self::Curve => "rail.group.curves",
                Self::Joinery => "cad.joinery",
                Self::Cad => "cad.open",
                Self::Text => "rail.group.text",
                Self::Image => "rail.group.images",
            },
        )
    }
}

impl Studio {
    /// Panels whose footer is only Close hold no draft: picking a rail tool,
    /// even the one still active, dismisses them as their Close button would.
    fn close_command_panels(&mut self) {
        self.snap_panel_open = false;
        if self.arrangement_panel_open {
            self.cancel_arrangement();
            self.arrangement_panel_open = false;
        }
        if self.measure_editor.take().is_some() {
            self.snap_feedback = None;
        }
    }
    fn open_contextual_family(&mut self, family: Family) {
        if self.reject_pending_node_job() {
            return;
        }
        if let Some(first) = family.cad_default() {
            let last = self.cad.mode;
            if Family::from_cad(last) != family {
                self.activate_cad(first);
            } else if self.tool != Tool::Cad {
                self.activate_cad(last);
            } else {
                self.close_command_panels();
            }
            return;
        }
        if self.contextual_family == Some(family) {
            self.close_command_panels();
            let variants = family.variants();
            if variants.is_empty() || variants.iter().any(|a| self.rail_action_active(*a)) {
                return;
            }
            // An option panel left the family lit with no tool armed: arm it again.
        }
        if let Some(first) = family.variants().first() {
            self.dispatch_rail_action(*first);
        } else {
            // Opening a command family is navigation, never an implicit import/edit.
            self.activate_tool(Tool::Select);
        }
        self.contextual_family = Some(family);
    }
    pub(super) fn contextual_family_button(&mut self, ui: &mut egui::Ui, family: Family) {
        let response = icons::button(
            ui,
            family.icon(),
            &family.label(ui.ctx()),
            self.tool_switch_available(ui.ctx()) && !ui::text_owned_primary_press(ui.ctx()),
            self.node_editor.is_none() && self.contextual_family == Some(family),
            ui::CREATE_ORANGE,
            Vec2::splat(ui_metrics::get(ui.ctx()).button),
        );
        #[cfg(test)]
        ui.ctx().data_mut(|d| {
            d.insert_temp(
                egui::Id::new(("contextual-family", family.icon())),
                response.rect,
            )
        });
        if response.clicked()
            && self.tool_switch_available(ui.ctx())
            && !ui::text_owned_primary_press(ui.ctx())
        {
            self.open_contextual_family(family);
        }
    }
    pub(super) fn contextual_tools_rail(&mut self, ctx: &egui::Context) {
        let Some(family) = self.contextual_family else {
            return;
        };
        let input = if matches!(family, Family::Text | Family::Image) {
            self.editor_input(ctx)
        } else {
            EditorInput::Blocked
        };
        let editors = self.editor_actions(input);
        let blocked = self.chat_owns_project_input();
        let tool_switch = self.tool_switch_available(ctx) && !ui::text_owned_primary_press(ctx);
        let mut drawing = None;
        let mut construction = None;
        let mut repeated = false;
        let mut command = None;
        let metrics = ui_metrics::get(ctx);
        let width = if family == Family::Cad {
            metrics.rail_width + metrics.button + ui_metrics::RAIL_ITEM_SPACING.y
        } else {
            metrics.rail_width
        };
        egui::SidePanel::left("sparkline-contextual-tools")
            .exact_width(width)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(ui::panel_fill(ctx))
                    .inner_margin(ui_metrics::RAIL_MARGIN),
            )
            .show(ctx, |ui| {
                if blocked {
                    ui.disable();
                }
                egui::ScrollArea::vertical()
                    .id_salt(("contextual-tools-scroll", family.icon()))
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = ui_metrics::RAIL_ITEM_SPACING;
                        if let Some(first) = family.cad_default() {
                            if !tool_switch {
                                ui.disable();
                            }
                            let active = (self.tool == Tool::Cad).then_some(self.cad.mode);
                            construction = cad_tools::palette::show(ui, first, active);
                            return;
                        }
                        for action in family.variants() {
                            let tooltip = if *action == RailAction::Circle {
                                localization::text(ctx, "rail.circle_types")
                            } else {
                                action.label(ctx)
                            };
                            let response = icons::button(
                                ui,
                                action.icon(),
                                &tooltip,
                                tool_switch,
                                self.rail_action_active(*action),
                                ui::CREATE_ORANGE,
                                Vec2::splat(ui_metrics::get(ctx).button),
                            );
                            #[cfg(test)]
                            ctx.data_mut(|d| {
                                d.insert_temp(
                                    egui::Id::new(("contextual-action", action.icon())),
                                    response.rect,
                                )
                            });
                            if response.clicked() {
                                if self.rail_action_active(*action) {
                                    repeated = true;
                                } else {
                                    drawing = Some(*action);
                                }
                            }
                        }
                        let actions: &[(Action, &str, &str)] = match family {
                            Family::Text => &[
                                (Action::CreateText, "text", "create_text"),
                                (Action::EditText, "text-edit", "artwork.edit_text"),
                                (Action::VariableText, "duplicate", "rail.series_from_table"),
                                (Action::TextOnPath, "text-path", "text_on_path"),
                                (
                                    Action::DetachText,
                                    "text-detach",
                                    "text_path.detach_command",
                                ),
                            ],
                            Family::Image => &[
                                (Action::ImportImage, "import-image", "import_image"),
                                (Action::EditImage, "image-edit", "artwork.edit_image"),
                                (Action::TraceImage, "image-trace", "artwork.vectorize_image"),
                            ],
                            _ => &[],
                        };
                        for (index, &(action, icon, label)) in actions.iter().enumerate() {
                            let kind = EditorAction::for_action(action).expect("editor action");
                            let hint = editors.disabled_hint(kind);
                            let enabled = hint.is_none();
                            let tooltip =
                                ui::toolbar_action_tooltip(ctx, label, enabled, hint.unwrap_or(""));
                            let response = icons::button(
                                ui,
                                icon,
                                &tooltip,
                                enabled,
                                false,
                                if index == 0 {
                                    ui::CREATE_ORANGE
                                } else {
                                    ui::TOOL_BLUE
                                },
                                Vec2::splat(ui_metrics::get(ctx).button),
                            );
                            #[cfg(test)]
                            ctx.data_mut(|d| {
                                d.insert_temp(
                                    egui::Id::new(("contextual-action", icon)),
                                    response.rect,
                                )
                            });
                            if response.clicked() {
                                command = Some(action);
                            }
                        }
                    });
            });
        if let Some(mode) = construction {
            if tool_switch && !blocked && (self.tool != Tool::Cad || self.cad.mode != mode) {
                self.activate_cad(mode);
            }
        }
        if let Some(action) = drawing {
            if self.tool_switch_available(ctx) && !ui::text_owned_primary_press(ctx) {
                self.dispatch_rail_action(action);
            }
        } else if repeated && tool_switch {
            self.close_command_panels();
        }
        if let Some(action) = command {
            // Placement/editor activation may use Select internally.
            if self.dispatch_document_toolbar(ctx, action) && self.node_editor.is_none() {
                self.contextual_family = Some(family);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::{DrawingEvent, DrawingKind, DrawingModifiers};
    use std::time::{Duration, Instant};

    fn frame(ctx: &egui::Context, app: &mut Studio, events: Vec<egui::Event>) {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                events,
                ..Default::default()
            },
            |ctx| {
                app.tools(ctx);
                egui::CentralPanel::default().show(ctx, |_| {});
            },
        );
    }
    fn settle(ctx: &egui::Context, app: &mut Studio) {
        for _ in 0..3 {
            frame(ctx, app, vec![]);
        }
    }
    fn position(ctx: &egui::Context, primary: bool, icon: &str) -> Pos2 {
        ctx.data_mut(|d| {
            d.get_temp::<Rect>(egui::Id::new((
                if primary {
                    "contextual-family"
                } else {
                    "contextual-action"
                },
                icon,
            )))
        })
        .expect("rendered tool")
        .center()
    }
    fn click(ctx: &egui::Context, app: &mut Studio, primary: bool, icon: &str) {
        click_at(ctx, app, position(ctx, primary, icon));
    }
    fn click_at(ctx: &egui::Context, app: &mut Studio, pos: Pos2) {
        for pressed in [true, false] {
            frame(
                ctx,
                app,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        settle(ctx, app);
    }

    #[test]
    fn curves_joinery_cad_and_text_keep_their_order_and_independent_choices() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        app.activate_cad(Mode::CurvedSlot);
        settle(&ctx, &mut app);
        let curves = position(&ctx, true, Family::Curve.icon());
        let joinery = position(&ctx, true, Family::Joinery.icon());
        let cad = position(&ctx, true, Family::Cad.icon());
        let text = position(&ctx, true, Family::Text.icon());
        let pitch = ui_metrics::get(&ctx).button + ui_metrics::RAIL_ITEM_SPACING.y;
        assert_eq!(joinery - curves, Vec2::new(0., pitch));
        assert_eq!(cad - joinery, Vec2::new(0., pitch));
        assert!(text.y - cad.y > pitch);
        click_at(&ctx, &mut app, curves);
        assert!(app.rail_action_active(RailAction::Bezier));
        click_at(&ctx, &mut app, joinery);
        assert_eq!(app.tool, Tool::Cad);
        assert_eq!(app.cad.mode, Mode::CurvedSlot);
        assert_eq!(app.contextual_family, Some(Family::Joinery));
        click_at(&ctx, &mut app, cad);
        assert_eq!(app.cad.mode, Mode::Axes);
        assert_eq!(app.contextual_family, Some(Family::Cad));
        click_at(&ctx, &mut app, joinery);
        assert_eq!(app.cad.mode, Mode::Fingers);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn content_rail_and_symbols_preserve_an_arrangement_waiting_for_adoption() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Fixture", Geometry::Rectangle, [10., 20.], [20., 30.]);
        app.select_single(Some(id));
        app.open_contextual_family(Family::Text);
        app.place_selection_reference(4, None);
        assert!(app.arrangement_job.is_some());
        let original = app.doc.clone();
        let revision = app.revision;
        settle(&ctx, &mut app);

        for icon in ["text", "duplicate"] {
            click(&ctx, &mut app, false, icon);
            assert!(app.arrangement_job.is_some(), "{icon}");
            assert!(app.content_placement.is_none());
            assert!(app.variable_text_editor.is_none());
        }
        let (symbols, _) = ctx
            .data(|data| {
                data.get_temp::<(Rect, Rect)>(egui::Id::new(("toolbar-icon-rect", "symbols")))
            })
            .unwrap();
        click_at(&ctx, &mut app, symbols.center());
        assert!(app.arrangement_job.is_some());
        assert!(app.symbol_browser.is_none());

        app.contextual_family = Some(Family::Image);
        settle(&ctx, &mut app);
        click(&ctx, &mut app, false, "import-image");
        assert!(app.arrangement_job.is_some());
        assert!(app.content_placement.is_none());
        assert_eq!(app.doc, original);
        assert_eq!(app.revision, revision);
        assert_eq!(app.selected_ids(), [id]);
        assert!(app.history.undo.is_empty());

        let deadline = Instant::now() + Duration::from_secs(3);
        while app.arrangement_job.is_some() {
            app.poll_arrangement(&ctx);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, original);

        app.select_single(None);
        settle(&ctx, &mut app);
        click_at(&ctx, &mut app, symbols.center());
        assert!(app.symbol_browser.is_some());
    }
    #[test]
    fn contextual_first_click_activates_default_and_new_family_replaces_one_slot() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        settle(&ctx, &mut app);
        for family in Family::DRAWING {
            click(&ctx, &mut app, true, family.icon());
            assert_eq!(app.contextual_family, Some(family));
            if let Some(first) = family.cad_default() {
                assert_eq!(app.cad.mode, first);
                assert_eq!(app.tool, Tool::Cad);
            } else {
                assert!(app.rail_action_active(family.variants()[0]));
            }
            assert!(!app.primary_selection_tool_active());
            let main = egui::containers::panel::PanelState::load(
                &ctx,
                egui::Id::new("sparkline-drawing-tools"),
            )
            .unwrap()
            .rect;
            let second = egui::containers::panel::PanelState::load(
                &ctx,
                egui::Id::new("sparkline-contextual-tools"),
            )
            .unwrap()
            .rect;
            assert_eq!(main.right(), second.left());
            let extra = if family == Family::Cad {
                ui_metrics::get(&ctx).button + ui_metrics::RAIL_ITEM_SPACING.y
            } else {
                0.
            };
            assert!((main.width() + extra - second.width()).abs() < 0.01);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }
    #[test]
    fn contextual_repeat_family_and_active_variant_preserve_in_progress_polyline() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        settle(&ctx, &mut app);
        click(&ctx, &mut app, true, "line");
        click(&ctx, &mut app, false, "polyline");
        for point in [Point::new(10., 20.), Point::new(35., 45.)] {
            app.drawing_event(DrawingEvent::Click {
                world: point,
                modifiers: DrawingModifiers::default(),
            });
        }
        let before = app.drawing_session.as_ref().unwrap().source_points();
        let document = app.doc.clone();
        click(&ctx, &mut app, true, "line");
        click(&ctx, &mut app, false, "polyline");
        assert_eq!(
            app.drawing_session.as_ref().unwrap().source_points(),
            before
        );
        assert_eq!(
            app.drawing_session.as_ref().unwrap().kind(),
            DrawingKind::Polyline
        );
        assert_eq!(app.doc, document);
        assert!(app.history.undo.is_empty());
        click(&ctx, &mut app, true, "arc");
        assert_eq!(
            app.drawing_session.as_ref().unwrap().source_point_count(),
            0
        );
        assert_eq!(app.doc, document);
    }
    #[test]
    fn contextual_content_groups_are_navigation_and_explicit_text_still_defers_creation() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        settle(&ctx, &mut app);
        for family in [Family::Text, Family::Image, Family::Text] {
            click(&ctx, &mut app, true, family.icon());
            assert_eq!(app.contextual_family, Some(family));
            assert!(
                app.content_placement.is_none()
                    && app.text_editor.is_none()
                    && app.image_editor.is_none()
            );
            assert_eq!(app.doc, before);
            assert!(!app.primary_selection_tool_active());
        }
        click(&ctx, &mut app, false, "text-edit");
        assert!(app.content_placement.is_none() && app.text_editor.is_none());
        click(&ctx, &mut app, false, "text");
        assert_eq!(
            app.content_placement,
            Some(super::super::content_placement::ContentPlacementKind::Text)
        );
        assert_eq!(app.contextual_family, Some(Family::Text));
        assert!(!app.dispatch_menu(&ctx, Action::Symbols));
        assert!(!app.dispatch_menu(&ctx, Action::Measurement));
        assert!(app.dispatch_menu(&ctx, Action::ImportImage));
        assert_eq!(
            app.content_placement,
            Some(super::super::content_placement::ContentPlacementKind::Image)
        );
        assert_eq!(app.contextual_family, Some(Family::Image));
        assert!(app.dispatch_menu(&ctx, Action::CreateText));
        assert_eq!(
            app.content_placement,
            Some(super::super::content_placement::ContentPlacementKind::Text)
        );
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx),
        );
        assert!(app.content_placement.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn contextual_shortcuts_and_node_mode_share_exclusive_secondary_context() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app.doc.add(
            "Fixture",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [30., 20.],
        );
        app.selected = Some(id);
        app.selection.insert(id);
        let before = app.doc.clone();
        app.activate_tool(Tool::Ellipse);
        assert_eq!(app.contextual_family, Some(Family::Ellipse));
        app.open_node_editor();
        assert!(app.node_editor.is_some());
        assert_eq!(app.contextual_family, None);
        settle(&ctx, &mut app);
        click(&ctx, &mut app, true, Family::Curve.icon());
        assert!(app.node_editor.is_none());
        assert!(app.rail_action_active(RailAction::Bezier));
        app.activate_tool(Tool::Select);
        assert!(app.primary_selection_tool_active());
        assert_eq!(app.contextual_family, None);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn contextual_rail_geometry_and_disabled_actions_match_locales_themes_sizes_and_dpi() {
        use crate::preferences::ToolbarIconSize;
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            for dark in [false, true] {
                for size in [
                    ToolbarIconSize::Small,
                    ToolbarIconSize::Medium,
                    ToolbarIconSize::Large,
                ] {
                    for scale in [1., 1.25, 2.] {
                        let ctx = egui::Context::default();
                        let mut app = Studio::initialize(&ctx, false, None);
                        app.preferences.display.toolbar_icon_size = size;
                        ui::apply_ui_preferences(&ctx, &app.preferences);
                        localization::set_locale(&ctx, locale);
                        ctx.set_pixels_per_point(scale);
                        ctx.set_visuals(if dark {
                            egui::Visuals::dark()
                        } else {
                            egui::Visuals::light()
                        });
                        let before = app.doc.clone();
                        app.open_contextual_family(Family::Text);
                        settle(&ctx, &mut app);
                        let rect = |icon| {
                            ctx.data_mut(|d| {
                                d.get_temp::<Rect>(egui::Id::new(("contextual-action", icon)))
                            })
                            .unwrap()
                        };
                        let a = rect("text");
                        let b = rect("text-edit");
                        assert_eq!(a.size(), b.size());
                        assert_eq!(a.height(), ui_metrics::get(&ctx).button);
                        assert!(
                            (b.top() - a.bottom() - ui_metrics::RAIL_ITEM_SPACING.y).abs() < 0.01
                        );
                        let main = position(&ctx, true, "rectangle");
                        assert!(
                            (main.x - a.center().x + ui_metrics::get(&ctx).rail_width).abs() < 0.01
                        );
                        click(&ctx, &mut app, false, "text-edit");
                        assert!(app.text_editor.is_none());
                        assert_eq!(app.doc, before);
                        assert!(app.history.undo.is_empty());
                    }
                }
            }
        }
    }
    #[test]
    fn contextual_pending_node_worker_rejects_navigation_without_losing_operation() {
        use super::super::node_editor::NodePointerPhase;
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app.doc.add(
            "Fixture",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [30., 20.],
        );
        app.selected = Some(id);
        app.selection.insert(id);
        app.open_node_editor();
        let before = app.doc.clone();
        app.node_pointer(
            Point::new(10., 10.),
            NodePointerPhase::Down,
            false,
            false,
            0.2,
        );
        app.node_pointer(
            Point::new(11.5, 12.5),
            NodePointerPhase::Move,
            false,
            false,
            0.2,
        );
        app.node_pointer(
            Point::new(11.5, 12.5),
            NodePointerPhase::Up,
            false,
            false,
            0.2,
        );
        assert!(app.node_editor.as_ref().unwrap().background_pending());
        app.open_contextual_family(Family::Text);
        assert!(app.node_editor.is_some());
        assert_eq!(app.contextual_family, None);
        assert_eq!(app.doc, before);
        app.finish_node_jobs();
        assert_ne!(app.doc, before);
        assert_eq!(app.history.undo.len(), 1);
        app.open_contextual_family(Family::Text);
        assert!(app.node_editor.is_none());
        assert_eq!(app.contextual_family, Some(Family::Text));
        assert_eq!(app.history.undo.len(), 1);
    }
    #[test]
    fn contextual_semantic_click_opens_group_once_without_pointer_history() {
        for family in Family::DRAWING
            .into_iter()
            .chain([Family::Text, Family::Image])
        {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut app = Studio::initialize(&ctx, false, None);
            let before = app.doc.clone();
            let output = ctx.run(egui::RawInput::default(), |ctx| app.tools(ctx));
            let target = output
                .platform_output
                .accesskit_update
                .unwrap()
                .nodes
                .into_iter()
                .find(|(_, node)| node.label() == Some(family.label(&ctx).as_str()))
                .unwrap()
                .0;
            frame(
                &ctx,
                &mut app,
                vec![egui::Event::AccessKitActionRequest(
                    egui::accesskit::ActionRequest {
                        action: egui::accesskit::Action::Click,
                        target,
                        data: None,
                    },
                )],
            );
            assert_eq!(app.contextual_family, Some(family));
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert!(app.content_placement.is_none());
        }
    }
    #[test]
    fn star_is_visible_in_existing_shapes_family_without_creating_artwork() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let before = app.doc.clone();
        settle(&ctx, &mut app);
        click(&ctx, &mut app, true, "rectangle");
        click(&ctx, &mut app, false, "star");
        assert!(matches!(
            app.tool,
            Tool::Drawing(DrawingKind::Star {
                tips: 5,
                inner_ratio: 0.5
            })
        ));
        assert_eq!(app.contextual_family, Some(Family::Rectangle));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn rail_tool_click_closes_panels_whose_footer_is_only_close() {
        fn open(panel: &str) -> (egui::Context, Studio) {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            let id = app.doc.add(
                "Fixture",
                crate::document::Geometry::Rectangle,
                [10., 10.],
                [30., 20.],
            );
            app.select_single(Some(id));
            settle(&ctx, &mut app);
            match panel {
                "snap" => {
                    click(&ctx, &mut app, true, "line");
                    click(&ctx, &mut app, false, "polyline");
                    app.begin_editor(EditorKind::Snap);
                    app.snap_panel_open = true;
                }
                "arrangement" => app.open_arrangement_panel(),
                _ => app.open_measure(),
            }
            settle(&ctx, &mut app);
            (ctx, app)
        }
        let closed = |app: &Studio| {
            !app.snap_panel_open && !app.arrangement_panel_open && app.measure_editor.is_none()
        };
        for panel in ["snap", "arrangement", "measure"] {
            let (ctx, mut app) = open(panel);
            assert!(!closed(&app), "{panel} did not open");
            let before = app.doc.clone();
            click(&ctx, &mut app, true, "rectangle");
            assert!(closed(&app), "{panel} stayed open");
            assert_eq!(app.tool, Tool::Rectangle);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
        // Snap options disarm the tool but leave its family lit: the family
        // and its variants must answer, closing the panel and arming a tool.
        for (primary, icon, kind) in [
            (true, "line", DrawingKind::Line),
            (false, "polyline", DrawingKind::Polyline),
        ] {
            let (ctx, mut app) = open("snap");
            assert_eq!(app.contextual_family, Some(Family::Line));
            assert_eq!(app.tool, Tool::Select);
            click(&ctx, &mut app, primary, icon);
            assert!(closed(&app));
            assert_eq!(app.tool, Tool::Drawing(kind));
            assert_eq!(app.contextual_family, Some(Family::Line));
        }
        // An armed tool is kept when its own button is pressed with the panel open.
        for primary in [true, false] {
            let (ctx, mut app) = open("snap");
            click(&ctx, &mut app, false, "polyline");
            app.drawing_event(DrawingEvent::Click {
                world: Point::new(10., 20.),
                modifiers: DrawingModifiers::default(),
            });
            let points = app.drawing_session.as_ref().unwrap().source_points();
            app.snap_panel_open = true;
            settle(&ctx, &mut app);
            click(
                &ctx,
                &mut app,
                primary,
                if primary { "line" } else { "polyline" },
            );
            assert!(closed(&app));
            assert_eq!(
                app.drawing_session.as_ref().unwrap().source_points(),
                points
            );
        }
    }
}
