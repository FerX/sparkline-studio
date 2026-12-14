use super::*;
use crate::preferences::LanguagePreference;

impl Studio {
    fn stage_position(&mut self, axis: usize, value: f64) -> bool {
        let field = NumericField::Position(axis);
        self.stage_numeric_field(field, value, false, egui::Id::new(field))
    }
    fn stage_dimension(&mut self, axis: usize, value: f64, locked: bool) -> bool {
        let field = NumericField::Dimension(axis);
        self.stage_numeric_field(field, value, locked, egui::Id::new(field))
    }
    fn stage_percent(&mut self, axis: usize, value: f64, locked: bool) -> bool {
        let field = NumericField::Percentage(axis);
        self.stage_numeric_field(field, value, locked, egui::Id::new(field))
    }
}

fn fixture() -> Studio {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let a = app
        .doc
        .add("A", Geometry::Rectangle, [10., 20.], [30., 10.]);
    let b = app.doc.add("B", Geometry::Ellipse, [70., 50.], [20., 20.]);
    app.select_single(Some(a));
    app.selection.insert(b);
    app.saved = app.doc.clone();
    app
}
fn bounds(app: &Studio) -> kurbo::Rect {
    app.numeric_display_bounds(app.numeric_selection().unwrap().bounds)
}
fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-8, "{a} != {b}");
}
#[test]
fn aggregate_position_moves_all_members_and_one_undo_restores_them() {
    let mut app = fixture();
    let before = app.doc.clone();
    let revision = app.revision;
    assert_eq!(bounds(&app), kurbo::Rect::new(10., 20., 90., 70.));
    assert_eq!(reference_point(bounds(&app), 4), [50., 45.]);
    assert!(app.stage_position(0, 123.));
    assert!(app.stage_position(0, 133.));
    near(bounds(&app).center().x, 133.);
    assert_eq!(app.doc, before);
    assert_eq!(app.revision, revision);
    assert!(!app.dirty());
    assert!(app.history.undo.is_empty());
    app.finish_edit();
    near(bounds(&app).center().x, 133.);
    near(
        app.doc.objects[1].bounds().x0 - app.doc.objects[0].bounds().x0,
        60.,
    );
    assert_eq!(app.revision, revision + 1);
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, before);
}
#[test]
fn every_reference_stays_fixed_when_resizing_a_complete_group() {
    for index in 0..9 {
        let mut app = fixture();
        let selection = app.numeric_selection().unwrap();
        app.doc
            .create_group(app.editing_location(), "Mixed", &selection.ids)
            .unwrap();
        let before = app.doc.clone();
        app.choose_transform_reference(index);
        let pivot = reference_point(bounds(&app), index);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert!(app.stage_dimension(0, 160., false));
        let result = bounds(&app);
        near(result.width(), 160.);
        near(result.height(), 50.);
        let point = reference_point(result, index);
        near(point[0], pivot[0]);
        near(point[1], pivot[1]);
        assert_eq!(app.doc, before);
        app.finish_edit();
        assert_eq!(app.doc.groups, before.groups);
        for (old, new) in before.objects.iter().zip(&app.doc.objects) {
            assert_eq!(old.geometry, new.geometry);
            assert_eq!(old.origin, new.origin);
            assert_eq!(old.size, new.size);
            assert_eq!(old.layer_id, new.layer_id);
        }
        app.undo_action();
        assert_eq!(app.doc, before);
    }
}
#[test]
fn locked_dimensions_and_percentage_use_one_base_per_gesture() {
    let mut app = fixture();
    assert!(app.stage_dimension(0, 160., true));
    near(bounds(&app).width(), 160.);
    near(bounds(&app).height(), 100.);
    app.finish_edit();
    app.undo_action();
    let expected = commands::propose(
        &app.doc,
        &app.numeric_selection().unwrap().ids,
        ArtworkCommand::ScaleAbout {
            factors: [1.75, 1.75],
            pivot: [50., 45.],
        },
    )
    .unwrap()
    .document;
    assert!(app.stage_percent(1, 150., true));
    assert!(app.stage_percent(1, 175., true));
    near(bounds(&app).width(), 140.);
    near(bounds(&app).height(), 87.5);
    app.finish_edit();
    assert_eq!(app.doc, expected);
    assert!(app.numeric_edit.is_none());
    assert!(app.stage_percent(0, 150., true));
    near(bounds(&app).width(), 210.);
    near(bounds(&app).height(), 131.25);
    app.finish_edit();
    assert_eq!(app.history.undo.len(), 2);
    app.undo_action();
    near(bounds(&app).width(), 140.);
    app.undo_action();
    near(bounds(&app).width(), 80.);
}
#[test]
fn switching_locked_percentage_fields_in_the_same_frame_keeps_the_shown_base() {
    let mut app = fixture();
    let before = app.doc.clone();
    assert!(app.stage_percent(1, 150., true));
    assert_eq!(app.numeric_draft().unwrap().percent, [150., 150.]);
    assert!(app.stage_percent(0, 151., true));
    near(bounds(&app).width(), 120.8);
    near(bounds(&app).height(), 75.5);
    assert_eq!(app.doc, before);
    app.finish_edit();
    assert_eq!(app.history.undo.len(), 1);
    near(bounds(&app).width(), 120.8);
    app.undo_action();
    assert_eq!(app.doc, before);
}

#[test]
fn invalid_or_noop_inputs_do_not_change_document_or_history() {
    let mut app = fixture();
    let before = app.doc.clone();
    assert!(!app.stage_position(0, 50.));
    assert!(!app.stage_dimension(0, 80., false));
    assert!(!app.stage_percent(0, 100., false));
    for value in [0., -1., f64::INFINITY, f64::NAN] {
        assert!(!app.stage_dimension(0, value, true));
        assert!(!app.stage_percent(0, value, true));
    }
    assert_eq!(app.doc, before);
    assert!(app.numeric_edit.is_none());
    assert!(app.history.undo.is_empty());
}
#[test]
fn escape_discards_the_complete_numeric_gesture_without_undo() {
    let ctx = egui::Context::default();
    let mut app = fixture();
    let before = app.doc.clone();
    let revision = app.revision;
    app.stage_position(0, 150.);
    app.stage_position(0, 170.);
    assert!(app.cancel_numeric_edit(&ctx));
    assert_eq!(app.doc, before);
    assert_eq!(app.revision, revision);
    assert!(app.history.undo.is_empty());
    assert!(!app.cancel_numeric_edit(&ctx));
}

#[test]
fn rejected_numeric_command_is_localized_and_non_mutating() {
    for language in [LanguagePreference::English, LanguagePreference::Italian] {
        let mut app = fixture();
        app.preferences.display.language = language;
        let before = app.doc.clone();

        assert!(!app.stage_dimension(0, 1e20, true));

        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        assert_eq!(app.notice, app.notice_text("transform.command_failed"));
        assert!(app.has_notice_details());
    }
}
#[test]
fn changed_selection_and_revision_cannot_reuse_an_old_percentage_base() {
    let mut app = fixture();
    let first = app.doc.objects[0].id;
    let second = app.doc.objects[1].id;
    app.select_single(Some(first));
    app.stage_percent(0, 200., false);
    near(bounds(&app).width(), 60.);
    app.select_single(Some(second));
    assert!(!app.stage_percent(0, 150., false));
    near(bounds(&app).width(), 20.);
    app.finish_edit();
    assert!(app.history.undo.is_empty());
    assert!(app.stage_percent(0, 150., false));
    near(bounds(&app).width(), 30.);
    app.finish_edit();
    assert_eq!(app.history.undo.len(), 1);
    app.stage_percent(0, 200., false);
    near(bounds(&app).width(), 60.);
    app.changed();
    assert!(app.numeric_draft().is_none());
    assert!(!app.stage_percent(0, 210., false));
    app.finish_edit();
    near(bounds(&app).width(), 30.);
    assert_eq!(app.history.undo.len(), 1);
}
#[test]
fn numeric_owner_validation_does_not_silently_filter_foreign_or_missing_ids() {
    let mut app = fixture();
    app.selection.insert(u64::MAX);
    assert!(app.numeric_selection().is_none());
    assert!(app.rotation_context().is_none());
    app.selection.remove(&u64::MAX);
    let id = app
        .doc
        .add("Other", Geometry::Rectangle, [0., 0.], [10., 10.]);
    app.doc.move_objects_to_unplaced(&[id]).unwrap();
    app.selection.insert(id);
    assert!(app.numeric_selection().is_none());
    assert!(app.rotation_context().is_none());
}
#[test]
fn unplaced_coordinates_and_rotation_share_the_selected_reference() {
    let mut app = fixture();
    app.doc.pages[0].origin = [-37.25, 215.125];
    let ids = app.numeric_selection().unwrap().ids.clone();
    app.doc.move_objects_to_unplaced(&ids).unwrap();
    app.activate_unplaced(app.doc.active_job).unwrap();
    app.select_single(Some(ids[0]));
    app.selection.insert(ids[1]);
    app.choose_transform_reference(8);
    let before = app.doc.clone();
    assert!(app.stage_position(0, 100.));
    near(bounds(&app).x1, 100.);
    assert_eq!(app.doc.pages, before.pages);
    let point = reference_point(bounds(&app), 8);
    app.finish_edit();
    assert_eq!(app.rotation_context().unwrap().pivot, point);
    app.undo_action();
    assert_eq!(app.doc, before);
}
#[test]
fn linked_results_translate_but_reshape_is_rejected_without_partial_mutation() {
    let mut app = fixture();
    let source = app.doc.objects[0].id;
    let proposal = crate::linked_artwork::create_in_document(
        &app.doc,
        source,
        crate::linked_artwork::LinkKind::Clone,
        [50., 0.],
        &AtomicBool::new(false),
    )
    .unwrap();
    let output = proposal.selection[0];
    app.doc = proposal.document;
    app.select_single(Some(output));
    let before = app.doc.clone();
    assert!(app.numeric_selection().unwrap().linked_output);
    assert!(!app.stage_dimension(0, 100., false));
    assert_eq!(app.doc, before);
    assert!(app.stage_position(0, 200.));
    near(bounds(&app).center().x, 200.);
    assert_eq!(app.doc, before);
    app.finish_edit();
    assert_eq!(app.doc.objects[0], before.objects[0]);
    near(bounds(&app).center().x, 200.);
}
#[test]
fn numeric_and_corner_drag_match_when_the_same_reference_is_used() {
    let mut numeric = fixture();
    let mut dragged = fixture();
    numeric.choose_transform_reference(0);
    dragged.choose_transform_reference(0);
    dragged.zoom = 2.;
    dragged.offset = Vec2::ZERO;
    dragged.snap = false;
    let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.));
    let b = bounds(&dragged);
    let start = dragged.screen([b.x1, b.y1], rect) + Vec2::splat(12.);
    let end = start + Vec2::new(b.width() as f32, b.height() as f32);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    assert!(dragged.scale_handle_event(&button(start, true), rect, true, true, false));
    assert!(dragged.scale_handle_event(&button(end, false), rect, true, true, false));
    assert!(numeric.stage_dimension(0, b.width() * 1.5, true));
    numeric.finish_edit();
    assert_eq!(numeric.doc, dragged.doc);
    assert_eq!(numeric.history.undo.len(), 1);
    assert_eq!(dragged.history.undo.len(), 1);
}
#[test]
fn failed_resize_preserves_previous_valid_increment_and_undo_source() {
    let mut app = fixture();
    let before = app.doc.clone();
    app.stage_position(0, 123.);
    let valid = bounds(&app);
    assert!(!app.stage_dimension(0, 1e20, true));
    assert_eq!(app.doc, before);
    assert_eq!(bounds(&app), valid);
    app.finish_edit();
    assert_eq!(app.history.undo.len(), 1);
    app.undo_action();
    assert_eq!(app.doc, before);
}

#[test]
fn refresh_of_linked_artwork_retains_only_a_field_with_unchanged_targets() {
    for select_output in [false, true] {
        let ctx = egui::Context::default();
        let mut app = fixture();
        let source = app.selected.unwrap();
        let clone = crate::linked_artwork::create_in_document(
            &app.doc,
            source,
            crate::linked_artwork::LinkKind::Clone,
            [50., 0.],
            &AtomicBool::new(false),
        )
        .unwrap();
        let target = if select_output {
            clone.selection[0]
        } else {
            source
        };
        app.doc = clone.document;
        app.doc.objects[0].size[0] = 25.;
        app.select_single(Some(target));
        let expected = crate::linked_artwork::resolve_document(&app.doc, &AtomicBool::new(false))
            .unwrap()
            .document;
        assert_ne!(expected, app.doc);
        let revision = app.revision;
        assert!(app.stage_position(1, 72.));
        app.queue_link_resolution();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while app.link_resolution_job.is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "Linked result did not arrive"
            );
            app.poll_link_resolution(&ctx);
            std::thread::yield_now();
        }
        assert_eq!(app.doc, expected);
        assert_eq!(app.revision, revision + 1);
        assert_eq!(app.numeric_draft().is_some(), !select_output);
        assert_eq!(app.stage_position(1, 74.), !select_output);
        app.finish_edit();
        if select_output {
            assert_eq!(app.doc, expected);
            assert!(app.history.undo.is_empty());
        } else {
            near(bounds(&app).center().y, 74.);
            assert_eq!(app.revision, revision + 2);
            assert_eq!(app.history.undo.len(), 1);
            app.undo_action();
            assert_eq!(app.doc, expected);
        }
    }
}

#[test]
fn canvas_projects_existing_image_quads_and_leaves_image_bytes_in_the_document() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let rgba = Arc::new(vec![127_u8; 16]);
    let id = app.doc.add(
        "Image",
        Geometry::Image {
            width: 2,
            height: 2,
            rgba: Arc::clone(&rgba),
        },
        [30., 20.],
        [16., 10.],
    );
    app.select_single(Some(id));
    app.fit = false;
    app.zoom = 5.;
    app.offset = Vec2::splat(20.);
    let before = app.doc.clone();
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800., 600.))),
        ..Default::default()
    };
    let _ = ctx.run(input.clone(), |ctx| app.canvas(ctx));
    let canvas = app.view_zoom_rect.unwrap();
    assert!(app.stage_dimension(0, 32., false));
    let drawn = ctx.run(input, |ctx| app.canvas(ctx));
    let expected =
        [[22., 20.], [54., 20.], [54., 30.], [22., 30.]].map(|point| app.screen(point, canvas));
    assert!(drawn.shapes.iter().any(|shape| match &shape.shape {
        egui::Shape::Mesh(mesh) => mesh.vertices.iter().map(|vertex| vertex.pos).eq(expected),
        _ => false,
    }));
    assert_eq!(app.doc, before);
    app.finish_edit();
    let Geometry::Image {
        rgba: committed, ..
    } = &app.doc.objects[0].geometry
    else {
        panic!("Image source changed during the transform");
    };
    assert!(Arc::ptr_eq(&rgba, committed));
    assert_eq!(
        app.doc.objects[0].bounds(),
        kurbo::Rect::new(22., 20., 54., 30.)
    );
    app.undo_action();
    assert_eq!(app.doc, before);
}
fn top_frame(
    app: &mut Studio,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    time: f64,
) -> egui::FullOutput {
    let focused = !events
        .iter()
        .any(|event| matches!(event, egui::Event::WindowFocused(false)));
    ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000., 700.))),
            time: Some(time),
            focused,
            events,
            ..Default::default()
        },
        |ctx| {
            app.shortcuts(ctx);
            app.top(ctx);
        },
    )
}

#[test]
fn loss_of_window_focus_discards_a_field_without_publishing_its_value() {
    let ctx = egui::Context::default();
    let mut app = fixture();
    let before = app.doc.clone();
    let revision = app.revision;
    assert!(app.stage_position(0, 151.));
    top_frame(&mut app, &ctx, vec![egui::Event::WindowFocused(false)], 1.);
    assert!(app.numeric_edit.is_none());
    assert_eq!(app.doc, before);
    assert_eq!(app.revision, revision);
    assert!(app.history.undo.is_empty());
}
fn button(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

#[test]
fn a_toolbar_arrow_confirms_exactly_one_step() {
    let ctx = egui::Context::default();
    let mut app = fixture();
    let before = app.doc.clone();
    let revision = app.revision;
    top_frame(&mut app, &ctx, vec![], 1.);
    let field = ctx
        .data(|data| data.get_temp::<Rect>(egui::Id::new(("position-field-test", 0usize))))
        .unwrap();
    let arrow = Pos2::new(field.right() - 10., field.top() + 6.);
    top_frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(arrow), button(arrow, true)],
        2.,
    );
    top_frame(&mut app, &ctx, vec![button(arrow, false)], 2.1);
    assert_eq!(app.numeric_selection().unwrap().bounds.center().x, 51.);
    assert_eq!(app.revision, revision + 1);
    assert_eq!(app.history.undo.len(), 1);
    assert!(app.numeric_edit.is_none());
    app.undo_action();
    assert_eq!(app.doc, before);
}
#[test]
fn real_width_field_drag_resizes_both_members_and_finishes_one_undo() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = fixture();
    let before = app.doc.clone();
    let revision = app.revision;
    app.preview_open = true;
    app.preview_revision = Some(revision);
    top_frame(&mut app, &ctx, vec![], 1.);
    let p = ctx
        .data_mut(|data| data.get_temp::<Rect>(egui::Id::new(("dimension-field-test", 0usize))))
        .unwrap()
        .center();
    top_frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(p), button(p, true)],
        2.,
    );
    top_frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(p + Vec2::new(32., 0.))],
        2.1,
    );
    let during = bounds(&app);
    assert!(during.width() > 80. && during.width() < 100., "{during:?}");
    assert_eq!(app.doc, before);
    assert!(!app.dirty());
    assert_eq!(app.revision, revision);
    assert_eq!(app.preview_revision, Some(revision));
    assert!(app.history.undo.is_empty());
    top_frame(
        &mut app,
        &ctx,
        vec![button(p + Vec2::new(32., 0.), false)],
        2.2,
    );
    let result = bounds(&app);
    assert_eq!(result, during);
    assert!(result.width() > 80. && result.width() < 100., "{result:?}");
    near(result.center().x, 50.);
    near(result.center().y, 45.);
    near(result.height(), result.width() * 50. / 80.);
    assert!(app.doc.objects[1].bounds().width() > 20.);
    assert_eq!(app.history.undo.len(), 1);
    assert_eq!(app.revision, revision + 1);
    assert!(app.preview_revision.is_none());
    app.undo_action();
    assert_eq!(app.doc, before);
}
#[test]
fn compact_reference_buttons_are_accessible_bilingual_and_do_not_mutate_artwork() {
    for locale in [
        super::super::localization::UiLocale::English,
        super::super::localization::UiLocale::Italian,
    ] {
        for dark in [false, true] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            super::super::localization::set_locale(&ctx, locale);
            let mut app = fixture();
            let before = app.doc.clone();
            let output = top_frame(&mut app, &ctx, vec![], 1.);
            let update = output.platform_output.accesskit_update.unwrap();
            let nodes: Vec<_> = update
                .nodes
                .iter()
                .map(|(_, node)| node)
                .filter(|node| node.role() == egui::accesskit::Role::RadioButton)
                .collect();
            assert_eq!(nodes.len(), 9);
            assert_eq!(
                nodes
                    .iter()
                    .filter(|node| node.toggled() == Some(egui::accesskit::Toggled::True))
                    .count(),
                1
            );
            assert!(nodes
                .iter()
                .all(|node| node.label().is_some_and(|label| !label.contains("missing"))));
            let p = ctx
                .data_mut(|data| {
                    data.get_temp::<Rect>(egui::Id::new(("anchor-field-test", 0usize)))
                })
                .unwrap()
                .center();
            top_frame(
                &mut app,
                &ctx,
                vec![egui::Event::PointerMoved(p), button(p, true)],
                2.,
            );
            top_frame(&mut app, &ctx, vec![button(p, false)], 2.1);
            assert_eq!(app.selection_reference, 0);
            assert_eq!(app.rotation_context().unwrap().pivot, [10., 20.]);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }
}

#[test]
fn escape_during_real_field_drag_cannot_reapply_on_mouse_release() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    let mut app = fixture();
    let before = app.doc.clone();
    let revision = app.revision;
    let cancel = Arc::new(AtomicBool::new(false));
    let (_sender, rx) = mpsc::channel();
    app.job = Some(Job {
        rx,
        observation: Arc::new(Default::default()),
        progress: Arc::new(Mutex::new(None)),
        cancel: Arc::clone(&cancel),
        revision,
    });
    app.daily.action = Some(daily_processing::PreparationAction::Start);
    top_frame(&mut app, &ctx, vec![], 1.);
    let p = ctx
        .data_mut(|data| data.get_temp::<Rect>(egui::Id::new(("dimension-field-test", 0usize))))
        .unwrap()
        .center();
    top_frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(p), button(p, true)],
        2.,
    );
    top_frame(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(p + Vec2::new(32., 0.))],
        2.1,
    );
    assert_eq!(app.doc, before);
    assert!(app.numeric_draft().is_some());
    assert!(cancel.load(Ordering::Acquire));
    assert!(app.daily.action.is_none());
    top_frame(
        &mut app,
        &ctx,
        vec![
            egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerMoved(p + Vec2::new(64., 0.)),
        ],
        2.2,
    );
    assert_eq!(app.doc, before);
    top_frame(
        &mut app,
        &ctx,
        vec![button(p + Vec2::new(64., 0.), false)],
        2.3,
    );
    assert_eq!(app.doc, before);
    assert_eq!(app.revision, revision);
    assert!(app.numeric_edit.is_none());
    assert!(app.job.is_some());
    assert!(app.history.undo.is_empty());
}

#[test]
fn unavailable_scale_uses_the_configured_precision_in_both_rows() {
    for decimals in 0..=6 {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        app.preferences.display.decimal_places = decimals;
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for axis in 0..2 {
                    ui.horizontal(|ui| app.numeric_transform_row(ui, ctx, axis));
                }
            });
        });
        let update = output.platform_output.accesskit_update.unwrap();
        let expected = format!("{:.*} %", decimals as usize, 100.);
        assert_eq!(
            update
                .nodes
                .iter()
                .filter(|(_, node)| {
                    node.is_disabled()
                        && node.label() == Some(expected.as_str())
                        && node.bounds().unwrap().width()
                            <= f64::from(TRANSFORM_PERCENT_WIDTH) + 0.1
                })
                .count(),
            2,
            "{expected}"
        );
        assert!(!app.dirty());
    }
}
