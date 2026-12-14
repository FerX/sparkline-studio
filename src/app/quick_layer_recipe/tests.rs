use super::*;

fn fixture(mode: LayerMode) -> (Studio, egui::Context, LayerId) {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.add_custom_layer(mode, [30, 60, 90]);
    let id = app.doc.active_layer_id();
    app.saved = app.doc.clone();
    app.history = History::default();
    (app, ctx, id)
}

#[test]
fn recipe_fields_validate_and_commit_once_without_replacing_other_stages() {
    let (mut app, _, id) = fixture(LayerMode::Image);
    app.doc
        .add_processing_stage(id, 1, "Second", StageRecipe::line(750., 12.))
        .unwrap();
    app.saved = app.doc.clone();
    let original = app.doc.clone();
    for (field, expected) in [
        (Input::Speed(125_000.25), [125_000.25, 20., 1., 0.1]),
        (Input::Power(37.25), [1000., 37.25, 1., 0.1]),
        (Input::Passes(150), [1000., 20., 150., 0.1]),
        (Input::ImageInterval(25.125), [1000., 20., 1., 25.125]),
    ] {
        let existing = values(app.doc.layer(id).unwrap().primary_stage());
        let revision = app.revision;
        app.preview_open = true;
        app.preview_revision = Some(revision);
        let widget = egui::Id::new("quick-recipe-test");
        assert!(app.stage_quick_recipe(widget, field));
        assert_eq!(
            values(app.displayed_layer_recipe(app.doc.layer(id).unwrap())),
            expected
        );
        assert_eq!(values(app.doc.layer(id).unwrap().primary_stage()), existing);
        assert_eq!(app.doc, original);
        assert!(!app.dirty() && app.history.undo.is_empty());
        assert_eq!(app.revision, revision);
        assert_eq!(app.preview_revision, Some(revision));
        assert!(!app.stage_quick_recipe(widget, Input::Power(110.)));
        assert_eq!(
            values(app.displayed_layer_recipe(app.doc.layer(id).unwrap())),
            expected
        );
        app.finish_edit();
        let updated = app.doc.layer(id).unwrap();
        let prior = original.layer(id).unwrap();
        assert_eq!(values(updated.primary_stage()), expected);
        assert_eq!(updated.program.stages()[0].id, prior.program.stages()[0].id);
        assert_eq!(updated.program.stages()[1], prior.program.stages()[1]);
        assert_eq!(updated.enabled, prior.enabled);
        assert_eq!(updated.material_links, prior.material_links);
        assert_eq!(app.revision, revision + 1);
        assert!(app.preview_revision.is_none());
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, original);
        assert!(!app.dirty());
    }
}

fn values(recipe: &StageRecipe) -> [f64; 4] {
    [
        recipe.speed_mm_min,
        recipe.power_percent,
        f64::from(recipe.passes),
        recipe.sample_interval_mm,
    ]
}

#[test]
fn returning_to_the_confirmed_value_preserves_the_revision_and_plan() {
    let (mut app, _, _) = fixture(LayerMode::Line);
    let original = app.doc.clone();
    let revision = app.revision;
    let widget = egui::Id::new("speed");
    app.preview_open = true;
    app.preview_revision = Some(revision);
    assert!(app.stage_quick_recipe(widget, Input::Speed(1200.)));
    assert!(app.stage_quick_recipe(widget, Input::Speed(1000.)));
    app.finish_edit();
    assert_eq!(app.doc, original);
    assert_eq!(app.revision, revision);
    assert_eq!(app.preview_revision, Some(revision));
    assert!(app.history.undo.is_empty());
}

#[test]
fn layer_and_project_identity_bound_the_field_and_preserve_concurrent_changes() {
    for context in ["layer", "project", "revision"] {
        let (mut app, _, id) = fixture(LayerMode::Line);
        let widget = egui::Id::new("power");
        assert!(app.stage_quick_recipe(widget, Input::Power(60.)));
        match context {
            "layer" => app
                .doc
                .set_active_layer(crate::document::DEFAULT_LAYER_ID)
                .unwrap(),
            "project" => app.project_epoch += 1,
            _ => {
                app.doc.set_layer_processing_enabled(id, false).unwrap();
                app.changed();
            }
        }
        let expected = app.doc.clone();
        assert!(!app.stage_quick_recipe(widget, Input::Power(70.)));
        app.finish_edit();
        assert_eq!(app.doc, expected);
        assert!(app.history.undo.is_empty());
    }
}

#[test]
fn link_refresh_keeps_only_the_same_exact_layer() {
    for changed_layer in [false, true] {
        let (mut app, _, id) = fixture(LayerMode::Line);
        let widget = egui::Id::new("speed");
        let revision = app.revision;
        let previous = app.doc.clone();
        assert!(app.stage_quick_recipe(widget, Input::Speed(1234.)));
        if changed_layer {
            app.doc.set_layer_processing_enabled(id, false).unwrap();
        } else {
            app.doc
                .add("Updated output", Geometry::Rectangle, [1., 2.], [3., 4.]);
        }
        app.changed();
        app.retain_quick_recipe_after_link_refresh(&previous, revision);
        let expected = app.doc.clone();
        assert_eq!(
            app.stage_quick_recipe(widget, Input::Speed(1400.)),
            !changed_layer
        );
        app.finish_edit();
        if changed_layer {
            assert_eq!(app.doc, expected);
            assert!(app.history.undo.is_empty());
        } else {
            assert_eq!(
                app.doc.layer(id).unwrap().primary_stage().speed_mm_min,
                1400.
            );
            assert_eq!(app.doc.objects, expected.objects);
            app.undo_action();
            assert_eq!(app.doc, expected);
        }
    }
}

#[test]
fn interval_edit_requires_an_image_stage() {
    let (mut app, _, _) = fixture(LayerMode::Line);
    let original = app.doc.clone();
    assert!(!app.stage_quick_recipe(egui::Id::new("interval"), Input::ImageInterval(5.)));
    assert_eq!(app.doc, original);
    assert!(app.quick_recipe_edit.is_none());
}

#[test]
fn explicit_preview_takes_the_recipe_only_after_confirmation() {
    use super::daily_processing::PreparationAction;
    let (mut app, ctx, id) = fixture(LayerMode::Line);
    app.doc
        .add("Line sample", Geometry::Rectangle, [10., 20.], [5., 5.]);
    let original_key = app.build_daily_context().unwrap().key;
    let widget = egui::Id::new("power");
    assert!(app.stage_quick_recipe(widget, Input::Power(41.)));
    assert_eq!(app.build_daily_context().unwrap().key, original_key);
    app.prepare_daily_action(&ctx, PreparationAction::Preview);
    assert!(app.quick_recipe_edit.is_none());
    assert_eq!(app.history.undo.len(), 1);
    assert_eq!(
        app.doc.layer(id).unwrap().primary_stage().power_percent,
        41.
    );
    let submitted = &app
        .daily
        .pending
        .as_ref()
        .expect("Preview is preparing")
        .key;
    assert_ne!(*submitted, original_key);
    assert_eq!(*submitted, app.build_daily_context().unwrap().key);
    app.cancel_preview_preparation();
}

fn frame(app: &mut Studio, ctx: &egui::Context, focused: bool, events: Vec<egui::Event>) {
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600., 1000.))),
            focused,
            events,
            ..Default::default()
        },
        |ctx| {
            app.shortcuts(ctx);
            app.inspector(ctx);
        },
    );
}

fn pointer(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn speed_field(ctx: &egui::Context) -> (Rect, egui::Id) {
    ctx.data(|data| data.get_temp(egui::Id::new("quick-recipe-speed-test-rect")))
        .unwrap()
}

#[test]
fn focusing_and_leaving_a_field_keeps_precision_beyond_the_display() {
    let (mut app, ctx, id) = fixture(LayerMode::Line);
    let layer = app.doc.layer(id).unwrap();
    let mut stage = layer.program.stages()[0].clone();
    stage.recipe.speed_mm_min = 125_000.251_234_5;
    let program = layer.program.replace_stage(stage.id, stage).unwrap();
    app.doc.replace_layer_program(id, program).unwrap();
    let before = app.doc.clone();
    let revision = app.revision;
    frame(&mut app, &ctx, true, vec![]);
    let (rect, widget) = speed_field(&ctx);
    let pos = rect.center();
    frame(
        &mut app,
        &ctx,
        true,
        vec![egui::Event::PointerMoved(pos), pointer(pos, true)],
    );
    frame(&mut app, &ctx, true, vec![pointer(pos, false)]);
    frame(&mut app, &ctx, true, vec![]);
    assert!(ctx.memory(|memory| memory.has_focus(widget)));
    frame(
        &mut app,
        &ctx,
        true,
        vec![egui::Event::Key {
            key: Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(&mut app, &ctx, true, vec![]);
    assert!(!ctx.memory(|memory| memory.has_focus(widget)));
    assert_eq!(app.doc, before);
    assert_eq!(app.revision, revision);
    assert!(app.quick_recipe_edit.is_none());
    assert!(app.history.undo.is_empty());
}

#[test]
fn selecting_another_layer_does_not_apply_the_previous_fields_text_to_it() {
    let (mut app, ctx, id) = fixture(LayerMode::Line);
    let other = app.doc.layers.iter().find(|layer| layer.id != id).unwrap();
    let other_id = other.id;
    let other_recipe = other.primary_stage().clone();
    frame(&mut app, &ctx, true, vec![]);
    let pos = speed_field(&ctx).0.center();
    frame(
        &mut app,
        &ctx,
        true,
        vec![egui::Event::PointerMoved(pos), pointer(pos, true)],
    );
    frame(&mut app, &ctx, true, vec![pointer(pos, false)]);
    frame(&mut app, &ctx, true, vec![egui::Event::Text("2500".into())]);
    assert_eq!(
        app.displayed_layer_recipe(app.doc.layer(id).unwrap())
            .speed_mm_min,
        2500.
    );
    assert!(app.quick_recipe_edit.is_some());
    let rows: Vec<(LayerId, Rect, Rect)> = ctx
        .data(|data| data.get_temp(egui::Id::new("layer-table-row-test-rects")))
        .unwrap();
    let (_, row, _) = rows.into_iter().find(|(id, _, _)| *id == other_id).unwrap();
    let pos = Pos2::new(row.left() + 17., row.center().y);
    frame(
        &mut app,
        &ctx,
        true,
        vec![egui::Event::PointerMoved(pos), pointer(pos, true)],
    );
    frame(&mut app, &ctx, true, vec![pointer(pos, false)]);
    frame(&mut app, &ctx, true, vec![]);
    assert_eq!(app.doc.active_layer_id(), other_id);
    assert_eq!(
        app.doc.layer(id).unwrap().primary_stage().speed_mm_min,
        2500.
    );
    assert_eq!(
        app.doc.layer(other_id).unwrap().primary_stage(),
        &other_recipe
    );
}

#[test]
fn a_speed_field_drag_finishes_once_or_is_discarded_with_preparation_in_flight() {
    for outcome in ["release", "escape", "focus loss"] {
        let (mut app, ctx, id) = fixture(LayerMode::Line);
        let original = app.doc.clone();
        let revision = app.revision;
        let cancel = Arc::new(AtomicBool::new(false));
        let (_sender, rx) = mpsc::channel();
        app.job = Some(Job {
            observation: Arc::new(Default::default()),
            rx,
            progress: Arc::new(Mutex::new(None)),
            cancel: Arc::clone(&cancel),
            revision,
        });
        app.daily.action = Some(daily_processing::PreparationAction::Start);
        frame(&mut app, &ctx, true, vec![]);
        let start = speed_field(&ctx).0.center();
        let end = start + Vec2::new(64., 0.);
        frame(
            &mut app,
            &ctx,
            true,
            vec![egui::Event::PointerMoved(start), pointer(start, true)],
        );
        frame(&mut app, &ctx, true, vec![egui::Event::PointerMoved(end)]);
        let staged_speed = app
            .displayed_layer_recipe(app.doc.layer(id).unwrap())
            .speed_mm_min;
        assert!(staged_speed > 1000.);
        assert!(cancel.load(Ordering::Acquire) && app.daily.action.is_none());
        assert_eq!(app.doc, original);
        assert_eq!(app.revision, revision);
        assert!(app.history.undo.is_empty());
        match outcome {
            "escape" => frame(
                &mut app,
                &ctx,
                true,
                vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            ),
            "focus loss" => frame(
                &mut app,
                &ctx,
                false,
                vec![egui::Event::WindowFocused(false)],
            ),
            _ => {}
        }
        frame(&mut app, &ctx, true, vec![pointer(end, false)]);
        assert!(app.quick_recipe_edit.is_none());
        if outcome == "release" {
            assert_eq!(
                app.doc.layer(id).unwrap().primary_stage().speed_mm_min,
                staged_speed
            );
            assert_eq!(app.revision, revision + 1);
            assert_eq!(app.history.undo.len(), 1);
            app.undo_action();
        } else {
            assert_eq!(app.revision, revision);
            assert!(app.history.undo.is_empty());
        }
        assert_eq!(app.doc, original);
    }
}
