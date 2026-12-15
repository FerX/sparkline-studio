//! Precise artwork movement: transient points/vector, one shared command on apply.
use super::localization::text;
use super::*;
use crate::commands::ArtworkCommand;
use crate::document::ArtworkLocation;
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
enum MoveMode {
    Points,
    Delta,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PickPhase {
    Start,
    End,
}
pub(super) struct MoveEditor {
    revision: u64,
    location: ArtworkLocation,
    ids: Vec<u64>,
    selected: Arc<HashSet<u64>>,
    default_start: [f64; 2],
    mode: MoveMode,
    phase: PickPhase,
    start: Option<[f64; 2]>,
    end: Option<[f64; 2]>,
    delta: [f64; 2],
    copy: bool,
    repeat: bool,
    error: Option<String>,
}
pub(super) struct MovePreview {
    pub selected: Arc<HashSet<u64>>,
    pub delta: [f64; 2],
    pub copy: bool,
}
impl MoveEditor {
    fn displacement(&self) -> Option<[f64; 2]> {
        let value = match self.mode {
            MoveMode::Delta => self.delta,
            MoveMode::Points => {
                let (start, end) = (self.start?, self.end?);
                [end[0] - start[0], end[1] - start[1]]
            }
        };
        value.iter().all(|value| value.is_finite()).then_some(value)
    }
    fn can_apply(&self) -> bool {
        self.displacement()
            .is_some_and(|d| self.copy || d != [0., 0.])
    }
}
impl Studio {
    pub(super) fn open_precise_move(&mut self, ctx: &egui::Context) -> bool {
        self.finish_edit();
        self.cancel_drag();
        self.snap_feedback = None;
        let Some(selection) = self.numeric_selection() else {
            self.notice = text(ctx, "move.select");
            return false;
        };
        self.begin_editor(EditorKind::Move);
        self.set_tool(Tool::Select);
        self.move_editor = Some(MoveEditor {
            revision: self.revision,
            location: selection.location,
            selected: Arc::new(selection.ids.iter().copied().collect()),
            ids: selection.ids.to_vec(),
            default_start: super::numeric_transforms::reference_point(
                selection.bounds,
                self.selection_reference,
            ),
            mode: MoveMode::Points,
            phase: PickPhase::Start,
            start: None,
            end: None,
            delta: [0., 0.],
            copy: false,
            repeat: false,
            error: None,
        });
        self.notice = text(ctx, "move.pick_start");
        true
    }
    pub(super) fn cancel_precise_move(&mut self) {
        if self.move_editor.take().is_some() {
            self.snap_feedback = None;
            self.notice = super::localization::text_for(
                super::localization::locale_for_preference(self.preferences.display.language),
                "move.cancelled",
            );
        }
    }
    fn move_binding_current(&self, editor: &MoveEditor) -> bool {
        let mut selected = self.selection.clone();
        selected.extend(self.selected);
        editor.revision == self.revision
            && editor.location == self.editing_location()
            && self.tool == Tool::Select
            && selected.len() == editor.ids.len()
            && editor.ids.iter().all(|id| selected.contains(id))
    }
    fn settle_stale_move(&mut self, ctx: &egui::Context) {
        if self
            .move_editor
            .as_ref()
            .is_some_and(|editor| !self.move_binding_current(editor))
        {
            self.move_editor = None;
            self.snap_feedback = None;
            self.notice = text(ctx, "move.stale");
        }
    }
    fn move_confirmation_available(&self) -> bool {
        self.document_operations_idle() && !self.menu_modal_open()
    }
    pub(super) fn move_snap_override_active(&self) -> bool {
        self.point_move_phase() == Some(PickPhase::End)
    }

    pub(super) fn point_move_phase(&self) -> Option<PickPhase> {
        self.move_editor
            .as_ref()
            .filter(|editor| editor.mode == MoveMode::Points && self.move_binding_current(editor))
            .map(|editor| editor.phase)
    }
    pub(super) fn move_preview(&self) -> Option<MovePreview> {
        if self.advanced_duplicate.is_some() {
            return self.advanced_duplicate_preview();
        }
        let editor = self.move_editor.as_ref()?;
        if !self.move_binding_current(editor) {
            return None;
        }
        let delta = editor.displacement()?;
        Some(MovePreview {
            selected: editor.selected.clone(),
            delta,
            copy: editor.copy,
        })
    }
    pub(super) fn move_snap_reference(&self) -> Option<Point> {
        let editor = self.move_editor.as_ref()?;
        if editor.mode != MoveMode::Points || editor.phase != PickPhase::End {
            return None;
        }
        editor.start.map(|p| Point::new(p[0], p[1]))
    }
    pub(super) fn move_pointer_event(
        &mut self,
        event: &egui::Event,
        rect: Rect,
        allowed: bool,
        ctx: &egui::Context,
    ) -> bool {
        if matches!(
            event,
            egui::Event::PointerButton {
                button: PointerButton::Primary,
                pressed: false,
                ..
            }
        ) && std::mem::take(&mut self.move_release_pending)
        {
            return true;
        }
        if matches!(
            event,
            egui::Event::PointerGone | egui::Event::WindowFocused(false)
        ) {
            self.move_release_pending = false;
            self.snap_feedback = None;
        }
        self.settle_stale_move(ctx);
        if !allowed
            || self
                .move_editor
                .as_ref()
                .is_none_or(|e| e.mode != MoveMode::Points)
        {
            return false;
        }
        let available = self.move_confirmation_available();
        match event {
            egui::Event::PointerMoved(_) if !available => {
                self.snap_feedback = None;
                true
            }
            egui::Event::PointerMoved(pos) => {
                if self.move_editor.as_ref().unwrap().phase == PickPhase::End {
                    let control = ctx.input(|input| super::snap_modifier::held(input.modifiers));
                    let world = self.world(*pos, rect);
                    let candidate = self.snap_result_with_control(world, control);
                    self.snap_feedback = candidate;
                    let point = candidate
                        .map(|result| [result.point.x, result.point.y])
                        .unwrap_or(world);
                    let editor = self.move_editor.as_mut().unwrap();
                    editor.end = Some(point);
                    editor.error = None;
                } else {
                    self.snap_feedback = None;
                }
                true
            }
            egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers,
            } => {
                self.move_release_pending = true;
                if !available {
                    return true;
                }
                let phase = self.move_editor.as_ref().unwrap().phase;
                let world = self.world(*pos, rect);
                let point = if phase == PickPhase::Start {
                    self.snap_feedback = None;
                    self.snap_point(world)
                } else {
                    let candidate = self
                        .snap_result_with_control(world, super::snap_modifier::held(*modifiers));
                    self.snap_feedback = candidate;
                    candidate
                        .map(|result| [result.point.x, result.point.y])
                        .unwrap_or(world)
                };
                let editor = self.move_editor.as_mut().unwrap();
                if phase == PickPhase::Start {
                    editor.start = Some(point);
                    editor.end = Some(point);
                    editor.phase = PickPhase::End;
                    editor.error = None;
                    self.notice = text(ctx, "move.pick_end");
                } else {
                    editor.end = Some(point);
                    self.apply_precise_move(ctx);
                }
                true
            }
            _ => false,
        }
    }
    pub(super) fn apply_precise_move(&mut self, ctx: &egui::Context) -> bool {
        self.settle_stale_move(ctx);
        if !self.move_confirmation_available() {
            return false;
        }
        let Some(mut editor) = self.move_editor.take() else {
            return false;
        };
        let Some(delta) = editor.displacement() else {
            self.move_editor = Some(editor);
            return false;
        };
        let command = if editor.copy {
            ArtworkCommand::Duplicate { offset: delta }
        } else {
            ArtworkCommand::Translate { delta }
        };
        let proposal = match crate::commands::propose(&self.doc, &editor.ids, command) {
            Ok(proposal) => proposal,
            Err(error) => {
                editor.error = Some(error);
                self.move_editor = Some(editor);
                return false;
            }
        };
        let before = std::mem::replace(&mut self.doc, proposal.document);
        let changed = self.commit_change(before);
        self.snap_feedback = None;
        self.selection = proposal.selection.iter().copied().collect();
        self.selected = proposal.selection.first().copied();
        if editor.repeat {
            self.open_precise_move(ctx);
            let Some(next) = &mut self.move_editor else {
                return changed;
            };
            next.copy = editor.copy;
            next.repeat = true;
        }
        if changed {
            self.notice = text(
                ctx,
                if editor.copy {
                    "move.copied"
                } else {
                    "move.done"
                },
            );
        }
        changed
    }
    pub(super) fn move_sidebar(&mut self, ctx: &egui::Context) {
        self.settle_stale_move(ctx);
        let Some(mut editor) = self.move_editor.take() else {
            return;
        };
        let offset = self.position_display_offset(editor.location);
        let mut apply = false;
        let mut cancel = false;
        super::ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            super::ui::header(ui, &text(ctx, "move.title"));
            let footer = super::editor_footer::EditorFooter::reserve(ui);
            let mut body = footer.body(ui);
            let ui = &mut body;

            let old_mode = editor.mode;
            ui.horizontal(|ui| {
                ui.selectable_value(&mut editor.mode, MoveMode::Points, text(ctx, "move.points"));
                ui.selectable_value(
                    &mut editor.mode,
                    MoveMode::Delta,
                    text(ctx, "move.distance"),
                );
            });
            if old_mode != editor.mode {
                self.snap_feedback = None;
                if editor.mode == MoveMode::Delta {
                    editor.delta = match (editor.start, editor.end) {
                        (Some(a), Some(b)) => [b[0] - a[0], b[1] - a[1]],
                        _ => [0., 0.],
                    };
                } else {
                    editor.start = Some(editor.default_start);
                    editor.end = Some([
                        editor.default_start[0] + editor.delta[0],
                        editor.default_start[1] + editor.delta[1],
                    ]);
                    editor.phase = PickPhase::End;
                }
                editor.error = None;
            }
            ui.separator();
            let body_height = ui.available_height().max(0.);
            egui::ScrollArea::vertical()
                .max_height(body_height)
                .show(ui, |ui| {
                    if editor.mode == MoveMode::Points {
                        ui.label(text(
                            ctx,
                            if editor.phase == PickPhase::Start {
                                "move.pick_start"
                            } else {
                                "move.pick_end"
                            },
                        ));
                        let start_local = editor.start.unwrap_or(editor.default_start);
                        let end_local = editor.end.unwrap_or(start_local);
                        let mut start = self.page_device_point(editor.location, start_local, false);
                        let mut end = self.page_device_point(editor.location, end_local, false);
                        if point_fields(
                            ui,
                            ctx,
                            "move.start",
                            &mut start,
                            offset,
                            self.preferences.display.decimal_places,
                        ) {
                            let local = self.page_device_point(editor.location, start, true);
                            editor.start = Some(local);
                            editor.end.get_or_insert(local);
                            editor.phase = PickPhase::End;
                            editor.error = None;
                        }
                        if point_fields(
                            ui,
                            ctx,
                            "move.end",
                            &mut end,
                            offset,
                            self.preferences.display.decimal_places,
                        ) {
                            editor.start.get_or_insert(start_local);
                            editor.end = Some(self.page_device_point(editor.location, end, true));
                            editor.phase = PickPhase::End;
                            editor.error = None;
                        }
                        if ui.button(text(ctx, "move.reset")).clicked() {
                            self.snap_feedback = None;
                            editor.start = None;
                            editor.end = None;
                            editor.phase = PickPhase::Start;
                            editor.error = None;
                        }
                    } else {
                        let a = self.page_device_point(editor.location, [0., 0.], false);
                        let b = self.page_device_point(editor.location, editor.delta, false);
                        let mut delta = [b[0] - a[0], b[1] - a[1]];
                        if point_fields(
                            ui,
                            ctx,
                            "move.delta",
                            &mut delta,
                            [0., 0.],
                            self.preferences.display.decimal_places,
                        ) {
                            let target = self.page_device_point(
                                editor.location,
                                [a[0] + delta[0], a[1] + delta[1]],
                                true,
                            );
                            editor.delta = target;
                        }
                    }
                    ui.separator();
                    ui.checkbox(&mut editor.copy, text(ctx, "move.copy"));
                    ui.checkbox(&mut editor.repeat, text(ctx, "move.repeat"));
                    if let Some(error) = &editor.error {
                        show_move_error(ui, error);
                    }
                });
            let buttons =
                footer.actions(ui, self.move_confirmation_available() && editor.can_apply());
            cancel |= buttons.cancel;
            apply = buttons.apply;
        });
        self.move_editor = Some(editor);
        if cancel {
            self.cancel_precise_move();
        } else if apply {
            self.apply_precise_move(ctx);
        }
    }
    pub(super) fn paint_move_overlay(&self, painter: &egui::Painter, rect: Rect) {
        let Some(editor) = self
            .move_editor
            .as_ref()
            .filter(|editor| self.move_binding_current(editor))
        else {
            return;
        };
        if let Some(start) = editor.start {
            let p = self.screen(start, rect);
            painter.circle_stroke(p, 4., Stroke::new(1.5, BLUE));
            if let Some(end) = editor.end {
                let end = self.screen(end, rect);
                painter.line_segment([p, end], Stroke::new(1., ORANGE));
                painter.circle_stroke(end, 4., Stroke::new(1.5, ORANGE));
            }
        }
    }
}

fn show_move_error(ui: &mut egui::Ui, error: &str) {
    super::form_controls::error_details(ui, "move.notice.command_failed", error);
}
fn point_fields(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    key: &str,
    value: &mut [f64; 2],
    offset: [f64; 2],
    decimals: u8,
) -> bool {
    ui.label(text(ctx, key));
    let mut changed = false;
    ui.push_id(key, |ui| {
        let mut display = [value[0] + offset[0], value[1] + offset[1]];
        let [x, y] = &mut display;
        let field = |v| {
            crate::app::numeric_stepper::DragValue::new(v)
                .speed(0.25)
                .range(-1e9..=1e9)
                .clamp_existing_to_range(false)
                .fixed_decimals(decimals as usize)
                .suffix(" mm")
        };
        let responses = super::form_controls::numeric_pair(ui, [("X", field(x)), ("Y", field(y))]);
        for (axis, response) in responses.into_iter().enumerate() {
            #[cfg(test)]
            ctx.data_mut(|data| {
                data.insert_temp(egui::Id::new(("move-field-test", key, axis)), response.rect)
            });
            if response.changed() {
                value[axis] = display[axis] - offset[axis];
                changed = true;
            }
        }
    });
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Studio, egui::Context, Rect) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let id = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [40., 50.], [60., 30.]);
        app.select_single(Some(id));
        app.snap = false;
        app.zoom = 2.;
        app.offset = Vec2::ZERO;
        app.fit = false;
        (
            app,
            ctx,
            Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.)),
        )
    }
    fn button(pos: Pos2, pressed: bool) -> egui::Event {
        button_with_modifiers(pos, pressed, egui::Modifiers::NONE)
    }
    fn button_with_modifiers(pos: Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers,
        }
    }
    fn native_move_event(
        app: &mut Studio,
        ctx: &egui::Context,
        rect: Rect,
        event: egui::Event,
        modifiers: egui::Modifiers,
    ) -> bool {
        let mut handled = false;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(rect),
                modifiers,
                events: vec![event],
                ..Default::default()
            },
            |ctx| {
                for event in ctx.input(|input| input.events.clone()) {
                    handled |= app.move_pointer_event(&event, rect, true, ctx);
                }
            },
        );
        handled
    }

    #[test]
    fn point_move_is_transient_then_commits_once_and_owns_closing_release() {
        let (mut app, ctx, rect) = fixture();
        let before = app.doc.clone();
        assert!(app.open_precise_move(&ctx));
        assert_eq!(app.doc, before);
        let start = app.screen([25., 35.], rect);
        let end = app.screen([45., 25.], rect);
        assert!(app.move_pointer_event(&button(start, true), rect, true, &ctx));
        assert!(app.move_pointer_event(&button(start, false), rect, true, &ctx));
        assert!(app.move_pointer_event(&egui::Event::PointerMoved(end), rect, true, &ctx));
        assert_eq!(app.move_preview().unwrap().delta, [20., -10.]);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.move_pointer_event(&button(end, true), rect, true, &ctx));
        assert!(app.move_editor.is_none());
        assert!(app.move_pointer_event(&button(end, false), rect, true, &ctx));
        assert!(!app.move_pointer_event(&button(end, false), rect, true, &ctx));
        assert_eq!(app.history.undo.len(), 1);
        let b = app.doc.objects[0].bounds();
        assert_eq!([b.x0, b.y0, b.width(), b.height()], [60., 40., 60., 30.]);
        assert_eq!(app.doc.objects[0].geometry, before.objects[0].geometry);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn numeric_move_matches_shared_command_and_zero_has_no_history() {
        let (mut app, ctx, _) = fixture();
        let before = app.doc.clone();
        app.open_precise_move(&ctx);
        let draft = app.move_editor.as_mut().unwrap();
        draft.mode = MoveMode::Delta;
        draft.delta = [0., 0.];
        assert!(!app.apply_precise_move(&ctx));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        app.open_precise_move(&ctx);
        let draft = app.move_editor.as_mut().unwrap();
        draft.mode = MoveMode::Delta;
        draft.delta = [-12.125, 34.375];
        let expected = crate::commands::propose(
            &before,
            &[before.objects[0].id],
            ArtworkCommand::Translate { delta: draft.delta },
        )
        .unwrap();
        assert!(app.apply_precise_move(&ctx));
        assert_eq!(app.doc, expected.document);
        assert_eq!(app.history.undo.len(), 1);
    }

    #[test]
    fn precise_move_waits_for_a_file_dropped_after_opening() {
        let (mut app, ctx, rect) = fixture();
        let before = app.doc.clone();
        assert!(app.open_precise_move(&ctx));
        let editor = app.move_editor.as_mut().unwrap();
        let delta = [12.125, -7.25];
        editor.start = Some([25., 35.]);
        editor.end = Some([25. + delta[0], 35. + delta[1]]);
        editor.phase = PickPhase::End;

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("new-shape.svg");
        std::fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="10mm" height="10mm" viewBox="0 0 10 10"><rect width="10" height="10"/></svg>"#,
        )
        .unwrap();
        let _ = ctx.run(
            egui::RawInput {
                dropped_files: vec![egui::DroppedFile {
                    path: Some(path),
                    ..Default::default()
                }],
                ..Default::default()
            },
            |ctx| app.dropped_artwork(ctx),
        );
        assert!(app.import_job.is_some());
        assert!(!app.apply_precise_move(&ctx));
        let pos = app.screen([60., 65.], rect);
        assert!(app.move_pointer_event(&button(pos, true), rect, true, &ctx));
        assert!(app.move_pointer_event(&button(pos, false), rect, true, &ctx));
        assert_eq!(app.move_preview().unwrap().delta, delta);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        app.cancel_file_import();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while app.import_job.is_some() {
            app.poll_file_import(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let expected = crate::commands::propose(
            &before,
            &[before.objects[0].id],
            ArtworkCommand::Translate { delta },
        )
        .unwrap();
        assert!(app.apply_precise_move(&ctx));
        assert_eq!(app.doc, expected.document);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn copy_keeps_group_assets_and_repeat_starts_fresh_without_replay() {
        let (mut app, ctx, _) = fixture();
        let image = app.doc.add(
            "Image",
            Geometry::Image {
                width: 1,
                height: 1,
                rgba: Arc::new(vec![1, 2, 3, 255]),
            },
            [120., 50.],
            [20., 20.],
        );
        let ids = vec![app.doc.objects[0].id, image];
        app.doc
            .create_group(app.editing_location(), "Mixed", &ids)
            .unwrap();
        app.select_hit(Some(image), false);
        let before = app.doc.clone();
        app.open_precise_move(&ctx);
        let draft = app.move_editor.as_mut().unwrap();
        draft.mode = MoveMode::Delta;
        draft.delta = [10., 20.];
        draft.copy = true;
        draft.repeat = true;
        assert!(app.apply_precise_move(&ctx));
        assert_eq!(app.doc.objects.len(), 4);
        assert_eq!(app.notice, text(&ctx, "move.copied"));
        assert_eq!(app.doc.groups.len(), 2);
        let (Geometry::Image { rgba: original, .. }, Geometry::Image { rgba: copy, .. }) =
            (&app.doc.objects[1].geometry, &app.doc.objects[3].geometry)
        else {
            panic!("image lost");
        };
        assert!(Arc::ptr_eq(original, copy));
        let next = app.move_editor.as_ref().unwrap();
        assert!(next.copy && next.repeat);
        assert!(next.start.is_none() && next.end.is_none());
        assert!(!next.can_apply());
        assert_eq!(app.history.undo.len(), 1);
        app.activate_tool(Tool::Select);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn stale_selection_revision_and_tool_cannot_publish_move() {
        for change in 0..3 {
            let (mut app, ctx, _) = fixture();
            let before = app.doc.clone();
            app.open_precise_move(&ctx);
            let draft = app.move_editor.as_mut().unwrap();
            draft.mode = MoveMode::Delta;
            draft.delta = [12., 13.];
            match change {
                0 => app.revision += 1,
                1 => app.select_single(None),
                _ => app.tool = Tool::Pan,
            }
            assert!(!app.apply_precise_move(&ctx));
            assert!(app.move_editor.is_none());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn configured_snap_endpoints_and_grid_are_used_for_both_picked_points() {
        for grid in [false, true] {
            let (mut app, ctx, rect) = fixture();
            app.snap = true;
            let prefs = &mut app.doc.snapping;
            prefs.endpoint = !grid;
            prefs.midpoint = false;
            prefs.center = false;
            prefs.intersections = false;
            prefs.perpendicular = false;
            prefs.tangent = false;
            prefs.nearest = false;
            prefs.grid = grid;
            prefs.grid_step_mm = 10.;
            app.open_precise_move(&ctx);
            let start = app.screen([40.4, 50.3], rect);
            let end = app.screen([99.6, 79.7], rect);
            app.move_pointer_event(&button(start, true), rect, true, &ctx);
            app.move_pointer_event(&button(start, false), rect, true, &ctx);
            assert_eq!(app.move_snap_reference(), Some(Point::new(40., 50.)));
            app.move_pointer_event(&egui::Event::PointerMoved(end), rect, true, &ctx);
            assert_eq!(app.move_preview().unwrap().delta, [60., 30.]);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn control_inverts_only_the_second_point_without_mutating_shared_snap_settings() {
        for configured_snap in [false, true] {
            let (mut app, ctx, rect) = fixture();
            app.snap = configured_snap;
            app.doc.snapping.enabled = configured_snap;
            let prefs = &mut app.doc.snapping;
            prefs.endpoint = true;
            prefs.midpoint = false;
            prefs.center = false;
            prefs.intersections = false;
            prefs.perpendicular = false;
            prefs.tangent = false;
            prefs.nearest = false;
            prefs.grid = false;
            let settings_before = app.doc.snapping.clone();
            let snap_before = app.snap;
            let document_before = app.doc.clone();
            let start_world = [40.4, 50.3];
            let end_world = [100.2, 79.6];
            let start = app.screen(start_world, rect);
            let end = app.screen(end_world, rect);
            let raw_start = app.world(start, rect);
            let raw_end = app.world(end, rect);
            let control = super::super::snap_modifier::primary_test_modifiers();

            assert!(!app.move_snap_override_active());
            assert!(app.open_precise_move(&ctx));
            assert!(!app.move_snap_override_active());
            assert!(native_move_event(
                &mut app,
                &ctx,
                rect,
                button_with_modifiers(start, true, control),
                control,
            ));
            assert!(native_move_event(
                &mut app,
                &ctx,
                rect,
                button_with_modifiers(start, false, control),
                control,
            ));
            let expected_start = if configured_snap {
                [40., 50.]
            } else {
                raw_start
            };
            assert_eq!(
                app.move_editor.as_ref().unwrap().start,
                Some(expected_start),
                "Control must not invert the first point"
            );
            assert!(app.move_snap_override_active());
            assert!(native_move_event(
                &mut app,
                &ctx,
                rect,
                egui::Event::PointerMoved(end),
                control,
            ));
            let expected_end = if configured_snap {
                raw_end
            } else {
                [100., 80.]
            };
            assert_eq!(app.move_editor.as_ref().unwrap().end, Some(expected_end));
            assert_eq!(
                app.snap_feedback.map(|result| result.point),
                (!configured_snap).then_some(Point::new(expected_end[0], expected_end[1]))
            );
            assert_eq!(app.doc.snapping, settings_before);
            assert_eq!(app.snap, snap_before);
            assert_eq!(app.doc, document_before);
            assert!(app.history.undo.is_empty());

            assert!(!app.move_pointer_event(&egui::Event::PointerGone, rect, true, &ctx));
            assert!(app.snap_feedback.is_none());
            app.activate_tool(Tool::Select);
            assert!(app.move_editor.is_none());
            assert!(!app.move_snap_override_active());
            assert_eq!(app.doc, document_before);
            assert!(app.history.undo.is_empty());
            assert_eq!(app.doc.snapping, settings_before);
            assert_eq!(app.snap, snap_before);

            assert!(app.open_precise_move(&ctx));
            native_move_event(
                &mut app,
                &ctx,
                rect,
                button_with_modifiers(start, true, control),
                control,
            );
            native_move_event(
                &mut app,
                &ctx,
                rect,
                button_with_modifiers(start, false, control),
                control,
            );
            native_move_event(
                &mut app,
                &ctx,
                rect,
                egui::Event::PointerMoved(end),
                control,
            );
            assert!(native_move_event(
                &mut app,
                &ctx,
                rect,
                button_with_modifiers(end, true, control),
                egui::Modifiers::NONE,
            ));
            assert!(app.move_editor.is_none());
            assert!(!app.move_snap_override_active());
            assert!(app.snap_feedback.is_none());
            assert_eq!(app.history.undo.len(), 1);
            let expected_delta = [
                expected_end[0] - expected_start[0],
                expected_end[1] - expected_start[1],
            ];
            let before_bounds = document_before.objects[0].bounds();
            let after_bounds = app.doc.objects[0].bounds();
            assert!((after_bounds.x0 - before_bounds.x0 - expected_delta[0]).abs() < 1e-10);
            assert!((after_bounds.y0 - before_bounds.y0 - expected_delta[1]).abs() < 1e-10);
            assert_eq!(app.doc.snapping, settings_before);
            assert_eq!(app.snap, snap_before);
            app.undo_action();
            assert_eq!(app.doc, document_before);
        }
    }

    #[test]
    fn warm_move_hover_reuses_bounds_cache_without_source_or_revision_changes() {
        let (mut app, ctx, rect) = fixture();
        app.doc
            .add("Ellipse", Geometry::Ellipse, [150., 70.], [20., 30.]);
        app.snap = true;
        let before = app.doc.clone();
        let revision = app.revision;
        app.open_precise_move(&ctx);
        let start = app.screen([40., 50.], rect);
        app.move_pointer_event(&button(start, true), rect, true, &ctx);
        app.move_pointer_event(&button(start, false), rect, true, &ctx);
        app.move_pointer_event(&egui::Event::PointerMoved(start), rect, true, &ctx);
        let warm = app.geometry_reads.borrow().stats();
        for step in 0..20 {
            let p = app.screen([70. + step as f64, 60.], rect);
            app.move_pointer_event(&egui::Event::PointerMoved(p), rect, true, &ctx);
        }
        let after = app.geometry_reads.borrow().stats();
        assert_eq!(after.misses, warm.misses);
        assert!(after.hits > warm.hits);
        assert_eq!(app.revision, revision);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn page_and_unplaced_owner_switches_close_move_without_publishing() {
        for pool in [false, true] {
            let (mut app, ctx, _) = fixture();
            let page = app
                .doc
                .add_page(app.doc.active_job, "Other", [400., 400.], [500., 0.])
                .unwrap();
            let before_objects = app.doc.objects.clone();
            app.open_precise_move(&ctx);
            let draft = app.move_editor.as_mut().unwrap();
            draft.mode = MoveMode::Delta;
            draft.delta = [12., 13.];
            if pool {
                app.activate_unplaced(app.doc.active_job).unwrap();
            } else {
                app.activate_page_from_canvas(page).unwrap();
            }
            assert!(app.move_editor.is_none());
            assert!(app.move_preview().is_none());
            assert!(!app.apply_precise_move(&ctx));
            assert_eq!(app.doc.objects, before_objects);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn entering_move_replaces_active_drawing_tool_without_losing_selection() {
        let (mut app, ctx, _) = fixture();
        let before = app.doc.clone();
        let selected = app.selected_ids();
        app.set_tool(Tool::Rectangle);
        assert!(app.open_precise_move(&ctx));
        assert!(app.tool == Tool::Select);
        assert_eq!(app.selected_ids(), selected);
        assert!(app.move_binding_current(app.move_editor.as_ref().unwrap()));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn page_local_presentation_and_unplaced_moves_keep_owner_and_delta_exact() {
        for pool in [false, true] {
            let (mut app, ctx, _) = fixture();
            app.doc.pages[0].origin = [-37.25, 215.125];
            let id = app.doc.objects[0].id;
            if pool {
                app.doc.move_objects_to_unplaced(&[id]).unwrap();
                app.activate_unplaced(app.doc.active_job).unwrap();
                app.select_single(Some(id));
            }
            let before = app.doc.clone();
            app.open_precise_move(&ctx);
            let location = app.move_editor.as_ref().unwrap().location;
            assert_eq!(app.position_display_offset(location), [0., 0.]);
            let draft = app.move_editor.as_mut().unwrap();
            draft.mode = MoveMode::Delta;
            draft.delta = [12.125, -34.375];
            assert!(app.apply_precise_move(&ctx));
            let a = before.objects[0].bounds();
            let b = app.doc.objects[0].bounds();
            assert!((b.x0 - a.x0 - 12.125).abs() < 1e-10);
            assert!((b.y0 - a.y0 + 34.375).abs() < 1e-10);
            assert_eq!(app.doc.objects[0].location, before.objects[0].location);
            assert_eq!(app.doc.pages, before.pages);
            app.undo_action();
            assert_eq!(app.doc, before);
        }
    }

    #[test]
    fn incomplete_linked_copy_keeps_error_and_originals_without_partial_output() {
        let (mut app, ctx, _) = fixture();
        let source = app.doc.objects[0].id;
        let proposal = crate::linked_artwork::create_in_document(
            &app.doc,
            source,
            crate::linked_artwork::LinkKind::Clone,
            [40., 0.],
            &AtomicBool::new(false),
        )
        .unwrap();
        app.doc = proposal.document;
        app.select_single(Some(source));
        let before = app.doc.clone();
        app.open_precise_move(&ctx);
        let draft = app.move_editor.as_mut().unwrap();
        draft.mode = MoveMode::Delta;
        draft.delta = [10., 20.];
        draft.copy = true;
        assert!(!app.apply_precise_move(&ctx));
        assert!(app
            .move_editor
            .as_ref()
            .unwrap()
            .error
            .as_ref()
            .unwrap()
            .contains("together"));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn canvas_point_pair_closes_move_without_leaking_release_to_selection_or_drawing() {
        let (mut app, ctx, rect) = fixture();
        ctx.enable_accesskit();
        let before = app.doc.clone();
        app.open_precise_move(&ctx);
        let start = app.screen([25., 35.], rect);
        let end = app.screen([45., 25.], rect);
        for (index, events) in [
            vec![egui::Event::PointerMoved(start)],
            vec![button(start, true)],
            vec![button(start, false)],
            vec![egui::Event::PointerMoved(end)],
            vec![button(end, true)],
            vec![button(end, false)],
        ]
        .into_iter()
        .enumerate()
        {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(rect),
                    time: Some(index as f64 + 1.),
                    events,
                    ..Default::default()
                },
                |ctx| app.canvas(ctx),
            );
        }
        assert!(app.move_editor.is_none());
        assert!(app.drag.is_none());
        assert!(!app.move_release_pending);
        assert_eq!(app.doc.objects.len(), before.objects.len());
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.doc.objects[0].bounds().origin(), Point::new(60., 40.));
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn cancellation_relinquishes_move_instruction_without_document_changes_343() {
        for (language, expected) in [
            (
                crate::preferences::LanguagePreference::English,
                "Move cancelled",
            ),
            (
                crate::preferences::LanguagePreference::Italian,
                "Spostamento annullato",
            ),
        ] {
            for switch_editor in [false, true] {
                let (mut app, ctx, _) = fixture();
                app.preferences.display.language = language;
                let before = app.doc.clone();
                let revision = app.revision;
                let selection = (app.selected, app.selection.clone());
                app.open_precise_move(&ctx);
                if switch_editor {
                    app.activate_tool(Tool::Select);
                } else {
                    app.cancel_precise_move();
                }
                let expected_notice = if switch_editor {
                    super::super::localization::text_for(
                        super::super::localization::locale_for_preference(language),
                        "journey.context.select",
                    )
                } else {
                    expected.to_owned()
                };
                assert_eq!(app.notice, expected_notice);
                assert!(app.move_editor.is_none());
                assert!(app.move_preview().is_none());
                assert_eq!(app.doc, before);
                assert_eq!(app.revision, revision);
                assert_eq!((app.selected, app.selection.clone()), selection);
                assert!(app.history.undo.is_empty());
                app.notice = "New inspector owns this message".into();
                app.cancel_precise_move();
                assert_eq!(app.notice, "New inspector owns this message");
            }
        }
    }

    #[test]
    fn cancel_and_camera_changes_preserve_world_points_and_source() {
        let (mut app, ctx, rect) = fixture();
        let before = app.doc.clone();
        app.open_precise_move(&ctx);
        let start = app.screen([25., 35.], rect);
        app.move_pointer_event(&button(start, true), rect, true, &ctx);
        app.move_pointer_event(&button(start, false), rect, true, &ctx);
        app.zoom = 4.;
        app.offset = Vec2::new(15., 25.);
        assert_eq!(app.move_snap_reference(), Some(Point::new(25., 35.)));
        let end = app.screen([45., 25.], rect);
        app.move_pointer_event(&egui::Event::PointerMoved(end), rect, true, &ctx);
        assert_eq!(app.move_preview().unwrap().delta, [20., -10.]);
        app.activate_tool(Tool::Select);
        assert!(app.move_editor.is_none());
        assert!(app.move_preview().is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn move_failure_presentation_is_bilingual_and_keeps_exact_details() {
        let detail = "Linked source Caffè must move together";
        for (locale, expected) in [
            (
                super::super::localization::UiLocale::English,
                "The selected artwork could not be moved",
            ),
            (
                super::super::localization::UiLocale::Italian,
                "Impossibile spostare gli elementi selezionati",
            ),
        ] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            ctx.memory_mut(|memory| memory.set_everything_is_visible(true));
            super::super::localization::set_locale(&ctx, locale);
            let mut labels = Vec::new();
            for _ in 0..3 {
                let output = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| show_move_error(ui, detail));
                    },
                );
                labels = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
            }
            assert!(labels.iter().any(|label| label == expected), "{labels:?}");
            assert!(labels.iter().any(|label| label == detail), "{labels:?}");
        }
    }
}
