use super::*;
use crate::document::Geometry;

fn fixture() -> Studio {
    let mut app = Studio::initialize(&egui::Context::default(), false, None);
    app.doc
        .add("Target", Geometry::Rectangle, [0., 0.], [20., 20.]);
    app.preferences.display.language = crate::preferences::LanguagePreference::English;
    app.select_single(Some(1));
    app.open_node_editor();
    app.node_editor.as_mut().unwrap().action = NodeAction::Delete;
    app.offset = Vec2::new(100., 100.);
    app.zoom = 2.;
    app
}
fn request(segment: bool) -> Request {
    let id = NodeId {
        subpath: 0,
        index: 0,
    };
    Request::Delete {
        owner: 1,
        target: if segment {
            deleting::Target::Segment(id)
        } else {
            deleting::Target::Anchor(id)
        },
    }
}
fn ready(app: &mut Studio, segment: bool) {
    app.node_repair_hover(Some(request(segment)));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        app.node_trim_update(&egui::Context::default());
        if app
            .node_editor
            .as_ref()
            .unwrap()
            .trimming
            .as_ref()
            .is_some_and(|s| s.ready.is_some())
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
}
#[test]
fn escape_releases_only_the_owned_ready_caption_and_preserves_source() {
    for newer in [false, true] {
        let mut app = fixture();
        let before = app.doc.clone();
        ready(&mut app, false);
        assert_eq!(app.notice, app.notice_text("node.delete_preview.ready"));
        if newer {
            app.notice = "New operation status".into();
        }
        app.node_workbench_escape();
        assert_eq!(app.node_editor.as_ref().unwrap().action, NodeAction::Select);
        assert_eq!(
            app.notice,
            if newer {
                "New operation status".into()
            } else {
                app.notice_text("node.notice.instructions")
            }
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
#[test]
fn target_loss_revision_visibility_and_tool_changes_release_old_caption() {
    for change in 0..5 {
        let mut app = fixture();
        let before = app.doc.clone();
        ready(&mut app, false);
        match change {
            0 => app.node_repair_hover(None),
            1 => {
                app.revision += 1;
            }
            2 => {
                visibility::toggle(app.node_editor.as_mut().unwrap());
            }
            3 => {
                app.node_editor.as_mut().unwrap().action = NodeAction::Select;
            }
            _ => app.node_repair_hover(Some(Request::Delete {
                owner: 1,
                target: deleting::Target::Segment(NodeId {
                    subpath: 0,
                    index: 1,
                }),
            })),
        }
        app.node_trim_update(&egui::Context::default());
        assert_ne!(
            app.notice,
            app.notice_text("node.delete_preview.ready"),
            "old ready caption survived change {change}"
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
}
#[test]
fn failed_minimum_preview_caption_is_released_without_erasing_newer_status() {
    let mut app = fixture();
    app.node_editor
        .as_mut()
        .unwrap()
        .model
        .delete_node(NodeId {
            subpath: 0,
            index: 0,
        })
        .unwrap();
    app.node_workbench_sync();
    app.finish_node_jobs();
    let before = app.doc.clone();
    let undo = app.history.undo.len();
    ready(&mut app, false);
    let caption = app.notice.clone();
    assert!(caption.contains(&app.notice_text("node.delete_preview.failed")));
    app.node_repair_hover(None);
    app.node_trim_update(&egui::Context::default());
    assert_ne!(app.notice, caption);
    assert_eq!(app.doc, before);
    assert_eq!(app.history.undo.len(), undo);
}
fn strokes(shape: &egui::Shape, result: &mut Vec<(Color32, f32)>) {
    match shape {
        egui::Shape::Vec(children) => {
            for s in children {
                strokes(s, result);
            }
        }
        egui::Shape::LineSegment { stroke, .. } => result.push((stroke.color, stroke.width)),
        egui::Shape::Path(p) => {
            if let egui::epaint::ColorMode::Solid(color) = &p.stroke.color {
                result.push((*color, p.stroke.width));
            }
        }
        _ => {}
    }
}
fn paint(app: &Studio) -> Vec<(Color32, f32)> {
    let ctx = egui::Context::default();
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600., 400.))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(600., 400.));
                app.paint_node_trim(ui.painter(), rect);
                app.paint_node_workbench_hover(ui.painter(), rect);
            });
        },
    );
    let mut result = Vec::new();
    for clipped in out.shapes {
        strokes(&clipped.shape, &mut result);
    }
    result
}
#[test]
fn current_deletion_dashes_are_not_covered_by_the_later_orange_segment_hover() {
    let mut app = fixture();
    ready(&mut app, true);
    app.node_editor.as_mut().unwrap().hover = Some(NodeHit::Segment(
        NodeId {
            subpath: 0,
            index: 0,
        },
        0.5,
    ));
    let before = app.doc.clone();
    let ink = paint(&app);
    assert!(
        ink.iter()
            .filter(|(color, _)| *color == Color32::RED)
            .count()
            > 1,
        "expected multiple removal dashes"
    );
    assert!(
        !ink.contains(&(ORANGE, 3.)),
        "generic orange hover overpaints the removal dashes"
    );
    app.revision += 1;
    let stale = paint(&app);
    assert!(stale.contains(&(ORANGE, 3.)));
    assert!(!stale.iter().any(|(color, _)| *color == Color32::RED));
    app.revision -= 1;
    app.node_editor.as_mut().unwrap().trimming = None;
    assert!(
        paint(&app).contains(&(ORANGE, 3.)),
        "ordinary segment hover must remain when no preview is ready"
    );
    app.node_repair_hover(Some(request(true)));
    let pending = paint(&app);
    assert!(pending.contains(&(ORANGE, 3.)));
    assert!(!pending.iter().any(|(color, _)| *color == Color32::RED));
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn cancelling_a_pending_preview_releases_its_working_caption_without_late_publication() {
    let mut app = fixture();
    let before = app.doc.clone();
    // Hold the real resource permit to reproduce deferred worker admission.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let permit = loop {
        if RUNNING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            break Permit;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    };
    app.node_repair_hover(Some(request(false)));
    app.node_trim_update(&egui::Context::default());
    assert!(app
        .node_editor
        .as_ref()
        .unwrap()
        .trimming
        .as_ref()
        .unwrap()
        .job
        .is_none());
    assert_eq!(app.doc, before);
    drop(permit);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        app.node_trim_update(&egui::Context::default());
        if app
            .node_editor
            .as_ref()
            .unwrap()
            .trimming
            .as_ref()
            .unwrap()
            .job
            .is_some()
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(app.notice, app.notice_text("node.delete_preview.working"));
    let cancel = app
        .node_editor
        .as_ref()
        .unwrap()
        .trimming
        .as_ref()
        .unwrap()
        .job
        .as_ref()
        .unwrap()
        .cancel
        .clone();
    app.node_workbench_escape();
    assert!(cancel.load(Ordering::Acquire));
    assert_eq!(app.notice, app.notice_text("node.notice.instructions"));
    app.node_trim_update(&egui::Context::default());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}
