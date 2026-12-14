use super::*;
use crate::{
    commands::path_editing::adopt_paths, document::Geometry, path_editing::PathEditProposal,
};
use kurbo::ParamCurve;
fn app() -> (Studio, Pick) {
    app_for(false)
}
fn app_for(overlap: bool) -> (Studio, Pick) {
    let mut a = Studio::initialize(&egui::Context::default(), false, None);
    let mut owners = Vec::new();
    for (name, points) in [
        ("Target", [(0., 0.), (30., 0.)]),
        ("Left", [(10., -5.), (10., 5.)]),
        ("Right", [(20., -5.), (20., 5.)]),
    ] {
        let points = if overlap && name == "Left" {
            [(5., 0.), (25., 0.)]
        } else {
            points
        };
        let owner = a.doc.add(name, Geometry::Rectangle, [0., 0.], [1., 1.]);
        let mut path = kurbo::BezPath::new();
        path.move_to(points[0]);
        path.line_to(points[1]);
        adopt_paths(
            &mut a.doc,
            &PathEditProposal {
                source_ids: vec![owner],
                replacements: vec![path],
                removed: vec![],
                bridge_anchors: vec![],
                tolerance_mm: 0.001,
                diagnostics: vec![],
            },
        )
        .unwrap();
        owners.push(owner);
    }
    a.selected = Some(owners[0]);
    a.selection = BTreeSet::from([owners[0], owners[1]]);
    a.open_node_editor();
    a.node_editor.as_mut().unwrap().action = NodeAction::Trim;
    let pick = Pick {
        owner: owners[0],
        segment: NodeId {
            subpath: 0,
            index: 0,
        },
        t: 0.5,
    };
    (a, pick)
}
fn ready(a: &mut Studio, pick: Pick) {
    let ctx = egui::Context::default();
    a.node_trim_hover(Some(pick));
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        a.node_trim_update(&ctx);
        if a.node_editor
            .as_ref()
            .unwrap()
            .trimming
            .as_ref()
            .is_some_and(|s| s.ready.is_some())
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Trim preview did not finish"
        );
        std::thread::yield_now();
    }
    assert!(a
        .node_editor
        .as_ref()
        .unwrap()
        .trimming
        .as_ref()
        .unwrap()
        .ready
        .as_ref()
        .unwrap()
        .1
        .is_ok());
}
#[test]
fn pending_click_never_queues_a_future_unseen_removal() {
    let (mut a, pick) = app();
    let before = a.doc.clone();
    a.node_trim_hover(Some(pick));
    a.node_trim_click(Some(pick));
    ready(&mut a, pick);
    assert_eq!(a.doc, before);
    assert!(a.history.undo.is_empty());
    assert!(a.node_editor.as_ref().unwrap().models_committed());
}
#[test]
fn current_red_span_adopts_one_owner_once_and_restores_exact_group_history() {
    let (mut a, pick) = app();
    let before = a.doc.clone();
    ready(&mut a, pick);
    assert_eq!(a.doc, before);
    a.node_trim_click(Some(pick));
    assert!(a.node_editor.as_ref().unwrap().arrangement_job.is_some());
    assert_eq!(a.doc, before);
    a.finish_node_jobs();
    assert_eq!(a.history.undo.len(), 1);
    assert_eq!(a.doc.objects.len(), 3);
    assert_eq!(a.doc.objects[1..], before.objects[1..]);
    assert_eq!(a.doc.objects[0].id, pick.owner);
    let model = NodeModel::from_path(&a.doc.objects[0].path()).unwrap();
    assert_eq!(model.subpaths().len(), 2);
    let after = a.doc.clone();
    a.node_workbench_history(false);
    assert_eq!(a.doc, before);
    a.node_workbench_history(true);
    assert_eq!(a.doc, after);
}
#[test]
fn replaced_hover_and_old_ready_result_cannot_publish_the_previous_interval() {
    let (mut a, pick) = app();
    let before = a.doc.clone();
    ready(&mut a, pick);
    let next = Pick { t: 0.2, ..pick };
    a.node_trim_hover(Some(next));
    assert!(a
        .node_editor
        .as_ref()
        .unwrap()
        .trimming
        .as_ref()
        .unwrap()
        .ready
        .is_none());
    a.node_trim_click(Some(pick));
    a.node_trim_click(Some(next));
    assert_eq!(a.doc, before);
    assert!(a.history.undo.is_empty());
    ready(&mut a, next);
    a.node_trim_click(Some(next));
    a.finish_node_jobs();
    let path = a.doc.objects[0].path();
    let segments: Vec<_> = path.segments().collect();
    assert_eq!(segments.first().unwrap().start(), Point::new(10., 0.));
    assert_eq!(segments.last().unwrap().end(), Point::new(30., 0.));
}
#[test]
fn escape_and_lost_target_cancel_preview_without_late_document_mutation() {
    let (mut a, pick) = app();
    let before = a.doc.clone();
    a.node_trim_hover(Some(pick));
    a.node_trim_update(&egui::Context::default());
    a.node_workbench_escape();
    assert!(a.node_editor.as_ref().unwrap().trimming.is_none());
    assert_eq!(a.node_editor.as_ref().unwrap().action, NodeAction::Select);
    a.node_trim_update(&egui::Context::default());
    assert_eq!(a.doc, before);
    assert!(a.history.undo.is_empty());
    a.node_editor.as_mut().unwrap().action = NodeAction::Trim;
    ready(&mut a, pick);
    a.node_trim_hover(None);
    a.node_trim_click(Some(pick));
    assert_eq!(a.doc, before);
    assert!(a.history.undo.is_empty());
}
#[test]
fn changed_revision_model_or_peer_selection_rejects_a_ready_preview() {
    for mode in 0..3 {
        let (mut a, pick) = app();
        let before = a.doc.clone();
        ready(&mut a, pick);
        match mode {
            0 => a.revision += 1,
            1 => {
                a.node_editor
                    .as_mut()
                    .unwrap()
                    .model
                    .move_anchor(
                        NodeId {
                            subpath: 0,
                            index: 0,
                        },
                        Point::new(-1., 0.),
                    )
                    .unwrap();
            }
            _ => {
                a.node_editor.as_mut().unwrap().peers[0]
                    .selected
                    .insert(NodeId {
                        subpath: 0,
                        index: 0,
                    });
            }
        }
        a.node_trim_click(Some(pick));
        assert_eq!(a.doc, before);
        assert!(a.history.undo.is_empty());
        a.node_trim_update(&egui::Context::default());
        assert!(a.node_editor.as_ref().unwrap().trimming.is_none());
    }
}

#[test]
fn click_on_a_failed_preview_keeps_its_failure_reason_instead_of_waiting_forever() {
    let (mut a, pick) = app_for(true);
    let before = a.doc.clone();
    let ctx = egui::Context::default();
    crate::app::localization::set_locale(
        &ctx,
        crate::app::localization::locale_for_preference(a.preferences.display.language),
    );
    a.node_trim_hover(Some(pick));
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        a.node_trim_update(&ctx);
        if a.node_editor
            .as_ref()
            .unwrap()
            .trimming
            .as_ref()
            .is_some_and(|s| s.ready.is_some())
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::yield_now();
    }
    assert!(a
        .node_editor
        .as_ref()
        .unwrap()
        .trimming
        .as_ref()
        .unwrap()
        .ready
        .as_ref()
        .unwrap()
        .1
        .is_err());
    let failure = a.notice.clone();
    a.node_trim_click(Some(pick));
    assert_eq!(
        a.notice, failure,
        "A completed failed preview cannot become a pending-wait message"
    );
    assert_eq!(a.doc, before);
    assert!(a.history.undo.is_empty());
}

fn extension_app() -> (Studio, extending::Target) {
    let (mut a, pick) = app();
    a.node_editor = None;
    let mut path = kurbo::BezPath::new();
    path.move_to((0., 0.));
    path.line_to((5., 0.));
    adopt_paths(
        &mut a.doc,
        &PathEditProposal {
            source_ids: vec![pick.owner],
            replacements: vec![path],
            removed: vec![],
            bridge_anchors: vec![],
            tolerance_mm: 0.001,
            diagnostics: vec![],
        },
    )
    .unwrap();
    a.selection = BTreeSet::from([pick.owner]);
    a.selected = Some(pick.owner);
    a.open_node_editor();
    a.node_editor.as_mut().unwrap().action = NodeAction::Extend;
    let target = extending::Target {
        owner: pick.owner,
        endpoint: NodeId {
            subpath: 0,
            index: 1,
        },
    };
    a.node_extend_click(
        Some((
            target.owner,
            NodeHit::Control(DragTarget::Anchor(target.endpoint)),
        )),
        Point::new(5., 0.),
        1.,
    );
    assert_eq!(a.node_editor.as_ref().unwrap().extend_target, Some(target));
    (a, target)
}
fn extension_ready(a: &mut Studio, point: Point) {
    a.node_extend_hover(Some(point), 1.);
    let ctx = egui::Context::default();
    crate::app::localization::set_locale(
        &ctx,
        crate::app::localization::locale_for_preference(a.preferences.display.language),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        a.node_trim_update(&ctx);
        if a.node_editor
            .as_ref()
            .unwrap()
            .trimming
            .as_ref()
            .is_some_and(|s| s.ready.is_some())
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Extension preview timeout"
        );
        std::thread::yield_now();
    }
}
#[test]
fn extend_external_boundary_preview_click_and_history_preserve_unselected_owners() {
    let (mut a, target) = extension_app();
    let before = a.doc.clone();
    let point = Point::new(20., 0.);
    extension_ready(&mut a, point);
    assert_eq!(a.doc, before);
    assert!(a
        .node_editor
        .as_ref()
        .unwrap()
        .trimming
        .as_ref()
        .unwrap()
        .ready
        .as_ref()
        .unwrap()
        .1
        .is_ok());
    a.node_extend_click(None, point, 1.);
    assert!(a.node_editor.as_ref().unwrap().arrangement_job.is_some());
    assert_eq!(a.doc, before);
    a.finish_node_jobs();
    assert_eq!(a.history.undo.len(), 1);
    assert_eq!(a.doc.objects[0].id, target.owner);
    assert_eq!(
        a.doc.objects[0].path().segments().last().unwrap().end(),
        point
    );
    assert_eq!(a.doc.objects[1..], before.objects[1..]);
    assert!(a.node_editor.as_ref().unwrap().extend_target.is_none());
    let after = a.doc.clone();
    a.node_workbench_history(false);
    assert_eq!(a.doc, before);
    a.node_workbench_history(true);
    assert_eq!(a.doc, after);
}
#[test]
fn extend_pending_changed_probe_stale_revision_and_escape_never_queue_an_edit() {
    for mode in 0..4 {
        let (mut a, _) = extension_app();
        let before = a.doc.clone();
        let point = Point::new(20., 0.);
        match mode {
            0 => {
                a.node_extend_hover(Some(point), 1.);
                a.node_extend_click(None, point, 1.);
                extension_ready(&mut a, point);
            }
            1 => {
                extension_ready(&mut a, point);
                a.node_extend_click(None, Point::new(10., 0.), 1.);
            }
            2 => {
                extension_ready(&mut a, point);
                a.revision += 1;
                a.node_extend_click(None, point, 1.);
            }
            _ => {
                extension_ready(&mut a, point);
                a.node_workbench_escape();
                a.node_trim_update(&egui::Context::default());
                assert_eq!(a.node_editor.as_ref().unwrap().action, NodeAction::Select);
                assert!(a.node_editor.as_ref().unwrap().extend_target.is_none());
            }
        }
        assert_eq!(a.doc, before);
        assert!(a.history.undo.is_empty());
    }
    let (mut a, _) = extension_app();
    a.node_workbench_escape();
    assert_eq!(a.node_editor.as_ref().unwrap().action, NodeAction::Select);
    assert!(a.node_editor.as_ref().unwrap().extend_target.is_none());
}
#[test]
fn extend_failed_boundary_click_retains_its_reason_without_mutation() {
    let (mut a, _) = extension_app();
    a.doc.objects[2].visible = false;
    let before = a.doc.clone();
    let point = Point::new(20., 0.);
    extension_ready(&mut a, point);
    assert!(a
        .node_editor
        .as_ref()
        .unwrap()
        .trimming
        .as_ref()
        .unwrap()
        .ready
        .as_ref()
        .unwrap()
        .1
        .is_err());
    let failure = a.notice.clone();
    a.node_extend_click(None, point, 1.);
    assert_eq!(a.notice, failure);
    assert_eq!(a.doc, before);
    assert!(a.history.undo.is_empty());
}
#[test]
fn extend_closed_or_interior_anchor_is_not_an_endpoint_choice() {
    let (mut a, target) = extension_app();
    a.node_editor.as_mut().unwrap().extend_target = None;
    let mut path = kurbo::BezPath::new();
    path.move_to((0., 0.));
    path.line_to((5., 0.));
    path.line_to((10., 0.));
    let model = NodeModel::from_path(&path).unwrap();
    let e = a.node_editor.as_mut().unwrap();
    e.model = model.clone();
    e.committed = model;
    let before = a.doc.clone();
    a.node_extend_click(
        Some((
            target.owner,
            NodeHit::Control(DragTarget::Anchor(target.endpoint)),
        )),
        Point::new(5., 0.),
        1.,
    );
    assert!(a.node_editor.as_ref().unwrap().extend_target.is_none());
    a.node_editor
        .as_mut()
        .unwrap()
        .model
        .close_subpath(0)
        .unwrap();
    a.node_extend_click(
        Some((
            target.owner,
            NodeHit::Control(DragTarget::Anchor(NodeId {
                subpath: 0,
                index: 0,
            })),
        )),
        Point::new(0., 0.),
        1.,
    );
    assert!(a.node_editor.as_ref().unwrap().extend_target.is_none());
    assert_eq!(a.doc, before);
}

#[test]
fn choosing_extend_endpoint_keeps_boundary_hint_until_the_pointer_leaves() {
    let (mut a, _) = extension_app();
    let before = a.doc.clone();
    let hint = a.notice.clone();
    a.node_extend_hover(Some(Point::new(5., 0.)), 1.);
    assert!(
        a.node_editor.as_ref().unwrap().trimming.is_none(),
        "Choosing an endpoint is not yet an invalid boundary request"
    );
    assert_eq!(a.notice, hint);
    assert_eq!(a.doc, before);
}

fn angle_app(end: Point) -> (Studio, Request) {
    let (mut a, target) = extension_app();
    a.node_editor = None;
    let mut p = kurbo::BezPath::new();
    p.move_to((0., 0.));
    p.line_to(end);
    adopt_paths(
        &mut a.doc,
        &PathEditProposal {
            source_ids: vec![target.owner],
            replacements: vec![p],
            removed: vec![],
            bridge_anchors: vec![],
            tolerance_mm: 0.001,
            diagnostics: vec![],
        },
    )
    .unwrap();
    a.selection = a.doc.objects.iter().take(2).map(|o| o.id).collect();
    a.selected = Some(target.owner);
    a.open_node_editor();
    let e = a.node_editor.as_mut().unwrap();
    e.action = NodeAction::Angle;
    e.selected.insert(NodeId {
        subpath: 0,
        index: 0,
    });
    e.peers[0].selected.insert(NodeId {
        subpath: 0,
        index: 1,
    });
    (
        a,
        Request::Angle(crate::commands::node_editing::angle::Pick {
            owner: target.owner,
            segment: NodeId {
                subpath: 0,
                index: 0,
            },
        }),
    )
}
fn angle_ready(a: &mut Studio, request: Request) {
    a.node_repair_hover(Some(request));
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        a.node_trim_update(&egui::Context::default());
        if a.node_editor
            .as_ref()
            .unwrap()
            .trimming
            .as_ref()
            .is_some_and(|s| s.ready.is_some())
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "Angle preview timeout"
        );
        std::thread::yield_now();
    }
    assert!(a
        .node_editor
        .as_ref()
        .unwrap()
        .trimming
        .as_ref()
        .unwrap()
        .ready
        .as_ref()
        .unwrap()
        .1
        .is_ok());
}
#[test]
fn angle_preview_one_owner_commit_preserves_node_selection_peer_and_exact_history() {
    let (mut a, request) = angle_app(Point::new(5., 1.5));
    let before = a.doc.clone();
    let selected = a.node_editor.as_ref().unwrap().selected.clone();
    let peer = a.node_editor.as_ref().unwrap().peers[0].clone();
    angle_ready(&mut a, request);
    assert_eq!(a.doc, before);
    a.node_repair_click(Some(request));
    a.finish_node_jobs();
    assert_eq!(a.history.undo.len(), 1);
    assert_eq!(a.doc.objects[1..], before.objects[1..]);
    assert_eq!(a.node_editor.as_ref().unwrap().selected, selected);
    assert_eq!(
        a.node_editor.as_ref().unwrap().peers[0].selected,
        peer.selected
    );
    let after = a.doc.clone();
    a.node_workbench_history(false);
    assert_eq!(a.doc, before);
    a.node_workbench_history(true);
    assert_eq!(a.doc, after);
}
#[test]
fn angle_pending_stale_hover_tool_and_escape_cannot_apply_a_future_result() {
    for mode in 0..5 {
        let (mut a, request) = angle_app(Point::new(5., 1.5));
        let before = a.doc.clone();
        if mode == 0 {
            a.node_repair_hover(Some(request));
            a.node_repair_click(Some(request));
            angle_ready(&mut a, request);
        } else {
            angle_ready(&mut a, request);
            match mode {
                1 => {
                    a.revision += 1;
                    a.node_repair_click(Some(request));
                }
                2 => {
                    a.node_repair_hover(None);
                    a.node_repair_click(Some(request));
                }
                3 => {
                    a.node_editor.as_mut().unwrap().action = NodeAction::Trim;
                    a.node_repair_click(Some(request));
                }
                _ => {
                    a.node_workbench_escape();
                    assert!(a.node_editor.as_ref().unwrap().trimming.is_none());
                }
            }
        }
        assert_eq!(a.doc, before);
        assert!(a.history.undo.is_empty());
    }
}
#[test]
fn angle_already_aligned_click_is_an_exact_noop_without_a_history_entry() {
    let (mut a, request) = angle_app(Point::new(5., 0.));
    let before = a.doc.clone();
    angle_ready(&mut a, request);
    a.node_repair_click(Some(request));
    a.finish_node_jobs();
    assert_eq!(a.doc, before);
    assert!(a.history.undo.is_empty());
}

#[test]
fn angle_failed_curve_hover_and_click_keep_the_same_localized_typed_reason() {
    use crate::app::localization::{self, UiLocale};
    use crate::preferences::LanguagePreference;
    for (locale, language) in [
        (UiLocale::English, LanguagePreference::English),
        (UiLocale::Italian, LanguagePreference::Italian),
    ] {
        let (mut a, request) = angle_app(Point::new(5., 1.5));
        let Request::Angle(pick) = request else {
            unreachable!()
        };
        a.node_editor = None;
        let mut p = kurbo::BezPath::new();
        p.move_to((0., 0.));
        p.curve_to((1., 3.), (4., -2.), (5., 1.5));
        adopt_paths(
            &mut a.doc,
            &PathEditProposal {
                source_ids: vec![pick.owner],
                replacements: vec![p],
                removed: vec![],
                bridge_anchors: vec![],
                tolerance_mm: 0.001,
                diagnostics: vec![],
            },
        )
        .unwrap();
        a.open_node_editor();
        a.node_editor.as_mut().unwrap().action = NodeAction::Angle;
        a.preferences.display.language = language;
        let ctx = egui::Context::default();
        localization::set_locale(&ctx, locale);
        let before = a.doc.clone();
        a.node_repair_hover(Some(request));
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            a.node_trim_update(&ctx);
            if a.node_editor
                .as_ref()
                .unwrap()
                .trimming
                .as_ref()
                .is_some_and(|s| s.ready.is_some())
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "typed angle failure timeout"
            );
            std::thread::yield_now();
        }
        let reason = localization::text(&ctx, "node.angle.reason.segment");
        assert_eq!(
            a.node_editor.as_ref().unwrap().error.as_ref(),
            Some(&reason)
        );
        assert_eq!(
            a.node_editor
                .as_ref()
                .unwrap()
                .trimming
                .as_ref()
                .unwrap()
                .outcome(),
            Some(false)
        );
        let notice = format!(
            "{}: {reason}",
            localization::text(&ctx, "node.angle.failed")
        );
        assert_eq!(a.notice, notice);
        a.node_repair_click(Some(request));
        assert_eq!(a.notice, notice);
        assert_eq!(a.doc, before);
        assert!(a.history.undo.is_empty());
    }
}
