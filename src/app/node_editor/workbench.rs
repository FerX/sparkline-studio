use super::*;
use kurbo::ParamCurve;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NodeAction {
    Select,
    Insert,
    Midpoint,
    Delete,
    Break,
    Corner,
    Smooth,
    Symmetric,
    Line,
    Curve,
    Trim,
    Extend,
    Angle,
}
#[derive(Clone, Copy)]
pub(super) enum NodeHit {
    Control(DragTarget),
    Segment(NodeId, f64),
}

pub(super) const ACTIONS: [(NodeAction, &str, &str); 13] = [
    (NodeAction::Select, "select", "node.workbench.select"),
    (NodeAction::Insert, "node-insert", "node.workbench.insert"),
    (
        NodeAction::Midpoint,
        "node-midpoint",
        "node.workbench.midpoint",
    ),
    (NodeAction::Delete, "delete", "node.workbench.delete"),
    (NodeAction::Break, "path-split", "node.workbench.break"),
    (NodeAction::Corner, "node-corner", "node.workbench.corner"),
    (NodeAction::Smooth, "node-smooth", "node.workbench.smooth"),
    (
        NodeAction::Symmetric,
        "node-symmetric",
        "node.workbench.symmetric",
    ),
    (NodeAction::Line, "line", "node.workbench.line"),
    (NodeAction::Curve, "bezier", "node.workbench.curve"),
    (NodeAction::Trim, "node-trim", "node.trim.tool"),
    (NodeAction::Extend, "node-extend", "node.extend.tool"),
    (NodeAction::Angle, "node-angle", "node.angle.tool"),
];

#[cfg(test)]
pub(super) fn pick(model: &NodeModel, point: Point, radius: f64) -> Option<NodeHit> {
    nearest_target(model, point, radius)
        .map(NodeHit::Control)
        .or_else(|| {
            model
                .nearest_segment(point, radius)
                .ok()
                .flatten()
                .map(|(id, t)| NodeHit::Segment(id, t))
        })
}
pub(super) fn pick_visible(
    model: &NodeModel,
    point: Point,
    radius: f64,
    selected: &BTreeSet<NodeId>,
    all: bool,
) -> Option<NodeHit> {
    nearest_target_matching(model, point, radius, |id| all || selected.contains(&id))
        .map(NodeHit::Control)
        .or_else(|| {
            model
                .nearest_segment(point, radius)
                .ok()
                .flatten()
                .map(|(id, t)| NodeHit::Segment(id, t))
        })
}
pub(super) fn remember(editor: &mut NodeEditor, before: NodeModel) {
    if before != editor.model {
        editor.hover = None;
        editor.picking = None;
        editor.trimming = None;
    }
}
pub(super) fn execute(editor: &mut NodeEditor, action: NodeAction, hit: Option<NodeHit>) {
    if editor.working() || editor.drag.is_some() || editor.marquee.is_some() {
        return;
    }
    let Some(hit) = hit else {
        return;
    };
    let before = editor.model.clone();
    let result = match (action, hit) {
        (NodeAction::Delete, NodeHit::Control(DragTarget::Anchor(id))) => {
            editor.model.delete_node(id)
        }
        (NodeAction::Delete, NodeHit::Segment(id, _)) => editor.model.delete_segment(id),
        (NodeAction::Insert, NodeHit::Segment(id, t)) => {
            editor.model.insert_on_segment(id, t).map(|_| ())
        }
        (NodeAction::Midpoint, NodeHit::Segment(id, _)) => {
            editor.model.insert_on_segment(id, 0.5).map(|_| ())
        }
        (NodeAction::Break, NodeHit::Control(DragTarget::Anchor(id))) => editor.model.split_at(id),
        (NodeAction::Corner, NodeHit::Control(DragTarget::Anchor(id))) => {
            editor.model.set_kind(id, NodeKind::Corner)
        }
        (NodeAction::Smooth, NodeHit::Control(DragTarget::Anchor(id))) => {
            editor.model.set_kind(id, NodeKind::Smooth)
        }
        (NodeAction::Symmetric, NodeHit::Control(DragTarget::Anchor(id))) => {
            editor.model.set_kind(id, NodeKind::Symmetric)
        }
        (NodeAction::Line, NodeHit::Segment(id, _)) => editor.model.set_segment_curve(id, false),
        (NodeAction::Curve | NodeAction::Smooth, NodeHit::Segment(id, _)) => {
            editor.model.set_segment_curve(id, true)
        }
        _ => Err(NodeError::InvalidParameter),
    };
    match result {
        Ok(()) => {
            if before != editor.model {
                editor.selected.clear();
            }
            editor.error = None;
            remember(editor, before);
        }
        Err(error) => {
            editor.model = before;
            editor.error = Some(node_error_text(error).into());
        }
    }
}
impl Studio {
    pub(in crate::app) fn node_escape_shortcut(&mut self, ctx: &egui::Context) -> bool {
        let pressed = ctx.input_mut(|i| {
            let Some(index) = i.events.iter().position(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key: Key::Escape,
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            }) else {
                return false;
            };
            i.events.remove(index);
            true
        });
        if !pressed {
            return false;
        }
        if !self.close_node_passive_popup(ctx) {
            self.node_workbench_escape();
        }
        true
    }
    pub(in crate::app) fn node_workbench_escape(&mut self) {
        if self.cancel_node_drag() {
            return;
        }
        if let Some(editor) = self.node_editor.as_mut() {
            if editor.action == NodeAction::Select {
                self.node_editor = None;
                self.notice = self.notice_text("node.notice.finished");
            } else {
                editor.action = NodeAction::Select;
                editor.hover = None;
            }
            self.tool = Tool::Select;
        }
    }
    pub(in crate::app) fn node_workbench_rail(&mut self, ctx: &egui::Context) {
        self.node_trim_update(ctx);
        self.node_arrangement_update(ctx);
        self.node_rounding_update(ctx);
        self.node_reducing_update(ctx);
        let Some(editor) = self.node_editor.as_mut() else {
            return;
        };
        let mut precision_request = None;
        let mut topology_request = None;
        let mut bulk_request = None;
        let mut joining_request = None;
        egui::SidePanel::left("node-workbench-actions")
            .resizable(false)
            .exact_width(super::super::ui_metrics::get(ctx).rail_width)
            .frame(
                egui::Frame::new()
                    .fill(super::super::ui::panel_fill(ctx))
                    .inner_margin(super::super::ui_metrics::RAIL_MARGIN),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("node-workbench-scroll")
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = super::super::ui_metrics::RAIL_ITEM_SPACING;
                        ui.add_enabled_ui(!editor.working(), |ui| {
                            for (action, icon, key) in ACTIONS {
                                if super::super::icons::button(
                                    ui,
                                    icon,
                                    &super::super::localization::text(ctx, key),
                                    true,
                                    editor.action == action,
                                    super::super::ui::TOOL_BLUE,
                                    Vec2::splat(super::super::ui_metrics::get(ctx).button),
                                )
                                .clicked()
                                {
                                    if editor.action != action {
                                        editor.trimming = None;
                                        editor.extend_target = None;
                                    }
                                    editor.action = action;
                                    if action == NodeAction::Trim {
                                        self.notice =
                                            super::super::localization::text(ctx, "node.trim.hint");
                                    }
                                    if action == NodeAction::Extend {
                                        self.notice = super::super::localization::text(
                                            ctx,
                                            "node.extend.endpoint_hint",
                                        );
                                    }
                                    if action == NodeAction::Angle {
                                        self.notice = super::super::localization::text(
                                            ctx,
                                            "node.angle.hint",
                                        );
                                    }
                                    self.tool = Tool::Select;
                                }
                            }
                        });
                        precision_request = precision::button(editor, ui, ctx);
                        ui.add_enabled_ui(precision_request.is_none(), |ui| {
                            rounding::button(editor, ui, ctx)
                        });
                        if let Some(job) = &editor.arrangement_job {
                            ui.spinner().on_hover_text(super::super::localization::text(
                                ctx,
                                job.working_key(),
                            ));
                        }
                        ui.add_enabled_ui(!editor.working() && precision_request.is_none(), |ui| {
                            ui.separator();
                            let popup = selection_popup::id();
                            let response = super::super::icons::button(
                                ui,
                                "select-all",
                                &super::super::localization::text(ctx, "node.bulk.menu"),
                                true,
                                ui.memory(|m| m.is_popup_open(popup)),
                                super::super::ui::TOOL_BLUE,
                                Vec2::splat(super::super::ui_metrics::get(ctx).button),
                            );
                            let corner = response.rect.right_bottom() - Vec2::splat(3.);
                            ui.painter().add(egui::Shape::convex_polygon(
                                vec![
                                    corner - Vec2::new(5., 0.),
                                    corner - Vec2::new(0., 5.),
                                    corner,
                                ],
                                if ui.is_enabled() {
                                    super::super::ui::TOOL_BLUE
                                } else {
                                    ui.visuals().weak_text_color()
                                },
                                Stroke::NONE,
                            ));
                            if response.clicked() {
                                ui.memory_mut(|m| m.toggle_popup(popup));
                            }
                            if let Some(requests) = selection_popup::show(editor, ui, &response) {
                                topology_request = requests.topology;
                                bulk_request = requests.bulk;
                            }
                            for closing in [false, true] {
                                if let Some(operation) =
                                    joining::button(editor, &self.doc, ui, ctx, closing)
                                {
                                    joining_request = Some(operation);
                                }
                            }
                            ui.separator();
                            if super::super::icons::button(
                                ui,
                                "layer-show",
                                &super::super::localization::text(
                                    ctx,
                                    if editor.show_all_handles {
                                        "node.handles.all"
                                    } else {
                                        "node.handles.selected"
                                    },
                                ),
                                editor.drag.is_none() && editor.marquee.is_none(),
                                !editor.show_all_handles,
                                super::super::ui::TOOL_BLUE,
                                Vec2::splat(super::super::ui_metrics::get(ctx).button),
                            )
                            .clicked()
                            {
                                visibility::toggle(editor);
                            }
                        });
                        if let Some(error) = &editor.error {
                            ui.label("!").on_hover_text(error);
                        }
                    });
            });
        if let Some(request) = bulk_request {
            bulk::start(self, request);
        }
        if let Some(operation) = precision_request {
            let started = match operation {
                precision::Request::Precision(operation) => {
                    arrangement::job::start_precision(self, operation)
                }
                precision::Request::Handles(operation) => {
                    arrangement::job::start_handles(self, operation)
                }
            };
            if let Err(key) = started {
                self.notice = self.notice_text(key);
            }
        }
        if let Some(operation) = joining_request {
            if let Err(key) = arrangement::job::start_joining(self, operation) {
                self.notice = self.notice_text(key);
            }
        }
        if let Some(operation) = topology_request {
            if let Err(key) = arrangement::job::start_topology(self, operation) {
                self.notice = self.notice_text(key);
            }
        }
        self.node_workbench_sync();
    }
    pub(in crate::app) fn node_workbench_frame(
        &mut self,
        ctx: &egui::Context,
        rect: Rect,
        response: &egui::Response,
    ) {
        self.refresh_node_drag_modifiers(ctx);
        let Some(editor) = self.node_editor.as_ref() else {
            return;
        };
        let eligible = editor.source_revision == self.revision
            && response.hovered()
            && ctx.input(|i| i.focused)
            && ctx
                .memory(|m| m.focused())
                .is_none_or(|id| egui::text_edit::TextEditState::load(ctx, id).is_none())
            && !self.menu_modal_open()
            && !ctx.memory(|m| m.any_popup_open())
            && !ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Ime(_))))
            && self.pending.is_none()
            && !self.chat_owns_project_input();
        let probe = ctx
            .pointer_hover_pos()
            .map(|p| self.world(p, rect))
            .map(|p| Point::new(p[0], p[1]));
        if self.node_pick_frame(ctx, probe, 8. / self.zoom as f64, eligible) {
            return;
        }
        let Some(editor) = self.node_editor.as_ref() else {
            return;
        };
        if editor.working() || editor.drag.is_some() || editor.marquee.is_some() {
            return;
        }
        let picked = if eligible {
            ctx.pointer_hover_pos()
                .map(|p| self.world(p, rect))
                .and_then(|p| editor.pick(Point::new(p[0], p[1]), 8. / self.zoom as f64))
        } else {
            None
        };
        let editor = self.node_editor.as_mut().expect("active editor");
        if let Some((owner, _)) = picked {
            editor.activate(owner);
        }
        let hit = picked.map(|(_, hit)| hit);
        editor.hover = hit;
        if !eligible {
            editor.trimming = None;
            self.clear_node_repair_notice();
            return;
        }
        let mut bulk_request = None;
        let events = ctx.input(|i| i.events.clone());
        for event in events {
            let egui::Event::Key {
                key,
                pressed: true,
                repeat: false,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            let selection_action = if modifiers.command && !modifiers.alt {
                match key {
                    Key::A => Some(if modifiers.shift {
                        selection::Selection::Clear
                    } else {
                        selection::Selection::All
                    }),
                    Key::I if !modifiers.shift => Some(selection::Selection::Invert),
                    Key::L if !modifiers.shift => Some(selection::Selection::Contours),
                    _ => None,
                }
            } else if key == Key::Tab && !modifiers.ctrl && !modifiers.alt && !modifiers.command {
                Some(selection::Selection::Next(modifiers.shift))
            } else {
                None
            };
            if let Some(action) = selection_action {
                selection::apply(editor, action);
                break;
            }
            if modifiers.any() {
                continue;
            }
            if key == Key::A {
                editor.action = NodeAction::Angle;
                editor.trimming = None;
                editor.extend_target = None;
                self.notice = super::super::localization::text(ctx, "node.angle.hint");
                break;
            }
            if key == Key::E {
                editor.action = NodeAction::Extend;
                editor.trimming = None;
                editor.extend_target = None;
                self.notice = super::super::localization::text(ctx, "node.extend.endpoint_hint");
                break;
            }
            if key == Key::T {
                editor.action = NodeAction::Trim;
                editor.extend_target = None;
                editor.trimming = None;
                self.notice = super::super::localization::text(ctx, "node.trim.hint");
                break;
            }
            if key == Key::R {
                editor.trimming = None;
                editor.extend_target = None;
                rounding::begin(editor);
                ctx.request_repaint();
                break;
            }
            let action = match key {
                Key::D => Some(NodeAction::Delete),
                Key::I => Some(NodeAction::Insert),
                Key::M => Some(NodeAction::Midpoint),
                Key::B => Some(NodeAction::Break),
                Key::C => Some(NodeAction::Corner),
                Key::S => Some(NodeAction::Smooth),
                Key::L => Some(NodeAction::Line),
                _ => None,
            };
            if let Some(action) = action {
                editor.trimming = None;
                editor.extend_target = None;
                execute(editor, action, hit);
                break;
            }
            if matches!(key, Key::Delete | Key::Backspace) {
                if bulk::admitted(editor) {
                    editor.trimming = None;
                    editor.extend_target = None;
                    bulk_request = Some(bulk::Request::Edit(
                        crate::commands::node_editing::bulk::Operation::Delete,
                    ));
                }
                break;
            }
        }
        if editor.action == NodeAction::Delete {
            let request = picked.and_then(|(owner, hit)| {
                let target = match hit {
                    NodeHit::Control(DragTarget::Anchor(id)) => deleting::Target::Anchor(id),
                    NodeHit::Segment(id, _) => deleting::Target::Segment(id),
                    _ => return None,
                };
                Some(trimming::Request::Delete { owner, target })
            });
            self.node_repair_hover(request);
        } else if editor.action == NodeAction::Extend {
            let point = ctx
                .pointer_hover_pos()
                .map(|p| self.world(p, rect))
                .map(|p| Point::new(p[0], p[1]));
            self.node_extend_hover(point, 8. / self.zoom as f64);
        } else if editor.action == NodeAction::Angle {
            let pick = picked.and_then(|(owner, hit)| match hit {
                NodeHit::Segment(segment, _) => Some(trimming::Request::Angle(
                    crate::commands::node_editing::angle::Pick { owner, segment },
                )),
                _ => None,
            });
            self.node_repair_hover(pick);
        } else if editor.action == NodeAction::Trim {
            let pick = picked.and_then(|(owner, hit)| match hit {
                NodeHit::Segment(segment, t) => {
                    Some(crate::commands::node_editing::trimming::Pick { owner, segment, t })
                }
                _ => None,
            });
            self.node_trim_hover(pick);
        } else {
            editor.trimming = None;
        }
        if let Some(request) = bulk_request {
            bulk::start(self, request);
        } else {
            self.node_workbench_sync();
        }
    }
    pub(in crate::app) fn paint_node_workbench_hover(&self, painter: &egui::Painter, rect: Rect) {
        let Some(editor) = self.node_editor.as_ref() else {
            return;
        };
        if matches!(editor.action, NodeAction::Trim | NodeAction::Angle) {
            return;
        }
        match editor.hover {
            Some(NodeHit::Control(target)) => {
                if let Some(p) = target.point(&editor.model) {
                    painter.circle_stroke(
                        self.screen([p.x, p.y], rect),
                        7.,
                        Stroke::new(2., ORANGE),
                    );
                }
            }
            Some(NodeHit::Segment(id, _)) => {
                if editor
                    .trimming
                    .as_ref()
                    .is_some_and(|state| state.covers_segment(editor, self.revision, id))
                {
                    return;
                }
                if let Ok(segment) = editor.model.segment(id) {
                    let points = (0..=48)
                        .map(|n| {
                            let p = segment.eval(n as f64 / 48.);
                            self.screen([p.x, p.y], rect)
                        })
                        .collect();
                    painter.add(egui::Shape::line(points, Stroke::new(3., ORANGE)));
                }
            }
            None => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn editor() -> NodeEditor {
        let mut p = kurbo::BezPath::new();
        p.move_to((0., 0.));
        p.line_to((20., 0.));
        p.line_to((20., 20.));
        p.line_to((0., 20.));
        p.close_path();
        NodeEditor {
            object_id: 1,
            history_owners: BTreeSet::from([1]),
            peers: Vec::new(),
            model: NodeModel::from_path(&p).unwrap(),
            committed: NodeModel::from_path(&p).unwrap(),
            selected: BTreeSet::new(),
            drag: None,
            marquee: None,
            source_revision: 0,
            error: None,
            action: NodeAction::Select,
            show_all_handles: true,
            hover: None,
            picking: None,
            picking_notice: None,
            repair_notice: None,
            rounding: None,
            reducing: None,
            publication_notice: None,
            crossing_marks: Vec::new(),
            rounding_radius: 2.,
            precision: None,
            trimming: None,
            extend_target: None,
            extend_waiting_for_boundary: false,
            arrangement_reference: None,
            arrangement_job: None,
        }
    }
    #[test]
    fn hovered_delete_distinguishes_node_segment_and_empty_space() {
        let mut e = editor();
        let initial = e.model.clone();
        execute(
            &mut e,
            NodeAction::Delete,
            pick(&initial, Point::new(10., 0.), 1.),
        );
        assert!(!e.model.subpaths()[0].closed);
        assert_eq!(e.model.subpaths()[0].nodes.len(), 4);
        e.model = initial.clone();
        assert_eq!(e.model, initial);
        execute(&mut e, NodeAction::Delete, pick(&initial, Point::ZERO, 1.));
        assert!(e.model.subpaths()[0].closed);
        assert_eq!(e.model.subpaths()[0].nodes.len(), 3);
        let current = e.model.clone();
        execute(&mut e, NodeAction::Delete, None);
        assert_eq!(e.model, current);
    }
    #[test]
    fn handle_is_not_an_implicit_anchor_delete_and_drag_cannot_trigger_action() {
        let mut e = editor();
        let id = NodeId {
            subpath: 0,
            index: 0,
        };
        let before = e.model.clone();
        execute(
            &mut e,
            NodeAction::Delete,
            Some(NodeHit::Control(DragTarget::Handle(
                id,
                HandleSide::Outgoing,
            ))),
        );
        assert_eq!(e.model, before);
        e.drag = Some(NodeDrag {
            target: DragTarget::Anchor(id),
            start: Point::ZERO,
            before: before.clone(),
            peers_before: Vec::new(),
            probe: Point::ZERO,
            shift: false,
            snap_override: false,
            selection_before: None,
            moved: false,
        });
        execute(
            &mut e,
            NodeAction::Delete,
            Some(NodeHit::Control(DragTarget::Anchor(id))),
        );
        assert_eq!(e.model, before);
    }
}

#[cfg(test)]
mod keyboard_tests {
    use super::*;
    #[test]
    fn keyboard_delete_matches_selected_menu_request_and_preserves_exact_history() {
        use crate::app::node_editor::arrangement::tests::{fixture, selected, wait};
        let mut app = fixture();
        selected(&mut app, &[(0, 0), (1, 0)]);
        let before = app.doc.clone();
        let ctx = egui::Context::default();
        let pointer = Pos2::new(400., 400.);
        frame(&mut app, &ctx, None, pointer, true);
        frame(
            &mut app,
            &ctx,
            Some((Key::Delete, egui::Modifiers::NONE, false)),
            pointer,
            true,
        );
        assert_eq!(app.history.undo.len(), 1);
        let after = app.doc.clone();
        assert_ne!(after, before);
        let notice = app.notice.clone();
        frame(
            &mut app,
            &ctx,
            Some((Key::Backspace, egui::Modifiers::NONE, false)),
            pointer,
            true,
        );
        assert_eq!(app.doc, after);
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.notice, notice);
        app.node_workbench_history(false);
        assert_eq!(app.doc, before);
        selected(&mut app, &[(0, 0), (1, 0)]);
        bulk::start(
            &mut app,
            bulk::Request::Edit(crate::commands::node_editing::bulk::Operation::Delete),
        );
        wait(&mut app);
        assert_eq!(app.doc, after);
    }
    fn frame(
        app: &mut Studio,
        ctx: &egui::Context,
        key: Option<(Key, egui::Modifiers, bool)>,
        pointer: Pos2,
        focus: bool,
    ) {
        let mut events = vec![egui::Event::PointerMoved(pointer)];
        if let Some((key, modifiers, repeat)) = key {
            // egui derives repetition from held keys rather than trusting the raw flag.
            events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: false,
                repeat: false,
                modifiers,
            });
            if repeat {
                events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::CTRL,
                });
            }
            events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat,
                modifiers,
            });
        }
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 800.))),
                events,
                focused: focus,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 800.));
                    let response = ui.interact(
                        rect,
                        ui.id().with("node-test-canvas"),
                        egui::Sense::click_and_drag(),
                    );
                    app.node_workbench_frame(ctx, rect, &response);
                });
            },
        );
        app.finish_node_jobs();
    }
    #[test]
    fn extend_shortcut_arms_without_mutation_and_yields_to_focus_and_modifiers() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.selected = Some(id);
        app.open_node_editor();
        let before = app.doc.clone();
        let pointer = Pos2::new(200., 200.);
        frame(&mut app, &ctx, None, pointer, true);
        frame(
            &mut app,
            &ctx,
            Some((Key::E, egui::Modifiers::CTRL, false)),
            pointer,
            true,
        );
        assert_eq!(app.node_editor.as_ref().unwrap().action, NodeAction::Select);
        frame(
            &mut app,
            &ctx,
            Some((Key::E, egui::Modifiers::NONE, false)),
            pointer,
            false,
        );
        assert_eq!(app.node_editor.as_ref().unwrap().action, NodeAction::Select);
        frame(
            &mut app,
            &ctx,
            Some((Key::E, egui::Modifiers::NONE, false)),
            pointer,
            true,
        );
        assert_eq!(app.node_editor.as_ref().unwrap().action, NodeAction::Extend);
        assert!(app.node_editor.as_ref().unwrap().extend_target.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn angle_shortcut_is_canvas_owned_while_command_a_still_selects_nodes() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let owner = app
            .doc
            .add("Source", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.select_single(Some(owner));
        app.open_node_editor();
        let before = app.doc.clone();
        let p = Pos2::new(200., 200.);
        frame(&mut app, &ctx, None, p, true);
        frame(
            &mut app,
            &ctx,
            Some((Key::A, egui::Modifiers::COMMAND, false)),
            p,
            true,
        );
        assert_eq!(app.node_editor.as_ref().unwrap().action, NodeAction::Select);
        assert_eq!(app.node_editor.as_ref().unwrap().selected.len(), 4);
        frame(
            &mut app,
            &ctx,
            Some((Key::A, egui::Modifiers::NONE, false)),
            p,
            false,
        );
        assert_eq!(app.node_editor.as_ref().unwrap().action, NodeAction::Select);
        frame(
            &mut app,
            &ctx,
            Some((Key::A, egui::Modifiers::NONE, false)),
            p,
            true,
        );
        assert_eq!(app.node_editor.as_ref().unwrap().action, NodeAction::Angle);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn selection_shortcuts_use_canvas_focus_and_preserve_history() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.selected = Some(id);
        app.open_node_editor();
        let before = app.doc.clone();
        let pointer = Pos2::new(200., 200.);
        frame(&mut app, &ctx, None, pointer, true);
        frame(
            &mut app,
            &ctx,
            Some((Key::A, egui::Modifiers::COMMAND, false)),
            pointer,
            true,
        );
        assert_eq!(app.node_editor.as_ref().unwrap().selected.len(), 4);
        frame(
            &mut app,
            &ctx,
            Some((Key::I, egui::Modifiers::COMMAND, false)),
            pointer,
            false,
        );
        assert_eq!(app.node_editor.as_ref().unwrap().selected.len(), 4);
        frame(
            &mut app,
            &ctx,
            Some((Key::I, egui::Modifiers::COMMAND, false)),
            pointer,
            true,
        );
        assert!(app.node_editor.as_ref().unwrap().selected.is_empty());
        frame(
            &mut app,
            &ctx,
            Some((Key::Tab, egui::Modifiers::NONE, false)),
            pointer,
            true,
        );
        assert_eq!(app.node_editor.as_ref().unwrap().selected.len(), 1);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn contextual_keys_are_blocked_by_repeat_modifiers_modal_and_focus() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Test", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.select_single(Some(id));
        app.open_node_editor();
        app.zoom = 10.;
        app.offset = Vec2::ZERO;
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 800.));
        let segment = app
            .node_editor
            .as_ref()
            .unwrap()
            .model
            .segment(NodeId {
                subpath: 0,
                index: 0,
            })
            .unwrap();
        let p = segment.eval(0.5);
        let pointer = app.screen([p.x, p.y], rect);
        let initial = app.node_editor.as_ref().unwrap().model.clone();
        let doc = app.doc.clone();
        frame(&mut app, &ctx, None, pointer, true);
        for (mods, repeat, focus) in [
            (egui::Modifiers::NONE, true, true),
            (egui::Modifiers::CTRL, false, true),
            (egui::Modifiers::NONE, false, false),
        ] {
            frame(&mut app, &ctx, Some((Key::D, mods, repeat)), pointer, focus);
            assert_eq!(
                app.node_editor.as_ref().unwrap().model,
                initial,
                "mods={mods:?} repeat={repeat} focus={focus}"
            );
        }
        app.feedback.open = true;
        frame(
            &mut app,
            &ctx,
            Some((Key::D, egui::Modifiers::NONE, false)),
            pointer,
            true,
        );
        assert_eq!(app.node_editor.as_ref().unwrap().model, initial);
        app.feedback.open = false;
        frame(
            &mut app,
            &ctx,
            Some((Key::D, egui::Modifiers::NONE, false)),
            pointer,
            true,
        );
        assert_ne!(app.node_editor.as_ref().unwrap().model, initial);
        assert_ne!(app.doc, doc);
        assert_eq!(app.history.undo.len(), 1);
    }
}

#[cfg(test)]
mod conversion_tests {
    use super::*;
    #[test]
    fn entering_and_leaving_node_mode_without_edit_preserves_source() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Primitive", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.select_single(Some(id));
        let before = app.doc.clone();
        app.open_node_editor();
        assert!(app.node_editor.is_some());
        assert_eq!(app.doc, before);
        app.node_editor = None;
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    #[test]
    fn model_actions_adopt_through_shared_command_and_undo_restores_source() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Primitive", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.select_single(Some(id));
        let before = app.doc.clone();
        app.open_node_editor();
        let editor = app.node_editor.as_mut().unwrap();
        let node = NodeId {
            subpath: 0,
            index: 0,
        };
        let hit = Some(NodeHit::Segment(node, 0.4));
        execute(editor, NodeAction::Insert, hit);
        editor.model = editor.committed.clone();
        execute(editor, NodeAction::Midpoint, hit);
        editor.model = editor.committed.clone();
        execute(editor, NodeAction::Curve, hit);
        for action in [
            NodeAction::Corner,
            NodeAction::Smooth,
            NodeAction::Symmetric,
        ] {
            execute(
                editor,
                action,
                Some(NodeHit::Control(DragTarget::Anchor(node))),
            );
        }
        execute(editor, NodeAction::Line, hit);
        execute(
            editor,
            NodeAction::Break,
            Some(NodeHit::Control(DragTarget::Anchor(node))),
        );
        assert!(editor.error.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        app.node_workbench_sync();
        app.finish_node_jobs();
        assert_eq!(app.history.undo.len(), 1);
        assert_ne!(app.doc, before);
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc, before);
    }
}

#[cfg(test)]
mod compact_session_tests {
    use super::*;
    #[test]
    fn node_mode_keeps_default_sidebar_without_bottom_bar() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Path", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.select_single(Some(id));
        app.open_node_editor();
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1366., 768.))),
                    ..Default::default()
                },
                |ctx| app.workspace(ctx),
            );
        }
        let canvas = app.view_zoom_rect.unwrap();
        let sidebar = ctx
            .data_mut(|data| data.get_temp::<Rect>(egui::Id::new("sidebar-content-test-rect")))
            .expect("default sidebar remains visible");
        assert!(
            canvas.right() <= sidebar.left() + 2.,
            "canvas must respect the normal sidebar"
        );
        assert!(sidebar.width() >= 200.);
        assert!(canvas.height() > 300.);
        assert!(app.node_editor.is_some());
        assert!(app.history.undo.is_empty());
    }
}

#[cfg(test)]
mod drag_snap_tests {
    use super::*;
    #[test]
    fn node_drag_uses_grid_and_temporary_override_without_changing_source() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Source", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.select_single(Some(id));
        app.open_node_editor();
        app.snap = true;
        app.doc.snapping.grid = true;
        let step = app.doc.snapping.base_grid_step_mm();
        let before = app.doc.clone();
        let anchor = app
            .node_editor
            .as_ref()
            .unwrap()
            .model
            .node(NodeId {
                subpath: 0,
                index: 0,
            })
            .unwrap()
            .anchor;
        app.node_pointer(anchor, NodePointerPhase::Down, false, false, 0.1);
        app.finish_node_jobs();
        let raw = Point::new(step * 3.2, step * 4.2);
        app.node_pointer(raw, NodePointerPhase::Move, false, false, 0.1);
        app.finish_node_jobs();
        let snapped = app
            .node_editor
            .as_ref()
            .unwrap()
            .model
            .node(NodeId {
                subpath: 0,
                index: 0,
            })
            .unwrap()
            .anchor;
        assert!((snapped.x / step - (snapped.x / step).round()).abs() < 1e-8);
        assert!((snapped.y / step - (snapped.y / step).round()).abs() < 1e-8);
        app.node_pointer(raw, NodePointerPhase::Up, false, true, 0.1);
        app.finish_node_jobs();
        assert_eq!(
            app.node_editor
                .as_ref()
                .unwrap()
                .model
                .node(NodeId {
                    subpath: 0,
                    index: 0
                })
                .unwrap()
                .anchor,
            raw
        );
        assert_ne!(app.doc, before);
        assert_eq!(app.history.undo.len(), 1);
    }
}

#[cfg(test)]
mod preparation_tests {
    use super::*;
    #[test]
    fn open_draft_refuses_new_preparation_and_late_machine_continuation() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Draft", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.select_single(Some(id));
        app.open_node_editor();
        let doc = app.doc.clone();
        for action in [
            crate::app::daily_processing::PreparationAction::Preview,
            crate::app::daily_processing::PreparationAction::Start,
            crate::app::daily_processing::PreparationAction::Frame,
        ] {
            app.prepare_daily_action(&ctx, action);
            assert!(app.job.is_none());
            assert!(app.daily.action.is_none());
            app.continue_daily_action(&ctx, action);
            assert!(!app.preview_open);
            assert_eq!(app.doc, doc);
            assert!(app.node_editor.is_some());
        }
        assert!(app.history.undo.is_empty());
        assert!(!app.notice.is_empty());
    }
}

#[cfg(test)]
mod immediate_tests {
    use super::*;
    fn app() -> Studio {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Primitive", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.select_single(Some(id));
        app.open_node_editor();
        app
    }
    fn edit(app: &mut Studio, action: NodeAction) {
        execute(
            app.node_editor.as_mut().unwrap(),
            action,
            Some(NodeHit::Segment(
                NodeId {
                    subpath: 0,
                    index: 0,
                },
                0.4,
            )),
        );
        app.node_workbench_sync();
        app.finish_node_jobs();
    }
    #[test]
    fn completed_operations_are_immediate_undoable_and_exit_keeps_them() {
        let mut app = app();
        let source = app.doc.clone();
        app.node_workbench_sync();
        app.finish_node_jobs();
        assert_eq!(app.doc, source);
        assert!(app.history.undo.is_empty());
        edit(&mut app, NodeAction::Insert);
        let inserted = app.doc.clone();
        assert_ne!(inserted, source);
        assert_eq!(app.history.undo.len(), 1);
        edit(&mut app, NodeAction::Curve);
        let curved = app.doc.clone();
        assert_ne!(curved, inserted);
        assert_eq!(app.history.undo.len(), 2);
        app.node_workbench_history(false);
        assert_eq!(app.doc, inserted);
        app.node_workbench_history(false);
        assert_eq!(app.doc, source);
        app.node_workbench_history(true);
        assert_eq!(app.doc, inserted);
        edit(&mut app, NodeAction::Delete);
        assert!(app.history.redo.is_empty());
        let completed = app.doc.clone();
        app.node_workbench_escape();
        assert!(app.node_editor.is_none());
        assert_eq!(app.doc, completed);
        app.open_node_editor();
        app.activate_tool(Tool::Select);
        assert!(app.node_editor.is_none());
        assert_eq!(app.doc, completed);
    }
    #[test]
    fn escape_cancels_only_unfinished_drag_after_prior_operation() {
        let mut app = app();
        edit(&mut app, NodeAction::Insert);
        let completed = app.doc.clone();
        let steps = app.history.undo.len();
        app.node_pointer(Point::ZERO, NodePointerPhase::Down, false, false, 0.1);
        app.finish_node_jobs();
        app.node_pointer(
            Point::new(-4., -2.),
            NodePointerPhase::Move,
            false,
            false,
            0.1,
        );
        app.finish_node_jobs();
        assert_eq!(app.doc, completed);
        app.node_workbench_escape();
        let editor = app.node_editor.as_ref().unwrap();
        assert_eq!(editor.model, editor.committed);
        assert!(editor.drag.is_none());
        assert_eq!(app.doc, completed);
        assert_eq!(app.history.undo.len(), steps);
        app.node_pointer(
            Point::new(-4., -2.),
            NodePointerPhase::Up,
            false,
            false,
            0.1,
        );
        app.finish_node_jobs();
        assert_eq!(app.doc, completed);
        assert_eq!(app.history.undo.len(), steps);
    }
}

#[cfg(test)]
mod snap_management_tests {
    use super::*;
    #[test]
    fn snap_settings_preserve_node_mode_and_snap_to_other_source_geometry() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Edit", Geometry::Rectangle, [0., 0.], [20., 20.]);
        app.doc
            .add("Reference", Geometry::Rectangle, [50., 50.], [20., 20.]);
        app.select_single(Some(id));
        app.open_node_editor();
        let original = app.node_editor.as_ref().unwrap().model.clone();
        let mut settings = app.doc.snapping.clone();
        settings.enabled = true;
        settings.endpoint = true;
        settings.grid = false;
        assert!(app.change_view_preference(
            &ctx,
            super::super::super::view_preferences::ViewPreference::SnapSettings(settings)
        ));
        assert_eq!(app.node_editor.as_ref().unwrap().model, original);
        assert_eq!(
            app.node_editor.as_ref().unwrap().source_revision,
            app.revision
        );
        app.node_pointer(Point::ZERO, NodePointerPhase::Down, false, false, 0.1);
        app.finish_node_jobs();
        app.node_pointer(
            Point::new(49., 49.),
            NodePointerPhase::Up,
            false,
            false,
            0.1,
        );
        app.finish_node_jobs();
        assert_eq!(
            app.node_editor
                .as_ref()
                .unwrap()
                .model
                .node(NodeId {
                    subpath: 0,
                    index: 0
                })
                .unwrap()
                .anchor,
            Point::new(50., 50.)
        );
        // A settings transaction must not bless an unrelated stale node snapshot.
        app.changed();
        assert!(app.change_view_preference(
            &ctx,
            super::super::super::view_preferences::ViewPreference::Snap(false)
        ));
        app.node_workbench_sync();
        app.finish_node_jobs();
        assert!(app.node_editor.is_none());
    }
}

#[cfg(test)]
mod rail_geometry_tests {
    use super::*;
    #[test]
    fn node_and_main_rails_share_row_height_pitch_and_top_alignment_without_duplicate_history() {
        use crate::preferences::ToolbarIconSize;
        for size in [
            ToolbarIconSize::Small,
            ToolbarIconSize::Medium,
            ToolbarIconSize::Large,
        ] {
            for scale in [1., 1.25, 2.] {
                let ctx = egui::Context::default();
                let mut app = super::super::arrangement::tests::fixture();
                super::super::super::ui_metrics::install(&ctx, size);
                ctx.set_pixels_per_point(scale);
                let before = app.doc.clone();
                for _ in 0..2 {
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(
                                Pos2::ZERO,
                                Vec2::new(1200., 1200.),
                            )),
                            ..Default::default()
                        },
                        |ctx| {
                            app.tools(ctx);
                            egui::CentralPanel::default().show(ctx, |_| {});
                        },
                    );
                }
                let rect = |key: &str| {
                    ctx.data_mut(|d| {
                        d.get_temp::<(Rect, Rect)>(egui::Id::new(("toolbar-icon-rect", key)))
                    })
                    .unwrap()
                    .0
                };
                let main_second = rect("edit");
                let main_third = rect("trim");
                let node_second = rect("node-insert");
                let node_third = rect("node-midpoint");
                let node_trim = rect("node-trim");
                assert_eq!(node_trim.size(), node_second.size());
                assert!((node_trim.left() - node_second.left()).abs() < 0.01);
                assert!(main_third.left() < node_trim.left());
                assert_eq!(main_second.size(), node_second.size());
                assert_eq!(main_second.size(), main_third.size());
                assert!(
                    (main_second.top() - node_second.top()).abs() < 0.01,
                    "{size:?}/{scale}: main={main_second:?}, nodes={node_second:?}"
                );
                assert!(
                    (main_third.top() - main_second.top() - (node_third.top() - node_second.top()))
                        .abs()
                        < 0.01
                );
                assert!(ctx
                    .data_mut(|d| d
                        .get_temp::<(Rect, Rect)>(egui::Id::new(("toolbar-icon-rect", "undo"))))
                    .is_none());
                assert!(ctx
                    .data_mut(|d| d
                        .get_temp::<(Rect, Rect)>(egui::Id::new(("toolbar-icon-rect", "redo"))))
                    .is_none());
                assert_eq!(app.doc, before);
                assert!(app.history.undo.is_empty());
            }
        }
    }
}
