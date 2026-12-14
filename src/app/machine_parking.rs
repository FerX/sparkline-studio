//! One parking point per device: where the head rests after a job, after a
//! homing the operator asked for, or on command. The moves are the reviewed
//! laser-off absolute move used by Target; nothing is written to the board.
use super::*;
use crate::machine::Parking;
use std::time::{Duration, Instant};

/// How long a requested homing may sit Ready without a fresh position before
/// its parking move is given up.
const PARK_AFTER_HOME_WAIT: Duration = Duration::from_secs(10);
const COLUMN: f32 = 300.;
const COLUMN_GAP: f32 = 20.;

pub(in crate::app) struct ParkingDraft {
    profile_id: String,
    xy_mm: [f64; 2],
    after_job: bool,
    after_homing: bool,
    error: Option<String>,
}

/// A homing asked by the operator that parks the head once it reaches Ready.
#[derive(Clone, Copy)]
pub(in crate::app) struct PendingPark {
    ready_since: Option<Instant>,
}

impl Studio {
    /// Parking of the active device, if one was set.
    pub(in crate::app) fn parking(&self) -> Option<&Parking> {
        let profile = self.machine_ui.active()?;
        self.machine_ui.preferences.parking_for(&profile.id)
    }

    /// The point a job ends on, when the device parks after a job.
    pub(in crate::app) fn parking_after_job(&self) -> Option<[f64; 2]> {
        self.parking()
            .filter(|parking| parking.after_job)
            .map(|parking| parking.xy_mm)
    }

    /// Moves to the parking need a head whose position the board knows.
    fn parking_moves_supported(&self) -> bool {
        self.machine_ui
            .active()
            .is_some_and(|profile| profile.homing == HomingAssumption::ControllerConfigured)
    }

    pub(in crate::app) fn open_parking(&mut self) -> bool {
        let Some(profile) = self.machine_ui.active() else {
            return false;
        };
        let draft = match self.machine_ui.preferences.parking_for(&profile.id) {
            Some(parking) => ParkingDraft {
                profile_id: profile.id.clone(),
                xy_mm: parking.xy_mm,
                after_job: parking.after_job,
                after_homing: parking.after_homing,
                error: None,
            },
            None => ParkingDraft {
                profile_id: profile.id.clone(),
                xy_mm: Parking::presets(profile.workspace_mm)[0],
                after_job: false,
                after_homing: false,
                error: None,
            },
        };
        self.machine_ui.parking_draft = Some(draft);
        true
    }

    fn save_parking(&mut self, parking: Parking) -> Result<(), String> {
        if self
            .machine_ui
            .active()
            .is_none_or(|profile| profile.id != parking.profile_id)
        {
            return Err("The active device changed while the parking was being edited".into());
        }
        if self.machine_ui.preferences_error.is_some() {
            return Err("Existing machine preferences could not be loaded; preserve and recover that file first".into());
        }
        let next = self.machine_ui.preferences.with_parking(parking)?;
        self.machine_ui.preferences_store.save(&next)?;
        self.machine_ui.preferences = next;
        self.sync_parking_option();
        Ok(())
    }

    /// The Processing option follows the saved choice of the active device.
    pub(in crate::app) fn sync_parking_option(&mut self) {
        let wanted = self.parking_after_job().is_some();
        if self.daily.options.return_to_finish != wanted {
            self.daily.options.return_to_finish = wanted;
            self.daily.error = None;
            self.invalidate_daily_preview();
        }
    }

    /// Switch parking after a job on or off from the Processing panel.
    pub(in crate::app) fn set_parking_after_job(&mut self, on: bool) {
        let Some(mut parking) = self.parking().cloned() else {
            return;
        };
        parking.after_job = on;
        if let Err(error) = self.save_parking(parking) {
            self.daily.error = Some(error);
        }
    }

    /// Reviewed laser-off move to the saved parking, at the manual move feed.
    pub(in crate::app) fn go_to_parking(
        &mut self,
        locale: localization::UiLocale,
    ) -> Result<(), String> {
        let target = self
            .parking()
            .map(|parking| parking.xy_mm)
            .ok_or_else(|| localization::text_for(locale, "machine.parking_missing"))?;
        if !self.parking_moves_supported() {
            return Err(localization::text_for(
                locale,
                "machine.parking_needs_homing",
            ));
        }
        let guard = self.position_guard()?;
        self.open_machine_position_review(
            locale,
            target,
            localization::text_for(locale, "machine.parking_review"),
            guard,
        )
    }

    /// Called when a homing the operator confirmed was accepted by the runtime.
    pub(in crate::app) fn arm_park_after_home(&mut self) {
        self.machine_ui.park_after_home = (self.parking_moves_supported()
            && self.parking().is_some_and(|parking| parking.after_homing))
        .then_some(PendingPark { ready_since: None });
    }

    /// Park once the requested homing reaches Ready; anything else cancels it.
    pub(in crate::app) fn poll_park_after_home(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.machine_ui.park_after_home else {
            return;
        };
        let state = self
            .machine_ui
            .runtime
            .as_ref()
            .map(|runtime| runtime.status().state);
        match state {
            Some(RuntimeState::Homing) => {}
            Some(RuntimeState::Ready) => {
                let since = pending.ready_since.unwrap_or_else(Instant::now);
                match self.go_to_parking(localization::locale(ctx)) {
                    Ok(()) => self.machine_ui.park_after_home = None,
                    Err(error) if since.elapsed() >= PARK_AFTER_HOME_WAIT => {
                        self.machine_ui.park_after_home = None;
                        self.machine_ui.status = error;
                    }
                    Err(_) => {
                        self.machine_ui.park_after_home = Some(PendingPark {
                            ready_since: Some(since),
                        });
                        ctx.request_repaint_after(Duration::from_millis(200));
                    }
                }
            }
            // Failed, interrupted or lost: the head stays where homing left it.
            _ => self.machine_ui.park_after_home = None,
        }
    }

    pub(in crate::app) fn machine_parking_modal(&mut self, ctx: &egui::Context) {
        if self.machine_ui.parking_draft.is_none() {
            return;
        }
        let Some(profile) = self.machine_ui.active().cloned() else {
            self.machine_ui.parking_draft = None;
            return;
        };
        let tr = |key: &str| localization::text(ctx, key);
        let current = self.positioning_work_position().ok();
        let moves_supported = self.parking_moves_supported();
        let saved = self.parking().cloned();
        let room = (ctx.screen_rect().width() - 32.).max(260.);
        let two_columns = room >= 2. * COLUMN + COLUMN_GAP;
        let (mut apply, mut cancel, mut go) = (false, false, false);
        let title = tr("machine.parking_title");
        let response = super::form_controls::named_dialog(
            ctx,
            egui::Id::new("machine-parking"),
            &title,
            |ui| {
                let Some(draft) = self.machine_ui.parking_draft.as_mut() else {
                    return;
                };
                ui.set_width(if two_columns {
                    2. * COLUMN + COLUMN_GAP
                } else {
                    COLUMN.min(room)
                });
                ui.heading(&title);
                ui.add_space(4.);
                let point = |ui: &mut egui::Ui, xy_mm: &mut [f64; 2]| {
                    super::form_controls::section(ui, "machine.parking_point");
                    let [x, y] = &mut *xy_mm;
                    super::form_controls::numeric_pair(
                        ui,
                        [
                            (
                                "X",
                                crate::app::numeric_stepper::DragValue::new(x)
                                    .speed(0.1)
                                    .suffix(" mm"),
                            ),
                            (
                                "Y",
                                crate::app::numeric_stepper::DragValue::new(y)
                                    .speed(0.1)
                                    .suffix(" mm"),
                            ),
                        ],
                    );
                    ui.add_space(4.);
                    if ui
                        .add_enabled(
                            current.is_some(),
                            egui::Button::new(tr("machine.parking_use_current"))
                                .min_size(Vec2::new(ui.available_width(), 0.)),
                        )
                        .on_disabled_hover_text(tr("machine.read_position_requires_connection"))
                        .clicked()
                    {
                        if let Some(current) = current {
                            *xy_mm = current;
                        }
                    }
                    ui.columns(3, |columns| {
                        for ((column, key), preset) in columns
                            .iter_mut()
                            .zip([
                                "machine.parking_preset_zero",
                                "machine.parking_preset_center",
                                "machine.parking_preset_far",
                            ])
                            .zip(Parking::presets(profile.workspace_mm))
                        {
                            if column
                                .add(
                                    egui::Button::new(tr(key))
                                        .min_size(Vec2::new(column.available_width(), 0.))
                                        .truncate(),
                                )
                                .on_hover_text(format!("X {:.1}  Y {:.1} mm", preset[0], preset[1]))
                                .clicked()
                            {
                                *xy_mm = preset;
                            }
                        }
                    });
                    super::form_controls::note(ui, tr("machine.parking_point_help"));
                };
                let mut uses = |ui: &mut egui::Ui,
                                xy_mm: [f64; 2],
                                after_job: &mut bool,
                                after_homing: &mut bool| {
                    super::form_controls::section(ui, "machine.parking_uses");
                    ui.checkbox(after_job, tr("machine.parking_after_job"));
                    ui.add_enabled_ui(moves_supported, |ui| {
                        ui.checkbox(after_homing, tr("machine.parking_after_homing"))
                            .on_disabled_hover_text(tr("machine.parking_needs_homing"));
                    });
                    ui.add_space(4.);
                    // The move goes to the saved point, not to an unsaved draft.
                    let unchanged = saved.as_ref().is_some_and(|saved| saved.xy_mm == xy_mm);
                    let blocker = if !moves_supported {
                        "machine.parking_needs_homing"
                    } else if !unchanged {
                        "machine.parking_apply_first"
                    } else {
                        "machine.read_position_requires_connection"
                    };
                    go = ui
                        .add_enabled(
                            moves_supported && unchanged && current.is_some(),
                            egui::Button::new(tr("machine.parking_go"))
                                .min_size(Vec2::new(ui.available_width(), 0.)),
                        )
                        .on_disabled_hover_text(tr(blocker))
                        .clicked();
                    if !moves_supported {
                        super::form_controls::note(ui, tr("machine.parking_needs_homing"));
                    }
                };
                if two_columns {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = COLUMN_GAP;
                        for side in 0..2 {
                            ui.allocate_ui_with_layout(
                                Vec2::new(COLUMN, 0.),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_width(COLUMN);
                                    if side == 0 {
                                        point(ui, &mut draft.xy_mm);
                                    } else {
                                        uses(
                                            ui,
                                            draft.xy_mm,
                                            &mut draft.after_job,
                                            &mut draft.after_homing,
                                        );
                                    }
                                },
                            );
                        }
                    });
                } else {
                    point(ui, &mut draft.xy_mm);
                    uses(
                        ui,
                        draft.xy_mm,
                        &mut draft.after_job,
                        &mut draft.after_homing,
                    );
                }
                if let Some(error) = &draft.error {
                    ui.add_space(4.);
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                let actions = crate::app::editor_footer::EditorFooter::below(ui, |footer, ui| {
                    footer.actions_with_text(
                        ui,
                        true,
                        &tr("workspace.cancel"),
                        &tr("workspace.apply"),
                    )
                });
                apply = actions.apply;
                cancel = actions.cancel;
                #[cfg(test)]
                ctx.data_mut(|data| {
                    data.insert_temp(egui::Id::new("machine-parking-body-test"), ui.min_rect())
                });
            },
        );
        if response.should_close() {
            cancel = true;
        }
        if go {
            if let Err(error) = self.go_to_parking(localization::locale(ctx)) {
                if let Some(draft) = &mut self.machine_ui.parking_draft {
                    draft.error = Some(error);
                }
            } else {
                self.machine_ui.parking_draft = None;
            }
            return;
        }
        if apply {
            let Some(draft) = self.machine_ui.parking_draft.as_ref() else {
                return;
            };
            let parking = Parking {
                profile_id: draft.profile_id.clone(),
                xy_mm: draft.xy_mm,
                after_job: draft.after_job,
                after_homing: draft.after_homing && moves_supported,
            };
            match self.save_parking(parking) {
                Ok(()) => {
                    self.machine_ui.parking_draft = None;
                    self.machine_ui
                        .set_semantic_status(ctx, "machine.parking_saved", &[]);
                }
                Err(error) => {
                    if let Some(draft) = &mut self.machine_ui.parking_draft {
                        draft.error = Some(error);
                    }
                }
            }
        } else if cancel {
            self.machine_ui.parking_draft = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn connected() -> (Studio, egui::Context) {
        let ctx = egui::Context::default();
        let mut app = Studio::initialize(&ctx, false, None);
        app.connect_simulator(&ctx).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.daily_coordinate_context().is_err() {
            app.poll_machine(&ctx);
            assert!(Instant::now() < deadline, "{}", app.machine_ui.status);
            std::thread::sleep(Duration::from_millis(2));
        }
        (app, ctx)
    }

    fn park(app: &mut Studio, after_job: bool, after_homing: bool) {
        let profile_id = app.machine_ui.active().unwrap().id.clone();
        app.machine_ui.preferences = app
            .machine_ui
            .preferences
            .with_parking(Parking {
                profile_id,
                xy_mm: [12., 15.],
                after_job,
                after_homing,
            })
            .unwrap();
        app.sync_parking_option();
    }

    fn set_homing(app: &mut Studio, homing: HomingAssumption) {
        let id = app.machine_ui.active().unwrap().id.clone();
        for profile in &mut app.machine_ui.catalog.profiles {
            if profile.id == id {
                profile.homing = homing;
            }
        }
    }

    #[test]
    fn parking_is_one_optional_entry_per_device_and_older_files_still_load() {
        let empty = crate::machine::MachinePreferences::default();
        let text = serde_json::to_string(&empty).unwrap();
        assert!(!text.contains("parking"), "{text}");
        let older: crate::machine::MachinePreferences =
            serde_json::from_str(r#"{"positions":[],"macros":[]}"#).unwrap();
        assert!(older.parking.is_empty());
        let first = empty
            .with_parking(Parking {
                profile_id: "a".into(),
                xy_mm: [1., 2.],
                after_job: true,
                after_homing: false,
            })
            .unwrap();
        let second = first
            .with_parking(Parking {
                profile_id: "a".into(),
                xy_mm: [3., 4.],
                after_job: false,
                after_homing: true,
            })
            .unwrap();
        assert_eq!(second.parking.len(), 1);
        assert_eq!(second.parking_for("a").unwrap().xy_mm, [3., 4.]);
        assert!(second.parking_for("b").is_none());
        let reloaded: crate::machine::MachinePreferences =
            serde_json::from_str(&serde_json::to_string(&second).unwrap()).unwrap();
        assert_eq!(reloaded, second);
        assert!(empty
            .with_parking(Parking {
                profile_id: "a".into(),
                xy_mm: [f64::NAN, 0.],
                after_job: false,
                after_homing: false,
            })
            .is_err());
        // Presets stay inside a work area smaller than twice the margin.
        assert_eq!(Parking::presets([400., 300.])[0], [10., 10.]);
        assert_eq!(Parking::presets([400., 300.])[2], [390., 290.]);
        assert_eq!(Parking::presets([12., 300.])[0], [6., 10.]);
    }

    #[test]
    fn the_processing_option_follows_the_saved_parking_and_the_plan_ends_there() {
        let (mut app, _ctx) = connected();
        assert!(!app.daily.options.return_to_finish);
        assert!(app
            .build_daily_context()
            .unwrap()
            .request
            .placement
            .unwrap()
            .finish_um
            .is_none());
        park(&mut app, true, false);
        assert!(app.daily.options.return_to_finish);
        let placement = app
            .build_daily_context()
            .unwrap()
            .request
            .placement
            .unwrap();
        let profile = app.machine_ui.active().unwrap().clone();
        assert_eq!(
            placement.finish_um,
            Some(
                crate::machine::quantize_frame_point(
                    profile.origin.map_point([12., 15.], profile.workspace_mm)
                )
                .unwrap()
            )
        );
        // A plan prepared for one parking is stale once the parking moves.
        let context = app.build_daily_context().unwrap();
        assert!(app.daily_context_current(&context));
        let id = profile.id.clone();
        app.machine_ui.preferences = app
            .machine_ui
            .preferences
            .with_parking(Parking {
                profile_id: id,
                xy_mm: [20., 15.],
                after_job: true,
                after_homing: false,
            })
            .unwrap();
        assert!(!app.daily_context_current(&context));
        park(&mut app, false, false);
        assert!(!app.daily.options.return_to_finish);
        assert!(app
            .build_daily_context()
            .unwrap()
            .request
            .placement
            .unwrap()
            .finish_um
            .is_none());
    }

    #[test]
    fn moves_to_the_parking_need_a_point_and_controller_homing() {
        let (mut app, ctx) = connected();
        let locale = localization::locale(&ctx);
        set_homing(&mut app, HomingAssumption::ControllerConfigured);
        assert_eq!(
            app.go_to_parking(locale).unwrap_err(),
            localization::text(&ctx, "machine.parking_missing")
        );
        park(&mut app, false, true);
        set_homing(&mut app, HomingAssumption::Manual);
        assert_eq!(
            app.go_to_parking(locale).unwrap_err(),
            localization::text(&ctx, "machine.parking_needs_homing")
        );
        // Without controller homing a requested homing arms nothing.
        app.arm_park_after_home();
        assert!(app.machine_ui.park_after_home.is_none());
        set_homing(&mut app, HomingAssumption::ControllerConfigured);
        app.arm_park_after_home();
        assert!(app.machine_ui.park_after_home.is_some());
        // The box off arms nothing either.
        park(&mut app, false, false);
        app.arm_park_after_home();
        assert!(app.machine_ui.park_after_home.is_none());
    }

    #[test]
    fn a_lost_connection_cancels_the_parking_after_homing() {
        let (mut app, ctx) = connected();
        set_homing(&mut app, HomingAssumption::ControllerConfigured);
        park(&mut app, false, true);
        app.arm_park_after_home();
        assert!(app.machine_ui.park_after_home.is_some());
        app.toggle_machine_connection(&ctx);
        app.poll_park_after_home(&ctx);
        assert!(app.machine_ui.park_after_home.is_none());
    }

    #[test]
    fn the_parking_window_stays_inside_the_screen_and_cancel_keeps_the_saved_point() {
        let (mut app, ctx) = connected();
        park(&mut app, true, false);
        let saved = app.machine_ui.preferences.clone();
        for size in [Vec2::new(1400., 900.), Vec2::new(480., 640.)] {
            assert!(app.open_parking());
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            for _ in 0..3 {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        ..Default::default()
                    },
                    |ctx| app.machine_parking_modal(ctx),
                );
            }
            let body = ctx
                .data(|data| {
                    data.get_temp::<egui::Rect>(egui::Id::new("machine-parking-body-test"))
                })
                .unwrap();
            assert!(screen.contains_rect(body), "{size:?}: {body:?}");
            assert!(app.machine_ui.modal_open());
            // Escape closes the window; nothing was saved.
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![egui::Event::Key {
                        key: egui::Key::Escape,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: Default::default(),
                    }],
                    ..Default::default()
                },
                |ctx| app.machine_parking_modal(ctx),
            );
            assert!(app.machine_ui.parking_draft.is_none(), "{size:?}");
            assert_eq!(app.machine_ui.preferences, saved);
        }
    }
}
