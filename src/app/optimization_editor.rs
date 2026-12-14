//! Shared-sidebar draft editor for deterministic path optimization.

use super::Document;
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

    pub(super) fn sidebar(&mut self, ui: &mut egui::Ui) -> OptimizationEditorAction {
        let mut changed = false;
        let footer = super::editor_footer::EditorFooter::reserve(ui);
        let mut body = footer.body(ui);
        egui::ScrollArea::vertical().show(&mut body, |ui| {
            ui.heading(tr(ui.ctx(), "optimization_editor.title"));
            ui.small(tr(ui.ctx(), "optimization_editor.scope"));
            ui.separator();
            ui.strong(tr(ui.ctx(), "optimization_editor.coverage"));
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
            ui.separator();
            changed |= ui
                .checkbox(
                    &mut self.settings.enabled,
                    tr(ui.ctx(), "optimization_editor.enable"),
                )
                .changed();
            ui.add_enabled_ui(self.settings.enabled, |ui| {
                ui.label(tr(ui.ctx(), "optimization_editor.execution_order"));
                ui.small(tr(ui.ctx(), "optimization_editor.fixed_order"));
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
                                ui.label(name);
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
                ui.separator();
                ui.label(tr(ui.ctx(), "optimization_editor.additional_options"));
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
                ui.separator();
                egui::CollapsingHeader::new(tr(ui.ctx(), "optimization_editor.entry")).show(
                    ui,
                    |ui| {
                        ui.small(tr(ui.ctx(), "optimization_editor.entry_help"));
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
                    },
                );
            });
            ui.separator();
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
                ui.label(super::localization::text_with(
                    ui.ctx(),
                    "optimization_editor.powered",
                    &[
                        ("before", format!("{:.3}", proposal.original_powered_mm)),
                        ("after", format!("{:.3}", proposal.plan.powered_length_mm)),
                        (
                            "removed",
                            format!(
                                "{:.3}",
                                (proposal.original_powered_mm - proposal.plan.powered_length_mm)
                                    .max(0.)
                            ),
                        ),
                    ],
                ));
                ui.label(super::localization::text_with(
                    ui.ctx(),
                    "optimization_editor.travel",
                    &[
                        ("before", format!("{:.2}", proposal.original_travel_mm)),
                        ("after", format!("{:.2}", proposal.plan.travel_length_mm)),
                    ],
                ));
                ui.small(super::localization::text_with(
                    ui.ctx(),
                    "optimization_editor.motions",
                    &[("count", proposal.plan.count.to_string())],
                ));
            }
        });
        if changed {
            self.recompute();
        }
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
