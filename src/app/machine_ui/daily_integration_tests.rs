use super::*;
use crate::app::daily_processing::StartFrom;
pub(super) fn fixture() -> (Studio, egui::Context, u64, u64) {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let first = app
        .doc
        .add("First", Geometry::Rectangle, [10., 10.], [20., 20.]);
    let second = app
        .doc
        .add("Second", Geometry::Rectangle, [80., 80.], [10., 10.]);
    (app, ctx, first, second)
}
pub(super) fn wait_idle(app: &mut Studio, ctx: &egui::Context) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.poll_machine(ctx);
        if app.daily_coordinate_context().is_ok() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            app.machine_ui.status
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}
#[test]
fn all_corner_current_position_jobs_and_live_readback_share_native_boundary_336() {
    for corner in OriginCorner::ALL {
        let (mut app, ctx, _, _) = fixture();
        app.connect_simulator(&ctx).unwrap();
        drop(app.machine_ui.runtime.take());
        let active = app.machine_ui.catalog.active_profile.clone().unwrap();
        let profile = app
            .machine_ui
            .catalog
            .profiles
            .iter_mut()
            .find(|p| p.id == active)
            .unwrap();
        profile.origin = corner;
        let profile = profile.clone();
        app.machine_ui.runtime =
            Some(crate::machine::RuntimeHandle::connect_virtual(profile.clone()).unwrap());
        wait_idle(&mut app, &ctx);
        let original = app.doc.clone();
        let guard = app.position_guard().unwrap();
        app.open_machine_position_review(
            localization::UiLocale::English,
            [80., 90.],
            "Native Go".into(),
            guard,
        )
        .unwrap();
        assert!(app.machine_ui.operation_review.is_none());
        wait_idle(&mut app, &ctx);
        app.daily.options.start = StartFrom::CurrentPosition;
        app.daily.options.anchor = crate::machine::FrameAnchor::Center;
        adopt(&mut app, &ctx);
        let preview = app.preview.as_ref().unwrap();
        let expected = profile
            .origin
            .map_um(preview.plan.final_position, profile.workspace_mm)
            .unwrap()
            .map(|p| f64::from(p) / 1000.);
        let bound = preview.bound.as_ref().unwrap().as_ref().unwrap();
        let snapshot =
            ExecutionSnapshot::new(bound.source_plan_id.clone(), bound.bytes.clone()).unwrap();
        let admission = app.daily.accepted.as_ref().unwrap().admission().unwrap();
        app.machine_ui
            .runtime
            .as_mut()
            .unwrap()
            .start_captured(snapshot, admission)
            .unwrap();
        // Idle admission can still hold just after Start: wait for the job itself.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.machine_ui.runtime.as_ref().unwrap().status().state != RuntimeState::Complete {
            assert!(
                std::time::Instant::now() < deadline,
                "{}",
                app.machine_ui.status
            );
            app.poll_machine(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        wait_idle(&mut app, &ctx);
        assert_eq!(
            app.machine_ui.runtime.as_ref().unwrap().status().state,
            RuntimeState::Complete
        );
        assert_eq!(
            app.machine_ui
                .runtime
                .as_ref()
                .unwrap()
                .status()
                .work_position_mm,
            Some(expected)
        );
        app.daily.show_head = true;
        assert_eq!(
            app.daily_head_position(),
            Some(profile.origin.map_point(expected, profile.workspace_mm))
        );
        assert_eq!(app.doc, original);
    }
}

fn refresh_idle_observation(app: &mut Studio, ctx: &egui::Context) {
    wait_idle(app, ctx);
    let runtime = app.machine_ui.runtime.as_mut().unwrap();
    let previous = runtime.status().coordinates.unwrap().sequence;
    runtime.query("?").unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.poll_machine(ctx);
        if app
            .daily_coordinate_context()
            .is_ok_and(|(_, coordinates, _)| coordinates.sequence > previous)
        {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "No fresh simulator status"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

pub(super) fn adopt(app: &mut Studio, ctx: &egui::Context) {
    adopt_after_preparation_delay(app, ctx, std::time::Duration::ZERO);
}

fn adopt_after_preparation_delay(
    app: &mut Studio,
    ctx: &egui::Context,
    delay: std::time::Duration,
) {
    if app.machine_ui.runtime.is_some() {
        refresh_idle_observation(app, ctx);
    }
    let context = app.build_daily_context().unwrap();
    let preview = preview::calculate_daily_with_progress(
        app.doc.clone(),
        Arc::new(AtomicBool::new(false)),
        &context.request,
        context.profile.clone(),
        &mut |_| {},
    )
    .unwrap();
    // Model a slow preparation while the host does not consume runtime events.
    std::thread::sleep(delay);
    if app.machine_ui.runtime.is_some() {
        refresh_idle_observation(app, ctx);
    }
    // Keep the captured context: a new position/basis must still reject this plan.
    assert!(app.daily_context_current(&context));
    app.daily.accepted = Some(context);
    app.preview_revision = Some(app.revision);
    app.preview = Some(preview);
}
#[test]
fn slow_fixture_preparation_refreshes_observation_without_rebinding_program() {
    let (mut app, ctx, first, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    app.daily.options.selected_only = true;
    app.daily.options.start = StartFrom::CurrentPosition;
    app.selected = Some(first);
    let before = app.doc.clone();
    adopt_after_preparation_delay(&mut app, &ctx, std::time::Duration::from_millis(2100));
    let prepared = app
        .preview
        .as_ref()
        .unwrap()
        .bound
        .as_ref()
        .unwrap()
        .as_ref()
        .unwrap();
    let retained = app.retained_daily_program().unwrap();
    assert!(Arc::ptr_eq(prepared, &retained));
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}

#[test]
fn coordinate_mode_change_invalidates_retained_daily_bytes_and_start() {
    let (mut app, ctx, _, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    let review = app.job_setup_context().unwrap();
    app.apply_job_setup(&review).unwrap();
    let before = app.doc.clone();
    adopt(&mut app, &ctx);
    let retained = app.retained_daily_program().unwrap();
    let original = retained.bytes.clone();
    let active = app.machine_ui.catalog.active_profile.clone().unwrap();
    app.machine_ui
        .catalog
        .profiles
        .iter_mut()
        .find(|p| p.id == active)
        .unwrap()
        .coordinate_mode = CoordinateMode::DeclaredBounds;
    assert!(!app.daily_preview_current());
    assert!(app.retained_daily_program().is_err());
    app.start_machine_snapshot(&ctx);
    assert!(app.machine_ui.start_job.is_none());
    app.refresh_daily_preview();
    assert!(app.preview.is_none());
    assert_eq!(retained.bytes.as_ref(), original.as_ref());
    assert_eq!(app.doc, before);
    app.toggle_machine_connection(&ctx);
}

#[test]
fn daily_scope_reuse_depends_on_selection_only_when_requested() {
    let (mut app, ctx, first, second) = fixture();
    let before = app.doc.clone();
    adopt(&mut app, &ctx);
    app.selected = Some(second);
    assert!(app.daily_preview_current());
    app.daily.options.selected_only = true;
    app.selected = Some(first);
    adopt(&mut app, &ctx);
    let bound = app.retained_daily_program().unwrap();
    assert!(Arc::ptr_eq(
        &bound.bytes,
        &app.retained_daily_program().unwrap().bytes
    ));
    app.selected = Some(second);
    assert!(!app.daily_preview_current());
    assert!(app.retained_daily_program().is_err());
    app.refresh_daily_preview();
    assert!(app.preview.is_none());
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
}
#[test]
fn completed_worker_cannot_publish_after_daily_options_change() {
    let (mut app, ctx, _, _) = fixture();
    let context = app.build_daily_context().unwrap();
    let result = preview::calculate_daily_with_progress(
        app.doc.clone(),
        Arc::new(AtomicBool::new(false)),
        &context.request,
        None,
        &mut |_| {},
    )
    .unwrap();
    let (tx, rx) = mpsc::channel();
    tx.send(Ok(result)).unwrap();
    app.job = Some(Job {
        observation: Arc::new(preview_observation::Observation::default()),
        rx,
        progress: Arc::new(Mutex::new(None)),
        cancel: Arc::new(AtomicBool::new(false)),
        revision: app.revision,
    });
    app.daily.pending = Some(context);
    app.daily.options.selected_only = true;
    app.poll(&ctx);
    assert!(app.preview.is_none());
    assert!(!app.preview_open);
    assert!(app.daily.accepted.is_none());
}
#[test]
fn current_and_finish_require_live_capture_and_never_mutate_artwork() {
    let (mut app, ctx, first, _) = fixture();
    let before = app.doc.clone();
    app.daily.options.start = StartFrom::CurrentPosition;
    assert!(app.build_daily_context().is_err());
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    app.daily.options.selected_only = true;
    app.selected = Some(first);
    let device = app.machine_ui.active().unwrap().id.clone();
    app.machine_ui.preferences = app
        .machine_ui
        .preferences
        .with_parking(crate::machine::Parking {
            profile_id: device,
            xy_mm: [12., 15.],
            after_job: true,
            after_homing: false,
        })
        .unwrap();
    app.sync_parking_option();
    assert!(app.daily.options.return_to_finish);
    adopt(&mut app, &ctx);
    let context = app.daily.accepted.as_ref().unwrap();
    assert!(context.admission().is_some());
    assert!(app.preview.as_ref().unwrap().plan.is_placed());
    assert!(app.daily_preview_current());
    let bound = app.retained_daily_program().unwrap();
    let source = std::str::from_utf8(&bound.bytes).unwrap();
    assert!(source.contains("Captured G54 start"));
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    app.toggle_machine_connection(&ctx);
    app.refresh_daily_preview();
    // The parking belongs to the device and survives the connection.
    assert!(app.daily.options.return_to_finish);
    assert!(app.preview.is_none());
}
#[test]
fn selected_preview_export_and_virtual_start_share_exact_bound_bytes() {
    check_reviewed_virtual_start(Default::default(), false);
}
#[test]
fn air792_virtual_start_uses_reviewed_output_without_external_actions() {
    check_reviewed_virtual_start(crate::machine::automation::Air::M7, false);
}
#[test]
fn air798_whole_job_virtual_start_uses_reviewed_output_without_layer_flags() {
    check_reviewed_virtual_start(crate::machine::automation::Air::M7, true);
}
fn check_reviewed_virtual_start(air: crate::machine::automation::Air, whole_job: bool) {
    use crate::machine::automation::{Event, Hook, Mode, Settings};
    let (mut app, ctx, first, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    if air.is_native() {
        let id = app.machine_ui.active().unwrap().id.clone();
        let mut hook = Hook::new(Event::Start);
        hook.target = "http://127.0.0.1:1/should-not-run".into();
        hook.mode = Mode::Required;
        app.machine_ui.preferences.automations.insert(
            id,
            Settings {
                air,
                whole_job,
                hooks: vec![hook],
            },
        );
        for layer in &mut app.doc.layers {
            layer.air_assist = !whole_job;
        }
    }
    app.daily.options.selected_only = true;
    app.daily.options.start = StartFrom::CurrentPosition;
    app.selected = Some(first);
    let setup = app.job_setup_context().unwrap();
    app.apply_job_setup(&setup).unwrap();
    adopt(&mut app, &ctx);
    let bound = app.retained_daily_program().unwrap();
    let plan = app.preview.as_ref().unwrap().plan.clone();
    if air.is_native() {
        assert_eq!(plan.needs_air(), !whole_job);
        let legend = &app.preview.as_ref().unwrap().legend;
        assert!(!legend.is_empty() && legend.iter().all(|entry| entry.air_assist));
        assert!(std::str::from_utf8(&bound.bytes).unwrap().contains("M7\n"));
    }
    let profile = app.machine_ui.active().unwrap().clone();
    let review = crate::plan_export::ExportProfileReview::selected(
        profile.id,
        profile.name,
        crate::processing::MachineExportProfile {
            air: app.air_plan(),
            origin: profile.origin,
            policy: match &profile.coordinate_mode {
                crate::machine::CoordinateMode::DeclaredBounds => {
                    crate::processing::coordinate_policy::CoordinatePolicy::DeclaredBounds
                }
                crate::machine::CoordinateMode::ManualPositioning => {
                    crate::processing::coordinate_policy::CoordinatePolicy::ManualPositioning
                }
            },
            s_max: profile.s_max,
            workspace_mm: profile.workspace_mm,
        },
    )
    .unwrap();
    let token = crate::plan_export::ExportReviewToken::new(app.revision, &plan, review).unwrap();
    let path = std::env::temp_dir().join(format!(
        "sparkline-daily-{}-{}.gcode",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let cancel = AtomicBool::new(false);
    let staged = crate::plan_export::stage_bound_export(
        plan,
        bound.clone(),
        path.clone(),
        token.clone(),
        &cancel,
    )
    .unwrap();
    let verified = staged.verify_for_publication(&cancel).unwrap();
    verified.publish(&token, &cancel).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), *bound.bytes);
    let _ = std::fs::remove_file(path);
    assert!(
        app.job_device_confirmed(),
        "fixture must review Job settings before Start"
    );
    app.start_machine_snapshot(&ctx);
    assert!(app.machine_ui.start_job.is_some());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.poll_machine(&ctx);
        let status = app.machine_ui.runtime.as_ref().unwrap().status();
        if status.state == RuntimeState::Complete
            && status.plan_id.as_deref() == Some(&bound.source_plan_id)
        {
            break;
        }
        assert!(
            !matches!(status.state, RuntimeState::Error | RuntimeState::Uncertain),
            "{}",
            status.message
        );
        assert!(std::time::Instant::now() < deadline, "{}", status.message);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(
        app.preview
            .as_ref()
            .unwrap()
            .bound
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap()
            .program_sha256,
        bound.program_sha256
    );
    if air.is_native() {
        if whole_job {
            let id = app.machine_ui.active().unwrap().id.clone();
            app.machine_ui
                .preferences
                .automations
                .get_mut(&id)
                .unwrap()
                .whole_job = false;
        } else {
            app.machine_ui.preferences.automations.clear();
        }
        assert!(!app.daily_preview_current());
        assert!(app.retained_daily_program().is_err());
    }
}
#[test]
fn placed_frame_returns_to_capture_without_relocating_or_invalidating_reviewed_plan() {
    check_placed_frame(false);
}
#[test]
fn fixed_point_frame_uses_the_anchor_but_returns_to_the_actual_start() {
    check_placed_frame(true);
}
fn check_placed_frame(fixed: bool) {
    let (mut app, ctx, first, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    // Observe more than one sequence before capture; later native sessions may
    // have independent local sequence counters.
    for _ in 0..8 {
        let previous = app
            .machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .status()
            .coordinates
            .unwrap()
            .sequence;
        app.machine_ui.runtime.as_mut().unwrap().query("?").unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            app.poll_machine(&ctx);
            if app
                .machine_ui
                .runtime
                .as_ref()
                .unwrap()
                .status()
                .coordinates
                .is_some_and(|value| value.sequence > previous)
            {
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }
    app.daily.options.selected_only = true;
    app.daily.options.start = StartFrom::CurrentPosition;
    if fixed {
        app.pin_daily_position().unwrap();
        let guard = app.position_guard().unwrap();
        app.open_machine_position_review(
            localization::UiLocale::English,
            [60., 60.],
            "Go".into(),
            guard,
        )
        .unwrap();
        wait_idle(&mut app, &ctx);
    }
    app.selected = Some(first);
    adopt(&mut app, &ctx);
    let bytes = app.retained_daily_program().unwrap().bytes.clone();
    app.open_frame_review();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        app.poll_machine(&ctx);
        app.poll_frame_outline();
        app.refresh_frame_position();
        if app.frame_position_ready()
            && app
                .machine_ui
                .frame_editor
                .as_ref()
                .is_some_and(|editor| editor.outline.is_some())
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    app.prepare_frame().unwrap();
    let job = app.machine_ui.frame_job.take().unwrap();
    let prepared = job
        .rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap()
        .unwrap();
    assert_eq!(prepared.proposal.translation_um, [0, 0]);
    app.machine_ui.operation_review = Some(OperationReview {
        title: "Daily Frame".into(),
        detail: String::new(),
        operation: ReviewedOperation::Frame(prepared.execution),
        revision: app.revision,
        profile_id: app.machine_ui.active().unwrap().id.clone(),
        position_guard: None,
        frame_guard: Some(job.guard.clone()),
    });
    app.machine_ui.frame_editor = None;
    app.run_reviewed_operation();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
    loop {
        app.poll_machine(&ctx);
        if app.machine_ui.runtime.as_ref().unwrap().status().state == RuntimeState::Complete {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            app.machine_ui.status
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(
        app.daily_preview_current(),
        "Frame returning to the same physical capture must retain its reviewed plan"
    );
    assert!(Arc::ptr_eq(
        &bytes,
        &app.retained_daily_program().unwrap().bytes
    ));
}
#[test]
fn queued_start_rejects_changed_options_without_accepting_program() {
    let (mut app, ctx, first, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    app.daily.options.selected_only = true;
    app.selected = Some(first);
    let setup = app.job_setup_context().unwrap();
    app.apply_job_setup(&setup).unwrap();
    adopt(&mut app, &ctx);
    assert!(
        app.job_device_confirmed(),
        "fixture must review Job settings before Start"
    );
    app.start_machine_snapshot(&ctx);
    app.daily.options.selected_only = false;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while app.machine_ui.start_job.is_some() {
        app.poll_machine(&ctx);
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(app
        .machine_ui
        .runtime
        .as_ref()
        .unwrap()
        .status()
        .plan_id
        .is_none());
}
fn exercise_current_position_status_repeat(stall: std::time::Duration) {
    let (mut app, ctx, _, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    app.daily.options.start = StartFrom::CurrentPosition;
    let artwork = app.doc.objects.clone();
    let mut prior = app
        .machine_ui
        .runtime
        .as_ref()
        .unwrap()
        .fresh_work_position(std::time::Duration::from_secs(2))
        .unwrap();
    for cycle in 0..2 {
        if cycle == 1 {
            std::thread::sleep(stall);
        }
        // Each new Start intent needs current admission, as the enabled UI does.
        let before_refresh = app.doc.clone();
        let undo_before_refresh = app.history.undo.len();
        refresh_idle_observation(&mut app, &ctx);
        assert_eq!(app.doc, before_refresh);
        assert_eq!(app.history.undo.len(), undo_before_refresh);
        app.request_daily_action(
            &ctx,
            super::super::daily_processing::PreparationAction::Start,
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            app.poll(&ctx);
            app.poll_machine(&ctx);
            if app.completed_machine_program_id().is_some()
                && app.job.is_none()
                && app.machine_ui.start_job.is_none()
            {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{} {:?}",
                app.machine_ui.status,
                app.daily.error
            );
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        // The position after the job arrives with the next status reply.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let current = loop {
            let current = app
                .machine_ui
                .runtime
                .as_ref()
                .unwrap()
                .fresh_work_position(std::time::Duration::from_secs(2));
            if let Some(current) = current.filter(|current| *current != prior) {
                break current;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "{current:?} {prior:?}"
            );
            app.poll_machine(&ctx);
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        app.refresh_daily_preview();
        assert!(app.daily.error.is_none(), "{:?}", app.daily.error);
        assert!(app.preview.is_none());
        assert_eq!(app.notice, app.notice_text("daily.completed_position"));
        assert_eq!(app.doc.objects, artwork);
        prior = current;
    }
}

#[test]
fn status_bar_current_position_completion_and_repeat_keep_fresh_admission() {
    exercise_current_position_status_repeat(std::time::Duration::ZERO);
}

#[test]
fn daily_completion_does_not_accept_a_different_completed_plan() {
    let (mut app, ctx, _, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    app.daily.options.start = StartFrom::CurrentPosition;
    adopt(&mut app, &ctx);
    let reviewed = app.retained_daily_program().unwrap();
    let admission = app.daily.accepted.as_ref().unwrap().admission().unwrap();
    let other_plan = "f".repeat(64);
    assert_ne!(reviewed.source_plan_id, other_plan);
    let execution = ExecutionSnapshot::new(other_plan.clone(), reviewed.bytes.clone()).unwrap();
    app.machine_ui
        .runtime
        .as_mut()
        .unwrap()
        .start_captured(execution, admission)
        .unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.completed_machine_program_id() != Some(other_plan.as_str()) {
        app.poll_machine(&ctx);
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            app.machine_ui.status
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    app.refresh_daily_preview();
    assert!(app.preview.is_none());
    assert_eq!(
        app.daily.error.as_deref(),
        Some("Processing inputs or captured position changed; prepare Preview again")
    );
}

#[test]
fn status_bar_repeat_after_stale_host_poll_keeps_fresh_admission() {
    exercise_current_position_status_repeat(std::time::Duration::from_millis(2100));
}

#[test]
fn status_bar_preserves_local_refusal_and_metrics_without_sidebar_messages() {
    let (mut app, ctx, _, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    let before = app.doc.clone();
    for locale in [
        localization::UiLocale::English,
        localization::UiLocale::Italian,
    ] {
        localization::set_locale(&ctx, locale);
        app.machine_ui.status = "Manual Go is limited to 100 mm per axis".into();
        app.poll_machine(&ctx);
        let (status, _) = app.bottom_machine_feedback(&ctx).unwrap();
        assert_eq!(
            status.summary,
            localization::text(&ctx, "machine.move_limit")
        );
        for _ in 0..2 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1710., 1017.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::TopBottomPanel::bottom("test-status-bar")
                        .exact_height(32.)
                        .show(ctx, |ui| {
                            ui.spacing_mut().interact_size.y = 32.;
                            ui.horizontal_centered(|ui| app.context_status(ui));
                        });
                    egui::CentralPanel::default().show(ctx, |_| {});
                },
            );
        }
        let (metrics, parent) = ctx
            .data_mut(|data| data.get_temp::<(Rect, Rect)>(egui::Id::new("context-status-metrics")))
            .unwrap();
        assert!(metrics.right() <= parent.right() + 2.);
        assert!(
            ctx.data_mut(|data| {
                data.get_temp::<(Rect, Rect)>(egui::Id::new("machine-status-details-rect"))
            })
            .is_none(),
            "A complete semantic refusal needs no duplicate Details action"
        );
        assert!(
            (metrics.right() - parent.right()).abs() < 3.,
            "{metrics:?} {parent:?}"
        );
    }
    assert_eq!(app.doc, before);
}

#[test]
fn preparation805_incompatible_object_blocks_direct_start_and_frame() {
    use crate::app::daily_processing::PreparationAction;
    use crate::app::localization::{set_locale, UiLocale};
    use crate::document::LayerMode;
    for (action, locale, expected) in [
        (PreparationAction::Start, UiLocale::Italian, "Linea"),
        (PreparationAction::Frame, UiLocale::English, "Line"),
    ] {
        let (mut app, ctx, _, second) = fixture();
        set_locale(&ctx, locale);
        let layer = app
            .doc
            .add_layer("Photo", [1, 2, 3], LayerMode::Image, 1000., 20.)
            .unwrap();
        app.doc.assign_layer(&[second], layer).unwrap();
        app.connect_simulator(&ctx).unwrap();
        wait_idle(&mut app, &ctx);
        // A first connection records the verified power scale independently of the plan.
        let setup = app.job_setup_context().unwrap();
        app.apply_job_setup(&setup).unwrap();
        let before = app.doc.clone();
        app.request_daily_action(&ctx, action);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.job.is_some() {
            app.poll(&ctx);
            app.poll_machine(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(app.preview.is_none() && app.daily.accepted.is_none());
        assert!(app.daily_error_detail().is_some(), "{}", app.notice);
        assert!(
            app.notice.contains("Second")
                && app.notice.contains(expected)
                && app
                    .notice
                    .contains(&app.doc.layer(layer).unwrap().palette_label()),
            "{}",
            app.notice
        );
        assert!(app
            .machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .status()
            .plan_id
            .is_none());
        assert_eq!(app.doc, before);
    }
}

#[test]
fn audit_start_prepares_without_opening_preview_and_reuses_verified_scale() {
    let (mut app, ctx, _, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    let before = app.doc.clone();
    assert!(!app.job_device_confirmed());
    assert!(app.preview.is_none());
    app.request_daily_action(
        &ctx,
        super::super::daily_processing::PreparationAction::Start,
    );
    assert!(app.job_device_confirmed());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        app.poll(&ctx);
        app.poll_machine(&ctx);
        let status = app.machine_ui.runtime.as_ref().unwrap().status();
        if status.state == RuntimeState::Complete {
            // The head has moved: the retained result remains inspectable,
            // but a fresh start must capture a new placement/admission.
            assert_eq!(
                status.plan_id.as_deref(),
                Some(app.preview.as_ref().unwrap().plan.id.as_str())
            );
            break;
        }
        assert!(
            !matches!(status.state, RuntimeState::Error | RuntimeState::Uncertain),
            "{}",
            status.message
        );
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            app.machine_ui.status
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(!app.preview_open);
    assert_eq!(app.doc.objects, before.objects);
    assert_eq!(app.doc.pages, before.pages);
    assert_eq!(app.doc.layers, before.layers);
    assert_eq!(app.history.undo.len(), 1);
    // Reusing verified scale is idempotent, not a second settings transaction.
    let setup = app.job_setup_context().unwrap();
    assert!(app.job_setup_review_current(&setup));
}

#[test]
fn audit_frame_prepares_shared_plan_without_preview_or_machine_execution() {
    let (mut app, ctx, _, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    app.request_daily_action(
        &ctx,
        super::super::daily_processing::PreparationAction::Frame,
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.machine_ui.frame_editor.is_none() {
        app.poll(&ctx);
        app.poll_machine(&ctx);
        assert!(
            std::time::Instant::now() < deadline,
            "{:?}",
            app.daily.error
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(app.daily_preview_current());
    assert!(!app.preview_open);
    assert!(app.machine_ui.start_job.is_none());
    assert!(app
        .machine_ui
        .runtime
        .as_ref()
        .unwrap()
        .status()
        .plan_id
        .is_none());
    assert!(app.retained_daily_program().is_ok());
}

#[test]
fn audit_cancelled_or_stale_preparation_never_continues_start_intent() {
    for cancel in [true, false] {
        let (mut app, ctx, _, _) = fixture();
        app.connect_simulator(&ctx).unwrap();
        wait_idle(&mut app, &ctx);
        app.request_daily_action(
            &ctx,
            super::super::daily_processing::PreparationAction::Start,
        );
        assert!(app.job.is_some());
        if cancel {
            app.cancel_preview_preparation();
        } else {
            app.revision += 1;
        }
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.job.is_some() {
            app.poll(&ctx);
            app.poll_machine(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(app.daily.action.is_none());
        assert!(app.machine_ui.start_job.is_none());
        assert!(app
            .machine_ui
            .runtime
            .as_ref()
            .unwrap()
            .status()
            .plan_id
            .is_none());
    }
}
#[test]
fn audit_connection_replacement_discards_pending_start_preparation() {
    let (mut app, ctx, _, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    app.request_daily_action(
        &ctx,
        super::super::daily_processing::PreparationAction::Start,
    );
    let epoch = app.daily.action_epoch;
    app.toggle_machine_connection(&ctx);
    super::frame_tests::wait_for_connection_release(&mut app, &ctx);
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    assert_ne!(epoch, app.machine_action_epoch());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while app.job.is_some() {
        app.poll(&ctx);
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(app.preview.is_none());
    assert!(app.machine_ui.start_job.is_none());
    assert!(app
        .machine_ui
        .runtime
        .as_ref()
        .unwrap()
        .status()
        .plan_id
        .is_none());
}

#[test]
fn live_design_keeps_the_placed_program_while_changing_jobs_and_saving() {
    let (mut app, ctx, _, _) = fixture();
    for x in 0..50 {
        app.doc.add(
            "Line work",
            Geometry::Rectangle,
            [10. + x as f64, 50.],
            [0.5, 5.],
        );
    }
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    let setup = app.job_setup_context().unwrap();
    app.apply_job_setup(&setup).unwrap();
    adopt(&mut app, &ctx);
    let bound = app.retained_daily_program().unwrap();
    assert!(app.preview.as_ref().unwrap().plan.is_placed());
    app.start_machine_snapshot(&ctx);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while !app.running_design_job() {
        app.poll_machine(&ctx);
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            app.machine_ui.status
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let _ = ctx.run(
        egui::RawInput {
            focused: true,
            ..Default::default()
        },
        |_| {},
    );
    assert!(app.machine_ui.live_open);
    assert!(!app.tool_switch_available(&ctx));
    app.machine_ui.live_open = false;
    assert!(app.tool_switch_available(&ctx));
    assert!(app.document_operations_idle());
    assert!(!app.frame_available());
    assert!(!app.machine_execution_ready());
    let first = app.doc.active_job;
    app.create_job_from_defaults();
    assert_ne!(app.doc.active_job, first);
    app.undo_action();
    assert_eq!(app.doc.active_job, first);
    app.redo_action();
    assert_ne!(app.doc.active_job, first);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("next.spark");
    app.path = Some(file.clone());
    app.save(false);
    assert!(app.project_io.is_busy());
    while app.project_io.is_busy() || app.machine_busy() {
        app.poll_machine(&ctx);
        app.poll_project_io(&ctx);
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            app.machine_ui.status
        );
        std::thread::sleep(std::time::Duration::from_millis(3));
    }
    assert!(file.is_file());
    let job = app.machine_ui.live_job.as_ref().unwrap();
    assert_eq!(job.plan_id(), bound.source_plan_id);
    assert_eq!(
        job.result.bound.as_ref().unwrap().as_ref().unwrap().bytes,
        bound.bytes
    );
    assert_eq!(job.phase, crate::app::live_job::Phase::Finished);
}

#[test]
fn fixed_point_keeps_the_same_anchor_after_a_job_and_parking() {
    for park in [None, Some([100., 100.]), Some([120., 130.])] {
        let (mut app, ctx, _, _) = fixture();
        app.connect_simulator(&ctx).unwrap();
        wait_idle(&mut app, &ctx);
        let profile = app.machine_ui.active().unwrap().clone();
        let guard = app.position_guard().unwrap();
        app.open_machine_position_review(
            localization::UiLocale::English,
            [100., 100.],
            "Native Go".into(),
            guard,
        )
        .unwrap();
        wait_idle(&mut app, &ctx);
        let before = app.doc.clone();
        app.pin_daily_position().unwrap();
        assert_eq!(app.daily.options.start, StartFrom::FixedPoint);
        assert_eq!(app.doc, before);
        let mut last = [100., 100.];
        app.daily.options.anchor = crate::machine::FrameAnchor::Center;
        if let Some(xy_mm) = park {
            app.machine_ui.preferences = app
                .machine_ui
                .preferences
                .with_parking(crate::machine::Parking {
                    profile_id: profile.id.clone(),
                    xy_mm,
                    after_job: true,
                    after_homing: false,
                })
                .unwrap();
            app.sync_parking_option();
        }
        for cycle in 1..=2 {
            adopt(&mut app, &ctx);
            let accepted = app.daily.accepted.as_ref().unwrap();
            let placement = accepted.request.placement.as_ref().unwrap();
            let preview = app.preview.as_ref().unwrap();
            let native = |x| {
                profile
                    .origin
                    .map_um(x, profile.workspace_mm)
                    .unwrap()
                    .map(|p| f64::from(p) / 1000.)
            };
            let end = native(preview.plan.final_position);
            let anchor = native(placement.anchor_target.unwrap().1);
            let bound = preview.bound.as_ref().unwrap().as_ref().unwrap();
            let snapshot =
                ExecutionSnapshot::new(bound.source_plan_id.clone(), bound.bytes.clone()).unwrap();
            let admission = accepted.admission().unwrap();
            let r = app.machine_ui.runtime.as_mut().unwrap();
            r.start_captured(snapshot, admission).unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                let s = r.poll();
                if s.state == RuntimeState::Complete
                    && s.coordinates.is_some_and(|c| c.idle && c.work_mm == end)
                {
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{:?} {:?} {:?}",
                    s.state,
                    s.coordinates,
                    end
                );
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
            assert_eq!(anchor, [100., 100.], "cycle {cycle}");
            assert_eq!(native(placement.initial_um), last);
            if let Some(point) = park {
                assert_eq!(end, point);
            }
            last = end;
            assert_eq!(app.doc, before);
            app.refresh_daily_preview();
        }
    }
}

#[test]
fn fixed_point_never_falls_back_to_current_or_outlives_the_reference() {
    let (mut app, ctx, _, _) = fixture();
    app.daily.options.start = StartFrom::FixedPoint;
    assert!(app.build_daily_context().is_err());
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    assert!(app.build_daily_context().is_err());
    app.pin_daily_position().unwrap();
    let old = app.build_daily_context().unwrap();
    let guard = app.position_guard().unwrap();
    app.open_machine_position_review(
        localization::UiLocale::English,
        [100., 100.],
        "Go".into(),
        guard,
    )
    .unwrap();
    wait_idle(&mut app, &ctx);
    assert!(!app.daily_context_current(&old));
    let before = app.build_daily_context().unwrap();
    let placement = before.request.placement.as_ref().unwrap();
    assert_eq!(placement.anchor_target.unwrap().1, [0, 0]);
    assert_eq!(placement.initial_um, [100000, 100000]);
    app.pin_daily_position().unwrap();
    assert!(!app.daily_context_current(&before));
    assert_eq!(app.daily_fixed_position(), Some([100., 100.]));
    let profile = app.machine_ui.active().unwrap().clone();
    let rt = app.machine_ui.runtime.as_mut().unwrap();
    let admission = rt.origin_admission(&profile).unwrap();
    rt.change_origin(OriginAction::Clear, admission).unwrap();
    wait_idle(&mut app, &ctx);
    assert_eq!(app.daily_fixed_position(), None);
    assert!(app.build_daily_context().is_err());
    app.pin_daily_position().unwrap();
    app.machine_ui.runtime = Some(RuntimeHandle::connect_virtual(profile).unwrap());
    wait_idle(&mut app, &ctx);
    assert!(app.build_daily_context().is_err());
}

#[test]
fn quality870_same_profile_connection_invalidates_offline_adoption_and_reuse() {
    let (mut app, ctx, _, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    drop(app.machine_ui.runtime.take());
    let profile = app.machine_ui.active().unwrap().clone();
    adopt(&mut app, &ctx);
    let pending = app.build_daily_context().unwrap();
    assert!(pending.admission().is_none());
    assert!(app.daily_preview_current());
    let result = preview::calculate_daily_with_progress(
        app.doc.clone(),
        Arc::new(AtomicBool::new(false)),
        &pending.request,
        pending.profile.clone(),
        &mut |_| {},
    )
    .unwrap();
    let identity = app.daily_profile_identity().unwrap();
    app.machine_ui.runtime = Some(crate::machine::RuntimeHandle::connect_virtual(profile).unwrap());
    wait_idle(&mut app, &ctx);
    assert_eq!(identity, app.daily_profile_identity().unwrap());
    assert!(app.build_daily_context().unwrap().admission().is_some());
    assert!(!app.daily_context_current(&pending));
    assert!(app.retained_daily_program().is_err());
    assert!(app
        .install_daily_preview(&ctx, result.clone(), app.revision, None)
        .is_err());
    assert!(app
        .install_daily_preview(&ctx, result, app.revision, Some(pending))
        .is_err());
    adopt(&mut app, &ctx);
    assert!(app.daily_preview_current());
}

#[test]
fn quality871_parking_and_frame_quantize_before_reflection() {
    for corner in OriginCorner::ALL {
        let (mut app, ctx, _, _) = fixture();
        app.connect_simulator(&ctx).unwrap();
        drop(app.machine_ui.runtime.take());
        let id = app.machine_ui.catalog.active_profile.clone().unwrap();
        let p = app
            .machine_ui
            .catalog
            .profiles
            .iter_mut()
            .find(|p| p.id == id)
            .unwrap();
        p.origin = corner;
        let p = p.clone();
        app.machine_ui.runtime =
            Some(crate::machine::RuntimeHandle::connect_virtual(p.clone()).unwrap());
        wait_idle(&mut app, &ctx);
        for xy_mm in [[55.06249; 2], [55.0625; 2], [55.06251; 2]] {
            app.machine_ui.preferences = app
                .machine_ui
                .preferences
                .with_parking(crate::machine::Parking {
                    profile_id: id.clone(),
                    xy_mm,
                    after_job: true,
                    after_homing: false,
                })
                .unwrap();
            app.sync_parking_option();
            let request = app.build_daily_context().unwrap().request;
            let end = request.placement.unwrap().finish_um.unwrap();
            let expected = crate::machine::quantize_frame_point(xy_mm).unwrap();
            assert_eq!(
                corner.map_um(end, p.workspace_mm).unwrap(),
                expected,
                "{corner:?} {xy_mm:?}"
            );
        }
    }
}

#[test]
fn quality871_reviewed_external_program_finishes_at_virtual_readback() {
    use crate::{gcode_import, processing};
    let (mut app, ctx, _, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    let cancel = AtomicBool::new(false);
    let profile = app.build_daily_context().unwrap().profile.unwrap();
    let machine = app.machine_ui.active().unwrap();
    assert!(machine.is_simulator());
    let declared = machine.coordinate_mode == CoordinateMode::DeclaredBounds;
    let device = profile.external_import_profile(declared);
    let capture = app.capture_daily_position().unwrap();
    let review = gcode_import::review_bytes_from(
        b"G0X25.4Y25.4\nG20G91\nG1X1F10\nY1\nG21G2X10I5F600\n",
        &device,
        Some(capture.admission.position_mm()),
        &cancel,
        |_, _| {},
    )
    .unwrap();
    let gcode_import::ReviewPrimitive::Arc { to, .. } = review.primitives.last().unwrap() else {
        panic!("missing arc");
    };
    let expected = device.origin.map_point(*to, device.workspace_mm);
    let program = processing::admit_external_program(&review, &profile, declared, &cancel).unwrap();
    assert!(Arc::ptr_eq(&review.bytes, &program.bytes));
    let before = app.doc.clone();
    app.run_bound_program(program, capture).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    loop {
        app.poll_machine(&ctx);
        let status = app.machine_ui.runtime.as_ref().unwrap().status();
        if status.state == RuntimeState::Complete {
            assert_eq!(status.work_position_mm, Some([60.8, 50.8]));
            assert!(status
                .work_position_mm
                .unwrap()
                .into_iter()
                .zip(expected)
                .all(|(a, b)| (a - b).abs() < 1e-8));
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{:?} {}",
            status.state,
            app.machine_ui.status
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(app.doc, before);
}

#[test]
fn quality873_external_review_cannot_transfer_to_a_new_connection_or_start() {
    let (mut app, ctx, _, _) = fixture();
    app.connect_simulator(&ctx).unwrap();
    wait_idle(&mut app, &ctx);
    let cancel = AtomicBool::new(false);
    let capture = app.capture_daily_position().unwrap();
    let machine = app.machine_ui.active().unwrap().clone();
    assert!(machine.is_simulator());
    let declared = machine.coordinate_mode == CoordinateMode::DeclaredBounds;
    let profile = app.build_daily_context().unwrap().profile.unwrap();
    let program = |start| {
        let review = crate::gcode_import::review_bytes_from(
            b"G0X10Y10\nG1X11F240\n",
            &profile.external_import_profile(declared),
            Some(start),
            &cancel,
            |_, _| {},
        )
        .unwrap();
        crate::processing::admit_external_program(&review, &profile, declared, &cancel).unwrap()
    };
    let mut wrong = capture.admission.position_mm();
    wrong[0] += 1.;
    assert!(app
        .run_bound_program(program(wrong), capture.clone())
        .is_err());
    let valid = program(capture.admission.position_mm());
    drop(app.machine_ui.runtime.take());
    app.machine_ui.runtime = Some(crate::machine::RuntimeHandle::connect_virtual(machine).unwrap());
    wait_idle(&mut app, &ctx);
    assert!(!app.external_capture_current(&capture));
    assert!(app.run_bound_program(valid, capture).is_err());
    assert!(app.machine_ui.start_job.is_none());
}
