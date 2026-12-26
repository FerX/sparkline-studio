use super::*;
use crate::document::ContentSource;
use crate::drawing::{
    DrawingEvent, DrawingKind, DrawingProposal, DrawingSession, DrawingSettings, DrawingUpdate,
};

pub(super) fn drawing_kind_label(kind: DrawingKind) -> &'static str {
    match kind {
        DrawingKind::Line => "Line",
        DrawingKind::Polyline => "Polyline",
        DrawingKind::RegularPolygon { .. } => "Polygon",
        DrawingKind::Star { .. } => "Star",
        DrawingKind::DualStar { .. } => "Dual star",
        DrawingKind::ArcThreePoint => "Arc by three points",
        DrawingKind::ArcCenterStartEnd { .. } => "Center arc",
        DrawingKind::BezierPath => "Bezier path",
        DrawingKind::BSpline { .. } => "B-spline",
    }
}

pub(super) fn drawing_kind_text(active: localization::UiLocale, kind: DrawingKind) -> String {
    localization::text_for(
        active,
        match kind {
            DrawingKind::Line => "rail.line",
            DrawingKind::Polyline => "rail.polyline",
            DrawingKind::RegularPolygon { .. } => "rail.polygon",
            DrawingKind::Star { .. } => "rail.star",
            DrawingKind::DualStar { .. } => "rail.dual_star",
            DrawingKind::ArcThreePoint => "rail.arc_three",
            DrawingKind::ArcCenterStartEnd { .. } => "rail.arc_center",
            DrawingKind::BezierPath => "rail.bezier",
            DrawingKind::BSpline { .. } => "rail.bspline",
        },
    )
}

impl Studio {
    pub(super) fn radial_shape_tool(&self) -> bool {
        self.drawing_edit_pose.is_none()
            && matches!(
                self.tool,
                Tool::Drawing(
                    DrawingKind::RegularPolygon { .. }
                        | DrawingKind::Star { .. }
                        | DrawingKind::DualStar { .. }
                )
            )
    }
    pub(super) fn start_drawing(&mut self, kind: DrawingKind) {
        if self.reject_pending_node_job() {
            return;
        }
        if self.tool == Tool::Drawing(kind)
            && self
                .drawing_session
                .as_ref()
                .is_some_and(|session| session.is_active() && session.kind() == kind)
        {
            self.contextual_family = contextual_rail::Family::for_tool(self.tool);
            return;
        }
        // Keep tool/editor exclusivity in one place so newly introduced editors
        // cannot remain active merely because this list was not updated.
        self.activate_tool(Tool::Drawing(kind));
        match DrawingSession::new(DrawingSettings::new(kind)) {
            Ok(session) => {
                self.drawing_session = Some(session);
                self.tool = Tool::Drawing(kind);
                self.notice = drawing_hint_for(
                    localization::locale_for_preference(self.preferences.display.language),
                    kind,
                );
            }
            Err(error) => {
                self.drawing_session = None;
                self.tool = Tool::Select;
                self.fail_notice("drawing.notice.failed", error.to_string());
            }
        }
    }

    pub(super) fn drawing_preview(&self) -> Option<DrawingProposal> {
        let mut proposal = self.drawing_session.as_ref()?.preview().ok().flatten()?;
        // Radial parameters stay before placement; only their visible path is mapped.
        if let Some(pose) = self.drawing_edit_pose {
            proposal.path = pose.map_path(proposal.path);
        }
        Some(proposal)
    }

    pub(super) fn drawing_handle_drag_active(&self) -> bool {
        self.drawing_session
            .as_ref()
            .is_some_and(DrawingSession::is_dragging_handle)
    }

    pub(super) fn paint_drawing_preview(&self, painter: &egui::Painter, rect: Rect) {
        let Some(proposal) = self.drawing_preview() else {
            return;
        };
        self.paint_overlay_path(painter, rect, &proposal.path);
    }

    pub(super) fn drawing_event(&mut self, event: DrawingEvent) -> bool {
        if matches!(
            event,
            DrawingEvent::Click { .. }
                | DrawingEvent::DoubleClick { .. }
                | DrawingEvent::PointerDown { .. }
        ) && self
            .drawing_session
            .as_ref()
            .is_some_and(|s| s.source_point_count() == 0)
        {
            self.end_live_shape();
        }
        let Some(mut session) = self.drawing_session.take() else {
            return false;
        };
        let kind = session.kind();
        let replace_object_id = session.replace_object_id();
        let frame = if self.drawing_edit_pose.is_some() {
            crate::commands::drawing::SourceFrame::BeforePlacement
        } else {
            crate::commands::drawing::SourceFrame::Owner
        };
        let event = if self.drawing_edit_pose.is_some() {
            match event {
                DrawingEvent::PointerMove { .. } => {
                    self.drawing_session = Some(session);
                    return true;
                }
                DrawingEvent::Click { .. } | DrawingEvent::DoubleClick { .. } => {
                    DrawingEvent::Finish
                }
                other => other,
            }
        } else {
            event
        };
        match session.handle(event) {
            Ok(DrawingUpdate::Active(_)) => {
                self.drawing_session = Some(session);
            }
            Ok(DrawingUpdate::Cancelled) => {
                self.drawing_edit_pose = None;
                self.tool = Tool::Select;
                self.notice = localization::text_for(
                    localization::locale_for_preference(self.preferences.display.language),
                    "journey.drawing.cancelled",
                );
            }
            Ok(DrawingUpdate::Committed(proposal)) => {
                let closed = proposal.closed;
                if self.adopt_drawing(kind, proposal, replace_object_id, frame) {
                    self.drawing_edit_pose = None;
                    // Drawing tools remain active for consecutive artwork, like the
                    // existing Rectangle and Ellipse tools. Escape returns to Select.
                    self.drawing_session = DrawingSession::new(DrawingSettings::new(kind)).ok();
                    if replace_object_id.is_none() {
                        if let Some(id) = self.selected {
                            self.bind_created_shape(id);
                        }
                    }
                    self.notice = localization::text_with_for(
                        localization::locale_for_preference(self.preferences.display.language),
                        "journey.drawing.created",
                        &[(
                            "shape",
                            drawing_kind_text(
                                localization::locale_for_preference(
                                    self.preferences.display.language,
                                ),
                                kind,
                            ),
                        )],
                    );
                } else {
                    session.retry_after_rejected_publication(closed);
                    self.drawing_session = Some(session);
                }
            }
            Err(error) => {
                self.fail_notice("drawing.notice.failed", error.to_string());
                self.drawing_session = Some(session);
            }
        }
        true
    }

    fn adopt_drawing(
        &mut self,
        kind: DrawingKind,
        proposal: DrawingProposal,
        replace_object_id: Option<u64>,
        frame: crate::commands::drawing::SourceFrame,
    ) -> bool {
        let before = self.doc.clone();
        let target = match replace_object_id {
            Some(object_id) => crate::commands::drawing::DrawingTarget::Update { object_id },
            None => crate::commands::drawing::DrawingTarget::Create {
                name: drawing_kind_label(kind).into(),
                location: self.doc.active_page.into(),
                layer_id: self.doc.active_layer_id(),
            },
        };
        let result = crate::commands::drawing::propose_generated(
            &self.doc,
            kind,
            &proposal,
            &target,
            frame,
            &std::sync::atomic::AtomicBool::new(false),
        );
        let prepared = match result {
            Ok(prepared) => prepared,
            Err(error) => {
                self.fail_notice("drawing.notice.failed", error);
                return false;
            }
        };
        let id = prepared.selection[0];
        if prepared.document == before {
            self.select_single(Some(id));
            return true;
        }
        self.doc = prepared.document;
        if self.commit_change(before) {
            self.select_single(Some(id));
            true
        } else {
            false
        }
    }

    pub(super) fn edit_selected_drawing(&mut self) -> bool {
        if !self.require_editable_selection() {
            return false;
        }
        let Some(id) = self.selected else {
            return false;
        };
        let source = self
            .doc
            .objects
            .iter()
            .find(|object| object.id == id)
            .and_then(|object| match &object.content_source {
                Some(ContentSource::Drawing(source)) => {
                    let mut source = (**source).clone();
                    let radial = matches!(
                        source.kind,
                        DrawingKind::RegularPolygon { .. }
                            | DrawingKind::Star { .. }
                            | DrawingKind::DualStar { .. }
                            | DrawingKind::ArcThreePoint
                            | DrawingKind::ArcCenterStartEnd { .. }
                    );
                    if radial {
                        return Some((source, Some(object.placement)));
                    }
                    for point in &mut source.points {
                        let p = object.placement.map_point(Point::new(point[0], point[1]));
                        *point = [p.x, p.y];
                    }
                    for handles in &mut source.handles {
                        for handle in handles {
                            let p = object.placement.map_point(Point::new(handle[0], handle[1]));
                            *handle = [p.x, p.y];
                        }
                    }
                    Some((source, None))
                }
                _ => None,
            });
        let Some((source, edit_pose)) = source else {
            self.notice = localization::text_for(
                localization::locale_for_preference(self.preferences.display.language),
                "journey.drawing.select_editable",
            );
            return false;
        };
        match DrawingSession::from_source(&source, id) {
            Ok(session) => {
                self.activate_tool(Tool::Drawing(source.kind));
                self.tool = Tool::Drawing(source.kind);
                self.drawing_session = Some(session);
                self.drawing_edit_pose = edit_pose;
                self.notice = localization::text_with_for(
                    localization::locale_for_preference(self.preferences.display.language),
                    "journey.drawing.editing",
                    &[(
                        "shape",
                        drawing_kind_text(
                            localization::locale_for_preference(self.preferences.display.language),
                            source.kind,
                        ),
                    )],
                );
                true
            }
            Err(error) => {
                self.fail_notice("drawing.notice.failed", error.to_string());
                false
            }
        }
    }
}

pub(super) fn drawing_hint_for(active: localization::UiLocale, kind: DrawingKind) -> String {
    localization::text_for(
        active,
        match kind {
            DrawingKind::Line => "journey.drawing.hint.line",
            DrawingKind::Polyline => "journey.drawing.hint.polyline",
            DrawingKind::RegularPolygon { .. } => "journey.drawing.hint.polygon",
            DrawingKind::Star { .. } => "journey.drawing.hint.star",
            DrawingKind::DualStar { .. } => "journey.drawing.hint.dual_star",
            DrawingKind::ArcThreePoint => "journey.drawing.hint.arc_three",
            DrawingKind::ArcCenterStartEnd { .. } => "journey.drawing.hint.arc_center",
            DrawingKind::BezierPath => "journey.drawing.hint.bezier",
            DrawingKind::BSpline { periodic: false } => "journey.drawing.hint.bspline",
            DrawingKind::BSpline { periodic: true } => "journey.drawing.hint.periodic",
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drawing::DrawingModifiers;

    #[test]
    fn invalid_drawing_input_retains_exact_details_and_can_recover_without_mutation() {
        for language in [
            crate::preferences::LanguagePreference::English,
            crate::preferences::LanguagePreference::Italian,
        ] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.preferences.display.language = language;
            let before = app.doc.clone();
            app.start_drawing(DrawingKind::Line);
            click(&mut app, f64::NAN, 0.);
            assert_eq!(app.notice, app.notice_text("drawing.notice.failed"));
            assert_eq!(app.notice_detail(), Some("the drawing point is not finite"));
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert_eq!(app.revision, 0);
            assert!(app.drawing_session.is_some());
            click(&mut app, 1., 2.);
            click(&mut app, 10., 20.);
            assert_eq!(app.doc.objects.len(), before.objects.len() + 1);
            assert_eq!(app.history.undo.len(), 1);
            app.drawing_event(DrawingEvent::Escape);
            assert_eq!(app.tool, Tool::Select);
        }
    }

    fn click(app: &mut Studio, x: f64, y: f64) {
        assert!(app.drawing_event(DrawingEvent::Click {
            world: Point::new(x, y),
            modifiers: DrawingModifiers::default(),
        }));
    }

    #[test]
    fn completed_line_is_adopted_as_one_document_transaction() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.start_drawing(DrawingKind::Line);
        click(&mut app, 10.25, 20.5);
        assert!(
            app.doc.objects.is_empty(),
            "preview must not mutate the document"
        );
        click(&mut app, 60.75, 45.125);

        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.history.undo.len(), 1);
        assert!(matches!(app.doc.objects[0].geometry, Geometry::Path { .. }));
        assert!(matches!(app.tool, Tool::Drawing(DrawingKind::Line)));

        app.history.undo(&mut app.doc);
        assert!(app.doc.objects.is_empty());
    }

    #[test]
    fn escape_cancels_preview_without_document_or_history_change() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.start_drawing(DrawingKind::Polyline);
        click(&mut app, 1.0, 2.0);
        click(&mut app, 3.0, 4.0);
        assert!(app.drawing_preview().is_some());
        assert!(app.drawing_event(DrawingEvent::Escape));
        assert!(app.doc.objects.is_empty());
        assert!(app.history.undo.is_empty());
        assert_eq!(app.tool, Tool::Select);
        assert!(app.drawing_session.is_none());
    }

    #[test]
    fn starting_a_drawing_uses_central_editor_exclusivity() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.open_calibration_editor();
        assert!(app.calibration_editor.is_some());
        app.start_drawing(DrawingKind::Line);
        assert!(app.calibration_editor.is_none());

        let id = app
            .doc
            .add("Nodes", Geometry::Rectangle, [10., 10.], [20., 20.]);
        app.select_single(Some(id));
        app.open_node_editor();
        assert!(app.node_editor.is_some());

        app.start_drawing(DrawingKind::Line);
        assert!(app.node_editor.is_none());
        assert!(matches!(app.tool, Tool::Drawing(DrawingKind::Line)));
        assert!(app.drawing_session.is_some());
    }

    #[test]
    fn reopening_bspline_replaces_same_object_in_one_undo() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.start_drawing(DrawingKind::BSpline { periodic: false });
        click(&mut app, 0., 0.);
        click(&mut app, 10., 8.);
        click(&mut app, 20., 0.);
        assert!(app.drawing_event(DrawingEvent::Finish));
        let id = app.selected.unwrap();
        let original = app
            .doc
            .objects
            .iter()
            .find(|object| object.id == id)
            .unwrap()
            .clone();
        let undo_before = app.history.undo.len();
        assert!(app.edit_selected_drawing());
        app.drawing_session
            .as_mut()
            .unwrap()
            .set_source_point(1, [10., 14.])
            .unwrap();
        assert!(app.drawing_event(DrawingEvent::Finish));
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.doc.objects[0].id, id);
        assert_ne!(app.doc.objects[0].path(), original.path());
        assert_eq!(app.history.undo.len(), undo_before + 1);
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc.objects[0], original);
    }

    #[test]
    fn drawing_reopen_preserves_existing_affine_placement() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.start_drawing(DrawingKind::BSpline { periodic: false });
        click(&mut app, 0., 0.);
        click(&mut app, 10., 8.);
        click(&mut app, 20., 0.);
        app.drawing_event(DrawingEvent::Finish);
        let id = app.selected.unwrap();
        let pose = crate::placement::AffinePlacement::new([0., 1., -1., 0., 80., 20.]).unwrap();
        app.doc
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .unwrap()
            .placement = pose;
        let before = app.doc.objects[0].clone();
        assert!(app.edit_selected_drawing());
        app.drawing_session
            .as_mut()
            .unwrap()
            .set_source_point(1, [72., 30.])
            .unwrap();
        app.drawing_event(DrawingEvent::Finish);
        let after = &app.doc.objects[0];
        assert_eq!(after.placement, pose);
        assert_ne!(after.local_path(), before.local_path());
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc.objects[0], before);
    }

    #[test]
    fn editing_polygon_sides_replaces_same_object_once() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.start_drawing(DrawingKind::RegularPolygon { sides: 3 });
        click(&mut app, 10., 10.);
        click(&mut app, 20., 10.);
        let id = app.selected.unwrap();
        let before = app.doc.objects[0].clone();
        let undo = app.history.undo.len();
        assert!(app.edit_selected_drawing());
        let session = app.drawing_session.as_mut().unwrap();
        let replacement = session.replace_object_id();
        session
            .set_kind_preserving_source(DrawingKind::RegularPolygon { sides: 7 })
            .unwrap();
        assert_eq!(session.replace_object_id(), replacement);
        app.drawing_event(DrawingEvent::Finish);
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.doc.objects[0].id, id);
        assert_eq!(
            app.doc.objects[0]
                .path()
                .elements()
                .iter()
                .filter(|element| matches!(element, kurbo::PathEl::LineTo(_)))
                .count(),
            6
        );
        assert_eq!(app.history.undo.len(), undo + 1);
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc.objects[0], before);
    }

    #[test]
    fn editing_bspline_periodicity_preserves_identity_and_points() {
        let context = egui::Context::default();
        let mut app = Studio::initialize(&context, false, None);
        app.start_drawing(DrawingKind::BSpline { periodic: false });
        click(&mut app, 0., 0.);
        click(&mut app, 10., 8.);
        click(&mut app, 20., 0.);
        app.drawing_event(DrawingEvent::Finish);
        let id = app.selected.unwrap();
        let undo = app.history.undo.len();
        assert!(app.edit_selected_drawing());
        let session = app.drawing_session.as_mut().unwrap();
        let points = session.source_points();
        session
            .set_kind_preserving_source(DrawingKind::BSpline { periodic: true })
            .unwrap();
        assert_eq!(session.source_points(), points);
        assert_eq!(session.replace_object_id(), Some(id));
        app.drawing_event(DrawingEvent::Finish);
        assert_eq!(app.doc.objects.len(), 1);
        assert_eq!(app.doc.objects[0].id, id);
        assert!(matches!(
            app.doc.objects[0].path().elements().last(),
            Some(kurbo::PathEl::ClosePath)
        ));
        assert_eq!(app.history.undo.len(), undo + 1);
        let Some(ContentSource::Drawing(source)) = &app.doc.objects[0].content_source else {
            panic!("drawing source")
        };
        assert_eq!(source.kind, DrawingKind::BSpline { periodic: true });
    }
    #[test]
    fn star_creation_affine_parameter_edit_and_undo_preserve_original_owner() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.start_drawing(DrawingKind::Star {
            tips: 5,
            inner_ratio: 0.5,
        });
        click(&mut app, 50., 50.);
        assert!(app.doc.objects.is_empty());
        click(&mut app, 60., 50.);
        assert_eq!(app.history.undo.len(), 1);
        assert_eq!(app.doc.objects.len(), 1);
        let id = app.doc.objects[0].id;
        app.doc.objects[0].placement =
            crate::placement::AffinePlacement::new([2., 0.3, 0.6, -1.5, 80., 70.]).unwrap();
        let before = app.doc.clone();
        assert!(app.edit_selected_drawing());
        let preview = app.drawing_preview().unwrap();
        for (a, b) in before.objects[0]
            .path()
            .elements()
            .iter()
            .zip(preview.path.elements())
        {
            match (a, b) {
                (
                    kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p),
                    kurbo::PathEl::MoveTo(q) | kurbo::PathEl::LineTo(q),
                ) => assert!(p.distance(*q) < 1e-10),
                _ => assert_eq!(a, b),
            }
        }
        app.drawing_session
            .as_mut()
            .unwrap()
            .set_kind_preserving_source(DrawingKind::Star {
                tips: 11,
                inner_ratio: 0.3,
            })
            .unwrap();
        app.drawing_event(DrawingEvent::Finish);
        assert_eq!(app.doc.objects.len(), 1);
        let after = &app.doc.objects[0];
        assert_eq!(
            (after.id, after.location, after.layer_id),
            (id, before.objects[0].location, before.objects[0].layer_id)
        );
        assert_eq!(after.placement, before.objects[0].placement);
        assert_eq!(after.path().elements().len(), 23);
        assert_eq!(app.history.undo.len(), 2);
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc, before);
    }
    #[test]
    fn parameter_edit_preview_preserves_affine_polygon_before_any_user_change() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.start_drawing(DrawingKind::RegularPolygon { sides: 5 });
        click(&mut app, 50., 50.);
        click(&mut app, 60., 50.);
        app.doc.objects[0].placement =
            crate::placement::AffinePlacement::new([2., 0.3, 0.6, -1.5, 80., 70.]).unwrap();
        let before = app.doc.clone();
        assert!(app.edit_selected_drawing());
        let preview = app.drawing_preview().unwrap();
        let original = before.objects[0].path();
        assert_eq!(original.elements().len(), preview.path.elements().len());
        for (index, (a, b)) in original
            .elements()
            .iter()
            .zip(preview.path.elements())
            .enumerate()
        {
            match (a, b) {
                (
                    kurbo::PathEl::MoveTo(p) | kurbo::PathEl::LineTo(p),
                    kurbo::PathEl::MoveTo(q) | kurbo::PathEl::LineTo(q),
                ) => assert!(
                    p.distance(*q) < 1e-10,
                    "Unchanged source preview moved vertex {index} by {} mm",
                    p.distance(*q)
                ),
                _ => assert_eq!(a, b),
            }
        }
        assert_eq!(app.doc, before);
    }
    #[test]
    fn radial_hover_noop_and_tool_switch_preserve_original_source_and_history() {
        use crate::drawing::ArcDirection;
        use kurbo::ParamCurve;
        for kind in [
            DrawingKind::RegularPolygon { sides: 5 },
            DrawingKind::Star {
                tips: 7,
                inner_ratio: 0.37,
            },
            DrawingKind::DualStar {
                pairs: 5,
                inner_ratio: 0.29,
                secondary_ratio: 0.68,
            },
            DrawingKind::ArcThreePoint,
            DrawingKind::ArcCenterStartEnd {
                direction: ArcDirection::Clockwise,
            },
        ] {
            let ctx = egui::Context::default();
            let mut app = Studio::initialize(&ctx, false, None);
            app.start_drawing(kind);
            match kind {
                DrawingKind::RegularPolygon { .. }
                | DrawingKind::Star { .. }
                | DrawingKind::DualStar { .. } => {
                    click(&mut app, 50., 50.);
                    click(&mut app, 60., 50.);
                }
                DrawingKind::ArcThreePoint => {
                    click(&mut app, 60., 50.);
                    click(&mut app, 57., 57.);
                    click(&mut app, 50., 60.);
                }
                _ => {
                    click(&mut app, 50., 50.);
                    click(&mut app, 60., 50.);
                    click(&mut app, 50., 60.);
                }
            }
            app.doc.objects[0].placement =
                crate::placement::AffinePlacement::new([2., 0.3, 0.6, -1.5, 80., 100.]).unwrap();
            let before = app.doc.clone();
            let undo = app.history.undo.len();
            assert!(app.edit_selected_drawing());
            app.drawing_event(DrawingEvent::PointerMove {
                world: Point::new(200., 200.),
                modifiers: DrawingModifiers { shift: true },
            });
            let preview = app.drawing_preview().unwrap();
            let expected = before.objects[0].path();
            let expected = expected.segments().collect::<Vec<_>>();
            let actual = preview.path.segments().collect::<Vec<_>>();
            assert_eq!(expected.len(), actual.len());
            for (a, b) in expected.iter().zip(&actual) {
                for t in [0., 0.25, 0.5, 0.75, 1.] {
                    assert!(a.eval(t).distance(b.eval(t)) < 1e-10);
                }
            }
            app.drawing_event(DrawingEvent::Finish);
            assert_eq!(app.doc, before, "no-op {kind:?}");
            assert_eq!(app.history.undo.len(), undo);
            assert!(app.drawing_edit_pose.is_none());
            assert!(app.drawing_session.as_ref().unwrap().is_active());
            assert!(app.edit_selected_drawing());
            app.activate_tool(Tool::Ellipse);
            assert!(app.drawing_edit_pose.is_none());
            assert!(app.drawing_session.is_none());
            assert_eq!(app.doc, before);
        }
    }
    #[test]
    fn radial_failed_publication_keeps_a_retryable_complete_draft() {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.start_drawing(DrawingKind::RegularPolygon { sides: 5 });
        click(&mut app, 50., 50.);
        click(&mut app, 60., 50.);
        let before = app.doc.clone();
        let layer = app.doc.objects[0].layer_id;
        assert!(app.edit_selected_drawing());
        app.drawing_session
            .as_mut()
            .unwrap()
            .set_kind_preserving_source(DrawingKind::RegularPolygon { sides: 7 })
            .unwrap();
        app.doc.objects[0].layer_id = u64::MAX;
        app.drawing_event(DrawingEvent::Finish);
        assert!(app.drawing_edit_pose.is_some());
        assert!(
            app.drawing_session.as_ref().unwrap().can_finish(),
            "failed publication must retain an active complete draft"
        );
        app.doc.objects[0].layer_id = layer;
        app.drawing_event(DrawingEvent::Finish);
        assert_ne!(app.doc, before);
        assert_eq!(app.history.undo.len(), 2);
        assert!(app.drawing_edit_pose.is_none());
        app.history.undo(&mut app.doc);
        assert_eq!(app.doc, before);
    }
    #[test]
    #[ignore = "writes coordinator-owned radial native fixtures to a new explicit directory"]
    fn write_radial513_native_fixture() {
        let directory = std::path::PathBuf::from(
            std::env::var("SPARKLINE_RADIAL_FIXTURE_DIR").expect("new fixture directory"),
        );
        std::fs::create_dir(&directory).unwrap();
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.start_drawing(DrawingKind::RegularPolygon { sides: 5 });
        click(&mut app, 50., 50.);
        click(&mut app, 60., 50.);
        app.doc.objects[0].placement =
            crate::placement::AffinePlacement::new([2., 0.3, 0.6, -1.5, 50., 160.]).unwrap();
        app.start_drawing(DrawingKind::Star {
            tips: 7,
            inner_ratio: 0.35,
        });
        click(&mut app, 50., 140.);
        click(&mut app, 65., 140.);
        app.doc.name = "Radial source-frame qualification".into();
        app.doc.save(&directory.join("radial513.spark")).unwrap();
        std::fs::write(
            directory.join("expected-document.json"),
            serde_json::to_vec_pretty(&app.doc).unwrap(),
        )
        .unwrap();
    }
}
