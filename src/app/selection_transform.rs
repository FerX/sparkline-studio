//! Confirmed selection geometry shared by transform controls during a UI pass.
use super::menu_commands::selection_actions::SelectionButton;
use super::{Studio, Tool};
use crate::document::{ArtworkLocation, Document, GroupId, Object};
use crate::native_menu::Action;
use std::{cell::OnceCell, rc::Rc, sync::Arc};

pub(super) const PRECISE_MOVE: SelectionButton = SelectionButton {
    action: Action::PreciseMove,
    title: "move.menu",
    icon: "move",
};
pub(super) const MIRROR_HORIZONTAL: SelectionButton = SelectionButton {
    action: Action::MirrorHorizontal,
    title: "mirror_horizontal",
    icon: "mirror-horizontal",
};
pub(super) const MIRROR_VERTICAL: SelectionButton = SelectionButton {
    action: Action::MirrorVertical,
    title: "mirror_vertical",
    icon: "mirror-vertical",
};

pub(super) fn transform_action(action: Action) -> Option<SelectionButton> {
    [PRECISE_MOVE, MIRROR_HORIZONTAL, MIRROR_VERTICAL]
        .into_iter()
        .find(|entry| entry.action == action)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TransformActions {
    move_disabled: Option<&'static str>,
    mirror_disabled: Option<&'static str>,
}

impl TransformActions {
    pub(super) fn disabled_hint(self, entry: SelectionButton) -> Option<&'static str> {
        if entry.action == Action::PreciseMove {
            self.move_disabled
        } else {
            self.mirror_disabled
        }
    }
}

pub(super) struct TransformSelection {
    pub ids: Arc<[u64]>,
    pub location: ArtworkLocation,
    pub bounds: kurbo::Rect,
    pub linked_output: bool,
    members: Vec<usize>,
    group_scope: Option<GroupId>,
    complete_groups: OnceCell<bool>,
    source_kinds: OnceCell<SelectionSourceKinds>,
    common_orientation: OnceCell<Option<Option<f64>>>,
}

#[derive(Clone, Copy)]
pub(super) struct SelectionSourceKinds {
    pub vectors: bool,
    pub no_go: bool,
}

impl TransformSelection {
    pub(super) fn objects<'a>(&'a self, doc: &'a Document) -> impl Iterator<Item = &'a Object> {
        self.members.iter().map(|&index| &doc.objects[index])
    }

    pub(super) fn common_orientation(&self, doc: &Document) -> Option<Option<f64>> {
        *self.common_orientation.get_or_init(|| {
            let placements: Vec<_> = self.objects(doc).map(|object| object.placement).collect();
            crate::rotation::common_counterclockwise(&placements).ok()
        })
    }

    pub(super) fn source_kinds(&self, doc: &Document) -> SelectionSourceKinds {
        *self.source_kinds.get_or_init(|| {
            let mut kinds = SelectionSourceKinds {
                vectors: true,
                no_go: false,
            };
            for object in self.objects(doc) {
                kinds.no_go |= object.is_no_go();
                kinds.vectors &=
                    !matches!(object.geometry, crate::document::Geometry::Image { .. })
                        && crate::reference_points::reference_point(object).is_none();
            }
            kinds
        })
    }

    pub(super) fn contains_complete_groups(&self, doc: &Document) -> bool {
        *self.complete_groups.get_or_init(|| {
            let selected_members = |group: &crate::document::Group| {
                group
                    .member_ids
                    .iter()
                    .filter(|id| self.ids.binary_search(id).is_ok())
                    .count()
            };
            if self.group_scope.is_some_and(|scope| {
                !doc.groups
                    .iter()
                    .any(|group| group.id == scope && selected_members(group) == self.ids.len())
            }) {
                return false;
            }
            !doc.groups
                .iter()
                .filter(|group| {
                    group.location == self.location && group.parent_id == self.group_scope
                })
                .any(|group| {
                    let selected = selected_members(group);
                    selected != 0 && selected != group.member_ids.len()
                })
        })
    }
}

pub(super) struct SelectionIdentity {
    epoch: u64,
    revision: u64,
    location: ArtworkLocation,
    group_scope: Option<GroupId>,
    pub(super) ids: Arc<[u64]>,
}

impl SelectionIdentity {
    pub(super) fn capture(app: &Studio) -> Self {
        let mut selected = app.selection.clone();
        selected.extend(app.selected);
        Self {
            epoch: app.project_epoch,
            revision: app.revision,
            location: app.editing_location(),
            group_scope: app.current_group_scope(),
            ids: selected.into_iter().collect::<Vec<_>>().into(),
        }
    }

    pub(super) fn current(&self, app: &Studio) -> bool {
        let selected_count = app.selection.len()
            + usize::from(app.selected.is_some_and(|id| !app.selection.contains(&id)));
        self.epoch == app.project_epoch
            && self.revision == app.revision
            && self.location == app.editing_location()
            && self.group_scope == app.current_group_scope()
            && self.ids.len() == selected_count
            && self.ids.iter().all(|&id| app.is_selected(id))
    }
}

struct SelectionRead {
    identity: SelectionIdentity,
    selection: Option<Rc<TransformSelection>>,
}

#[derive(Default)]
pub(super) struct ReadPass {
    entry: Option<SelectionRead>,
}

impl Studio {
    pub(super) fn begin_selection_read(&self) {
        *self.selection_read.borrow_mut() = Some(ReadPass::default());
    }

    pub(super) fn end_selection_read(&self) {
        self.selection_read.borrow_mut().take();
    }

    pub(super) fn numeric_selection(&self) -> Option<Rc<TransformSelection>> {
        let mut read = self.selection_read.borrow_mut();
        let Some(pass) = read.as_mut() else {
            return self.capture_transform_selection(&SelectionIdentity::capture(self));
        };
        if let Some(entry) = &pass.entry {
            if entry.identity.current(self) {
                return entry.selection.clone();
            }
        }
        let identity = SelectionIdentity::capture(self);
        let selection = self.capture_transform_selection(&identity);
        pass.entry = Some(SelectionRead {
            identity,
            selection: selection.clone(),
        });
        selection
    }

    fn capture_transform_selection(
        &self,
        identity: &SelectionIdentity,
    ) -> Option<Rc<TransformSelection>> {
        if identity.ids.is_empty() {
            return None;
        }
        let mut members = Vec::with_capacity(identity.ids.len());
        let mut bounds: Option<kurbo::Rect> = None;
        for (index, object) in self.doc.objects.iter().enumerate() {
            if !self.is_selected(object.id) {
                continue;
            }
            if object.location != identity.location || !self.doc.artwork_visible(object) {
                return None;
            }
            let next = self.object_metrics(object).world;
            bounds = Some(bounds.map_or(next, |bounds| bounds.union(next)));
            members.push(index);
        }
        if members.len() != identity.ids.len() {
            return None;
        }
        let linked_output = self
            .doc
            .linked_artwork
            .iter()
            .any(|link| self.is_selected(link.output_id));
        Some(Rc::new(TransformSelection {
            ids: identity.ids.clone(),
            location: identity.location,
            bounds: bounds?,
            linked_output,
            members,
            group_scope: identity.group_scope,
            complete_groups: OnceCell::new(),
            source_kinds: OnceCell::new(),
            common_orientation: OnceCell::new(),
        }))
    }

    pub(super) fn selection_transform_available(&self) -> bool {
        self.tool == Tool::Select && self.document_editors_idle()
    }

    pub(super) fn document_editors_idle(&self) -> bool {
        !(self.pdf_export.active()
            || self.independence_job.is_some()
            || self.canvas_drag_active()
            || self.optimization_editor.is_some()
            || self.layer_editor.is_some()
            || self.workspace_dialog.is_some()
            || self.gcode_editor.is_some()
            || self.modifier.is_some()
            || self.text_editor.is_some()
            || self.effect_editor.is_some()
            || self.measure_editor.is_some()
            || self.move_editor.is_some()
            || self.image_editor.is_some()
            || self.node_editor.is_some()
            || self.copy_editor.is_some()
            || self.path_editing_editor.is_some()
            || self.scissors_editor.is_some()
            || self.variable_text_editor.is_some()
            || self.text_path_editor.is_some()
            || self.calibration_editor.is_some()
            || self.box_editor.is_some()
            || self.carton_editor.is_some()
            || self.poly_editor.is_some()
            || self.nesting_editor.is_some()
            || self.code_editor.is_some()
            || self.symbol_browser.is_some()
            || self.symbol_placement.is_some()
            || self.pending.is_some()
            || self.advanced_duplicate.is_some()
            || self.layer_removal.is_some()
            || self.bed_camera.open()
            || self.settings_editor.is_some()
            || self.import_review.is_some()
            || self.export_review.is_some()
            || self.verification.open
            || self.machine_ui.modal_open())
    }

    pub(super) fn document_operations_idle(&self) -> bool {
        (!self.machine_busy() || self.running_design_job())
            && !self.project_io.is_busy()
            && self.import_job.is_none()
    }

    pub(super) fn selection_controls_idle(&self) -> bool {
        self.selection_transform_available()
            && !self.menu_modal_open()
            && self.document_operations_idle()
            && self.arrangement_job.is_none()
            && !self.laser_targeting_active()
    }

    pub(super) fn numeric_dispatch_allowed(&self) -> bool {
        self.selection_controls_idle()
            && self.rotation_handles.drag.is_none()
            && self.scale_handles.drag.is_none()
    }

    pub(super) fn selection_controls_available(&self) -> bool {
        self.numeric_dispatch_allowed() && self.numeric_draft().is_none()
    }

    pub(super) fn selection_commands_idle(&self, document_idle: bool) -> bool {
        self.content_placement.is_none() && self.canvas_commands_idle(document_idle)
    }

    pub(super) fn construction_in_progress(&self) -> bool {
        self.conic_input_in_progress()
            || (self.tool == Tool::Cad
                && (self.cad.reference().is_some() || self.cad.snap_locked()))
            || self.drawing_session.as_ref().is_some_and(|session| {
                session.is_active()
                    && (session.source_point_count() != 0
                        || session.is_dragging_handle()
                        || session.is_dragging_radial())
            })
    }

    pub(super) fn canvas_commands_idle(&self, document_idle: bool) -> bool {
        document_idle
            && self.document_editors_idle()
            && self.arrangement_job.is_none()
            && !self.laser_targeting_active()
            && self.pan_last.is_none()
            && !self.construction_in_progress()
    }

    pub(super) fn editing_owner_visible(&self) -> bool {
        match self.editing_location() {
            ArtworkLocation::Page(id) => self
                .doc
                .pages
                .iter()
                .any(|page| page.id == id && page.visible),
            ArtworkLocation::Unplaced { .. } => true,
        }
    }

    pub(super) fn transform_actions(&self, document_idle: bool) -> TransformActions {
        if !self.selection_commands_idle(document_idle) {
            return TransformActions {
                move_disabled: Some("toolbar.finish_operation"),
                mirror_disabled: Some("toolbar.finish_operation"),
            };
        }
        let selected = self.editing_owner_visible()
            && self
                .numeric_selection()
                .is_some_and(|selection| selection.contains_complete_groups(&self.doc));
        TransformActions {
            move_disabled: (!selected).then_some("move.select"),
            mirror_disabled: match (selected, self.tool) {
                (false, _) => Some("toolbar.need_selection"),
                (true, Tool::Select) => None,
                _ => Some("toolbar.use_select"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Geometry;
    use eframe::egui;

    #[test]
    fn selection_read_pass_reuses_geometry_and_reloads_after_each_context_change() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let anchor = app
            .doc
            .add("Anchor", Geometry::Rectangle, [10., 20.], [30., 10.]);
        let peer = app
            .doc
            .add("Peer", Geometry::Rectangle, [60., 30.], [30., 10.]);
        let page = app
            .doc
            .add_page(app.doc.active_job, "Other", [300., 220.], [0., 0.])
            .unwrap();
        app.select_single(Some(anchor));
        app.begin_selection_read();
        let first = app.numeric_selection().unwrap();
        assert!(Rc::ptr_eq(&first, &app.numeric_selection().unwrap()));
        let rotation = app.rotation_context().unwrap();
        assert!(Arc::ptr_eq(&first.ids, &rotation.ids));
        assert_eq!(rotation.bounds, first.bounds);

        app.selection.insert(peer);
        let pair = app.numeric_selection().unwrap();
        assert_eq!(pair.ids.as_ref(), &[anchor, peer]);
        assert!(pair.bounds.width() > first.bounds.width());
        app.apply_artwork(crate::commands::ArtworkCommand::Translate { delta: [5., 0.] });
        let moved = app.numeric_selection().unwrap();
        assert_eq!(moved.bounds.x0, pair.bounds.x0 + 5.);
        assert!(!Rc::ptr_eq(&moved, &pair));

        app.doc.set_active_page(page).unwrap();
        assert!(app.numeric_selection().is_none());
        app.end_selection_read();
    }

    #[test]
    fn partially_hidden_group_cannot_be_transformed_by_the_controls() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |_| {});
        let mut app = Studio::initialize(&ctx, false, None);
        let first = app
            .doc
            .add("Visible", Geometry::Rectangle, [10., 20.], [30., 10.]);
        let second = app
            .doc
            .add("Hidden", Geometry::Rectangle, [60., 30.], [30., 10.]);
        let outside = app
            .doc
            .add("Outside", Geometry::Rectangle, [60., 50.], [30., 10.]);
        let group = app
            .doc
            .create_group(app.editing_location(), "Both", &[first, second])
            .unwrap();
        app.doc.objects[1].visible = false;
        app.select_hit(Some(first), false);
        assert_eq!(app.selected_ids(), [first, second]);
        let before = app.doc.clone();

        assert!(app.numeric_selection().is_none());
        assert!(app.rotation_context().is_none());
        assert!(!app.dispatch_menu(&ctx, Action::RotateClockwise));
        assert!(!app.dispatch_menu(&ctx, Action::PreciseMove));
        assert!(!app.dispatch_menu(&ctx, Action::MirrorHorizontal));
        assert!(!app.dispatch_menu(&ctx, Action::MirrorVertical));
        app.place_selection_reference(4, None);
        assert!(app.arrangement_job.is_none());
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());

        assert!(app.dispatch_menu(&ctx, Action::SelectAll));
        assert_eq!(app.selected_ids(), [first, outside]);
        app.begin_selection_read();
        assert!(!app.dispatch_menu(&ctx, Action::PreciseMove));
        assert!(!app.dispatch_menu(&ctx, Action::MirrorHorizontal));
        assert_eq!(app.doc, before);

        app.group_scope = Some(group);
        assert!(!app.dispatch_menu(&ctx, Action::MirrorHorizontal));
        app.select_single(Some(first));
        assert!(app.dispatch_menu(&ctx, Action::MirrorHorizontal));
        assert_eq!(app.doc.objects[1], before.objects[1]);
        assert_ne!(app.doc.objects[0].placement, before.objects[0].placement);
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
        app.end_selection_read();
    }

    #[test]
    fn precise_move_shortcut_leaves_an_active_arrangement_in_control() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        let object = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 20.], [30., 10.]);
        app.select_single(Some(object));
        let before = app.doc.clone();
        app.place_selection_reference(4, None);
        assert!(app.arrangement_job.is_some());

        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::M,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx),
        );
        assert!(app.move_editor.is_none());
        assert_eq!(app.doc, before);
        for action in [
            Action::PreciseMove,
            Action::MirrorHorizontal,
            Action::MirrorVertical,
        ] {
            assert!(!app.dispatch_menu(&ctx, action));
        }

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while app.arrangement_job.is_some() {
            app.poll_arrangement(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(
            app.doc.objects[0].bounds().center(),
            kurbo::Point::new(150., 110.)
        );
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn precise_move_can_take_over_an_idle_tool_and_preserves_a_drawing_in_progress() {
        use crate::drawing::{DrawingEvent, DrawingKind};

        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |_| {});
        let mut app = Studio::initialize(&ctx, false, None);
        let object = app
            .doc
            .add("Rectangle", Geometry::Rectangle, [10., 20.], [30., 10.]);
        app.select_single(Some(object));
        let before = app.doc.clone();

        app.start_drawing(DrawingKind::Line);
        assert!(app.dispatch_menu(&ctx, Action::PreciseMove));
        assert!(app.move_editor.is_some());
        assert_eq!(app.tool, Tool::Select);
        assert_eq!(app.selected_ids(), [object]);
        app.cancel_precise_move();

        app.start_drawing(DrawingKind::Line);
        let point = kurbo::Point::new(10., 30.);
        assert!(app.drawing_event(DrawingEvent::Click {
            world: point,
            modifiers: Default::default(),
        }));
        assert!(!app.dispatch_menu(&ctx, Action::PreciseMove));
        assert!(app.move_editor.is_none());
        assert_eq!(
            app.drawing_session.as_ref().unwrap().source_point(0),
            Some([10., 30.])
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
