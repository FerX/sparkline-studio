use super::*;

#[test]
fn cancellation_is_token_based_and_wins_over_ready_results() {
    let token = CancellationToken::new();
    assert!(matches!(
        worker_result::<usize>(Err("Cannot cancel an invalid contour".into()), &token),
        Err(BoxWorkerFailure::Failed(_))
    ));
    token.cancel();
    assert!(matches!(
        worker_result(Ok(42), &token),
        Err(BoxWorkerFailure::Cancelled)
    ));
}

#[test]
fn box_presets_travel_through_a_preset_file() {
    let mut definition = BoxEditor::new("preset-file".into(), 1).canonical_definition();
    definition.width = 180.000001;
    let mut preferences = Preferences::default();
    preferences
        .save_preset(crate::box_presets::PRESET_NAMESPACE, "Precise", &definition)
        .unwrap();
    crate::app::preset_controls::assert_file_round_trip(
        &preferences,
        crate::box_presets::PRESET_NAMESPACE,
        crate::box_presets::load_definition,
    );
}

#[test]
fn auto_preview_coalesces_edits_and_waits_for_cancelled_generation() {
    let ctx = egui::Context::default();
    let mut editor = BoxEditor::new("queued-preview".into(), 1);
    let (tx, rx) = mpsc::channel();
    let token = CancellationToken::new();
    let old = editor.generation;
    editor.job = Some(GenerationJob {
        generation: old,
        cancel: token.clone(),
        rx,
    });
    editor.definition.width = 160.;
    editor.mark_changed();
    assert!(token.is_cancelled());
    editor.preview_due = Some(Instant::now());
    editor.definition.width = 170.;
    let edit_time = Instant::now();
    editor.mark_changed();
    let due = editor.preview_due.unwrap();
    assert!(due >= edit_time + PREVIEW_EDIT_DELAY);
    editor.run_scheduled_preview(&ctx, due);
    assert_eq!(editor.job.as_ref().unwrap().generation, old);
    drop(tx);
    editor.poll(&ctx);
    assert!(editor.error.is_none());
    editor.run_scheduled_preview(&ctx, due - Duration::from_millis(1));
    assert!(editor.job.is_none());
    editor.run_scheduled_preview(&ctx, due);
    assert!(editor.preview_due.is_none());
    let expected = editor.job.as_ref().unwrap().generation;
    let timeout = Instant::now() + Duration::from_secs(15);
    while editor.job.is_some() {
        assert!(Instant::now() < timeout, "Preview worker timed out");
        editor.poll(&ctx);
        std::thread::sleep(Duration::from_millis(2));
    }
    let prepared = editor.proposal.as_ref().expect("Current preview");
    let proposal = &prepared.publication.proposal;
    assert_eq!(proposal.generation, expected);
    let floor = proposal
        .panels
        .iter()
        .find(|panel| panel.id == "floor")
        .unwrap();
    assert_eq!(
        floor.bounds.max_x - floor.bounds.min_x,
        170. + 2. * editor.definition.thickness
    );
    assert!(editor.publication_job.is_none());
    eprintln!(
        "Updated box preview in {:?}",
        editor.last_calculation.unwrap()
    );
}

fn history_app(ctx: &egui::Context) -> (tempfile::TempDir, Studio) {
    let directory = tempfile::tempdir().unwrap();
    let mut app = Studio::initialize(ctx, false, None);
    app.preferences_path = directory.path().join("preferences.json");
    (directory, app)
}

fn generated(app: &Studio, definition: &BoxDefinition) -> Box<BoxDocumentProposal> {
    let prepared = sparkline_box_design::BoxHostAdapter::default()
        .prepare(
            &sparkline_box_design::GenerateRequest {
                schema: sparkline_box_design::SCHEMA_V1,
                operation_id: "history-test".into(),
                document_id: "history-session".into(),
                document_revision: app.revision,
                generation: 1,
                definition: definition.clone(),
            },
            &sparkline_box_design::CancellationToken::new(),
        )
        .unwrap();
    Box::new(
        crate::box_host::propose_publication(
            &app.doc,
            &prepared,
            &crate::box_host::BoxPublicationOptions::default(),
        )
        .unwrap(),
    )
}

fn stored_history(app: &Studio) -> Vec<crate::box_history::Entry> {
    crate::box_history::BoxHistory::open(crate::box_history::BoxHistory::path_beside(
        &app.preferences_path,
    ))
    .entries()
}

#[test]
fn generate_remembers_the_definition_and_a_joint_coupon_does_not_693() {
    let ctx = egui::Context::default();
    let (_directory, mut app) = history_app(&ctx);
    assert!(stored_history(&app).is_empty());
    for (width, expected) in [(150.0, 1), (150.0, 1), (210.0, 2)] {
        let mut editor = BoxEditor::new("history".into(), app.revision);
        editor.definition.width = width;
        let publication = generated(&app, &editor.definition);
        let before = app.revision;
        app.finish_box_action(
            &ctx,
            editor,
            BoxAction::Apply {
                publication,
                open_nesting: false,
            },
        );
        assert_ne!(app.revision, before, "the box was not inserted");
        let entries = stored_history(&app);
        assert_eq!(entries.len(), expected);
        assert_eq!(entries[0].definition.as_ref().unwrap().width, width);
    }
    // The joint coupon is not a box and leaves the history alone.
    let editor = BoxEditor::new("history".into(), app.revision);
    let publication = generated(&app, &editor.definition);
    app.finish_box_action(&ctx, editor, BoxAction::ApplyCoupon(publication));
    assert!(app.box_editor.take().is_some());
    assert_eq!(stored_history(&app).len(), 2);
    // Closing without generating does not either.
    let editor = BoxEditor::new("history".into(), app.revision);
    app.finish_box_action(&ctx, editor, BoxAction::Cancel);
    assert_eq!(stored_history(&app).len(), 2);
}

#[test]
fn a_history_entry_replaces_only_the_draft_and_clear_is_explicit_693() {
    let ctx = egui::Context::default();
    let (_directory, mut app) = history_app(&ctx);
    let path = crate::box_history::BoxHistory::path_beside(&app.preferences_path);
    let mut remembered = BoxEditor::new("history".into(), 1).definition;
    remembered.width = 222.5;
    remembered.columns = 3;
    crate::box_history::BoxHistory::open(path.clone())
        .record(&remembered, 1_795_790_530_000)
        .unwrap();
    let before = app.doc.clone();
    app.begin_box_editor(&ctx);
    assert!(app.reveal_box_history());
    let frame = |app: &mut Studio, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1420., 910.))),
                events,
                ..Default::default()
            },
            |ctx| app.box_window(ctx),
        )
    };
    let find = |output: &egui::FullOutput, wanted: &dyn Fn(&str) -> bool| {
        output.shapes.iter().find_map(|entry| match &entry.shape {
            egui::Shape::Text(shape) if wanted(shape.galley.text()) => {
                Some(shape.visual_bounding_rect().center())
            }
            _ => None,
        })
    };
    let click = |app: &mut Studio, position: Pos2| {
        let button = |pressed| egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(app, vec![egui::Event::PointerMoved(position), button(true)]);
        frame(app, vec![button(false)]);
    };
    frame(&mut app, Vec::new());
    let output = frame(&mut app, Vec::new());
    let row = find(&output, &|text| {
        text.contains("222.5 × 120 × 60 mm") && text.contains("3 × 2")
    })
    .expect("the remembered generation is not listed");
    assert_ne!(app.box_editor.as_ref().unwrap().definition, remembered);
    click(&mut app, row);
    assert_eq!(app.box_editor.as_ref().unwrap().definition, remembered);
    assert_eq!(app.doc, before, "recalling an entry changed the document");
    assert!(app.history.undo.is_empty());
    assert_eq!(stored_history(&app).len(), 1);
    // Clear history is a command of its own in the list.
    assert!(app.reveal_box_history());
    frame(&mut app, Vec::new());
    let output = frame(&mut app, Vec::new());
    let clear =
        find(&output, &|text| text == tr(&ctx, "box.history.clear")).expect("no clear command");
    click(&mut app, clear);
    assert!(stored_history(&app).is_empty());
    assert!(app
        .box_editor
        .as_ref()
        .unwrap()
        .history
        .as_ref()
        .unwrap()
        .rows
        .is_empty());
    assert_eq!(app.doc, before);
    app.cancel_box_editor();
}

#[test]
fn lid_list_shows_drawings_only_when_open_and_a_sloping_rim_disables_them() {
    let ctx = egui::Context::default();
    let (_directory, mut app) = history_app(&ctx);
    app.begin_box_editor(&ctx);
    assert!(app.show_box_lid_settings());
    let before = app.doc.clone();
    let frame = |app: &mut Studio, events: Vec<egui::Event>| {
        let _ = ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600., 960.),
                )),
                ..Default::default()
            },
            |ctx| app.box_window(ctx),
        );
    };
    let shown = |kind: &str, name: &str| {
        ctx.data(|data| data.get_temp::<egui::Rect>(egui::Id::new((kind, name))))
    };
    let press = |app: &mut Studio, at: egui::Pos2| {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(app, vec![egui::Event::PointerMoved(at), button(true)]);
        frame(app, vec![button(false)]);
    };
    let click = |app: &mut Studio, key: &str| {
        let label = tr(&ctx, key);
        // Rects are test records: forget the earlier list before looking again.
        let forget = || {
            ctx.data_mut(|data| {
                data.remove::<egui::Rect>(egui::Id::new(("choice-tile", label.as_str())))
            })
        };
        if !ctx.memory(|memory| memory.any_popup_open()) {
            forget();
            for _ in 0..3 {
                frame(app, vec![]);
            }
            assert!(
                shown("choice-tile", &label).is_none(),
                "drawings are listed only while the list is open"
            );
            let closed =
                shown("choice-dropdown", "box-lid-style").expect("the lid selector is shown");
            press(app, closed.center());
        }
        for _ in 0..3 {
            frame(app, vec![]);
        }
        let row = shown("choice-tile", &label).expect("the lid entry is listed");
        press(app, row.center());
        frame(app, vec![]);
    };
    for (key, style) in [
        ("box.lid.over_the_top", LidStyle::OverTheTop),
        ("box.lid.flat_fang", LidStyle::FlatFang),
        ("box.lid.none", LidStyle::None),
    ] {
        click(&mut app, key);
        assert_eq!(app.box_editor.as_ref().unwrap().definition.lid_style, style);
    }
    // With a sloping rim only the open box can be chosen.
    app.box_editor.as_mut().unwrap().set_sloping_rim(true);
    click(&mut app, "box.lid.flat");
    assert_eq!(
        app.box_editor.as_ref().unwrap().definition.lid_style,
        LidStyle::None
    );
    assert_eq!(app.doc, before);
    app.cancel_box_editor();
}

#[test]
fn lid_openings_toggle_on_the_drawing_and_unused_sizes_are_disabled() {
    let ctx = egui::Context::default();
    let (_directory, mut app) = history_app(&ctx);
    app.begin_box_editor(&ctx);
    assert!(app.set_box_draft_openings(Vec::new(), SlotPlacement::Inside));
    let before = app.doc.clone();
    let frame = |app: &mut Studio, events: Vec<egui::Event>| {
        let _ = ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600., 960.),
                )),
                ..Default::default()
            },
            |ctx| app.box_window(ctx),
        );
    };
    let click = |app: &mut Studio, key: &str| {
        for _ in 0..3 {
            frame(app, vec![]);
        }
        let at = ctx
            .data(|data| data.get_temp::<egui::Rect>(egui::Id::new(("lid-opening", key))))
            .expect("the opening is drawn")
            .center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(app, vec![egui::Event::PointerMoved(at), button(true)]);
        frame(app, vec![button(false)]);
    };
    let chosen = |app: &Studio| {
        app.box_editor
            .as_ref()
            .unwrap()
            .definition
            .inset_openings
            .clone()
    };
    click(&mut app, "box.inset.center");
    assert_eq!(chosen(&app), [InsetOpening::Center]);
    // The top of the sheet is stored as `Bottom`.
    click(&mut app, "box.inset.top");
    assert_eq!(chosen(&app), [InsetOpening::Center, InsetOpening::Bottom]);
    click(&mut app, "box.inset.center");
    assert_eq!(chosen(&app), [InsetOpening::Bottom]);
    assert_eq!(app.doc, before);
    app.cancel_box_editor();
}

#[test]
fn sloping_rim_follows_the_dimension_basis_and_refuses_compartment_sizing_696() {
    let mut editor = BoxEditor::new("slope".into(), 1);
    editor.definition.lid_style = LidStyle::None;
    editor.definition.divider_height = 30.;
    editor.definition.front_height = Some(40.);
    let internal = editor.definition.clone();
    // External heights both include the floor.
    editor
        .change_dimension_basis(DimensionBasis::ExternalBody)
        .unwrap();
    assert_eq!(editor.definition.height, 63.);
    assert_eq!(editor.definition.front_height, Some(43.));
    assert_eq!(editor.canonical_definition(), internal);
    editor
        .change_dimension_basis(DimensionBasis::Internal)
        .unwrap();
    assert_eq!(editor.definition, internal);
    // Sizing from compartments has one height: the slope is not dropped.
    assert!(editor
        .change_dimension_basis(DimensionBasis::Compartments)
        .is_err());
    assert_eq!(editor.dimension_basis, DimensionBasis::Internal);
    assert_eq!(editor.definition, internal);
    // A level box still switches.
    editor.definition.front_height = None;
    editor
        .change_dimension_basis(DimensionBasis::Compartments)
        .unwrap();
}

#[test]
fn turning_the_slope_on_removes_the_lid_and_the_split_697() {
    let mut editor = BoxEditor::new("slope".into(), 1);
    editor.definition.lid_style = LidStyle::Flat;
    editor.definition.split = Some(SplitPolicy {
        usable_width: 400.0,
        usable_height: 400.0,
        rotate: true,
        method: SeamMethod::Dovetail,
        pitch: 12.0,
        depth: 1.5,
        backing_width: None,
        panel_overrides: Default::default(),
        panel_methods: Default::default(),
    });
    editor.set_sloping_rim(true);
    assert_eq!(editor.definition.lid_style, LidStyle::None);
    assert!(editor.definition.split.is_none());
    assert!(editor.definition.front_height.is_some());
    sparkline_box_design::validate_definition(&editor.canonical_definition()).unwrap();
    // Turning it off levels the rim and brings nothing back by itself.
    editor.set_sloping_rim(false);
    assert_eq!(editor.definition.front_height, None);
    assert_eq!(editor.definition.lid_style, LidStyle::None);
}

#[test]
fn turning_the_tilted_floor_on_removes_the_lid_and_the_split_741() {
    let mut editor = BoxEditor::new("tilt".into(), 1);
    editor.definition.lid_style = LidStyle::Flat;
    editor.definition.split = Some(SplitPolicy {
        usable_width: 400.0,
        usable_height: 400.0,
        rotate: true,
        method: SeamMethod::Dovetail,
        pitch: 12.0,
        depth: 1.5,
        backing_width: None,
        panel_overrides: Default::default(),
        panel_methods: Default::default(),
    });
    editor.set_tilted_floor(true);
    assert_eq!(editor.definition.lid_style, LidStyle::None);
    assert!(editor.definition.split.is_none());
    assert_eq!(editor.definition.floor_rise, Some(20.));
    sparkline_box_design::validate_definition(&editor.canonical_definition()).unwrap();
    // The rise is the floor's own and does not follow the dimension basis.
    editor
        .change_dimension_basis(DimensionBasis::ExternalBody)
        .unwrap();
    assert_eq!(editor.definition.floor_rise, Some(20.));
    assert_eq!(editor.canonical_definition().floor_rise, Some(20.));
    // A shallow box proposes a rise the generator accepts at once.
    editor.set_tilted_floor(false);
    assert_eq!(editor.definition.floor_rise, None);
    assert_eq!(editor.definition.lid_style, LidStyle::None);
    editor.definition.depth = 36.;
    editor.set_tilted_floor(true);
    assert_eq!(editor.definition.floor_rise, Some(15.));
    sparkline_box_design::validate_definition(&editor.canonical_definition()).unwrap();
}

#[test]
fn the_suggested_front_height_is_lower_and_valid_at_once_696() {
    let mut editor = BoxEditor::new("slope".into(), 1);
    editor.definition.lid_style = LidStyle::None;
    // Two thirds of the back, but never below the flat dividers.
    editor.definition.divider_height = 20.;
    assert_eq!(editor.default_front_height(), 40.);
    editor.definition.divider_height = 45.;
    assert_eq!(editor.default_front_height(), 45.);
    for dividers in [20., 45.] {
        editor.definition.divider_height = dividers;
        editor.definition.front_height = Some(editor.default_front_height());
        sparkline_box_design::validate_definition(&editor.canonical_definition()).unwrap();
    }
    // With external dimensions the suggestion includes the floor too.
    editor.definition.front_height = None;
    editor.definition.divider_height = 20.;
    editor
        .change_dimension_basis(DimensionBasis::ExternalBody)
        .unwrap();
    assert_eq!(editor.default_front_height(), 43.);
}

#[test]
fn a_sloped_box_is_inserted_and_remembered_with_both_heights_696() {
    let ctx = egui::Context::default();
    let (_directory, mut app) = history_app(&ctx);
    let mut editor = BoxEditor::new("slope".into(), app.revision);
    editor.definition.lid_style = LidStyle::None;
    editor.definition.divider_height = 30.;
    editor.definition.front_height = Some(40.);
    let definition = editor.definition.clone();
    let publication = generated(&app, &definition);
    let objects = app.doc.objects.len();
    app.finish_box_action(
        &ctx,
        editor,
        BoxAction::Apply {
            publication,
            open_nesting: false,
        },
    );
    assert!(app.doc.objects.len() > objects, "no piece was inserted");
    let entries = stored_history(&app);
    assert_eq!(entries[0].definition, Ok(definition));
    let history = crate::box_history::BoxHistory::open(
        crate::box_history::BoxHistory::path_beside(&app.preferences_path),
    );
    let summary = &history_view(&ctx, &history).rows[0].summary;
    assert!(summary.contains("60/40"), "{summary}");
}

#[test]
fn history_measures_drop_trailing_zeros_693() {
    assert_eq!(history_measure(180.0), "180");
    assert_eq!(history_measure(222.5), "222.5");
    assert_eq!(history_measure(3.126), "3.13");
    assert_eq!(history_measure(0.10), "0.1");
}

#[test]
fn auto_preview_obeys_slow_threshold_and_defers_under_other_modals() {
    let ctx = egui::Context::default();
    let doc = crate::document::Document::default();
    let mut prefs = Preferences::default();
    let mut editor = BoxEditor::new("preview-mode".into(), 1);
    editor.last_calculation = Some(AUTO_PREVIEW_LIMIT + Duration::from_millis(1));
    editor.mark_changed();
    assert!(editor.preview_due.is_none());
    assert!(editor.dirty);
    editor.last_calculation = Some(AUTO_PREVIEW_LIMIT);
    editor.mark_changed();
    assert!(editor.preview_due.is_some());
    editor.preview_due = Some(Instant::now());
    let mut show = |editor: &mut BoxEditor, blocked| {
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1420., 910.))),
                ..Default::default()
            },
            |ctx| {
                assert!(matches!(
                    editor.show(ctx, &doc, &mut prefs, blocked),
                    BoxAction::None
                ));
            },
        );
    };
    show(&mut editor, true);
    assert!(editor.job.is_none());
    let mut coupon = JointCouponEditor::new(editor.definition.thickness);
    coupon.pending_since = None;
    editor.coupon_editor = Some(coupon);
    show(&mut editor, false);
    assert!(editor.job.is_none());
    editor.coupon_editor = None;
    show(&mut editor, false);
    assert!(editor.preview_due.is_none());
    assert!(editor.job.is_some() || editor.proposal.is_some());
    editor.mark_changed();
    editor.cancel();
    editor.run_scheduled_preview(&ctx, Instant::now() + PREVIEW_EDIT_DELAY);
    assert!(editor.job.is_none());
}

#[test]
fn closed_generation_channel_stops_busy_state_without_changing_definition() {
    let ctx = egui::Context::default();
    let mut editor = BoxEditor::new("closed-worker".into(), 1);
    editor.generation = 9;
    let before = editor.definition.clone();
    let (tx, rx) = mpsc::channel();
    drop(tx);
    editor.job = Some(GenerationJob {
        generation: 9,
        cancel: CancellationToken::new(),
        rx,
    });
    editor.poll(&ctx);
    assert!(editor.job.is_none());
    assert!(editor.error.is_some());
    assert!(editor.dirty);
    assert_eq!(editor.definition, before);
}

#[test]
fn cancelled_ready_generation_preserves_accepted_seam_review() {
    let ctx = egui::Context::default();
    let mut editor = BoxEditor::new("cancel-ready".into(), 1);
    editor.generation = 9;
    let before = editor.definition.clone();
    let token = CancellationToken::new();
    let (tx, rx) = mpsc::channel();
    tx.send((
        9,
        Duration::ZERO,
        BoxGenerationResult {
            split_policy: None,
            split_paths: Default::default(),
            split_review: Ok(sparkline_box_design::SplitReview { panels: vec![] }),
            geometry: Err(BoxWorkerFailure::Failed("Ready failure".into())),
        },
    ))
    .unwrap();
    token.cancel();
    editor.job = Some(GenerationJob {
        generation: 9,
        cancel: token,
        rx,
    });
    editor.poll(&ctx);
    assert!(editor.job.is_none());
    assert!(editor.split_review.is_none());
    assert!(editor.error.is_none());
    assert_eq!(editor.definition, before);
}

#[test]
fn coupon_disconnection_and_ready_cancellation_are_terminal() {
    let ctx = egui::Context::default();
    let mut editor = JointCouponEditor::new(3.0);
    let (tx, rx) = mpsc::channel();
    drop(tx);
    editor.job = Some(CouponJob {
        generation: editor.generation,
        cancel: CancellationToken::new(),
        rx,
    });
    assert!(editor.poll(&ctx));
    assert!(editor.job.is_none());
    assert!(editor.error.is_some());
    editor.error = None;
    let token = CancellationToken::new();
    let (tx, rx) = mpsc::channel();
    tx.send((
        editor.generation,
        Err(BoxWorkerFailure::Failed("Ready error".into())),
    ))
    .unwrap();
    token.cancel();
    editor.job = Some(CouponJob {
        generation: editor.generation,
        cancel: token,
        rx,
    });
    assert!(editor.poll(&ctx));
    assert!(editor.job.is_none());
    assert!(editor.error.is_none());
    assert!(editor.proposal.is_none());
}

#[test]
fn ready_publication_cancel_wins_before_channel_adoption() {
    let ctx = egui::Context::default();
    let mut editor = BoxEditor::new("cancel205".into(), 1);
    let token = CancellationToken::new();
    let (tx, rx) = mpsc::channel();
    tx.send(Err("Ready worker failure must not override Cancel".into()))
        .unwrap();
    editor.publication_job = Some(BoxPublicationJob {
        cancel: token.clone(),
        rx,
    });
    assert!(matches!(
        editor.finish_publication(&ctx, BoxAction::Cancel),
        BoxAction::Cancel
    ));
    assert!(token.is_cancelled());
    assert!(editor.publication_job.is_none());
    assert!(editor.error.is_none());
}

#[test]
fn pending_and_disconnected_publication_remain_nonblocking_and_readable() {
    let ctx = egui::Context::default();
    let mut editor = BoxEditor::new("pending205".into(), 1);
    let (tx, rx) = mpsc::channel();
    editor.publication_job = Some(BoxPublicationJob {
        cancel: CancellationToken::new(),
        rx,
    });
    assert!(matches!(
        editor.finish_publication(&ctx, BoxAction::None),
        BoxAction::None
    ));
    assert!(editor.publication_job.is_some());
    drop(tx);
    assert!(matches!(
        editor.finish_publication(&ctx, BoxAction::None),
        BoxAction::None
    ));
    assert!(editor.publication_job.is_none());
    assert!(editor.error.is_some());
}

#[test]
fn disabled_partition_retains_custom_layout_and_recovery_only_clears_preview_error() {
    let mut editor = BoxEditor::new("partition205".into(), 1);
    let layout = editor.partition.layout.clone();
    let links = editor.partition.links.clone();
    editor.partition.error = Some("Rejected user edit".into());
    editor.definition.width = 10.0;
    editor.mark_changed();
    assert!(editor.partition.preview_error.is_some());
    editor.definition.compartments = false;
    editor.mark_changed();
    assert!(editor.partition.preview_error.is_none());
    assert_eq!(editor.partition.layout, layout);
    assert_eq!(editor.partition.links, links);
    let canonical = partition::canonical_layout(&editor.canonical_definition()).unwrap();
    assert!(canonical.xs.is_empty());
    assert!(canonical.ys.is_empty());
    editor.definition.width = 180.0;
    editor.definition.compartments = true;
    editor.mark_changed();
    assert!(editor.partition.preview_error.is_none());
    assert_eq!(
        editor.partition.error.as_deref(),
        Some("Rejected user edit")
    );
    assert_eq!(editor.partition.layout, layout);
}

#[test]
fn partition_review_marks_only_moving_segments_and_shows_the_lock_state() {
    let ctx = egui::Context::default();
    let mut editor = BoxEditor::new("linked-segments".into(), 1);
    let wall = WallId {
        axis: Axis::X,
        x: 1,
        y: 0,
    };
    editor.partition.selected_wall = Some(wall);
    editor.partition.selected_cell = None;
    for linked in [true, false] {
        if !linked {
            editor.toggle_partition_link().unwrap();
            // The edit operation selects the same segment for the next move.
            assert_eq!(editor.partition.selected_wall, Some(wall));
        }
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(750., 480.))),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| editor.design_review(ui));
            },
        );
        let muted = Color32::from_rgb(227, 120, 65).gamma_multiply(0.64);
        let linked_count = output
            .shapes
            .iter()
            .filter(|s| {
                matches!(&s.shape,
                egui::Shape::LineSegment {stroke, ..} if stroke.color == muted)
            })
            .count();
        assert_eq!(linked_count, usize::from(linked));
        let shackle = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::CubicBezier(curve) => Some(&curve.points),
                _ => None,
            })
            .expect("A lock is painted on the selected segment");
        assert_eq!((shackle[0].y - shackle[3].y).abs() < 0.1, linked);
    }
}

#[test]
fn physical_dimension_change_updates_selected_wall_clearance_without_losing_layout() {
    let mut editor = BoxEditor::new("wall-clear205".into(), 1);
    // A layout of its own; an untouched grid is redrawn from the sizes (722).
    editor.definition.wall_layout = Some(editor.partition.layout.clone());
    let evaluated = partition::evaluate(
        &editor.partition.layout,
        editor.definition.width,
        editor.definition.depth,
        editor.definition.thickness,
    )
    .unwrap();
    let wall = evaluated.walls.iter().find(|w| w.axis == Axis::X).unwrap();
    editor.partition.selected_wall = Some(wall.id);
    let before = editor.partition.layout.clone();
    editor.definition.width = 240.0;
    editor.mark_changed();
    let evaluated = partition::evaluate(
        &before,
        240.0,
        editor.definition.depth,
        editor.definition.thickness,
    )
    .unwrap();
    assert_eq!(
        editor.partition.clear_dimension,
        evaluated
            .walls
            .iter()
            .find(|w| w.id == wall.id)
            .unwrap()
            .clear_before(editor.definition.thickness)
    );
    assert_eq!(editor.partition.layout, before);
}

#[test]
fn preset_load_clears_copy_refresh_intent_and_transient_errors() {
    let mut editor = BoxEditor::new("preset205".into(), 1);
    editor.family_id = Some("original".into());
    editor.copy_count = 12;
    editor.refresh_copies = true;
    editor.partition.preview_error = Some("Old validation".into());
    let mut definition = editor.canonical_definition();
    definition.width = 210.0;
    editor.apply_preset_definition(definition);
    assert!(!editor.refresh_copies);
    assert!(editor.partition.preview_error.is_none());
    assert_eq!(editor.family_id.as_deref(), Some("original"));
    assert_eq!(editor.copy_count, 12);
}

#[test]
fn seam_escape_restores_accepted_number_and_labels_hide_internal_ids_in_both_languages() {
    let mut editor = BoxEditor::new("seam205".into(), 1);
    editor.definition.width = 500.0;
    editor.definition.depth = 310.0;
    editor.definition.thickness = 4.0;
    editor.definition.compartments = false;
    editor.definition.split = Some(SplitPolicy {
        usable_width: 400.0,
        usable_height: 400.0,
        rotate: true,
        method: SeamMethod::Dovetail,
        pitch: 16.0,
        depth: 2.0,
        backing_width: None,
        panel_overrides: Default::default(),
        panel_methods: Default::default(),
    });
    let review =
        sparkline_box_design::review_splits(&editor.request(), &CancellationToken::new()).unwrap();
    let floor = review
        .panels
        .iter()
        .find(|p| p.panel_id == "floor")
        .unwrap();
    let seam = floor.seams[0].clone();
    let ctx = egui::Context::default();
    for (locale, word) in [
        (super::super::localization::UiLocale::English, "Seam"),
        (super::super::localization::UiLocale::Italian, "Giunta"),
    ] {
        super::super::localization::set_locale(&ctx, locale);
        let label = split_panel_label(&ctx, floor);
        assert!(label.contains("mm"));
        assert!(!label.contains("floor"));
        let label = split_seam_label(&ctx, &seam, 0);
        assert!(label.starts_with(word));
        assert!(!label.contains(&seam.id));
    }
    editor.selected_split_parent = Some("floor".into());
    editor.selected_split_seam = Some(seam.id.clone());
    editor.seam_position = 3.0;
    editor.seam_drag = Some((seam.id.clone(), 3.0));
    editor.seam_candidate = Some((seam.id, 3.0));
    editor.split_review = Some(review);
    editor.cancel_seam_drag();
    assert!(editor.seam_drag.is_none());
    assert!(editor.seam_candidate.is_none());
    assert_eq!(editor.seam_position, seam.position);
}

#[test]
fn oversized_pieces_are_announced_exactly_when_publication_refuses_720() {
    let ctx = egui::Context::default();
    super::super::localization::set_locale(&ctx, super::super::localization::UiLocale::English);
    let mut source = crate::document::Document::default();
    source.set_page_size([400.0, 400.0]).unwrap();
    // 384 mm internal in 3 mm material is exactly the 390 mm usable floor.
    for (side, fits) in [(384.0, true), (384.1, false), (395.0, false)] {
        let mut editor = BoxEditor::new("page-fit720".into(), 1);
        (editor.definition.width, editor.definition.depth) = (side, side);
        editor.definition.compartments = false;
        let prepared = sparkline_box_design::BoxHostAdapter::default()
            .prepare(&editor.request(), &CancellationToken::new())
            .unwrap();
        let prepared = box_host::prepare_box_geometry(prepared, &CancellationToken::new()).unwrap();
        let published = box_host::propose_prepared_publication(
            &source,
            &prepared,
            &BoxPublicationOptions::default(),
        );
        assert_eq!(published.is_ok(), fits, "{side}");
        editor.proposal = Some(prepared);
        editor.page_size = Some([400.0, 400.0]);
        editor.dirty = false;
        let warning = editor.page_fit_warning(&ctx);
        assert_eq!(warning.is_none(), fits, "{side}: {warning:?}");
        if let Some(warning) = warning {
            assert!(warning.contains("390.00 × 390.00 mm"), "{warning}");
            assert!(!warning.contains("[missing:"), "{warning}");
            editor.dirty = true;
            assert!(editor.page_fit_warning(&ctx).is_none());
        }
    }
}

#[test]
fn switching_the_split_on_proposes_an_area_that_publishes_721() {
    let mut editor = BoxEditor::new("split-area721".into(), 1);
    assert_eq!(editor.proposed_split_area(), [400.0, 400.0]);
    editor.page_size = Some([400.0, 400.0]);
    let [usable_width, usable_height] = editor.proposed_split_area();
    assert_eq!([usable_width, usable_height], [390.0, 390.0]);
    // The external 395 mm box that the former 400 mm proposal left whole.
    (editor.definition.width, editor.definition.depth) = (389.0, 389.0);
    editor.definition.compartments = false;
    editor.definition.split = Some(SplitPolicy {
        usable_width,
        usable_height,
        rotate: true,
        method: SeamMethod::Dovetail,
        pitch: 12.0,
        depth: 1.5,
        backing_width: Some(18.0),
        panel_overrides: Default::default(),
        panel_methods: Default::default(),
    });
    let prepared = sparkline_box_design::BoxHostAdapter::default()
        .prepare(&editor.request(), &CancellationToken::new())
        .unwrap();
    let mut source = crate::document::Document::default();
    source.set_page_size([400.0, 400.0]).unwrap();
    let prepared = box_host::prepare_box_geometry(prepared, &CancellationToken::new()).unwrap();
    box_host::propose_prepared_publication(&source, &prepared, &BoxPublicationOptions::default())
        .unwrap();
}

#[test]
fn the_drawn_compartments_follow_new_sizes_like_the_pieces_722() {
    let mut editor = BoxEditor::new("partition-sizes722".into(), 1);
    assert!(editor.definition.wall_layout.is_none());
    (editor.definition.width, editor.definition.depth) = (395.0, 395.0);
    editor.mark_changed();
    let generated = partition::canonical_layout(&editor.canonical_definition()).unwrap();
    assert_eq!(editor.partition.layout, generated);
    // A divider placed by hand is part of the definition and stays.
    let evaluated = partition::evaluate(&generated, 395.0, 395.0, 3.0).unwrap();
    editor.select_partition_wall(&evaluated, evaluated.walls[0].id);
    let moved = editor.move_partition_divider(100.0).unwrap();
    editor.commit_partition(moved);
    editor.definition.width = 300.0;
    editor.mark_changed();
    assert_eq!(
        editor.partition.layout,
        partition::canonical_layout(&editor.canonical_definition()).unwrap()
    );
    assert_ne!(
        editor.partition.layout,
        partition::canonical_layout(&BoxDefinition {
            wall_layout: None,
            wall_links: None,
            ..editor.canonical_definition()
        })
        .unwrap()
    );
}

#[test]
fn compartments_keep_a_hundredth_step_and_show_it_719() {
    let ctx = egui::Context::default();
    let mut editor = BoxEditor::new("partition-step719".into(), 1);
    editor.partition.grid_step = 0.01;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 900.))),
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| editor.design_review(ui));
        },
    );
    assert_eq!(editor.partition.grid_step, 0.01);
    let texts: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    assert!(texts.iter().any(|text| text == "0.01 mm"), "{texts:?}");
    assert!(
        texts.iter().any(|text| text
            .split_once(" × ")
            .is_some_and(|(width, _)| width.split_once('.').is_some_and(|p| p.1.len() == 2))),
        "{texts:?}"
    );
    // Internal 180 × 120 × 60 in 3 mm material.
    for expected in ["186.00 mm", "126.00 mm"] {
        assert!(texts.iter().any(|text| text == expected), "{texts:?}");
    }
    assert!(
        texts.iter().any(|text| text.contains("63.00 mm")),
        "{texts:?}"
    );
}

#[test]
fn partition_drag_starts_from_pressed_wall_outside_hit_tolerance() {
    fn frame(
        editor: &mut BoxEditor,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 900.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| editor.design_review(ui));
            },
        )
    }
    let ctx = egui::Context::default();
    let mut editor = BoxEditor::new("partition-pointer215".into(), 1);
    editor.partition.grid_visible = false;
    let output = frame(&mut editor, &ctx, vec![]);
    let line = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::LineSegment { points, stroke }
                if stroke.width == 1.3 && (points[0].x - points[1].x).abs() < 0.1 =>
            {
                Some(*points)
            }
            _ => None,
        })
        .expect("vertical partition painted");
    let start = line[0].lerp(line[1], 0.3);
    let end = start + Vec2::new(40., 0.);
    editor.partition.snap_enabled = false;
    let before = editor.partition.layout.clone();
    frame(&mut editor, &ctx, vec![egui::Event::PointerMoved(start)]);
    frame(
        &mut editor,
        &ctx,
        vec![egui::Event::PointerButton {
            pos: start,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    frame(&mut editor, &ctx, vec![egui::Event::PointerMoved(end)]);
    assert!(
        editor.partition.drag.is_some(),
        "drag must hit the pressed wall rather than the later pointer position"
    );
    let first_clear = editor.partition.clear_dimension;
    let end = end + Vec2::new(40., 0.);
    frame(&mut editor, &ctx, vec![egui::Event::PointerMoved(end)]);
    assert!(
        editor.partition.clear_dimension > first_clear + 1.0,
        "movement must accumulate across frames"
    );
    frame(
        &mut editor,
        &ctx,
        vec![egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert_ne!(editor.partition.layout, before);
}

#[test]
fn outer_edges_drag_only_when_sizing_from_compartments_728() {
    fn frame(
        editor: &mut BoxEditor,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 900.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| editor.design_review(ui));
            },
        )
    }
    fn body(output: &egui::FullOutput) -> Rect {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.stroke.width == 2.0 => Some(rect.rect),
                _ => None,
            })
            .expect("box outline painted")
    }
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    let escape = egui::Event::Key {
        key: egui::Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    for from_compartments in [false, true] {
        let ctx = egui::Context::default();
        let mut editor = BoxEditor::new("edge-pointer728".into(), 1);
        if from_compartments {
            editor
                .change_dimension_basis(DimensionBasis::Compartments)
                .unwrap();
        }
        // Changing the basis rebuilds the partition state with snapping on.
        editor.partition.snap_enabled = false;
        let original = editor.definition.clone();
        let outline = body(&frame(&mut editor, &ctx, vec![]));
        let scale = f64::from(outline.width()) / original.width;
        let drag = |editor: &mut BoxEditor, start: Pos2, by: Vec2, cancel: bool| {
            frame(editor, &ctx, vec![egui::Event::PointerMoved(start)]);
            frame(editor, &ctx, vec![button(start, true)]);
            frame(editor, &ctx, vec![egui::Event::PointerMoved(start + by)]);
            // The plan is painted before the gesture is read: look one frame later.
            let moved = frame(editor, &ctx, vec![]);
            let active = editor.partition.drag.is_some();
            if cancel {
                frame(editor, &ctx, vec![escape.clone()]);
            }
            frame(editor, &ctx, vec![button(start + by, false)]);
            (active, body(&moved))
        };
        let right = outline.right_center() + Vec2::new(0., 60.);
        let (active, moved) = drag(&mut editor, right, Vec2::new(-30., 0.), false);
        assert_eq!(active, from_compartments);
        if !from_compartments {
            assert_eq!(editor.definition, original);
            continue;
        }
        // The top-left corner stays put and the wall follows the pointer.
        assert!((moved.min - outline.min).length() < 0.01);
        assert!((moved.right() - (outline.right() - 30.)).abs() < 0.01);
        let narrower = original.width - 30. / scale;
        assert!((editor.definition.width - narrower).abs() < 1e-3);
        assert_eq!(editor.definition.depth, original.depth);
        assert_eq!(editor.partition.history.len(), 1);
        let bottom = body(&frame(&mut editor, &ctx, vec![])).center_bottom();
        let (active, _) = drag(
            &mut editor,
            bottom + Vec2::new(40., 0.),
            Vec2::new(0., -20.),
            true,
        );
        assert!(active);
        assert_eq!(editor.definition.depth, original.depth, "Escape cancels");
        let (_, _) = drag(
            &mut editor,
            bottom + Vec2::new(40., 0.),
            Vec2::new(0., -20.),
            false,
        );
        assert!(editor.definition.depth < original.depth - 1.);
        assert_eq!(editor.partition.history.len(), 2);
        BoxHostAdapter::default()
            .prepare(&editor.request(), &CancellationToken::new())
            .unwrap();
        editor.undo_partition();
        editor.undo_partition();
        assert!((editor.definition.width - original.width).abs() < 1e-9);
        assert!((editor.definition.depth - original.depth).abs() < 1e-9);
    }
}

#[test]
fn a_grip_over_a_divider_end_resizes_the_box_731() {
    let frame = |editor: &mut BoxEditor, ctx: &egui::Context, events: Vec<egui::Event>| {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 900.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| editor.design_review(ui));
            },
        )
    };
    let body = |output: &egui::FullOutput| {
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.stroke.width == 2.0 => Some(rect.rect),
                _ => None,
            })
            .expect("box outline painted")
    };
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    let ctx = egui::Context::default();
    let mut editor = BoxEditor::new("grip-pointer731".into(), 1);
    editor
        .change_dimension_basis(DimensionBasis::Compartments)
        .unwrap();
    editor.partition.snap_enabled = false;
    let original = editor.definition.clone();
    let layout = editor.partition.layout.clone();
    let outline = body(&frame(&mut editor, &ctx, vec![]));
    // Two rows: the horizontal divider ends exactly under the right grip.
    let grip = outline.right_center();
    let evaluated =
        partition::evaluate(&layout, original.width, original.depth, original.thickness).unwrap();
    assert!(
        evaluated
            .walls
            .iter()
            .any(|wall| wall.axis == Axis::Y && (wall.position - original.depth / 2.).abs() < 1e-6),
        "the default grid has a divider at mid depth"
    );
    let drag = |editor: &mut BoxEditor, start: Pos2, by: Vec2| {
        frame(editor, &ctx, vec![egui::Event::PointerMoved(start)]);
        frame(editor, &ctx, vec![button(start, true)]);
        frame(editor, &ctx, vec![egui::Event::PointerMoved(start + by)]);
        frame(editor, &ctx, vec![]);
        frame(editor, &ctx, vec![button(start + by, false)]);
    };
    drag(&mut editor, grip, Vec2::new(30., 4.));
    assert!(
        editor.definition.width > original.width + 1.,
        "the box widened"
    );
    assert_eq!(editor.definition.depth, original.depth);
    assert_eq!(editor.partition.layout.ys, layout.ys, "no divider moved");
    // Just inside the grip the same divider is still the thing that moves.
    let outline = body(&frame(&mut editor, &ctx, vec![]));
    let width = editor.definition.width;
    drag(
        &mut editor,
        outline.right_center() - Vec2::new(20., 0.),
        Vec2::new(0., 12.),
    );
    assert_eq!(editor.definition.width, width);
    assert_ne!(editor.partition.layout.ys, layout.ys, "the divider moved");
}

#[test]
fn a_separated_segment_dragged_back_aligns_and_rejoins_729() {
    fn frame(
        editor: &mut BoxEditor,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 900.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| editor.design_review(ui));
            },
        )
    }
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: egui::Modifiers::NONE,
    };
    let ctx = egui::Context::default();
    let mut editor = BoxEditor::new("segment-rejoin729".into(), 1);
    let original = editor.partition.layout.clone();
    let linked = editor.partition.links.clone();
    let wall = WallId {
        axis: Axis::X,
        x: 1,
        y: 0,
    };
    let d = editor.canonical_definition();
    let evaluated = partition::evaluate(&original, d.width, d.depth, d.thickness).unwrap();
    editor.select_partition_wall(&evaluated, wall);
    let home = editor.partition.clear_dimension;
    editor.toggle_partition_link().unwrap();
    // 7.3 mm away: no multiple of the 5 mm step brings it back.
    let apart = editor.move_partition_divider(home + 7.3).unwrap();
    editor.commit_partition(apart);
    assert_ne!(editor.partition.layout.xs, original.xs);
    let output = frame(&mut editor, &ctx, vec![]);
    let (points, outline) =
        output
            .shapes
            .iter()
            .fold((None, None), |found, shape| match &shape.shape {
                egui::Shape::LineSegment { points, stroke } if stroke.width == 2.2 => {
                    (Some(*points), found.1)
                }
                egui::Shape::Rect(rect) if rect.stroke.width == 2.0 => (found.0, Some(rect.rect)),
                _ => found,
            });
    let scale = f64::from(outline.unwrap().width()) / d.width;
    let start = points.unwrap()[0].lerp(points.unwrap()[1], 0.5);
    // Five points short of the neighbour's line: the magnet closes the gap.
    let back = Vec2::new((-7.3 * scale) as f32 + 5., 0.);
    frame(&mut editor, &ctx, vec![egui::Event::PointerMoved(start)]);
    frame(&mut editor, &ctx, vec![button(start, true)]);
    frame(
        &mut editor,
        &ctx,
        vec![egui::Event::PointerMoved(start + back)],
    );
    frame(&mut editor, &ctx, vec![button(start + back, false)]);
    assert_eq!(editor.partition.layout, original);
    let moved = editor.partition.selected_wall.unwrap();
    let state = |editor: &BoxEditor, wall| {
        partition::divider_link_state(&editor.partition.layout, &editor.partition.links, wall)
            .unwrap()
    };
    assert_eq!(state(&editor, moved).members.len(), 1);
    assert!(state(&editor, moved).can_toggle);
    // The segment left behind offers the same reunion.
    let sibling = WallId { y: 1, ..moved };
    assert!(state(&editor, sibling).can_toggle);
    editor.partition.selected_wall = Some(sibling);
    editor.toggle_partition_link().unwrap();
    assert_eq!(editor.partition.links, linked);
    assert_eq!(state(&editor, moved).members.len(), 2);
    BoxHostAdapter::default()
        .prepare(&editor.request(), &CancellationToken::new())
        .unwrap();
}

#[test]
fn partition_gesture_cancel_restores_snapshot_and_invalid_motion_discards_candidate() {
    fn frame(
        editor: &mut BoxEditor,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 900.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| editor.design_review(ui));
            },
        )
    }
    for escape in [false, true] {
        let ctx = egui::Context::default();
        let mut editor = BoxEditor::new("partition-cancel216".into(), 1);
        editor.partition.grid_visible = false;
        let output = frame(&mut editor, &ctx, vec![]);
        let points = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::LineSegment { points, stroke }
                    if stroke.width == 1.3 && (points[0].x - points[1].x).abs() < 0.1 =>
                {
                    Some(*points)
                }
                _ => None,
            })
            .unwrap();
        let start = points[0].lerp(points[1], 0.3);
        let moved = start + Vec2::new(40., 0.);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        let before = editor.partition.layout.clone();
        frame(&mut editor, &ctx, vec![egui::Event::PointerMoved(start)]);
        frame(&mut editor, &ctx, vec![button(start, true)]);
        frame(&mut editor, &ctx, vec![egui::Event::PointerMoved(moved)]);
        let accepted = editor.partition.drag.as_ref().unwrap().before.clone();
        assert!(editor.partition.drag.as_ref().unwrap().preview.is_some());
        if escape {
            frame(
                &mut editor,
                &ctx,
                vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            assert!(editor.partition.drag.is_none());
            assert_eq!(editor.partition.clear_dimension, accepted.clear_dimension);
            assert_eq!(editor.partition.links, accepted.links);
        } else {
            frame(
                &mut editor,
                &ctx,
                vec![egui::Event::PointerMoved(start + Vec2::new(4000., 0.))],
            );
            assert!(editor.partition.error.is_some());
            assert!(editor.partition.drag.as_ref().unwrap().preview.is_none());
        }
        frame(&mut editor, &ctx, vec![button(moved, false)]);
        assert_eq!(editor.partition.layout, before);
        assert_eq!(editor.partition.clear_dimension, accepted.clear_dimension);
        assert!(editor.partition.history.is_empty());
    }
}

#[test]
fn full_screen_grows_the_dialog_and_escape_leaves_it_before_closing_699() {
    let ctx = egui::Context::default();
    let doc = crate::document::Document::default();
    let mut prefs = Preferences::default();
    let mut editor = BoxEditor::new("fullscreen".into(), 1);
    let draft = editor.definition.clone();
    let mut frame = |editor: &mut BoxEditor, events: Vec<egui::Event>| {
        let mut action = None;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1800., 1100.))),
                events,
                ..Default::default()
            },
            |ctx| action = Some(editor.show(ctx, &doc, &mut prefs, false)),
        );
        action.unwrap()
    };
    let escape = || {
        vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]
    };
    let width = |ctx: &egui::Context| {
        ctx.memory(|memory| memory.area_rect(egui::Id::new("box-designer")))
            .map(|rect| rect.width())
    };
    for _ in 0..3 {
        frame(&mut editor, vec![]);
    }
    let normal = width(&ctx);
    review_window::set_fullscreen(&ctx, true);
    for _ in 0..3 {
        frame(&mut editor, vec![]);
    }
    assert!(review_window::fullscreen(&ctx));
    if let (Some(normal), Some(full)) = (normal, width(&ctx)) {
        assert!(full > normal + 400., "{normal} -> {full}");
    }
    // The first Escape leaves full screen and keeps the editor and draft.
    assert!(matches!(frame(&mut editor, escape()), BoxAction::None));
    assert!(!review_window::fullscreen(&ctx));
    assert_eq!(editor.definition, draft);
    // The second closes the editor as before.
    frame(&mut editor, vec![]);
    assert!(matches!(frame(&mut editor, escape()), BoxAction::Cancel));
}

#[test]
fn seam_pointer_gesture_tracks_press_origin_then_releases_or_cancels() {
    fn frame(
        editor: &mut BoxEditor,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 900.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| editor.joints_review(ui));
            },
        )
    }
    fn button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }
    for escape in [false, true] {
        let ctx = egui::Context::default();
        let mut editor = BoxEditor::new("pointer-seam".into(), 1);
        editor.definition.width = 500.;
        editor.definition.depth = 310.;
        editor.definition.compartments = false;
        editor.definition.split = Some(SplitPolicy {
            usable_width: 400.,
            usable_height: 400.,
            rotate: true,
            method: SeamMethod::Dovetail,
            pitch: 16.,
            depth: 2.,
            backing_width: None,
            panel_overrides: Default::default(),
            panel_methods: Default::default(),
        });
        editor.split_review = Some(
            sparkline_box_design::review_splits(&editor.request(), &CancellationToken::new())
                .unwrap(),
        );
        let output = frame(&mut editor, &ctx, vec![]);
        let line = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::LineSegment { points, stroke } if stroke.width == 2.5 => Some(*points),
                _ => None,
            })
            .expect("selected seam painted");
        let start = line[0].lerp(line[1], 0.3);
        let end = start + Vec2::new(25., 0.);
        let accepted = editor.seam_position;
        frame(&mut editor, &ctx, vec![egui::Event::PointerMoved(start)]);
        frame(&mut editor, &ctx, vec![button(start, true)]);
        frame(&mut editor, &ctx, vec![egui::Event::PointerMoved(end)]);
        assert!(
            editor.seam_drag.is_some(),
            "drag must start from the pressed seam"
        );
        assert_ne!(editor.seam_position, accepted);
        if escape {
            frame(
                &mut editor,
                &ctx,
                vec![egui::Event::Key {
                    key: egui::Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            );
            assert!(editor.seam_drag.is_none());
            assert_eq!(editor.seam_position, accepted);
        }
        frame(&mut editor, &ctx, vec![button(end, false)]);
        if escape {
            assert!(
                editor.job.is_none(),
                "cancelled drag must not launch generation"
            );
        } else {
            assert!(editor.seam_candidate.is_some());
            assert!(
                editor.job.is_some(),
                "released drag must use the validated worker"
            );
            editor.cancel();
        }
    }
}

#[test]
fn coalesced_seam_pointer_gesture_still_submits_the_validated_move() {
    fn frame(
        editor: &mut BoxEditor,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1500., 900.))),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| editor.joints_review(ui));
            },
        )
    }
    fn button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }
    for scenario in ["move", "noop", "secondary", "gone"] {
        let ctx = egui::Context::default();
        let mut editor = BoxEditor::new("pointer-seam".into(), 1);
        editor.definition.width = 500.;
        editor.definition.depth = 310.;
        editor.definition.compartments = false;
        editor.definition.split = Some(SplitPolicy {
            usable_width: 400.,
            usable_height: 400.,
            rotate: true,
            method: SeamMethod::Dovetail,
            pitch: 16.,
            depth: 2.,
            backing_width: None,
            panel_overrides: Default::default(),
            panel_methods: Default::default(),
        });
        editor.split_review = Some(
            sparkline_box_design::review_splits(&editor.request(), &CancellationToken::new())
                .unwrap(),
        );
        let output = frame(&mut editor, &ctx, vec![]);
        let line = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::LineSegment { points, stroke } if stroke.width == 2.5 => Some(*points),
                _ => None,
            })
            .expect("selected seam painted");
        let start = line[0].lerp(line[1], 0.3) + Vec2::new(3., 0.);
        let end = start + Vec2::new(25., 0.);
        let accepted = editor.seam_position;
        let mut events = vec![egui::Event::PointerMoved(start), button(start, true)];
        if scenario != "noop" {
            events.push(egui::Event::PointerMoved(end));
        }
        if scenario == "gone" {
            events.push(egui::Event::PointerGone);
        } else {
            events.push(button(if scenario == "noop" { start } else { end }, false));
        }
        if scenario == "secondary" {
            for event in &mut events {
                if let egui::Event::PointerButton { button, .. } = event {
                    *button = egui::PointerButton::Secondary;
                }
            }
        }
        frame(&mut editor, &ctx, events);
        if scenario == "move" {
            assert_ne!(editor.seam_position, accepted);
            assert!(editor.seam_candidate.is_some());
            assert!(editor.job.is_some());
            editor.cancel();
        } else {
            assert_eq!(editor.seam_position, accepted);
            assert!(editor.job.is_none());
            assert!(editor.seam_drag.is_none());
        }
    }
}

#[test]
#[ignore = "Explicit local release measurement; no GPU or physical machine"]
fn report_real_box_projection_costs() {
    let cancel = CancellationToken::new();
    let mut measurements = Vec::new();
    for inset in [false, true] {
        let mut editor = BoxEditor::new("projection210".into(), 1);
        if inset {
            editor.definition.lid_style = LidStyle::Inset;
            editor.definition.divider_height = 57.;
            editor.definition.inset_openings = vec![
                InsetOpening::Center,
                InsetOpening::Top,
                InsetOpening::Bottom,
                InsetOpening::Left,
                InsetOpening::Right,
            ];
        }
        let request = editor.request();
        let definition_before = serde_json::to_value(&request.definition).unwrap();
        let publication = BoxHostAdapter::default()
            .prepare(&request, &cancel)
            .unwrap();
        let prepared = box_host::prepare_box_geometry(publication, &cancel).unwrap();
        let parts = review_parts(&prepared, editor.definition.thickness).unwrap();
        let mut result = super::super::box_assembly::profile_review_projection(parts);
        result["fixture"] = serde_json::json!(if inset {
            "inset-five-openings"
        } else {
            "default-flat-lid"
        });
        assert_eq!(
            serde_json::to_value(&request.definition).unwrap(),
            definition_before
        );
        measurements.push(result);
    }
    println!(
        "BOX_PROJECTION_210={}",
        serde_json::to_string(&measurements).unwrap()
    );
}

#[test]
fn edge_slots_reach_real_pieces_material_and_assembly_inputs_717() {
    let cancel = CancellationToken::new();
    let mut editor = BoxEditor::new("edge717".into(), 1);
    editor.definition.lid_style = LidStyle::Inset;
    editor.definition.divider_height = 57.0;
    editor.definition.inset_slot_placement = SlotPlacement::Edge;
    editor.definition.inset_openings = vec![
        InsetOpening::Center,
        InsetOpening::Top,
        InsetOpening::Bottom,
        InsetOpening::Left,
        InsetOpening::Right,
    ];
    let publication = BoxHostAdapter::default()
        .prepare(&editor.request(), &cancel)
        .unwrap();
    let prepared = box_host::prepare_box_geometry(publication, &cancel).unwrap();
    let parts = review_parts(&prepared, editor.definition.thickness).unwrap();
    let lid = parts
        .iter()
        .find(|part| part.role == sparkline_box_design::PanelRole::LidTop)
        .unwrap();
    assert!(lid.material_mesh.triangles().count() > 0);
}

#[test]
fn retained_lid_handle_and_inset_variants_reach_real_material_and_assembly_inputs() {
    let ctx = egui::Context::default();
    let cancel = CancellationToken::new();
    let mut checks = 0usize;
    for style in [
        LidStyle::None,
        LidStyle::Flat,
        LidStyle::OverTheTop,
        LidStyle::OnTop,
        LidStyle::FlatBrim,
        LidStyle::FlatFang,
        LidStyle::Inset,
    ] {
        let handles: &[LidHandle] = if matches!(style, LidStyle::None | LidStyle::Inset) {
            &[LidHandle::None]
        } else {
            &[
                LidHandle::None,
                LidHandle::LongRounded,
                LidHandle::LongTrapezoid,
                LidHandle::LongDoubleRounded,
                LidHandle::Knob,
            ]
        };
        for &handle in handles {
            let mut editor = BoxEditor::new("variants205".into(), 1);
            editor.definition.lid_style = style;
            editor.definition.lid_handle = handle;
            if style == LidStyle::Inset {
                editor.definition.divider_height = 57.0;
                editor.definition.inset_openings = vec![
                    InsetOpening::Center,
                    InsetOpening::Top,
                    InsetOpening::Bottom,
                    InsetOpening::Left,
                    InsetOpening::Right,
                ];
            }
            let publication = BoxHostAdapter::default()
                .prepare(&editor.request(), &cancel)
                .unwrap_or_else(|e| panic!("{style:?}/{handle:?}: {e}"));
            let prepared = box_host::prepare_box_geometry(publication, &cancel)
                .unwrap_or_else(|e| panic!("{style:?}/{handle:?}: {e}"));
            let parts = review_parts(&prepared, editor.definition.thickness).unwrap();
            assert!(!parts.is_empty());
            for part in &parts {
                assert!(part.frame.is_some());
                assert!(part.material_mesh.triangles().count() > 0, "{}", part.id);
            }
            let has_lid = parts
                .iter()
                .any(|p| p.role == sparkline_box_design::PanelRole::LidTop);
            assert_eq!(has_lid, style != LidStyle::None);
            let sheets = crate::box_reference_sheet::prepare(
                &prepared,
                &editor.definition,
                &reference_sheet_text(&ctx),
                &cancel,
            )
            .unwrap_or_else(|e| panic!("sheet {style:?}/{handle:?}: {e}"));
            assert!(!sheets.is_empty());
            checks += 1;
        }
    }
    assert_eq!(checks, 27);
}

#[test]
fn manual_seam_worker_method_is_signed_and_cancel_preserves_the_draft() {
    use super::{SeamEdit, SeamRequest};
    use sparkline_box_design::{CancellationToken, SeamMethod, SplitPolicy};
    let editor = BoxEditor::new("seam-host".into(), 7);
    let mut request = editor.request();
    let cancel = CancellationToken::new();
    let panel = sparkline_box_design::generate(&request, &cancel)
        .unwrap()
        .panels
        .remove(0);
    request.definition.split = Some(SplitPolicy {
        usable_width: 400.0,
        usable_height: 400.0,
        rotate: true,
        method: SeamMethod::Finger,
        pitch: 12.0,
        depth: 1.5,
        backing_width: Some(18.0),
        panel_overrides: Default::default(),
        panel_methods: Default::default(),
    });
    let original = request.clone();
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(SeamRequest {
        panel: panel.clone(),
        edit: SeamEdit::Method(Some(SeamMethod::Backing))
    }
    .apply(&mut request, &cancelled)
    .is_err());
    assert_eq!(request.definition, original.definition);
    SeamRequest {
        panel: panel.clone(),
        edit: SeamEdit::Method(Some(SeamMethod::Backing)),
    }
    .apply(&mut request, &cancel)
    .unwrap();
    let setting = &request.definition.split.as_ref().unwrap().panel_methods[&panel.id];
    assert_eq!(setting.method, SeamMethod::Backing);
    assert_eq!(
        setting.source_signature,
        sparkline_box_design::panel_source_signature(&panel, request.definition.thickness).unwrap()
    );
    SeamRequest {
        panel,
        edit: SeamEdit::Method(None),
    }
    .apply(&mut request, &cancel)
    .unwrap();
    assert_eq!(request.definition, original.definition);
}

#[test]
fn rejected_manual_seam_never_changes_the_previous_plan() {
    use super::{SeamEdit, SeamRequest};
    use sparkline_box_design::{CancellationToken, SeamMethod, SplitPolicy};
    let editor = BoxEditor::new("seam-refusal".into(), 7);
    let mut request = editor.request();
    let cancel = CancellationToken::new();
    let panel = sparkline_box_design::generate(&request, &cancel)
        .unwrap()
        .panels
        .remove(0);
    request.definition.split = Some(SplitPolicy {
        usable_width: 400.0,
        usable_height: 400.0,
        rotate: true,
        method: SeamMethod::Finger,
        pitch: 12.0,
        depth: 1.5,
        backing_width: Some(18.0),
        panel_overrides: Default::default(),
        panel_methods: Default::default(),
    });
    let before = request.definition.clone();
    let result = SeamRequest {
        panel,
        edit: SeamEdit::Move {
            seam: "missing-seam".into(),
            position: f64::NAN,
        },
    }
    .apply(&mut request, &cancel);
    assert!(result.is_err());
    assert_eq!(request.definition, before);
}

#[test]
fn failed_generation_keeps_the_current_split_review_without_a_publishable_result() {
    let mut editor = BoxEditor::new("seam-review".into(), 7);
    editor.generation = 9;
    editor.seam_position = 3.0;
    let (tx, rx) = std::sync::mpsc::channel();
    editor.job = Some(super::GenerationJob {
        generation: 9,
        cancel: sparkline_box_design::CancellationToken::new(),
        rx,
    });
    tx.send((
        9,
        std::time::Duration::from_secs(4),
        super::BoxGenerationResult {
            split_policy: None,
            split_paths: Default::default(),
            split_review: Ok(sparkline_box_design::SplitReview { panels: vec![] }),
            geometry: Err("Rejected seam crosses an opening".into()),
        },
    ))
    .unwrap();
    editor.poll(&eframe::egui::Context::default());
    assert!(editor.split_review.is_some());
    assert_eq!(editor.seam_position, 3.0);
    assert!(editor.proposal.is_none());
    assert_eq!(
        editor.error.as_deref(),
        Some("Rejected seam crosses an opening")
    );
    assert!(editor.job.is_none());
    assert_eq!(
        editor.last_calculation,
        Some(std::time::Duration::from_secs(4))
    );
    assert!(editor.preview_due.is_none());
    editor.mark_changed();
    assert!(editor.preview_due.is_none());
}

#[test]
fn stale_seam_worker_result_cannot_replace_the_current_review_or_settings() {
    let mut editor = BoxEditor::new("seam-stale".into(), 7);
    editor.generation = 10;
    let before = editor.definition.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    editor.job = Some(super::GenerationJob {
        generation: 9,
        cancel: sparkline_box_design::CancellationToken::new(),
        rx,
    });
    tx.send((
        9,
        std::time::Duration::ZERO,
        super::BoxGenerationResult {
            split_policy: None,
            split_paths: Default::default(),
            split_review: Ok(sparkline_box_design::SplitReview { panels: vec![] }),
            geometry: Err("Old failure".into()),
        },
    ))
    .unwrap();
    editor.poll(&eframe::egui::Context::default());
    assert_eq!(editor.definition, before);
    assert!(editor.split_review.is_none());
    assert!(editor.proposal.is_none());
    assert!(editor.error.is_none());
}

#[test]
fn centering_adoption_replaces_the_previous_numeric_seam_position() {
    use sparkline_box_design::{CancellationToken, SeamMethod, SplitPolicy};
    let mut editor = BoxEditor::new("seam-center-sync".into(), 7);
    editor.definition.width = 500.0;
    editor.definition.depth = 310.0;
    editor.definition.thickness = 4.0;
    editor.definition.compartments = false;
    editor.definition.split = Some(SplitPolicy {
        usable_width: 400.0,
        usable_height: 400.0,
        rotate: true,
        method: SeamMethod::Dovetail,
        pitch: 16.0,
        depth: 2.0,
        backing_width: None,
        panel_overrides: Default::default(),
        panel_methods: Default::default(),
    });
    let mut request = editor.request();
    let cancel = CancellationToken::new();
    let review = sparkline_box_design::review_splits(&request, &cancel).unwrap();
    let floor = review
        .panels
        .iter()
        .find(|panel| panel.panel_id == "floor")
        .unwrap();
    let seam = &floor.seams[0];
    let policy = request.definition.split.as_mut().unwrap();
    let moved =
        sparkline_box_design::move_seam(&floor.source_panel, policy, 4.0, &seam.id, 270.0, &cancel)
            .unwrap();
    policy.panel_overrides.insert("floor".into(), moved);
    let centered =
        sparkline_box_design::center_seam(&floor.source_panel, policy, 4.0, &seam.id, &cancel)
            .unwrap();
    policy.panel_overrides.insert("floor".into(), centered);
    editor.selected_split_parent = Some("floor".into());
    editor.selected_split_seam = Some(seam.id.clone());
    editor.seam_position = 270.0;
    editor.split_review = Some(sparkline_box_design::review_splits(&request, &cancel).unwrap());
    editor.sync_selected_seam_position();
    assert_eq!(editor.seam_position, 254.0);
}

#[test]
fn typed_box_notices_are_bilingual_and_precision_stays_in_details() {
    let ctx = eframe::egui::Context::default();
    let notices = [
        crate::box_host::BoxPublicationNotice::CutTopologyNormalized {
            max_error_mm: 0.000101234567,
        },
        crate::box_host::BoxPublicationNotice::AssemblyReferencesRelocated { count: 3 },
    ];
    for locale in [
        crate::app::localization::UiLocale::English,
        crate::app::localization::UiLocale::Italian,
    ] {
        crate::app::localization::set_locale(&ctx, locale);
        let message = super::box_publication_notice_text(&ctx, &notices);
        assert!(!message.contains("[missing:"));
        assert!(!message.contains("0.000101"));
        assert!(message.contains('3'));
        assert!(super::box_publication_details(&notices).contains("0.000101234567"));
        let text = super::reference_sheet_text(&ctx);
        assert!(!text.title.contains("[missing:"));
    }
}

#[test]
fn dense_grid_has_a_bounded_display_budget() {
    let step = bounded_grid_step(0.5, 1000.0, 150);
    assert!(1000.0 / step <= 150.0);
    assert_eq!(bounded_grid_step(5.0, 400.0, 150), 5.0);
    assert_eq!(bounded_grid_step(0.01, 50.0, 150), 0.5);
    assert!((bounded_grid_step(0.3, 50.0, 150) - 0.6).abs() < 1e-12);
}

#[test]
fn divider_snap_is_optional_and_uses_the_editor_step() {
    assert_eq!(snap_clear_dimension(18.2, true, 5.0), 20.0);
    assert_eq!(snap_clear_dimension(18.2, false, 5.0), 18.2);
    assert_eq!(snap_clear_dimension(18.2, true, 0.0), 18.2);
    assert!((snap_clear_dimension(18.2345, true, 0.1) - 18.2).abs() < 1e-9);
    assert!((snap_clear_dimension(18.2345, true, 0.01) - 18.23).abs() < 1e-9);
}

#[test]
fn compartment_edit_undo_and_redo_restore_the_exact_draft() {
    let mut editor = BoxEditor::new("partition-test".into(), 7);
    let before = editor.partition.layout.clone();
    // No wall is selected in the initial draft, so the dimension field is
    // derived as zero rather than preserving an unrelated transient value.
    editor.partition.clear_dimension = 17.25;

    editor
        .add_partition_divider(sparkline_box_design::Axis::X)
        .unwrap();
    let after = editor.partition.layout.clone();
    let after_clear = editor.partition.clear_dimension;
    assert_ne!(after, before);

    editor.undo_partition();
    assert_eq!(editor.partition.layout, before);
    assert_eq!(editor.partition.clear_dimension, 0.0);
    assert_eq!(editor.definition.wall_layout.as_ref(), Some(&before));

    editor.redo_partition();
    assert_eq!(editor.partition.layout, after);
    assert_eq!(editor.partition.clear_dimension, after_clear);
    assert_eq!(editor.definition.wall_layout.as_ref(), Some(&after));
}

#[test]
fn numeric_wall_edit_undo_restores_geometry_and_displayed_dimension() {
    let mut editor = BoxEditor::new("partition-numeric-undo".into(), 7);
    let canonical = editor.canonical_definition();
    let evaluated = sparkline_box_design::partition::evaluate(
        &editor.partition.layout,
        canonical.width,
        canonical.depth,
        canonical.thickness,
    )
    .unwrap();
    let wall = evaluated.walls[0].id;
    editor.select_partition_wall(&evaluated, wall);
    let original_clear = editor.partition.clear_dimension;
    let requested = (original_clear - 13.0).max(10.0);

    // Matches the UI sequence: editing the field happens before Apply.
    editor.partition.clear_dimension = requested;
    let moved = editor.move_partition_divider(requested).unwrap();
    editor.commit_partition(moved);
    assert!((editor.partition.clear_dimension - requested).abs() < 1e-9);

    editor.undo_partition();
    assert!((editor.partition.clear_dimension - original_clear).abs() < 1e-9);
    let restored = sparkline_box_design::partition::evaluate(
        &editor.partition.layout,
        canonical.width,
        canonical.depth,
        canonical.thickness,
    )
    .unwrap();
    let restored_wall = restored
        .walls
        .iter()
        .find(|candidate| candidate.id == wall)
        .unwrap();
    assert!((restored_wall.clear_before(canonical.thickness) - original_clear).abs() < 1e-9);
}

#[test]
fn disabled_compartments_preserve_unequal_layout_and_revalidate_changed_dimensions() {
    let mut editor = BoxEditor::new("disabled-partition220".into(), 1);
    let canonical = editor.canonical_definition();
    let evaluated = partition::evaluate(
        &editor.partition.layout,
        canonical.width,
        canonical.depth,
        canonical.thickness,
    )
    .unwrap();
    let wall = evaluated
        .walls
        .iter()
        .find(|wall| wall.axis == Axis::X)
        .unwrap()
        .id;
    editor.select_partition_wall(&evaluated, wall);
    let changed = editor.move_partition_divider(40.).unwrap();
    editor.commit_partition(changed);
    let retained = editor.partition.snapshot();
    let history = editor.partition.history.clone();
    editor.definition.compartments = false;
    editor.mark_changed();
    editor.definition.width = 5.;
    editor.definition.depth = 7.;
    editor.mark_changed();
    assert!(
        editor.partition.preview_error.is_none(),
        "disabled layout cannot block plain-box editing"
    );
    assert_eq!(editor.partition.layout, retained.layout);
    assert_eq!(editor.partition.links, retained.links);
    editor.definition.compartments = true;
    editor.mark_changed();
    assert!(
        editor.partition.preview_error.is_some(),
        "re-enabling must validate against current dimensions"
    );
    assert!(editor.proposal.is_none());
    assert!(editor.dirty);
    assert_eq!(
        editor.partition.layout, retained.layout,
        "invalid dimensions cannot reset custom compartments"
    );
    editor.definition.width = 220.;
    editor.definition.depth = 140.;
    editor.mark_changed();
    assert!(
        editor.partition.preview_error.is_none(),
        "valid dimensions clear stale diagnostics"
    );
    assert_eq!(editor.partition.layout, retained.layout);
    assert_eq!(editor.partition.links, retained.links);
    assert_eq!(editor.partition.history.len(), history.len());
    let evaluated = partition::evaluate(&retained.layout, 220., 140., canonical.thickness).unwrap();
    let actual = evaluated
        .walls
        .iter()
        .find(|candidate| candidate.id == wall)
        .unwrap()
        .clear_before(canonical.thickness);
    assert_eq!(editor.partition.clear_dimension, actual);
    assert_ne!(actual, retained.clear_dimension);
}

#[test]
fn preset_load_changes_only_the_editor_draft() {
    let document = crate::document::Document::default();
    let original = document.clone();
    let mut editor = BoxEditor::new("preset-test".into(), 7);
    let mut loaded = editor.definition.clone();
    loaded.width = 222.125;
    loaded.depth = 111.875;

    editor.apply_preset_definition(loaded.clone());

    assert_eq!(document, original);
    assert_eq!(editor.definition, loaded);
    assert_eq!(editor.dimension_basis, DimensionBasis::Internal);
    assert!(editor.dirty);
    assert!(editor.proposal.is_none());
}

#[test]
fn external_display_dimensions_are_saved_as_canonical_internal_values() {
    let mut editor = BoxEditor::new("preset-test".into(), 7);
    editor.dimension_basis = DimensionBasis::ExternalBody;
    editor.definition.width += 2.0 * editor.definition.thickness;
    editor.definition.depth += 2.0 * editor.definition.thickness;
    editor.definition.height += editor.definition.thickness;

    let canonical = editor.canonical_definition();

    assert_eq!(canonical.width, 180.0);
    assert_eq!(canonical.depth, 120.0);
    assert_eq!(canonical.height, 60.0);
}
