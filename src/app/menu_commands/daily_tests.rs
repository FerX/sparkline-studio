//! Integrated daily command access; no separate mutation path for menu hosts.
use super::super::*;
use super::tests::{fixture, item};
use crate::native_menu::Action;

fn press(ctx: &egui::Context, app: &mut Studio, key: egui::Key) {
    let _ = ctx.run(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| app.shortcuts(ctx),
    );
}

#[test]
fn selection_edits_wait_for_an_arrangement_to_be_adopted() {
    let (ctx, mut app) = fixture();
    app.select_single(Some(1));
    let before = app.doc.clone();
    let revision = app.revision;
    app.place_selection_reference(4, None);
    assert!(app.arrangement_job.is_some());

    let menu = app.menu_snapshot(&ctx);
    for action in [
        Action::NudgeRight,
        Action::ConvertPath,
        Action::AssignActiveLayer,
        Action::UnassignProcessing,
        Action::EditNodes,
        Action::Offset,
        Action::BooleanUnion,
        Action::ContinuousScissors,
        Action::Duplicate,
        Action::AdvancedDuplicate,
        Action::Delete,
        Action::DrawRectangle,
        Action::SelectTool,
        Action::PanTool,
        Action::Measurement,
        Action::Symbols,
        Action::CreateText,
        Action::VariableText,
        Action::ImportImage,
    ] {
        assert!(!item(&menu, action).enabled, "{action:?}");
        assert!(!app.dispatch_menu(&ctx, action), "{action:?}");
    }
    app.capture_artwork_context(&ctx, [50., 15.]);
    assert_eq!(app.selected_ids(), [1]);
    app.request_palette_entry(&ctx, Some(crate::palette::PaletteKey::Red), None);
    press(&ctx, &mut app, egui::Key::V);
    press(&ctx, &mut app, egui::Key::H);
    assert_eq!(app.tool, Tool::Select);
    assert!(app.modifier.is_none() && app.node_editor.is_none());
    assert_eq!(app.doc, before);
    assert_eq!(app.revision, revision);
    assert!(app.history.undo.is_empty());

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
fn editor_intents_preserve_a_polyline_with_acquired_points() {
    use crate::drawing::{DrawingEvent, DrawingKind, DrawingModifiers};

    let (ctx, mut app) = fixture();
    app.select_single(Some(1));
    app.start_drawing(DrawingKind::Polyline);
    for point in [Point::new(20., 20.), Point::new(40., 30.)] {
        app.drawing_event(DrawingEvent::Click {
            world: point,
            modifiers: DrawingModifiers::default(),
        });
    }
    let points = app.drawing_session.as_ref().unwrap().source_points();
    let original = app.doc.clone();
    let menu = app.menu_snapshot(&ctx);
    for action in [
        Action::Measurement,
        Action::Symbols,
        Action::CreateText,
        Action::VariableText,
        Action::ImportImage,
        Action::CodeGenerator,
        Action::CodeGeneratorBarcode,
        Action::BoxDesigner,
        Action::Calibration,
        Action::Nesting,
        Action::MakeNoGo,
    ] {
        assert!(!item(&menu, action).enabled, "{action:?}");
        assert!(!app.dispatch_menu(&ctx, action), "{action:?}");
    }
    assert_eq!(
        app.drawing_session.as_ref().unwrap().source_points(),
        points
    );
    assert_eq!(app.doc, original);
    assert!(app.history.undo.is_empty());
}

#[test]
fn artwork_editors_wait_for_placement_and_codes_can_replace_the_pending_insert() {
    use crate::app::content_placement::ContentPlacementKind;
    use crate::document::ContentSource;
    use crate::generators::{CodeKind, StoredCode};

    let (ctx, mut app) = fixture();
    app.select_single(Some(1));
    let original = app.doc.clone();
    let revision = app.revision;
    assert!(app.dispatch_menu(&ctx, Action::CreateText));
    let menu = app.menu_snapshot(&ctx);
    for action in [
        Action::Calibration,
        Action::BoxDesigner,
        Action::Nesting,
        Action::Clone,
        Action::LinearArray,
        Action::RadialArray,
        Action::PathArray,
        Action::LinkedOffset,
        Action::Effects,
        Action::EditGeometry,
        Action::SplitPath,
        Action::StretchPath,
        Action::ManualBridges,
        Action::MakeNoGo,
    ] {
        assert!(!item(&menu, action).enabled, "{action:?}");
        assert!(!app.dispatch_menu(&ctx, action), "{action:?}");
    }
    assert_eq!(app.content_placement, Some(ContentPlacementKind::Text));
    assert_eq!(app.selected_ids(), [1]);
    assert_eq!(app.revision, revision);
    assert_eq!(app.doc, original);
    assert!(app.history.undo.is_empty());

    assert!(item(&menu, Action::CodeGenerator).enabled);
    assert!(app.dispatch_menu(&ctx, Action::CodeGenerator));
    assert_eq!(
        app.content_placement,
        Some(ContentPlacementKind::Code(CodeKind::Qr))
    );
    assert!(app.dispatch_menu(&ctx, Action::CodeGeneratorBarcode));
    assert_eq!(
        app.content_placement,
        Some(ContentPlacementKind::Code(CodeKind::Code128))
    );
    assert!(app.code_editor.is_none());
    press(&ctx, &mut app, egui::Key::Escape);

    app.doc.objects[0].content_source =
        Some(ContentSource::Code(Box::new(StoredCode::qr("Fixture"))));
    app.select_single(Some(1));
    assert!(app.dispatch_menu(&ctx, Action::CreateText));
    let menu = app.menu_snapshot(&ctx);
    assert!(!item(&menu, Action::CodeGenerator).enabled);
    assert!(item(&menu, Action::CodeGeneratorBarcode).enabled);
    assert!(!app.dispatch_menu(&ctx, Action::CodeGenerator));
    assert_eq!(app.content_placement, Some(ContentPlacementKind::Text));
    press(&ctx, &mut app, egui::Key::Escape);
    assert!(app.dispatch_menu(&ctx, Action::CodeGenerator));
    assert!(app.code_editor.is_some());
    assert!(app.content_placement.is_none());
    assert!(app.history.undo.is_empty());
}

#[test]
fn deliberate_tool_switch_can_still_close_a_local_move_draft() {
    let (ctx, mut app) = fixture();
    app.select_single(Some(1));
    let before = app.doc.clone();
    assert!(app.dispatch_menu(&ctx, Action::PreciseMove));
    assert!(app.move_editor.is_some());
    assert!(item(&app.menu_snapshot(&ctx), Action::DrawRectangle).enabled);
    press(&ctx, &mut app, egui::Key::R);
    assert_eq!(app.tool, Tool::Rectangle);
    assert!(app.move_editor.is_none());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn palette_refuses_a_hidden_selection_member_and_assigns_the_visible_group_once() {
    let (ctx, mut app) = fixture();
    app.doc
        .create_group(app.editing_location(), "Pair", &[1, 2])
        .unwrap();
    app.select_hit(Some(1), false);
    app.doc.objects[1].visible = false;
    let hidden = app.doc.clone();
    let color = Some(crate::palette::PaletteKey::Red);
    assert_eq!(
        app.palette_disabled_hint(&ctx),
        Some("toolbar.need_visible_selection")
    );
    app.request_palette_entry(&ctx, color, None);
    assert_eq!(app.doc, hidden);
    assert!(app.history.undo.is_empty());

    app.doc.objects[1].visible = true;
    let original = app.doc.clone();
    app.request_palette_entry(&ctx, color, None);
    let layer = app.doc.active_layer_id();
    assert!(app
        .doc
        .objects
        .iter()
        .all(|object| object.layer_id == layer));
    assert_eq!(app.doc.layer(layer).unwrap().palette_key, color);
    assert_eq!(app.doc.groups, original.groups);
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, original);
}

#[test]
fn tool_switch_discards_editor_draft_and_keeps_exact_document_history() {
    let (ctx, mut app) = fixture();
    let before = app.doc.clone();
    assert!(app.dispatch_menu(&ctx, Action::DrawRectangle));
    assert!(app.dispatch_menu(&ctx, Action::PanTool));
    assert!(app.tool == Tool::Pan);
    assert!(app.dispatch_menu(&ctx, Action::SelectTool));
    assert!(app.tool == Tool::Select);
    app.open_measure();
    assert!(app.measure_editor.is_some());
    assert!(app.dispatch_menu(&ctx, Action::SelectTool));
    assert!(app.measure_editor.is_none());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn scissors_and_rotation_are_real_distinct_entries_and_cancel_without_history() {
    let (ctx, mut app) = fixture();
    let before = app.doc.clone();
    assert!(item(&app.menu_snapshot(&ctx), Action::ContinuousScissors).enabled);
    assert!(!item(&app.menu_snapshot(&ctx), Action::RotationHandles).enabled);
    assert!(app.dispatch_menu(&ctx, Action::ContinuousScissors));
    assert!(app.scissors_editor.is_some());
    assert!(app.path_editing_editor.is_none());
    assert!(app.dispatch_menu(&ctx, Action::SelectTool));
    app.dispatch_menu(&ctx, Action::SelectAll);
    assert!(app.dispatch_menu(&ctx, Action::RotationHandles));
    assert!(app.rotation_handles.enabled);
    app.rotation_pivot.set([7.125, -3.5]).unwrap();
    assert!(app.dispatch_menu(&ctx, Action::ResetRotationCentre));
    assert_eq!(app.rotation_pivot.point([1., 2.]), [1., 2.]);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn layer_assignment_and_removal_are_atomic_and_never_remove_artwork() {
    let (ctx, mut app) = fixture();
    let before = app.doc.clone();
    app.dispatch_menu(&ctx, Action::SelectAll);
    assert!(app.dispatch_menu(&ctx, Action::UnassignProcessing));
    assert_eq!(app.doc.objects.len(), before.objects.len());
    assert!(app.doc.active_objects().all(|o| !o.processing_assigned));
    assert_eq!(app.history.undo.len(), 1);
    assert!(app.dispatch_menu(&ctx, Action::Undo));
    assert_eq!(app.doc, before);
    assert!(app.dispatch_menu(&ctx, Action::SelectLayerArtwork));
    assert!(!app.selected_ids().is_empty());
    assert!(app.dispatch_menu(&ctx, Action::AssignActiveLayer));
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn blocked_or_text_focused_tool_switch_cannot_discard_other_context() {
    let (ctx, mut app) = fixture();
    app.about_open = true;
    let before = app.doc.clone();
    for action in [
        Action::SelectTool,
        Action::PanTool,
        Action::ContinuousScissors,
        Action::AssignActiveLayer,
        Action::UnassignProcessing,
        Action::CopyLayerSettings,
        Action::PasteLayerSettings,
    ] {
        assert!(!app.dispatch_menu(&ctx, action));
    }
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn fluid842_drawing_owns_points_and_protects_the_previous_selection() {
    use crate::drawing::{DrawingEvent, DrawingKind, DrawingModifiers};
    for command in [
        Action::Delete,
        Action::Undo,
        Action::Duplicate,
        Action::DrawPolyline,
    ] {
        let (ctx, mut app) = fixture();
        app.select_single(Some(1));
        assert!(app.dispatch_menu(&ctx, Action::Duplicate));
        let original = app.doc.clone();
        let selection = app.selected_ids();
        let revision = app.revision;
        app.start_drawing(DrawingKind::Polyline);
        for world in [Point::new(20., 20.), Point::new(40., 30.)] {
            app.drawing_event(DrawingEvent::Click {
                world,
                modifiers: DrawingModifiers::default(),
            });
        }
        assert_eq!(
            app.dispatch_menu(&ctx, command),
            command == Action::DrawPolyline
        );
        let count = |app: &Studio| app.drawing_session.as_ref().unwrap().source_point_count();
        assert_eq!(count(&app), 2);
        press(&ctx, &mut app, egui::Key::Delete);
        assert_eq!(count(&app), 2);
        for expected in [1, 0] {
            press(&ctx, &mut app, egui::Key::Backspace);
            assert_eq!(count(&app), expected);
            if expected == 1 {
                let _ = ctx.run(
                    egui::RawInput {
                        events: vec![egui::Event::Key {
                            key: egui::Key::Backspace,
                            physical_key: None,
                            pressed: false,
                            repeat: false,
                            modifiers: egui::Modifiers::NONE,
                        }],
                        ..Default::default()
                    },
                    |ctx| app.shortcuts(ctx),
                );
            }
        }
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: egui::Key::Backspace,
                    physical_key: None,
                    pressed: true,
                    repeat: true,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx),
        );
        assert_eq!(app.doc, original);
        assert_eq!(app.selected_ids(), selection);
        assert_eq!(app.revision, revision);
        assert_eq!(app.history.undo.len(), 1);
        assert!(app.history.redo.is_empty());
        press(&ctx, &mut app, egui::Key::R);
        assert_eq!(app.tool, Tool::Rectangle);
        assert!(app.drawing_session.is_none());
    }
}

#[test]
fn fluid842_popup_owns_backspace_and_escape_before_the_draft() {
    use crate::drawing::{DrawingEvent, DrawingKind, DrawingModifiers};
    let (ctx, mut app) = fixture();
    app.start_drawing(DrawingKind::Polyline);
    app.drawing_event(DrawingEvent::Click {
        world: kurbo::Point::new(1., 1.),
        modifiers: DrawingModifiers::default(),
    });
    ctx.memory_mut(|m| m.open_popup(egui::Id::new("drawing-options")));
    press(&ctx, &mut app, egui::Key::Backspace);
    assert_eq!(
        app.drawing_session.as_ref().unwrap().source_point_count(),
        1
    );
    press(&ctx, &mut app, egui::Key::Escape);
    assert!(!ctx.memory(|m| m.any_popup_open()));
    assert_eq!(
        app.drawing_session.as_ref().unwrap().source_point_count(),
        1
    );
}

#[test]
fn select_all_884_shortcut_and_both_menus_respect_nested_scope_before_delete() {
    use crate::native_menu::Intent;
    for route in ["window", "system", "ctrl-a", "cmd-a"] {
        let (ctx, mut app) = fixture();
        let sibling = app
            .doc
            .add("Sibling", Geometry::Rectangle, [70., 10.], [10., 10.]);
        let outside = app
            .doc
            .add("Outside", Geometry::Rectangle, [90., 10.], [10., 10.]);
        let owner = app.editing_location();
        let outer = app
            .doc
            .create_group(owner, "Outer", &[sibling, 2, 1])
            .unwrap();
        let inner = app
            .doc
            .create_subgroup(owner, "Inner", &[2, 1], Some(outer))
            .unwrap();
        let before = app.doc.clone();
        let revision = app.revision;
        let menu = app.menu_snapshot(&ctx);
        let entry = item(&menu, Action::SelectAll);
        assert!(entry.enabled);
        let intent = Intent {
            action: Action::SelectAll,
            target: entry.target,
            revision: entry.revision,
        };
        // A menu may have been projected before entering the current group.
        app.group_scope = Some(inner);
        match route {
            "window" => assert!(app.dispatch_menu_intent(&ctx, intent)),
            "system" => assert!(app.dispatch_system_menu_intent(&ctx, intent)),
            _ => {
                let modifiers = egui::Modifiers {
                    ctrl: route == "ctrl-a",
                    mac_cmd: route == "cmd-a",
                    command: true,
                    ..Default::default()
                };
                let input = egui::RawInput {
                    modifiers,
                    events: vec![egui::Event::Key {
                        key: egui::Key::A,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    }],
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| app.shortcuts(ctx));
            }
        }
        assert_eq!(app.selected_ids(), [1, 2], "{route}");
        assert_eq!(app.selected, Some(1));
        assert_eq!(app.doc, before);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
        assert!(app.dispatch_menu(&ctx, Action::Delete));
        assert_eq!(
            app.doc.objects.iter().map(|o| o.id).collect::<Vec<_>>(),
            [sibling, outside]
        );
        assert_eq!(app.doc.groups.len(), 1);
        assert_eq!(app.doc.groups[0].member_ids, [sibling]);
        assert_eq!(app.history.undo.len(), 1);
        assert!(app.dispatch_menu(&ctx, Action::Undo));
        assert_eq!(app.doc, before);
        app.group_scope = Some(outer);
        assert!(app.dispatch_menu(&ctx, Action::SelectAll));
        assert_eq!(app.selected_ids(), [1, 2, sibling]);
        app.group_scope = None;
        assert!(app.dispatch_menu(&ctx, Action::SelectAll));
        assert_eq!(app.selected_ids(), [1, 2, sibling, outside]);
    }
}

#[test]
fn select_all_884_no_visible_members_blocks_artwork_but_preserves_text_and_owner() {
    let (ctx, mut app) = fixture();
    let outside = app
        .doc
        .add("Outside", Geometry::Rectangle, [90., 10.], [10., 10.]);
    let owner = app.editing_location();
    let group = app.doc.create_group(owner, "Pair", &[2, 1]).unwrap();
    app.doc.objects[0].visible = false;
    app.doc.objects[1].visible = false;
    app.group_scope = Some(group);
    let before = app.doc.clone();
    assert!(app.document_actions(&ctx).artwork);
    assert!(!item(&app.menu_snapshot(&ctx), Action::SelectAll).enabled);
    assert!(!app.dispatch_menu(&ctx, Action::SelectAll));
    assert!(app.selected_ids().is_empty());
    let text_id = egui::Id::new("scoped-select-all-text");
    egui::text_edit::TextEditState::default().store(&ctx, text_id);
    ctx.memory_mut(|m| m.request_focus(text_id));
    assert!(app.dispatch_menu(&ctx, Action::SelectAll));
    assert!(ctx.input(|i| i.events.iter().any(
        |e| matches!(e,egui::Event::Key{key:egui::Key::A,modifiers,..} if modifiers.command)
    )));
    assert!(app.selected_ids().is_empty());
    assert_eq!(app.doc, before);
    ctx.memory_mut(|m| m.surrender_focus(text_id));
    app.doc.objects[1].visible = true;
    app.doc.move_objects_to_unplaced(&[1, 2, outside]).unwrap();
    app.activate_unplaced(app.doc.active_job).unwrap();
    app.group_scope = Some(group);
    assert!(app.dispatch_menu(&ctx, Action::SelectAll));
    assert_eq!(app.selected_ids(), [2]);
    assert!(app.history.undo.is_empty());
}
