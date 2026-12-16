//! Modal draft editor for deterministic path optimization.

mod guide;
use super::Document;
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
enum Section {
    #[default]
    Order,
    Travel,
    Entry,
    Shared,
}
use crate::path_optimization::{self, DirectionOrder};
use crate::processing::Plan;
use eframe::egui;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

fn tr(ctx: &egui::Context, key: &str) -> String {
    super::localization::text(ctx, key)
}

fn direction_label(ctx: &egui::Context, direction: DirectionOrder) -> String {
    tr(
        ctx,
        match direction {
            DirectionOrder::None => "optimization_editor.direction.none",
            DirectionOrder::Top => "optimization_editor.direction.top",
            DirectionOrder::Bottom => "optimization_editor.direction.bottom",
            DirectionOrder::Left => "optimization_editor.direction.left",
            DirectionOrder::Right => "optimization_editor.direction.right",
        },
    )
}

struct OptimizationJob {
    rx: mpsc::Receiver<(u64, Result<OptimizationPreview, String>)>,
    cancel: Arc<AtomicBool>,
}

pub(super) struct OptimizationPreview {
    pub(super) plan: Arc<Plan>,
    pub(super) original_travel_mm: f64,
    pub(super) original_powered_mm: f64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OptimizationEditorAction {
    None,
    Cancel,
    Apply,
}

/// The host owns persistence and freshness. This editor owns only an immutable
/// input snapshot and a cancellable proposal worker.
pub(super) struct OptimizationEditor {
    pub(super) source_revision: u64,
    document: Document,
    settings: path_optimization::OptimizationSettings,
    section: Section,
    generation: u64,
    proposal: Option<OptimizationPreview>,
    error: Option<String>,
    job: Option<OptimizationJob>,
    pending: bool,
}

impl OptimizationEditor {
    pub(super) fn new(document: Document, source_revision: u64) -> Self {
        let settings = document
            .jobs
            .iter()
            .find(|job| job.id == document.active_job)
            .and_then(|job| job.optimization.as_ref())
            .map(|profile| profile.settings.clone())
            .unwrap_or_default();
        let mut editor = Self {
            source_revision,
            document,
            settings,
            generation: 0,
            proposal: None,
            error: None,
            job: None,
            pending: false,
            section: Section::default(),
        };
        editor.recompute();
        editor
    }
    pub(super) fn settings(&self) -> &path_optimization::OptimizationSettings {
        &self.settings
    }
    pub(super) fn proposal(&self) -> Option<&OptimizationPreview> {
        self.proposal.as_ref()
    }
    pub(super) fn is_pending(&self) -> bool {
        self.job.is_some() || self.pending
    }
    pub(super) fn cancel_worker(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
        }
        self.pending = false;
        self.proposal = None;
    }

    fn recompute(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.proposal = None;
        self.error = None;
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Relaxed);
            self.pending = true;
            return;
        }
        self.spawn();
    }
    fn spawn(&mut self) {
        let generation = self.generation;
        let document = self.document.clone();
        let settings = self.settings.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("path-optimization".into())
            .spawn(move || {
                let result = (|| {
                    let canonical = crate::processing::prepare_with_optimization(
                        &document,
                        path_optimization::OptimizationSettings::default(),
                        &worker_cancel,
                        |_, _| {},
                    )?;
                    let plan = crate::processing::prepare_with_optimization(
                        &document,
                        settings,
                        &worker_cancel,
                        |_, _| {},
                    )?;
                    Ok(OptimizationPreview {
                        plan: Arc::new(plan),
                        original_travel_mm: canonical.travel_length_mm,
                        original_powered_mm: canonical.powered_length_mm,
                    })
                })();
                let _ = tx.send((generation, result));
            });
        match spawned {
            Ok(_) => self.job = Some(OptimizationJob { rx, cancel }),
            Err(error) => {
                self.job = None;
                self.pending = false;
                self.proposal = None;
                self.error = Some(format!("Could not start path preparation worker: {error}"));
            }
        }
    }
    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        let received = self
            .job
            .as_ref()
            .map(|job| (job.rx.try_recv(), job.cancel.load(Ordering::Relaxed)));
        match received {
            Some((Ok((generation, result)), cancelled)) => {
                self.job = None;
                if generation == self.generation && !cancelled {
                    match result {
                        Ok(proposal) => self.proposal = Some(proposal),
                        Err(error) => {
                            self.proposal = None;
                            self.error = Some(error);
                        }
                    }
                } else if cancelled {
                    self.proposal = None;
                }
                if self.pending {
                    self.pending = false;
                    self.spawn();
                }
                ctx.request_repaint();
            }
            Some((Err(mpsc::TryRecvError::Disconnected), cancelled)) => {
                self.job = None;
                self.proposal = None;
                if self.pending {
                    self.pending = false;
                    self.spawn();
                } else if !cancelled {
                    self.error = Some(tr(ctx, "optimization_editor.worker_lost"));
                }
                ctx.request_repaint();
            }
            Some((Err(mpsc::TryRecvError::Empty), true)) if !self.pending => {
                self.job = None;
                self.proposal = None;
                ctx.request_repaint();
            }
            Some((Err(mpsc::TryRecvError::Empty), _)) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
            None => {}
        }
    }

    pub(super) fn dialog(&mut self, ui: &mut egui::Ui, title: &str) -> OptimizationEditorAction {
        use super::{editor_footer::EditorFooter, panel_tabs};
        let ctx = ui.ctx().clone();
        let viewport = ctx.screen_rect().size();
        ui.set_width((viewport.x - 64.).clamp(440., 940.));
        ui.set_height((viewport.y - 72.).clamp(350., 570.));
        ui.heading(title);
        ui.label(tr(&ctx, "optimization_editor.scope"));
        ui.add_space(6.);
        let footer = EditorFooter::reserve(ui);
        let mut body = footer.body(ui);
        let mut changed = false;
        body.spacing_mut().item_spacing.y = 0.;
        let top = panel_tabs::Placement::Top;
        let fill = body.visuals().window_fill();
        panel_tabs::on_surface(
            &mut body,
            "optimization-sections",
            &mut self.section,
            &[
                (
                    Section::Order,
                    tr(&ctx, "optimization_editor.execution_order"),
                ),
                (Section::Travel, tr(&ctx, "optimization_editor.travel_tab")),
                (Section::Entry, tr(&ctx, "optimization_editor.entry")),
                (Section::Shared, tr(&ctx, "optimization_editor.coverage")),
            ],
            top,
            fill,
        );
        let content = (body.available_height() - 132.).max(80.);
        panel_tabs::attached_content(&mut body, top, 12, |ui| {
            ui.spacing_mut().item_spacing.y = 9.;
            egui::ScrollArea::vertical()
                .id_salt(("opt-settings", self.section))
                .max_height(content)
                .min_scrolled_height(content)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if ui.available_width() >= 720. {
                        ui.spacing_mut().item_spacing.x = 18.;
                        ui.columns(2, |cols| {
                            cols[0].spacing_mut().item_spacing.x = 8.;
                            changed = self.controls(&mut cols[0]);
                            guide::example(&mut cols[1], self.section);
                        });
                    } else {
                        changed = self.controls(ui);
                        ui.separator();
                        guide::example(ui, self.section);
                    }
                });
        });
        if changed {
            self.recompute();
        }
        body.add_space(10.);
        body.spacing_mut().item_spacing.y = 4.;
        egui::ScrollArea::vertical()
            .id_salt("optimization-result")
            .show(&mut body, |ui| {
                self.result(ui);
            });
        let actions = footer.actions_with_label(
            ui,
            self.proposal.is_some() && !self.is_pending(),
            "optimization_editor.apply",
        );
        if actions.cancel {
            OptimizationEditorAction::Cancel
        } else if actions.apply {
            OptimizationEditorAction::Apply
        } else {
            OptimizationEditorAction::None
        }
    }

    fn result(&self, ui: &mut egui::Ui) {
        if self.is_pending() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(tr(ui.ctx(), "optimization_editor.calculating"));
            });
        }
        if let Some(error) = &self.error {
            super::form_controls::error_details(ui, "optimization_editor.error", error);
        }
        if let Some(proposal) = &self.proposal {
            ui.strong(tr(ui.ctx(), "optimization_editor.result"));
            let plan = &proposal.plan;
            let fields = [
                (
                    "optimization_editor.powered",
                    format!(
                        "{:.3} → {:.3} mm",
                        proposal.original_powered_mm, plan.powered_length_mm
                    ),
                ),
                (
                    "optimization_editor.travel",
                    format!(
                        "{:.2} → {:.2} mm",
                        proposal.original_travel_mm, plan.travel_length_mm
                    ),
                ),
                (
                    "optimization_editor.removed",
                    format!(
                        "{:.3} mm",
                        (proposal.original_powered_mm - plan.powered_length_mm).max(0.)
                    ),
                ),
                ("optimization_editor.motions", plan.count.to_string()),
            ];
            let show = |ui: &mut egui::Ui, (key, value): (&str, String)| {
                ui.weak(tr(ui.ctx(), key));
                ui.strong(value);
            };
            if ui.available_width() >= 720. {
                ui.add_space(4.);
                ui.columns(4, |cols| {
                    for (col, field) in cols.iter_mut().zip(fields) {
                        show(col, field);
                    }
                });
            } else {
                for field in fields {
                    ui.horizontal(|ui| show(ui, field));
                }
            }
        }
    }
    fn controls(&mut self, ui: &mut egui::Ui) -> bool {
        let mut changed = false;
        if self.section == Section::Shared {
            changed |= ui
                .checkbox(
                    &mut self.settings.remove_shared_cuts,
                    tr(ui.ctx(), "optimization_editor.shared_cuts"),
                )
                .on_hover_text(tr(ui.ctx(), "optimization_editor.shared_cuts_help"))
                .changed();
            ui.small(tr(ui.ctx(), "optimization_editor.shared_cuts_help"));
            ui.add_enabled_ui(self.settings.remove_shared_cuts, |ui| {
                let mut mm = f64::from(self.settings.shared_cut_tolerance_um) / 1000.;
                ui.horizontal(|ui| {
                    ui.label(tr(ui.ctx(), "optimization_editor.tolerance"));
                    if ui
                        .add(
                            super::numeric_stepper::DragValue::new(&mut mm)
                                .range(0.0..=1.0)
                                .speed(0.001)
                                .suffix(" mm"),
                        )
                        .changed()
                    {
                        self.settings.shared_cut_tolerance_um = (mm * 1000.).round() as u32;
                        changed = true;
                    }
                });
            });

            ui.small(tr(ui.ctx(), "optimization_editor.tolerance_help"));
            return changed;
        }
        changed |= ui
            .checkbox(
                &mut self.settings.enabled,
                tr(ui.ctx(), "optimization_editor.enable"),
            )
            .changed();
        ui.label(tr(ui.ctx(), "optimization_editor.enable_help"));
        ui.separator();
        ui.label(tr(
            ui.ctx(),
            match self.section {
                Section::Order => "optimization_editor.fixed_order",
                Section::Travel => "optimization_editor.travel_help",
                Section::Entry => "optimization_editor.entry_help",
                Section::Shared => unreachable!(),
            },
        ));
        ui.add_enabled_ui(self.settings.enabled, |ui| match self.section {
            Section::Order => {
                changed |= ui
                    .checkbox(
                        &mut self.settings.inner_first,
                        tr(ui.ctx(), "optimization_editor.inner_first"),
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut self.settings.by_group,
                        tr(ui.ctx(), "optimization_editor.keep_groups"),
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut self.settings.by_priority,
                        tr(ui.ctx(), "optimization_editor.use_priorities"),
                    )
                    .changed();
                if self.settings.by_priority {
                    ui.small(tr(ui.ctx(), "optimization_editor.priority_help"));
                    let sources = self
                        .document
                        .active_objects()
                        .map(|object| (object.id, object.name.clone()))
                        .collect::<Vec<_>>();
                    egui::Grid::new("optimization-priorities")
                        .num_columns(2)
                        .show(ui, |ui| {
                            for (id, name) in sources {
                                ui.add(egui::Label::new(&name).truncate())
                                    .on_hover_text(name);
                                let mut value =
                                    self.settings.priorities.get(&id).copied().unwrap_or(0);
                                if ui
                                    .add(
                                        crate::app::numeric_stepper::DragValue::new(&mut value)
                                            .range(0..=9_999),
                                    )
                                    .changed()
                                {
                                    changed = true;
                                    if value == 0 {
                                        self.settings.priorities.remove(&id);
                                    } else {
                                        self.settings.priorities.insert(id, value);
                                    }
                                }
                                ui.end_row();
                            }
                        });
                }
            }
            Section::Travel => {
                changed |= ui
                    .checkbox(
                        &mut self.settings.reduce_travel,
                        tr(ui.ctx(), "optimization_editor.reduce_travel"),
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut self.settings.reduce_direction_changes,
                        tr(ui.ctx(), "optimization_editor.reduce_direction_changes"),
                    )
                    .changed();
                ui.horizontal(|ui| {
                    super::form_controls::compact_fields(ui);
                    let caption = ui.label(tr(ui.ctx(), "optimization_editor.direction_order"));
                    egui::ComboBox::from_id_salt("optimization-direction-order")
                        .selected_text(direction_label(ui.ctx(), self.settings.direction))
                        .show_ui(ui, |ui| {
                            for value in [
                                DirectionOrder::None,
                                DirectionOrder::Top,
                                DirectionOrder::Bottom,
                                DirectionOrder::Left,
                                DirectionOrder::Right,
                            ] {
                                changed |= ui
                                    .selectable_value(
                                        &mut self.settings.direction,
                                        value,
                                        direction_label(ui.ctx(), value),
                                    )
                                    .changed();
                            }
                        })
                        .response
                        .labelled_by(caption.id);
                });
            }
            Section::Entry => {
                changed |= ui
                    .checkbox(
                        &mut self.settings.best_start,
                        tr(ui.ctx(), "optimization_editor.best_start"),
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut self.settings.corners,
                        tr(ui.ctx(), "optimization_editor.corners"),
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut self.settings.best_direction,
                        tr(ui.ctx(), "optimization_editor.best_direction"),
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut self.settings.hide_backlash,
                        tr(ui.ctx(), "optimization_editor.hide_backlash"),
                    )
                    .changed();
            }
            Section::Shared => unreachable!(),
        });
        changed
    }
}

impl Drop for OptimizationEditor {
    fn drop(&mut self) {
        self.cancel_worker();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle_editor() -> OptimizationEditor {
        OptimizationEditor {
            source_revision: 1,
            document: Document::default(),
            settings: Default::default(),
            generation: 7,
            proposal: None,
            error: None,
            job: None,
            pending: false,
            section: Section::default(),
        }
    }

    fn proposal() -> OptimizationPreview {
        let mut document = Document::default();
        document.add(
            "Part",
            crate::document::Geometry::Rectangle,
            [10.0, 10.0],
            [10.0, 10.0],
        );
        OptimizationPreview {
            plan: Arc::new(
                crate::processing::prepare(&document, &AtomicBool::new(false), |_, _| {}).unwrap(),
            ),
            original_travel_mm: 0.0,
            original_powered_mm: 0.0,
        }
    }

    #[test]
    fn disconnected_worker_releases_busy_without_adopting_a_partial_preview() {
        for cancelled in [false, true] {
            let mut editor = idle_editor();
            let (tx, rx) = mpsc::channel();
            drop(tx);
            editor.proposal = Some(proposal());
            editor.job = Some(OptimizationJob {
                rx,
                cancel: Arc::new(AtomicBool::new(cancelled)),
            });
            editor.poll(&egui::Context::default());
            assert!(!editor.is_pending());
            assert!(editor.proposal.is_none());
            assert_eq!(editor.error.is_some(), !cancelled);
        }
    }

    #[test]
    fn queued_cancelled_preview_is_discarded_but_cancel_words_are_real_errors() {
        let ctx = egui::Context::default();
        let mut editor = idle_editor();
        let (tx, rx) = mpsc::channel();
        tx.send((7, Ok(proposal()))).unwrap();
        editor.job = Some(OptimizationJob {
            rx,
            cancel: Arc::new(AtomicBool::new(true)),
        });
        editor.poll(&ctx);
        assert!(editor.proposal.is_none());
        assert!(editor.error.is_none());
        let (tx, rx) = mpsc::channel();
        tx.send((
            7,
            Err("The cancelled contour could not be validated".into()),
        ))
        .unwrap();
        editor.job = Some(OptimizationJob {
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        editor.poll(&ctx);
        assert_eq!(
            editor.error.as_deref(),
            Some("The cancelled contour could not be validated")
        );
        assert!(!editor.is_pending());
    }

    #[test]
    fn empty_worker_waits_and_explicit_cancel_clears_abandoned_preview() {
        let mut editor = idle_editor();
        let (_tx, rx) = mpsc::channel();
        editor.job = Some(OptimizationJob {
            rx,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        editor.poll(&egui::Context::default());
        assert!(editor.is_pending());
        assert!(editor.error.is_none());
        editor.proposal = Some(proposal());
        editor.cancel_worker();
        assert!(editor.proposal.is_none());
        editor.poll(&egui::Context::default());
        assert!(!editor.is_pending());
    }

    #[test]
    fn disabling_restored_shared_cut_policy_recovers_incompatible_open_artwork() {
        let mut editor = idle_editor();
        editor.document.add(
            "Open",
            crate::document::Geometry::Path {
                ops: vec![
                    crate::document::Op::M([0.0, 0.0]),
                    crate::document::Op::L([1.0, 0.0]),
                ],
            },
            [10.0, 10.0],
            [10.0, 1.0],
        );
        editor.settings.remove_shared_cuts = true;
        editor.settings.enabled = false;
        editor.document.jobs[0].optimization =
            Some(path_optimization::OptimizationProfile::new(editor.settings.clone()).unwrap());
        let original = editor.document.clone();
        editor.settings.remove_shared_cuts = false;
        editor.recompute();
        let ctx = egui::Context::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while editor.is_pending() {
            editor.poll(&ctx);
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(editor.error.is_none(), "{:?}", editor.error);
        assert!(editor.proposal.is_some());
        assert_eq!(
            editor.document, original,
            "draft must not edit the source document"
        );
    }

    #[test]
    fn direction_labels_follow_locale_without_exposing_debug_identifiers() {
        let ctx = egui::Context::default();
        super::super::localization::set_locale(&ctx, super::super::localization::UiLocale::English);
        assert_eq!(direction_label(&ctx, DirectionOrder::Top), "Top to bottom");
        super::super::localization::set_locale(&ctx, super::super::localization::UiLocale::Italian);
        assert_eq!(
            direction_label(&ctx, DirectionOrder::Top),
            "Dall’alto verso il basso"
        );
        assert_ne!(direction_label(&ctx, DirectionOrder::None), "None");
    }
}

#[cfg(test)]
mod dialog_tests {
    use super::*;
    use crate::app::localization::{self, UiLocale};

    #[test]
    fn optimization_modal_keeps_tabs_and_actions_inside_the_window() {
        for locale in [UiLocale::Italian, UiLocale::English] {
            for size in [egui::vec2(1000., 700.), egui::vec2(1280., 985.)] {
                let ctx = egui::Context::default();
                localization::set_locale(&ctx, locale);
                let mut app = super::super::Studio::initialize(&ctx, false, None);
                app.open_optimization();
                assert!(app.menu_modal_open());
                let mut first = None;
                for section in [
                    Section::Order,
                    Section::Travel,
                    Section::Entry,
                    Section::Shared,
                ] {
                    let editor = app.optimization_editor.as_mut().unwrap();
                    editor.section = section;
                    editor.settings.enabled = true;
                    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                    for _ in 0..4 {
                        let _ = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(screen),
                                ..Default::default()
                            },
                            |ctx| app.optimization_modal(ctx),
                        );
                    }
                    let rect = ctx
                        .data_mut(|d| {
                            d.get_temp::<egui::Rect>(egui::Id::new("optimization-modal-test"))
                        })
                        .unwrap();
                    assert!(screen.contains_rect(rect), "{size:?} {rect:?}");
                    assert_eq!(*first.get_or_insert(rect), rect);
                }
            }
        }
    }
}
