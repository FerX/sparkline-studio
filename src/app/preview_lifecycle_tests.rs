//! Interleaving regressions for complete Preview publication.
use super::*;

#[test]
fn cutout_preparation_feedback_is_bilingual_and_preserves_technical_details() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let before = app.doc.clone();
    for (error, english, italian, guidance_key) in [
        (
            crate::path_optimization::CUTOUT_CONTOUR_CONTACT,
            "Cut contours touch or cross",
            "I contorni di taglio si toccano o si incrociano",
            "preview_ui.cutout_contact_guidance",
        ),
        (
            crate::path_optimization::CUTOUT_RELEASE_ORDER,
            "A cut-out would release before an inner cut",
            "Un ritaglio verrebbe liberato prima di un taglio interno",
            "preview_ui.cutout_order_guidance",
        ),
    ] {
        app.daily.error = Some(error.into());
        for (locale, expected) in [
            (localization::UiLocale::English, english),
            (localization::UiLocale::Italian, italian),
        ] {
            localization::set_locale(&ctx, locale);
            let (status, failed) = app.bottom_machine_feedback(&ctx).unwrap();
            assert!(failed);
            assert_eq!(status.summary, expected);
            assert_eq!(status.detail.as_deref(), Some(error));
            let guidance = localization::text(&ctx, guidance_key);
            assert_ne!(guidance, guidance_key);
            assert_eq!(status.guidance.as_deref(), Some(guidance.as_str()));
        }
    }
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn raster_page_boundary_has_bilingual_recovery_without_relaxing_or_mutating_the_plan() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let edge = 200.0 * 25.4 / 72.0;
    app.doc.set_page_size([edge, edge]).unwrap();
    let layer = app
        .doc
        .add_layer(
            "PDF image",
            [0, 0, 0],
            crate::document::LayerMode::Image,
            1000.,
            20.,
        )
        .unwrap();
    app.doc.layers[1]
        .update_primary_stage(|stage| {
            stage.sample_interval_mm = 1.;
            stage.fill.overscan_mm = 0.;
        })
        .unwrap();
    let pixels = Arc::new(vec![
        0, 0, 0, 255, 64, 64, 64, 255, 128, 128, 128, 255, 0, 0, 0, 255,
    ]);
    let id = app.doc.add(
        "Full-page PDF image",
        Geometry::Image {
            width: 2,
            height: 2,
            rgba: pixels.clone(),
        },
        [0., 0.],
        [edge, edge],
    );
    app.doc.assign_layer(&[id], layer).unwrap();
    let before = app.doc.clone();
    let error =
        crate::processing::prepare(&app.doc, &AtomicBool::new(false), |_, _| {}).unwrap_err();
    assert_eq!(error, "Raster exceeds the available workspace");
    assert_eq!(app.doc, before);
    app.daily.error = Some(error.clone());
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        localization::set_locale(&ctx, locale);
        let (status, failed) = app.bottom_machine_feedback(&ctx).unwrap();
        assert!(failed);
        assert_eq!(
            status.summary,
            localization::text(&ctx, "preview_ui.raster_workspace")
        );
        assert_eq!(status.detail.as_deref(), Some(error.as_str()));
        assert_eq!(
            status.guidance,
            Some(localization::text(
                &ctx,
                "preview_ui.raster_workspace_guidance"
            ))
        );
        assert!(
            localization::preparation_boundary_feedback(&ctx, "Invalid Image plan parameters")
                .is_none()
        );
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    app.doc.set_page_size([100., 100.]).unwrap();
    app.doc
        .objects
        .iter_mut()
        .find(|object| object.id == id)
        .unwrap()
        .origin = [14.72, 14.72];
    let explicitly_placed = app.doc.clone();
    let plan = crate::processing::prepare(&app.doc, &AtomicBool::new(false), |_, _| {}).unwrap();
    assert!(!plan.export(&AtomicBool::new(false)).unwrap().is_empty());
    assert!(plan.count > 0);
    assert_eq!(app.doc, explicitly_placed);
    let object = app
        .doc
        .objects
        .iter()
        .find(|object| object.id == id)
        .unwrap();
    assert_eq!(object.size, [edge, edge]);
    let Geometry::Image { rgba, .. } = &object.geometry else {
        panic!("image remains editable")
    };
    assert_eq!(rgba.as_slice(), pixels.as_slice());
}

#[test]
fn vector_page_rejections_name_the_object_or_path_and_expire_on_edit() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        localization::set_locale(&ctx, locale);
        for (detail, expected) in [
            (
                format!("Panel A{}", crate::processing::OUTSIDE_PAGE_SUFFIX),
                "Panel A".to_owned(),
            ),
            (
                crate::processing::PAGE_MOTION_ERROR.into(),
                localization::text(&ctx, "preview_ui.page_motion"),
            ),
        ] {
            app.publish_preview_preparation_error(&ctx, detail.clone());
            assert!(app.notice.contains(&expected));
            assert_ne!(app.notice, detail);
            assert!(localization::preparation_boundary_feedback(&ctx, &detail).is_some());
            app.changed();
            assert!(app.notice.is_empty());
            assert_eq!(app.daily_error_detail(), None);
        }
    }
}

#[test]
fn raster_rejection_expires_on_history_and_project_changes() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        localization::set_locale(&ctx, locale);
        let before = app.doc.clone();
        app.doc.add(
            "Imported artwork",
            Geometry::Rectangle,
            [2., 2.],
            [10., 10.],
        );
        assert!(app.commit_change(before.clone()));
        let edited = app.doc.clone();
        let detail = localization::RASTER_WORKSPACE_ERROR;
        let summary = localization::text(&ctx, "preview_ui.raster_workspace");

        app.publish_preview_preparation_error(&ctx, detail.into());
        assert_eq!(app.notice, summary);
        assert_eq!(app.daily_error_detail(), Some(detail));
        app.undo_action();
        assert_eq!(app.doc, before);
        assert!(app.notice.is_empty());
        assert_eq!(app.daily_error_detail(), None);

        app.publish_preview_preparation_error(&ctx, detail.into());
        let newer_notice = "Newer message from another action";
        app.notice = newer_notice.into();
        app.redo_action();
        assert_eq!(app.doc, edited);
        assert_eq!(app.notice, newer_notice);
        assert_eq!(app.daily_error_detail(), None);

        app.publish_preview_preparation_error(&ctx, detail.into());
        let (status, failed) = app.bottom_machine_feedback(&ctx).unwrap();
        assert!(failed && status.guidance.is_some());
        assert_eq!(status.summary, summary);
        app.adopt_project(before, None);
        assert_eq!(app.notice, app.notice_text("project.ready"));
        assert_eq!(app.daily_error_detail(), None);
        assert!(app.history.undo.is_empty());
    }
}

#[test]
fn unassigned_import_guidance_preserves_document_and_uses_palette_transaction() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let id = app
        .doc
        .add("Imported", Geometry::Rectangle, [10., 10.], [20., 20.]);
    app.doc.unassign_processing(&[id]).unwrap();
    let before = app.doc.clone();
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        localization::set_locale(&ctx, locale);
        app.start_preview(&ctx);
        assert!(app.job.is_none());
        assert!(!app.preview_open);
        assert_eq!(
            app.notice,
            localization::text(&ctx, "preview_ui.assignment_required")
        );
        let (status, failed) = app.bottom_machine_feedback(&ctx).unwrap();
        assert!(failed);
        assert_eq!(status.summary, app.notice);
        assert_eq!(
            status.guidance,
            Some(localization::text(&ctx, "preview_ui.assignment_guidance"))
        );
        app.select_unassigned_preparation(&ctx);
        assert_eq!(app.selected_ids(), vec![id]);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }
    app.activate_palette_entry(Some(crate::palette::PaletteKey::Gray), None);
    assert!(app.doc.objects[0].processing_assigned);
    assert!(app.daily.error.is_none());
    assert_eq!(app.history.undo.len(), 1);
    assert!(preview::calculate(app.doc.clone(), Arc::new(AtomicBool::new(false))).is_ok());
    let assigned = app.doc.clone();
    app.undo_action();
    assert_eq!(app.doc, before);
    app.start_preview(&ctx);
    assert!(app.daily.error.is_some());
    app.redo_action();
    assert_eq!(app.doc, assigned);
    assert!(
        app.daily.error.is_none(),
        "Redo must clear the resolved assignment error"
    );
    assert_eq!(app.notice, app.notice_text("preview_ui.assignment_cleared"));
    app.start_preview(&ctx);
    assert!(
        app.job.is_some(),
        "explicit assignment admits the real Preview worker"
    );
    app.cancel_preview_preparation();
}

#[test]
fn assignment_selection_respects_processing_scope_and_exclusions() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let mut ids = Vec::new();
    for name in [
        "First",
        "Second",
        "Hidden",
        "Reference",
        "No-go",
        "Other page",
    ] {
        ids.push(
            app.doc
                .add(name, Geometry::Rectangle, [10., 10.], [20., 20.]),
        );
    }
    app.doc.unassign_processing(&ids).unwrap();
    app.doc.objects[2].visible = false;
    app.doc.objects[3].processing_policy = crate::document::ArtworkProcessingPolicy::ReferenceOnly;
    app.doc.objects[4].nesting_role = crate::document::ArtworkNestingRole::NoGo;
    let page = app
        .doc
        .add_page(app.doc.active_job, "Other", [300., 200.], [500., 0.])
        .unwrap();
    app.doc.objects[5].location = crate::document::ArtworkLocation::Page(page);
    assert_eq!(
        app.unassigned_preparation_ids(),
        BTreeSet::from([ids[0], ids[1]])
    );
    app.select_single(Some(ids[1]));
    app.daily.options.selected_only = true;
    assert_eq!(app.unassigned_preparation_ids(), BTreeSet::from([ids[1]]));
    app.select_unassigned_preparation(&ctx);
    assert_eq!(app.selected_ids(), vec![ids[1]]);
    app.doc
        .assign_layer(&[ids[1]], app.doc.active_layer_id())
        .unwrap();
    assert!(app.unassigned_preparation_ids().is_empty());
    app.start_preview(&ctx);
    assert!(
        app.job.is_some(),
        "unselected unassigned artwork must not block selection-only Preview"
    );
    app.cancel_preview_preparation();
}

fn prepared_studio() -> (Studio, egui::Context, preview::ResultData) {
    let ctx = egui::Context::default();
    let app = Studio::initialize(&ctx, true, None);
    let result = preview::calculate(app.doc.clone(), Arc::new(AtomicBool::new(false)))
        .expect("small complete fixture plan");
    (app, ctx, result)
}

fn active_progress() -> Arc<Mutex<Option<preview::ProgressSnapshot>>> {
    Arc::new(Mutex::new(Some(
        preview::ProgressSnapshot::determinate(preview::ProgressPhase::PreparingArtwork, 1, 2)
            .unwrap(),
    )))
}

#[test]
fn publication_adopts_the_original_plan_without_display_uploads() {
    let (mut app, ctx, result) = prepared_studio();
    let plan = Arc::clone(&result.plan);
    let display = Arc::clone(&result.display.power);
    let original = app.doc.clone();
    let _ = ctx.run(egui::RawInput::default(), |_| {});
    let (sender, receiver) = mpsc::channel();
    sender.send(Ok(result)).unwrap();
    app.job = Some(Job {
        observation: Arc::new(preview_observation::Observation::default()),
        rx: receiver,
        progress: active_progress(),
        cancel: Arc::new(AtomicBool::new(false)),
        revision: app.revision,
    });
    let frame = ctx.run(egui::RawInput::default(), |ctx| app.poll(ctx));
    assert!(
        frame.textures_delta.set.is_empty(),
        "publication must not upload unused textures"
    );
    let adopted = app.preview.as_ref().unwrap();
    assert!(Arc::ptr_eq(&adopted.plan, &plan));
    assert!(Arc::ptr_eq(&adopted.display.power, &display));
    assert_eq!(app.doc, original);
    assert!(app.preview_progress.is_none());
}

#[test]
fn cancelled_completed_preview_cannot_publish_or_open_a_window() {
    let (mut app, ctx, result) = prepared_studio();
    let (sender, receiver) = mpsc::channel();
    sender.send(Ok(result)).unwrap();
    app.job = Some(Job {
        observation: Arc::new(preview_observation::Observation::default()),
        rx: receiver,
        progress: active_progress(),
        cancel: Arc::new(AtomicBool::new(true)),
        revision: app.revision,
    });
    let before = app.doc.clone();
    app.poll(&ctx);
    assert!(app.job.is_none());
    assert!(
        app.preview.is_none(),
        "cancelled completed result must not publish"
    );
    assert!(!app.preview_open, "cancelled request must not open Preview");
    assert_eq!(app.preview_revision, None);
    assert!(!app.preview_focus_requested);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    assert!(app.preview_progress.is_none());
}

#[test]
fn stale_completed_preview_is_rejected_and_a_fresh_request_can_publish() {
    let (mut app, ctx, result) = prepared_studio();
    let (sender, receiver) = mpsc::channel();
    sender.send(Ok(result)).unwrap();
    app.job = Some(Job {
        observation: Arc::new(preview_observation::Observation::default()),
        rx: receiver,
        progress: active_progress(),
        cancel: Arc::new(AtomicBool::new(false)),
        revision: app.revision,
    });
    app.revision += 1;
    app.poll(&ctx);
    assert!(app.preview.is_none());
    assert!(!app.preview_open);
    assert!(app.preview_progress.is_none());
    let result = preview::calculate(app.doc.clone(), Arc::new(AtomicBool::new(false))).unwrap();
    let id = result.plan.id.clone();
    let (sender, receiver) = mpsc::channel();
    sender.send(Ok(result)).unwrap();
    app.job = Some(Job {
        observation: Arc::new(preview_observation::Observation::default()),
        rx: receiver,
        progress: active_progress(),
        cancel: Arc::new(AtomicBool::new(false)),
        revision: app.revision,
    });
    app.poll(&ctx);
    assert_eq!(app.preview.as_ref().unwrap().plan.id, id);
    assert_eq!(app.preview_revision, Some(app.revision));
    assert!(app.preview_focus_requested);
    assert!(app.preview_open);
}

#[test]
fn cancelled_error_is_terminal_and_cannot_replace_a_retained_plan() {
    let (mut app, ctx, retained) = prepared_studio();
    let id = retained.plan.id.clone();
    app.preview = Some(retained);
    app.preview_open = false;
    let (sender, receiver) = mpsc::channel();
    sender
        .send(Err("late failure from cancelled work".into()))
        .unwrap();
    app.job = Some(Job {
        observation: Arc::new(preview_observation::Observation::default()),
        rx: receiver,
        progress: active_progress(),
        cancel: Arc::new(AtomicBool::new(true)),
        revision: app.revision,
    });
    app.poll(&ctx);
    assert!(app.job.is_none());
    assert_eq!(app.preview.as_ref().unwrap().plan.id, id);
    assert!(!app.preview_open);
    assert_ne!(app.notice, "late failure from cancelled work");
    for _ in 0..5 {
        app.poll(&ctx);
    }
    assert!(app.job.is_none());
}

#[test]
fn current_preview_reopens_without_worker_or_plan_buffer_replacement() {
    let (mut app, ctx, result) = prepared_studio();
    let plan = Arc::clone(&result.plan);
    let pixels = Arc::clone(&result.display.power);
    let (sender, receiver) = mpsc::channel();
    sender.send(Ok(result)).unwrap();
    app.job = Some(Job {
        observation: Arc::new(preview_observation::Observation::default()),
        rx: receiver,
        progress: active_progress(),
        cancel: Arc::new(AtomicBool::new(false)),
        revision: app.revision,
    });
    app.poll(&ctx);
    assert_eq!(app.preview_revision, Some(app.revision));
    app.preview_open = false;
    app.preview_focus_requested = false;
    app.preview_time = 2.75;
    app.preview_speed = 10.;
    let before = app.doc.clone();
    app.start_preview(&ctx);
    assert!(app.job.is_none(), "current reopen must not create a worker");
    assert!(app.preview_progress.is_none());
    assert!(app.preview_open);
    assert!(app.preview_focus_requested);
    assert!(Arc::ptr_eq(&app.preview.as_ref().unwrap().plan, &plan));
    assert!(Arc::ptr_eq(
        &app.preview.as_ref().unwrap().display.power,
        &pixels
    ));
    assert_eq!(app.preview_time, 2.75);
    assert_eq!(app.preview_speed, 10.);
    assert_eq!(app.doc, before);
    app.changed();
    assert!(app.preview.is_none());
    assert_eq!(app.preview_revision, None);
    assert!(!app.preview_focus_requested);
    app.start_preview(&ctx);
    assert!(
        app.job.is_some(),
        "changed document must prepare a fresh plan"
    );
    assert_eq!(app.preview_revision, None);
}

#[test]
fn mismatched_accepted_revision_never_reuses_a_retained_plan() {
    let (mut app, ctx, result) = prepared_studio();
    app.preview = Some(result);
    app.preview_revision = Some(app.revision + 1);
    app.preview_open = false;
    app.start_preview(&ctx);
    assert!(app.job.is_some());
    assert!(!app.preview_open);
}

#[test]
fn disconnected_worker_clears_visible_progress_without_publication() {
    let (mut app, ctx, _) = prepared_studio();
    let (sender, receiver) = mpsc::channel();
    drop(sender);
    app.job = Some(Job {
        observation: Arc::new(preview_observation::Observation::default()),
        rx: receiver,
        progress: active_progress(),
        cancel: Arc::new(AtomicBool::new(false)),
        revision: app.revision,
    });
    app.preview_progress = latest_preview_progress(&app.job.as_ref().unwrap().progress);

    app.poll(&ctx);

    assert!(app.job.is_none());
    assert!(app.preview_progress.is_none());
    assert!(app.preview.is_none());
}

#[test]
fn progress_slot_coalesces_to_the_latest_phase_and_phase_keys_are_typed() {
    let slot = Mutex::new(None);
    store_preview_progress(
        &slot,
        preview::ProgressSnapshot::indeterminate(preview::ProgressPhase::Preflight),
    );
    let latest =
        preview::ProgressSnapshot::determinate(preview::ProgressPhase::PlanningImage, 3, 7)
            .unwrap();
    store_preview_progress(&slot, latest);

    assert_eq!(latest_preview_progress(&slot), Some(latest));
    let expected = [
        (
            preview::ProgressPhase::Preflight,
            "preview_progress.preflight",
        ),
        (
            preview::ProgressPhase::PreparingArtwork,
            "preview_progress.preparing_artwork",
        ),
        (
            preview::ProgressPhase::RasterizingImage,
            "preview_progress.rasterizing_image",
        ),
        (
            preview::ProgressPhase::PlanningImage,
            "preview_progress.planning_image",
        ),
        (
            preview::ProgressPhase::OptimizingPaths,
            "preview_progress.optimizing_paths",
        ),
        (
            preview::ProgressPhase::FinalizingPlan,
            "preview_progress.finalizing_plan",
        ),
        (
            preview::ProgressPhase::BuildingDisplayPixels,
            "preview_progress.building_display_pixels",
        ),
        (
            preview::ProgressPhase::BuildingDisplayTravel,
            "preview_progress.building_display_travel",
        ),
    ];
    for (phase, key) in expected {
        assert_eq!(preview_progress_key(phase), key);
    }
}

#[test]
fn failed_preparation_keeps_exact_details_and_localized_persistent_feedback() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let ctx = egui::Context::default();
        localization::set_locale(&ctx, locale);
        let mut app = Studio::initialize(&ctx, true, None);
        localization::set_locale(&ctx, locale);
        let original = app.doc.clone();
        let detail = "C02 / Fill: synthetic exact diagnostic, contour 42";
        let (sender, receiver) = mpsc::channel();
        sender.send(Err(detail.to_owned())).unwrap();
        app.job = Some(Job {
            observation: Arc::new(preview_observation::Observation::default()),
            rx: receiver,
            progress: active_progress(),
            cancel: Arc::new(AtomicBool::new(false)),
            revision: app.revision,
        });
        app.poll(&ctx);
        assert_eq!(
            app.notice,
            localization::text(&ctx, "preview_ui.preparation_failed")
        );
        assert_eq!(app.daily_error_detail(), Some(detail));
        assert!(app.preview.is_none() && app.daily.accepted.is_none());
        assert!(app.job.is_none());
        let expected = localization::text(&ctx, "preview_ui.preparation_failed");
        let mut labels = Vec::new();
        for _ in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal_centered(|ui| app.context_status(ui));
                    });
                },
            );
            labels = output
                .shapes
                .iter()
                .filter_map(|shape| {
                    if let egui::Shape::Text(text) = &shape.shape {
                        Some(text.galley.text().to_owned())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>();
        }
        assert!(labels.iter().any(|text| text == &expected), "{labels:?}");
        assert_eq!(app.daily_error_detail(), Some(detail));
        assert_eq!(app.doc, original);
        assert!(app.history.undo.is_empty());
    }
}

#[test]
fn failed_preparation_names_the_layer_or_the_objects_in_notice_and_status_749() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let ctx = egui::Context::default();
        localization::set_locale(&ctx, locale);
        let mut app = Studio::initialize(&ctx, true, None);
        localization::set_locale(&ctx, locale);
        let layer = app.doc.layers[0].name.clone();
        let stage = app.doc.layers[0].program.stages()[0].name.clone();
        let generic = localization::text(&ctx, "preview_ui.preparation_failed");
        let details = [
            (
                format!("{layer} / {stage}: synthetic exact diagnostic, contour 42"),
                vec![layer.clone(), stage.clone()],
                false,
            ),
            (
                format!(
                    "{layer} / {stage}: {}\"Fiore\" and \"Rosa dei venti\"",
                    crate::processing::FILL_OBJECTS_IN_CONTACT
                ),
                vec!["Fiore".to_owned(), "Rosa dei venti".to_owned()],
                true,
            ),
        ];
        for (detail, named, guided) in details {
            let (sender, receiver) = mpsc::channel();
            sender.send(Err(detail.clone())).unwrap();
            app.job = Some(Job {
                observation: Arc::new(preview_observation::Observation::default()),
                rx: receiver,
                progress: active_progress(),
                cancel: Arc::new(AtomicBool::new(false)),
                revision: app.revision,
            });
            app.poll(&ctx);
            assert_ne!(app.notice, generic);
            for name in &named {
                assert!(app.notice.contains(name), "{}", app.notice);
            }
            assert_eq!(app.daily_error_detail(), Some(detail.as_str()));
            let (status, failed) = app.bottom_machine_feedback(&ctx).unwrap();
            assert!(failed);
            assert_eq!(status.summary, app.notice);
            assert_eq!(status.detail.as_deref(), Some(detail.as_str()));
            assert_eq!(status.guidance.is_some(), guided);
            assert!(app.preview.is_none() && app.daily.accepted.is_none());
        }
    }
}

#[test]
fn stopped_preparation_worker_retains_actionable_failure_without_a_plan() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, true, None);
    let (sender, receiver) = mpsc::channel();
    drop(sender);
    app.job = Some(Job {
        observation: Arc::new(preview_observation::Observation::default()),
        rx: receiver,
        progress: active_progress(),
        cancel: Arc::new(AtomicBool::new(false)),
        revision: app.revision,
    });
    app.poll(&ctx);
    assert!(app.job.is_none() && app.preview.is_none());
    assert_eq!(
        app.daily_error_detail(),
        Some(localization::text(&ctx, "journey.preview.worker_stopped").as_str())
    );
}

#[test]
fn diagnostic_cancel_receipt_survives_terminal_poll_without_adopting_result() {
    let (mut app, ctx, result) = prepared_studio();
    let observation = Arc::new(preview_observation::Observation::default());
    observation.cancel_requested();
    observation.worker_terminal("success");
    let (tx, rx) = mpsc::channel();
    tx.send(Ok(result)).unwrap();
    app.job = Some(Job {
        observation,
        rx,
        progress: active_progress(),
        cancel: Arc::new(AtomicBool::new(true)),
        revision: app.revision,
    });
    let before = app.doc.clone();
    app.poll(&ctx);
    let receipt = app.preview_last_observation.clone().unwrap();
    assert_eq!(receipt["adoption_outcome"], "cancelled");
    assert_eq!(receipt["worker_outcome"], "success");
    assert!(receipt["cancel_to_worker_terminal_ms"].as_f64().is_some());
    assert!(app.preview.is_none());
    assert!(!app.preview_open);
    app.poll(&ctx);
    assert_eq!(app.preview_last_observation.as_ref(), Some(&receipt));
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn escape_cancels_preparation_with_field_focus_and_rejects_late_success_248() {
    let (mut app, ctx, result) = prepared_studio();
    let before = app.doc.clone();
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let observation = Arc::new(preview_observation::Observation::default());
    app.job = Some(Job {
        observation: Arc::clone(&observation),
        rx,
        progress: active_progress(),
        cancel: Arc::clone(&cancel),
        revision: app.revision,
    });
    let mut field = "123".to_owned();
    let id = egui::Id::new("preparation-focused-field-248");
    let _ = ctx.run(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add(egui::TextEdit::singleline(&mut field).id(id))
                .request_focus();
        });
    });
    for _ in 0..2 {
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| app.shortcuts(ctx),
        );
        assert!(cancel.load(Ordering::Acquire));
        assert!(app.job.is_some());
        assert!(app.preview_progress.is_none());
    }
    let first_request = observation.snapshot("waiting")["cancel_requested_ms"].clone();
    assert!(app.cancel_preview_preparation());
    assert_eq!(
        observation.snapshot("waiting")["cancel_requested_ms"],
        first_request
    );
    tx.send(Ok(result)).unwrap();
    app.poll(&ctx);
    assert!(app.job.is_none() && app.preview.is_none() && !app.preview_open);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn modal_escape_remains_owned_and_invalidation_uses_same_cancel_receipt_248() {
    let (mut app, ctx, _) = prepared_studio();
    let (_tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let observation = Arc::new(preview_observation::Observation::default());
    app.job = Some(Job {
        observation: Arc::clone(&observation),
        rx,
        progress: active_progress(),
        cancel: Arc::clone(&cancel),
        revision: app.revision,
    });
    app.about_open = true;
    let _ = ctx.run(
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ctx| app.shortcuts(ctx),
    );
    assert!(!cancel.load(Ordering::Acquire));
    app.invalidate_daily_preview();
    assert!(cancel.load(Ordering::Acquire));
    assert!(observation.snapshot("invalidated")["cancel_requested_ms"].is_number());
    assert!(app.job.is_some());
}

#[test]
fn resource_cause_is_persistent_in_machine_and_preserves_raw_details_248() {
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, true, None);
        localization::set_locale(&ctx, locale);
        let before = app.doc.clone();
        let detail = crate::processing::resources::EXCEEDED;
        app.daily.error = Some(detail.into());
        let expected = localization::text(&ctx, "preview_ui.resource_limit");
        let mut labels = Vec::new();
        for _ in 0..3 {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal_centered(|ui| app.context_status(ui));
                    });
                },
            );
            labels = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>();
        }
        assert!(labels.iter().any(|text| text == &expected), "{labels:?}");
        assert_eq!(app.daily_error_detail(), Some(detail));
        assert_eq!(app.doc, before);
    }
}

#[test]
fn repeated_late_results_release_owned_buffers_and_invalidation_releases_retained_plan_271() {
    for cancelled in [false, true] {
        let (mut app, ctx, retained) = prepared_studio();
        let before = app.doc.clone();
        let old_plan = Arc::downgrade(&retained.plan);
        let old_images = [
            Arc::downgrade(&retained.display.flat),
            Arc::downgrade(&retained.display.power),
            Arc::downgrade(&retained.display.flat_with_travel),
            Arc::downgrade(&retained.display.power_with_travel),
        ];
        app.preview = Some(retained);
        app.preview_revision = Some(app.revision);
        for _ in 0..8 {
            let incoming =
                preview::calculate(app.doc.clone(), Arc::new(AtomicBool::new(false))).unwrap();
            let rejected_plan = Arc::downgrade(&incoming.plan);
            let rejected_images = [
                Arc::downgrade(&incoming.display.flat),
                Arc::downgrade(&incoming.display.power),
                Arc::downgrade(&incoming.display.flat_with_travel),
                Arc::downgrade(&incoming.display.power_with_travel),
            ];
            let (sender, receiver) = mpsc::channel();
            sender.send(Ok(incoming)).unwrap();
            drop(sender);
            let flag = Arc::new(AtomicBool::new(cancelled));
            app.job = Some(Job {
                observation: Arc::new(preview_observation::Observation::default()),
                rx: receiver,
                progress: active_progress(),
                cancel: Arc::clone(&flag),
                revision: if cancelled {
                    app.revision
                } else {
                    app.revision.wrapping_sub(1)
                },
            });
            // A second request must not replace an active worker or its cancellation flag.
            app.start_preview(&ctx);
            assert!(Arc::ptr_eq(&app.job.as_ref().unwrap().cancel, &flag));
            app.poll(&ctx);
            assert!(app.job.is_none());
            assert!(rejected_plan.upgrade().is_none());
            assert!(rejected_images
                .iter()
                .all(|image| image.upgrade().is_none()));
            assert!(Arc::ptr_eq(
                &old_plan.upgrade().unwrap(),
                &app.preview.as_ref().unwrap().plan
            ));
            assert!(old_images.iter().all(|image| image.upgrade().is_some()));
            assert!(!app.preview_open && !app.preview_focus_requested);
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
        app.changed();
        assert!(old_plan.upgrade().is_none());
        assert!(old_images.iter().all(|image| image.upgrade().is_none()));
        assert!(app.preview.is_none() && app.preview_revision.is_none());
        assert!(app.daily.pending.is_none() && app.daily.accepted.is_none());
        assert_eq!(app.doc, before);
    }
}

#[test]
fn manual481_preview_preflight_failure_retains_details_and_records_semantic_event() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, true, None);
    let directory = tempfile::tempdir().unwrap();
    app.diagnostics = crate::diagnostics::Recorder::new(directory.path().to_owned(), true);
    app.daily.options.start = daily_processing::StartFrom::CurrentPosition;
    let before = app.doc.clone();
    app.start_preview(&ctx);
    assert!(app.job.is_none() && app.preview.is_none());
    assert!(app.daily_error_detail().is_some());
    assert!(
        !app.has_notice_details(),
        "existing daily Details owns this failure; do not add a duplicate menu"
    );
    let capture = app.diagnostics.capture();
    let (events, rejected) = crate::diagnostics::read_events(&capture);
    assert_eq!(rejected, 0);
    assert!(events.iter().any(|event|matches!(&event.event,crate::diagnostics::EventKind::Failure{key} if key=="preview_ui.preparation_failed")));
    assert_eq!(app.doc, before);
}

#[test]
fn manual481_signed_initial_preview_is_refused_only_under_declared_policy() {
    use crate::processing::{
        coordinate_policy::CoordinatePolicy, placement::Placement, DailyRequest,
    };
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc.add(
        "Synthetic rectangle",
        Geometry::Rectangle,
        [17.4, 22.25],
        [52.05, 38.69],
    );
    app.doc.add(
        "Synthetic circle",
        Geometry::Ellipse,
        [44.67, 36.17],
        [49.54, 49.54],
    );
    let before = app.doc.clone();
    for policy in [
        CoordinatePolicy::DeclaredBounds,
        CoordinatePolicy::ManualPositioning,
    ] {
        let request = DailyRequest {
            placement: Some(Placement {
                policy,
                initial_um: [-5000, 5000],
                translation_um: [0, 0],
                anchor_target: None,
                finish_um: None,
                workspace_mm: [400., 400.],
                signature: "synthetic481".into(),
            }),
            ..Default::default()
        };
        let result = preview::calculate_daily_with_progress(
            app.doc.clone(),
            Arc::new(AtomicBool::new(false)),
            &request,
            None,
            &mut |_| {},
        );
        if policy == CoordinatePolicy::DeclaredBounds {
            assert_eq!(
                result.err().as_deref(),
                Some("Plan coordinates exceed the declared machine workspace")
            );
        } else {
            assert_eq!(result.unwrap().plan.coordinate_policy, policy);
        }
    }
    assert_eq!(app.doc, before);
}

fn qualification_document() -> Document {
    let mut document = Document::default();
    document.add(
        "cut",
        crate::geometry::Geometry::Rectangle,
        [10., 20.],
        [5., 3.],
    );
    let layer = document
        .add_layer(
            "raster",
            [20, 30, 40],
            crate::document::LayerMode::Image,
            1200.,
            35.,
        )
        .unwrap();
    document
        .layers
        .iter_mut()
        .find(|l| l.id == layer)
        .unwrap()
        .update_primary_stage(|stage| {
            stage.sample_interval_mm = 1.;
            stage.image_tone = Some(crate::image_tools::ToneSettings {
                dither: crate::image_tools::Dither::Threshold,
                ..Default::default()
            });
        })
        .unwrap();
    let image = document.add(
        "pixels",
        crate::geometry::Geometry::Image {
            width: 2,
            height: 2,
            rgba: Arc::new([0, 0, 0, 255].repeat(4)),
        },
        [30., 30.],
        [2., 2.],
    );
    document.assign_layer(&[image], layer).unwrap();
    document
}

fn qualification_preview(document: Document) -> preview::ResultData {
    let profile = crate::processing::MachineExportProfile {
        air: Default::default(),
        origin: crate::machine::OriginCorner::LowerLeft,
        s_max: 1000,
        workspace_mm: document.page_size(),
        policy: crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds,
    };
    preview::calculate_daily_with_progress(
        document,
        Arc::new(AtomicBool::new(false)),
        &crate::processing::DailyRequest::default(),
        Some(profile),
        &mut |_| {},
    )
    .unwrap()
}

#[test]
fn actual_document_commits_undo_redo_refuse_stale_preview_and_preserve_frozen_bytes() {
    for mutation in 0..6 {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.doc = qualification_document();
        app.saved = app.doc.clone();
        let original = app.doc.clone();
        let result = qualification_preview(app.doc.clone());
        let late = result.clone();
        let plan = result.plan.clone();
        let bytes = result
            .bound
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .bytes
            .clone();
        let revision = app.revision;
        app.install_daily_preview(&ctx, result, revision, None)
            .unwrap();
        assert!(app.daily_preview_current());
        let before = app.doc.clone();
        match mutation {
            0 => app.doc.objects[0].origin[0] += 1.,
            1 => app.doc.layers[0]
                .update_primary_stage(|s| s.speed_mm_min = 777.)
                .unwrap(),
            2 => app.doc.layers[0]
                .update_primary_stage(|s| s.power_percent = 37.)
                .unwrap(),
            3 => app.doc.layers[0]
                .update_primary_stage(|s| s.passes = 2)
                .unwrap(),
            4 => app.doc.pages[0].size[0] += 10.,
            5 => {
                if let crate::geometry::Geometry::Image { rgba, .. } =
                    &mut app.doc.objects[1].geometry
                {
                    Arc::make_mut(rgba)[..3].fill(255);
                } else {
                    panic!("image fixture missing");
                }
            }
            _ => unreachable!(),
        }
        assert!(app.commit_change(before));
        let changed = app.doc.clone();
        assert!(!app.daily_preview_current());
        assert!(app.retained_daily_program().is_err());
        assert!(app
            .install_daily_preview(&ctx, late.clone(), revision, None)
            .is_err());
        let replacement = qualification_preview(changed.clone());
        assert_ne!(replacement.plan.id, plan.id, "mutation {mutation}");
        app.undo_action();
        assert_eq!(app.doc, original);
        assert!(
            !app.daily_preview_current(),
            "Undo must not resurrect an old accepted revision"
        );
        assert!(app
            .install_daily_preview(&ctx, late.clone(), revision, None)
            .is_err());
        let restored = qualification_preview(app.doc.clone());
        assert_eq!(restored.plan.id, plan.id);
        assert_eq!(restored.bound.unwrap().unwrap().bytes, bytes);
        app.redo_action();
        assert_eq!(app.doc, changed);
        assert!(!app.daily_preview_current());
        assert_eq!(plan.export(&AtomicBool::new(false)).unwrap(), *bytes);
    }
}

#[test]
fn opening_another_document_cancels_and_rejects_late_complete_plan_with_same_object_ids() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    app.doc = qualification_document();
    app.saved = app.doc.clone();
    let old = qualification_preview(app.doc.clone());
    let revision = app.revision;
    let (sender, receiver) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    app.job = Some(Job {
        observation: Arc::new(preview_observation::Observation::default()),
        rx: receiver,
        progress: active_progress(),
        cancel: cancel.clone(),
        revision,
    });
    let mut replacement = app.doc.clone();
    replacement.name = "Different drawing, reused object IDs".into();
    replacement.objects[0].origin[0] += 2.;
    app.adopt_project(replacement, None);
    let adopted = app.doc.clone();
    assert!(cancel.load(Ordering::Acquire));
    assert!(app.revision > revision);
    sender.send(Ok(old)).unwrap();
    app.poll(&ctx);
    assert_eq!(app.doc, adopted);
    assert!(app.job.is_none());
    assert!(!app.daily_preview_current());
    assert!(!app.preview_open);
    assert!(app.retained_daily_program().is_err());
    assert!(app.history.undo.is_empty());
    let fresh = qualification_preview(app.doc.clone());
    app.install_daily_preview(&ctx, fresh, app.revision, None)
        .unwrap();
    assert!(app.daily_preview_current());
}

#[test]
fn verify806_offline_review_uses_the_same_plan_and_expires() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    for _ in 0..2 {
        app.doc
            .add("Same", Geometry::Rectangle, [10., 10.], [20., 20.]);
    }
    let before = app.doc.clone();
    app.prepare_daily_action(&ctx, daily_processing::PreparationAction::Verify);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while app.job.is_some() {
        app.poll(&ctx);
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(app.verification.open && !app.preview_open);
    assert!(app.current_report().unwrap().needs_confirmation());
    assert_eq!(before, app.doc);
    let plan = app.preview.as_ref().unwrap().plan.clone();
    app.verification = Default::default();
    app.start_preview(&ctx);
    assert!(app.preview_open && app.job.is_none());
    assert!(Arc::ptr_eq(&plan, &app.preview.as_ref().unwrap().plan));
    app.continue_daily_action(&ctx, daily_processing::PreparationAction::Start);
    assert!(app.verification.open);
    app.daily.options.selected_only = true;
    assert!(app.current_report().is_none());
    assert!(!app.can_confirm_verified_start());
}
