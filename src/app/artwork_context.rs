//! Context actions share the same command/editor entrypoints as the main toolbar.
use super::*;
use crate::document::ArtworkLocation;
use crate::native_menu::Action as MenuAction;

#[derive(Clone)]
struct Capture {
    revision: u64,
    owner: ArtworkLocation,
    ids: Vec<u64>,
}
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum Action {
    Duplicate,
    AdvancedDuplicate,
    Clone,
    Array,
    EditLink,
    Original,
    Independent,
    DetachTextPath,
    Effects,
    Offset,
    Corners,
    Union,
    Difference,
    Intersection,
    Scissors,
    Trim,
    Bridges,
    Measure,
    NoGo,
    RestoreArtwork,
    UsableCutout,
}
impl Action {
    fn key(self) -> &'static str {
        match self {
            Self::Duplicate => "context.duplicate",
            Self::AdvancedDuplicate => "duplicate.advanced",
            Self::Clone => "copy_editor.clone_menu",
            Self::Array => "copy_editor.linear_menu",
            Self::EditLink => "copy_editor.edit_link",
            Self::Original => "copy_editor.select_source",
            Self::Independent => "copy_editor.independent",
            Self::DetachTextPath => "text_path.detach_command",
            Self::Effects => "context.effects",
            Self::Offset => "context.offset",
            Self::Corners => "context.corners",
            Self::Union => "context.union",
            Self::Difference => "context.difference",
            Self::Intersection => "context.intersection",
            Self::Scissors => "trim_shapes",
            Self::Trim => "context.trim",
            Self::Bridges => "context.bridges",
            Self::Measure => "context.measure",
            Self::NoGo => "nesting.zone.make",
            Self::RestoreArtwork => "nesting.zone.restore",
            Self::UsableCutout => "nesting.cutout.make",
        }
    }

    fn menu_action(self) -> MenuAction {
        match self {
            Self::Duplicate => MenuAction::Duplicate,
            Self::AdvancedDuplicate => MenuAction::AdvancedDuplicate,
            Self::Clone => MenuAction::Clone,
            Self::Array => MenuAction::LinearArray,
            Self::EditLink => MenuAction::EditLink,
            Self::Original => MenuAction::SelectSource,
            Self::Independent => MenuAction::MakeIndependent,
            Self::DetachTextPath => MenuAction::DetachText,
            Self::Effects => MenuAction::Effects,
            Self::Offset => MenuAction::Offset,
            Self::Corners => MenuAction::Corners,
            Self::Union => MenuAction::BooleanUnion,
            Self::Difference => MenuAction::BooleanDifference,
            Self::Intersection => MenuAction::BooleanIntersection,
            Self::Scissors => MenuAction::ContinuousScissors,
            Self::Trim => MenuAction::TrimContours,
            Self::Bridges => MenuAction::ManualBridges,
            Self::Measure => MenuAction::Measurement,
            Self::NoGo => MenuAction::MakeNoGo,
            Self::RestoreArtwork => MenuAction::RestoreNoGoArtwork,
            Self::UsableCutout => MenuAction::CreateUsableCutout,
        }
    }
}
const POPUP: &str = "artwork-context-capture";
impl Studio {
    pub(super) fn context_available(&self) -> bool {
        self.selection_transform_available()
            && self.rotation_handles.drag.is_none()
            && self.scale_handles.drag.is_none()
            && !self.laser_targeting_active()
            && self.editing_owner_visible()
    }
    fn context_input_available(&self, ctx: &egui::Context) -> bool {
        use super::menu_commands::editor_actions::EditorAction;
        self.context_available() && self.editor_input(ctx).admits(EditorAction::Open)
    }
    pub(super) fn capture_artwork_context(&mut self, ctx: &egui::Context, point: [f64; 2]) {
        ctx.data_mut(|d| d.remove::<Capture>(egui::Id::new(POPUP)));
        if !self.context_input_available(ctx) {
            return;
        }
        if let Some(id) = self.hit(point) {
            self.select_hit(Some(id), false);
        }
        if self.selected_ids().is_empty() {
            return;
        }
        let capture = Capture {
            revision: self.revision,
            owner: self.editing_location(),
            ids: self.selected_ids(),
        };
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(POPUP), capture));
    }
    fn context_current(&self, ctx: &egui::Context, capture: &Capture) -> bool {
        let ids: std::collections::HashSet<_> = capture.ids.iter().copied().collect();
        self.context_input_available(ctx)
            && capture.revision == self.revision
            && capture.owner == self.editing_location()
            && capture.ids == self.selected_ids()
            && self
                .doc
                .objects_at(capture.owner)
                .filter(|o| self.doc.artwork_visible(o) && ids.contains(&o.id))
                .count()
                == capture.ids.len()
    }
    pub(super) fn context_actions(&self) -> Vec<(Action, bool)> {
        let ids: std::collections::HashSet<_> = self.selected_ids().into_iter().collect();
        let objects: Vec<_> = self
            .doc
            .objects_at(self.editing_location())
            .filter(|o| ids.contains(&o.id))
            .collect();
        let count = objects.len();
        let vector = count > 0
            && objects.iter().all(|o| {
                !matches!(o.geometry, Geometry::Image { .. })
                    && crate::reference_points::reference_point(o).is_none()
            });
        let one_layer = objects
            .first()
            .is_some_and(|first| objects.iter().all(|o| o.layer_id == first.layer_id));
        let outputs: std::collections::HashSet<_> = self
            .doc
            .linked_artwork
            .iter()
            .map(|link| link.output_id)
            .collect();
        let any_linked = ids.iter().any(|id| outputs.contains(id));
        let all_linked = count > 0 && ids.iter().all(|id| outputs.contains(id));
        let independent = !self
            .doc
            .linked_artwork
            .iter()
            .any(|l| l.endpoint_ids().iter().any(|id| ids.contains(id)));
        let ungrouped = !self
            .doc
            .groups
            .iter()
            .any(|g| g.member_ids.iter().any(|id| ids.contains(id)));
        let attached_text = count == 1
            && !any_linked
            && objects.first().is_some_and(|object| {
                object.visible
                    && matches!(
                        object.content_source,
                        Some(crate::document::ContentSource::TextOnPath(_))
                    )
            });
        // Admission only: no Boolean/intersection computation belongs in a popup.
        let mut budget = 100_000usize;
        let closed = vector
            && objects
                .iter()
                .all(|o| closed_geometry(&o.geometry, &mut budget));
        vec![
            (
                Action::UsableCutout,
                closed
                    && independent
                    && ungrouped
                    && one_layer
                    && count >= 2
                    && objects
                        .iter()
                        .all(|o| o.nesting_role == crate::document::ArtworkNestingRole::Material),
            ),
            (
                Action::NoGo,
                closed
                    && independent
                    && ungrouped
                    && objects
                        .iter()
                        .all(|o| matches!(o.location, ArtworkLocation::Page(_)))
                    && objects
                        .iter()
                        .all(|o| o.nesting_role == crate::document::ArtworkNestingRole::Material),
            ),
            (
                Action::RestoreArtwork,
                count > 0 && objects.iter().all(|o| o.is_no_go()),
            ),
            (Action::Duplicate, count > 0),
            (Action::AdvancedDuplicate, count > 0),
            (Action::Clone, vector && one_layer && count <= 100),
            (Action::Array, vector && count == 1),
            (Action::EditLink, count == 1 && any_linked),
            (Action::Original, any_linked),
            (Action::Independent, all_linked),
            (Action::DetachTextPath, attached_text),
            (Action::Effects, vector && count == 1),
            (Action::Offset, vector && independent && ungrouped),
            (Action::Corners, vector && independent && ungrouped),
            (
                Action::Union,
                closed && count >= 2 && independent && ungrouped,
            ),
            (
                Action::Difference,
                closed && count >= 2 && independent && ungrouped,
            ),
            (
                Action::Intersection,
                closed && count >= 2 && independent && ungrouped,
            ),
            (Action::Scissors, self.continuous_scissors_available()),
            (
                Action::Trim,
                vector && count >= 2 && independent && ungrouped,
            ),
            (
                Action::Bridges,
                closed && count == 1 && independent && ungrouped,
            ),
            (Action::Measure, count > 0),
        ]
    }
    /// Lightweight admission for the Page-wide continuous tool. Detailed source and
    /// resource validation remains authoritative in `ScissorsEditor::new`.
    pub(super) fn continuous_scissors_available(&self) -> bool {
        self.editing_pool.is_none()
            && self
                .doc
                .pages
                .iter()
                .any(|page| page.id == self.doc.active_page && page.visible)
            && self.doc.objects.iter().any(|object| {
                self.doc.artwork_visible(object)
                    && object.location == self.doc.active_page.into()
                    && !matches!(object.geometry, Geometry::Image { .. })
            })
    }
    pub(super) fn artwork_context_menu(&mut self, response: &egui::Response) {
        if !response.secondary_clicked() && !response.context_menu_opened() {
            return;
        }
        let capture = response
            .ctx
            .data_mut(|d| d.get_temp::<Capture>(egui::Id::new(POPUP)));
        let Some(capture) = capture else {
            return;
        };
        let current = self.context_current(&response.ctx, &capture);
        let rows = if current {
            self.context_actions()
        } else {
            Vec::new()
        };
        let mut chosen = None;
        response.context_menu(|ui| {
            super::icons::menu_row_style(ui);
            if self
                .doc
                .objects
                .iter()
                .any(|o| capture.ids.contains(&o.id) && o.is_no_go())
            {
                ui.label(localization::text(ui.ctx(), "nesting.zone.role"));
                ui.separator();
            }
            let labels = rows
                .iter()
                .map(|(action, _)| localization::text(ui.ctx(), action.key()))
                .collect::<Vec<_>>();
            let width = super::menu_style::content_width(
                ui,
                labels.iter().map(String::as_str),
                false,
                false,
            );
            ui.set_width(width.min((ui.ctx().screen_rect().width() - 24.).max(1.)));
            if !current {
                ui.close_menu();
                return;
            }
            for (action, allowed) in rows {
                if matches!(
                    action,
                    Action::EditLink
                        | Action::DetachTextPath
                        | Action::Effects
                        | Action::Scissors
                        | Action::Measure
                ) {
                    ui.separator();
                }
                let response = ui.add_enabled(
                    allowed,
                    egui::Button::new(localization::text(ui.ctx(), action.key())),
                );
                let clicked = if action == Action::DetachTextPath {
                    response
                        .on_disabled_hover_text(localization::text(
                            ui.ctx(),
                            "text_path.select_attached",
                        ))
                        .clicked()
                } else {
                    response.clicked()
                };
                if clicked {
                    chosen = Some(action);
                    ui.close_menu();
                }
            }
        });
        if let Some(action) = chosen {
            response
                .ctx
                .data_mut(|d| d.remove::<Capture>(egui::Id::new(POPUP)));
            self.dispatch_context(&response.ctx, &capture, action);
        }
    }
    fn dispatch_context(&mut self, ctx: &egui::Context, capture: &Capture, action: Action) {
        if !self.context_current(ctx, capture)
            || !self
                .context_actions()
                .iter()
                .any(|(a, allowed)| *a == action && *allowed)
        {
            return;
        }
        self.dispatch_menu(ctx, action.menu_action());
    }
}
fn closed_geometry(geometry: &Geometry, budget: &mut usize) -> bool {
    use crate::geometry::Op;
    match geometry {
        Geometry::Rectangle | Geometry::Ellipse => true,
        Geometry::Image { .. } => false,
        Geometry::Curve { points } => points[0] == points[3],
        Geometry::Path { ops } => {
            if ops.len() > *budget {
                return false;
            }
            *budget -= ops.len();
            let mut start = None;
            let mut end = None;
            let mut drawn = false;
            let mut closed = true;
            for op in ops {
                match op {
                    Op::M(p) => {
                        if drawn && end != start {
                            closed = false;
                        }
                        start = Some(*p);
                        end = Some(*p);
                        drawn = false;
                    }
                    Op::L(p) | Op::Q(_, p) | Op::C(_, _, p) => {
                        end = Some(*p);
                        drawn = true;
                    }
                    Op::Z => {
                        end = start;
                    }
                }
            }
            closed && drawn && start == end
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mark_attached(app: &mut Studio, id: u64) {
        let object = app
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap();
        object.content_source = Some(crate::document::ContentSource::TextOnPath(Box::new(
            crate::document::TextOnPathSource {
                text: crate::document::TextSource {
                    content: "Text".into(),
                    font_family: "Test".into(),
                    font_style: "Regular".into(),
                    font_weight: 400,
                    italic: false,
                    welded: false,
                    bend_angle_degrees: 0.0,
                    font_data: std::sync::Arc::new(vec![1]),
                    face_index: 0,
                    monoline: false,
                    height_mm: 10.0,
                    line_height_mm: 10.0,
                    letter_spacing_mm: 0.0,
                    horizontal_align: 0,
                    vertical_align: 0,
                    uppercase: false,
                },
                text_anchor: Some([10.0, 10.0]),
                path_ops: vec![
                    crate::geometry::Op::M([0.0, 0.0]),
                    crate::geometry::Op::L([1.0, 0.0]),
                ],
                path_origin: [0.0, 0.0],
                path_size: [1.0, 1.0],
                source_text_id: Some(id),
                source_path_id: None,
                alignment: 0,
                start_offset_mm: 0.0,
                baseline_offset_mm: 0.0,
                extra_spacing_mm: 0.0,
                reverse_path: false,
                use_kerning: true,
                tolerance_mm: 0.001,
            },
        )));
    }
    fn fixture() -> (Studio, egui::Context, u64, u64) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let a = app
            .doc
            .add("A", Geometry::Rectangle, [10., 10.], [20., 10.]);
        let b = app.doc.add("B", Geometry::Ellipse, [50., 10.], [20., 10.]);
        app.select_hit(Some(a), false);
        let _ = ctx.run(Default::default(), |_| {});
        (app, ctx, a, b)
    }
    #[test]
    fn no_go_command_after_finished_circle_hands_off_to_selection() {
        let (mut app, ctx, _, circle) = fixture();
        app.select_single(Some(circle));
        app.tool = Tool::Circle;
        app.apply_artwork(crate::commands::ArtworkCommand::SetNoGo { enabled: true });
        assert!(
            app.arrangement_job.is_some(),
            "An enabled menu action must start, not silently return"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while app.arrangement_job.is_some() && std::time::Instant::now() < deadline {
            app.poll_arrangement(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.arrangement_job.is_none());
        assert!(app
            .doc
            .objects
            .iter()
            .find(|o| o.id == circle)
            .unwrap()
            .is_no_go());
        assert!(app.tool == Tool::Select);
    }
    #[test]
    fn reference_point_context_disables_segment_operations_but_keeps_duplicate() {
        let (mut app, _, a, _) = fixture();
        let object = app
            .doc
            .objects
            .iter_mut()
            .find(|object| object.id == a)
            .unwrap();
        object.geometry = Geometry::Path {
            ops: vec![crate::document::Op::M([0., 0.])],
        };
        object.size = [crate::reference_points::REFERENCE_POINT_SIZE_MM; 2];
        object.processing_policy = crate::document::ArtworkProcessingPolicy::ReferenceOnly;
        object.processing_assigned = false;
        let actions = app.context_actions();
        for action in [
            Action::Offset,
            Action::Corners,
            Action::Effects,
            Action::Array,
        ] {
            assert!(actions
                .iter()
                .any(|(candidate, enabled)| *candidate == action && !enabled));
        }
        assert!(actions
            .iter()
            .any(|(action, enabled)| *action == Action::Duplicate && *enabled));
        let before = app.doc.clone();
        app.open_modifier(super::super::modifiers::ModifierKind::Offset);
        assert!(app.modifier.is_none());
        assert_eq!(app.doc, before);
    }

    #[test]
    fn context_capture_preserves_multi_selection_and_rejects_stale_dispatch() {
        let (mut app, ctx, a, b) = fixture();
        app.selection = [a, b].into_iter().collect();
        app.capture_artwork_context(&ctx, [10., 15.]);
        assert_eq!(app.selected_ids().len(), 2);
        let capture = ctx
            .data_mut(|d| d.get_temp::<Capture>(egui::Id::new(POPUP)))
            .unwrap();
        let before = app.doc.clone();
        app.revision += 1;
        app.dispatch_context(&ctx, &capture, Action::Duplicate);
        assert_eq!(app.doc, before);
        app.revision -= 1;
        app.select_hit(Some(a), false);
        app.selection = [a].into_iter().collect();
        app.dispatch_context(&ctx, &capture, Action::Duplicate);
        assert_eq!(app.doc, before);
    }
    #[test]
    fn context_duplicate_uses_shared_single_undo_and_editor_blocks_capture() {
        let (mut app, ctx, _, _) = fixture();
        app.capture_artwork_context(&ctx, [10., 15.]);
        let capture = ctx
            .data_mut(|d| d.get_temp::<Capture>(egui::Id::new(POPUP)))
            .unwrap();
        let before = app.doc.clone();
        app.dispatch_context(&ctx, &capture, Action::Duplicate);
        assert_eq!(app.doc.objects.len(), before.objects.len() + 1);
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc, before);
        app.open_measure();
        app.capture_artwork_context(&ctx, [10., 15.]);
        assert!(ctx
            .data_mut(|d| d.get_temp::<Capture>(egui::Id::new(POPUP)))
            .is_none());
    }
    #[test]
    fn context_admission_tracks_source_kinds_links_groups_and_owner() {
        let (mut app, ctx, a, b) = fixture();
        app.selection = [a, b].into_iter().collect();
        let allowed = |app: &Studio, action| {
            app.context_actions()
                .iter()
                .any(|(a, yes)| *a == action && *yes)
        };
        assert!(allowed(&app, Action::Union));
        assert!(!allowed(&app, Action::Bridges));
        let group = app
            .doc
            .create_group(app.doc.active_page, "Group", &[a, b])
            .unwrap();
        assert!(!allowed(&app, Action::Union));
        assert!(allowed(&app, Action::Clone));
        app.doc.groups.retain(|g| g.id != group);
        app.doc
            .objects
            .iter_mut()
            .find(|o| o.id == b)
            .unwrap()
            .geometry = Geometry::Path {
            ops: vec![
                crate::geometry::Op::M([0., 0.]),
                crate::geometry::Op::L([1., 1.]),
            ],
        };
        assert!(!allowed(&app, Action::Union));
        app.selection = [a].into_iter().collect();
        app.selected = Some(a);
        app.capture_artwork_context(&ctx, [10., 15.]);
        let capture = ctx
            .data_mut(|d| d.get_temp::<Capture>(egui::Id::new(POPUP)))
            .unwrap();
        app.doc
            .objects
            .iter_mut()
            .find(|o| o.id == a)
            .unwrap()
            .visible = false;
        assert!(!app.context_current(&ctx, &capture));
        let before = app.doc.clone();
        app.dispatch_context(&ctx, &capture, Action::Duplicate);
        assert_eq!(app.doc, before);
    }
    #[test]
    fn context_closed_admission_is_bounded_and_requires_every_subpath() {
        use crate::geometry::Op::*;
        let p = Geometry::Path {
            ops: vec![M([0., 0.]), L([1., 0.]), Z, M([2., 0.]), L([3., 0.])],
        };
        assert!(!closed_geometry(&p, &mut 100));
        assert!(!closed_geometry(&p, &mut 2));
        assert!(closed_geometry(&Geometry::Rectangle, &mut 0));
    }
    #[test]
    fn continuous_scissors_is_distinct_from_selected_trim_and_matches_page_admission() {
        let (mut app, _, a, b) = fixture();
        app.selection = [a, b].into_iter().collect();
        app.selected = Some(a);
        let allowed = |app: &Studio, action| {
            app.context_actions()
                .iter()
                .any(|(candidate, yes)| *candidate == action && *yes)
        };
        assert!(allowed(&app, Action::Scissors));
        assert!(allowed(&app, Action::Trim));
        assert_eq!(Action::Scissors.key(), "trim_shapes");
        assert_eq!(Action::Trim.key(), "context.trim");

        app.editing_pool = Some(app.doc.active_job);
        assert!(!allowed(&app, Action::Scissors));
        app.editing_pool = None;
        app.doc
            .pages
            .iter_mut()
            .find(|page| page.id == app.doc.active_page)
            .unwrap()
            .visible = false;
        assert!(!allowed(&app, Action::Scissors));
        app.doc
            .pages
            .iter_mut()
            .find(|page| page.id == app.doc.active_page)
            .unwrap()
            .visible = true;
        for object in &mut app.doc.objects {
            object.geometry = Geometry::Image {
                width: 1,
                height: 1,
                rgba: std::sync::Arc::new(vec![0, 0, 0, 0]),
            };
        }
        assert!(!allowed(&app, Action::Scissors));
    }
    #[test]
    fn context_scissors_opens_shared_tool_without_mutation_and_stale_capture_is_inert() {
        let (mut app, ctx, _, _) = fixture();
        app.capture_artwork_context(&ctx, [10., 15.]);
        let capture = ctx
            .data_mut(|data| data.get_temp::<Capture>(egui::Id::new(POPUP)))
            .unwrap();
        let before = app.doc.clone();
        let undo_before = app.history.undo.len();
        app.dispatch_context(&ctx, &capture, Action::Scissors);
        assert!(app.scissors_editor.is_some());
        assert!(!app.selection_transform_available());
        assert_eq!(app.notice, app.scissors_text("scissors.hint"));
        assert_eq!(app.doc, before);
        assert_eq!(app.history.undo.len(), undo_before);

        let (mut stale, stale_ctx, _, _) = fixture();
        stale.capture_artwork_context(&stale_ctx, [10., 15.]);
        let stale_capture = stale_ctx
            .data_mut(|data| data.get_temp::<Capture>(egui::Id::new(POPUP)))
            .unwrap();
        let stale_before = stale.doc.clone();
        stale.revision += 1;
        stale.dispatch_context(&stale_ctx, &stale_capture, Action::Scissors);
        assert!(stale.scissors_editor.is_none());
        assert_eq!(stale.doc, stale_before);
        assert!(stale.history.undo.is_empty());
    }

    #[test]
    fn context_detach_admission_opens_shared_editor_and_stale_capture_is_inert() {
        let (mut app, ctx, a, b) = fixture();
        assert!(app
            .context_actions()
            .iter()
            .any(|(action, allowed)| *action == Action::DetachTextPath && !allowed));
        mark_attached(&mut app, a);
        assert!(app
            .context_actions()
            .iter()
            .any(|(action, allowed)| *action == Action::DetachTextPath && *allowed));
        app.capture_artwork_context(&ctx, [10., 15.]);
        let capture = ctx
            .data_mut(|data| data.get_temp::<Capture>(egui::Id::new(POPUP)))
            .unwrap();
        let before = app.doc.clone();
        app.dispatch_context(&ctx, &capture, Action::DetachTextPath);
        assert!(app
            .text_path_editor
            .as_ref()
            .is_some_and(|editor| editor.is_detach_intent()));
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        let (mut stale, stale_ctx, a, _) = fixture();
        mark_attached(&mut stale, a);
        stale.capture_artwork_context(&stale_ctx, [10., 15.]);
        let capture = stale_ctx
            .data_mut(|data| data.get_temp::<Capture>(egui::Id::new(POPUP)))
            .unwrap();
        stale.revision += 1;
        stale.dispatch_context(&stale_ctx, &capture, Action::DetachTextPath);
        assert!(stale.text_path_editor.is_none());
        assert!(stale.history.undo.is_empty());

        app.text_path_editor = None;
        app.selection = [a, b].into_iter().collect();
        assert!(!app.attached_text_selection_available());
    }
}
