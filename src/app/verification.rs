//! Current preparation evidence, independent of the native preview window.
use super::localization::text;
use super::*;
use crate::processing::{
    scope::PreparationScope,
    verification::{Finding, Kind, Report},
    Plan,
};
use std::sync::OnceLock;
mod follow;
use follow::{affects, Focus, Follow};

#[derive(Default)]
pub(super) struct Review {
    pub open: bool,
    focus: Option<Focus>,
    layer: Option<u64>,
    failed: Option<Failed>,
    start: Option<(Arc<Plan>, Option<u64>)>,
}
struct Failed {
    revision: u64,
    job: u64,
    page: u64,
    scope: PreparationScope,
    options: daily_processing::Options,
    profile: Result<Option<(String, String)>, String>,
    epoch: Option<u64>,
    error: String,
    report: Arc<OnceLock<Report>>,
    cancelled: Arc<AtomicBool>,
}
impl Drop for Failed {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release)
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static REPORT_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Studio {
    fn failure_current(&self, f: &Failed) -> bool {
        f.revision == self.revision
            && f.job == self.doc.active_job
            && f.page == self.doc.active_page
            && f.options == self.daily.options
            && f.scope == self.daily_scope()
            && f.epoch == self.machine_action_epoch()
            && f.profile == self.daily_profile_identity()
            && self.daily.error.as_ref() == Some(&f.error)
    }
    pub(super) fn current_report(&self) -> Option<&Report> {
        #[cfg(test)]
        REPORT_READS.set(REPORT_READS.get() + 1);
        if let Some(f) = &self.verification.failed {
            return self.failure_current(f).then(|| f.report.get()).flatten();
        }
        let preview = self.preview.as_ref()?;
        self.daily_preview_current()
            .then_some(&preview.plan.verification)
    }

    pub(super) fn review_failure(&mut self, ctx: &egui::Context) {
        let Some(error) = self.daily.error.clone() else {
            return;
        };
        let scope = self.daily_scope();
        let cancelled = Arc::new(AtomicBool::new(false));
        let report = Arc::new(OnceLock::new());
        self.verification = Review {
            open: true,
            start: None,
            layer: None,
            focus: None,
            failed: Some(Failed {
                revision: self.revision,
                job: self.doc.active_job,
                page: self.doc.active_page,
                options: self.daily.options.clone(),
                scope: scope.clone(),
                epoch: self.machine_action_epoch(),
                profile: self.daily_profile_identity(),
                error,
                report: report.clone(),
                cancelled: cancelled.clone(),
            }),
        };
        let doc = self.doc.clone();
        let ctx = ctx.clone();
        let destination = report.clone();
        let spawned = std::thread::Builder::new()
            .name("checking artwork".into())
            .spawn(move || {
                let mut r = Report::default();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    r.inspect(&doc, &scope, &cancelled)
                }));
                if !matches!(result, Ok(Ok(()))) {
                    r.partial = true;
                }
                let _ = destination.set(r);
                ctx.request_repaint();
            });
        if spawned.is_err() {
            let _ = report.set(Report {
                partial: true,
                ..Default::default()
            });
        }
    }

    pub(super) fn review_start_warning(&mut self) -> bool {
        let Some(preview) = &self.preview else {
            return false;
        };
        if !preview.plan.verification.needs_confirmation() {
            return false;
        }
        self.verification = Review {
            open: true,
            start: Some((preview.plan.clone(), self.machine_action_epoch())),
            failed: None,
            layer: None,
            focus: None,
        };
        true
    }
    pub(super) fn can_confirm_verified_start(&self) -> bool {
        self.verification
            .start
            .as_ref()
            .is_some_and(|(plan, epoch)| {
                *epoch == self.machine_action_epoch()
                    && self.daily_preview_current()
                    && self
                        .preview
                        .as_ref()
                        .is_some_and(|p| Arc::ptr_eq(plan, &p.plan))
                    && !self.machine_busy()
                    && self.job.is_none()
            })
    }

    pub(super) fn verify_button(&mut self, ui: &mut egui::Ui, header: egui::Rect) {
        let ctx = ui.ctx().clone();
        let label = if self.job.is_some() {
            text(&ctx, "verify.busy")
        } else {
            let mut name = text(&ctx, "verify.button");
            if let Some(r) = self.current_report() {
                let n = r
                    .rows
                    .iter()
                    .filter(|x| x.kind != Kind::HiddenOutput)
                    .count();
                if self.verification.failed.is_some() && n == 0
                    || r.partial
                    || self.program_error().is_some()
                {
                    name.push_str(" !")
                } else {
                    name.push_str(&format!(" · {n}"))
                }
            }
            name
        };
        let rect = egui::Rect::from_min_max(
            egui::pos2(header.right() - 93., header.top() + 1.),
            header.max - egui::vec2(0., 1.),
        );
        let enabled = !self.menu_modal_open()
            && self.job.is_none()
            && !self.machine_busy()
            && self.import_job.is_none();
        let mut area = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        if !enabled {
            area.disable()
        }
        let response = area.put(rect, egui::Button::new(label).truncate());
        if enabled && response.clicked() {
            self.prepare_daily_action(&ctx, daily_processing::PreparationAction::Verify);
        }
    }
    fn program_error(&self) -> Option<&str> {
        self.preview
            .as_ref()?
            .bound
            .as_ref()?
            .as_ref()
            .err()
            .map(String::as_str)
    }

    fn finding_label(&self, layer: u64, id: u64) -> String {
        let label = self
            .doc
            .layer(layer)
            .map(|l| l.palette_label())
            .unwrap_or_default();
        let name = self
            .doc
            .active_objects()
            .find(|o| o.id == id)
            .map(|o| o.name.as_str())
            .unwrap_or("");
        format!("{label} · {name}  (#{id})")
    }
    fn show_finding(&self, ui: &mut egui::Ui, row: &Finding) {
        let ctx = ui.ctx().clone();
        let (severity, color) = match row.kind {
            Kind::Duplicate => ("verify.warn", ui.visuals().warn_fg_color),
            Kind::HiddenOutput => ("verify.info", ui.visuals().text_color()),
            _ => ("verify.error", ui.visuals().error_fg_color),
        };
        let msg = match row.kind {
            Kind::Duplicate => "verify.duplicate",
            Kind::HiddenOutput => "verify.hidden",
            Kind::Unassigned => "verify.unassigned",
            Kind::Image => "verify.image",
            Kind::Vector => "verify.vector",
            Kind::Open => "verify.open",
            Kind::Outside => "verify.outside",
            Kind::Collapsed => "verify.collapsed",
        };
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(color, egui::RichText::new(text(&ctx, severity)).strong());
            ui.label(self.finding_label(row.layer, row.object));
            if let Some((layer, object)) = row.other {
                ui.label("↔");
                ui.label(self.finding_label(layer, object));
            }
        });
        ui.label(text(&ctx, msg));
    }

    pub(super) fn verification_modal(&mut self, ctx: &egui::Context) {
        if self
            .verification
            .failed
            .as_ref()
            .is_some_and(|f| !self.failure_current(f))
        {
            self.verification = Default::default();
        }
        if !self.verification.open {
            return;
        }
        let report = self.current_report();
        let pending = report.is_none();
        let failed = self.verification.failed.as_ref();
        let starting = self.verification.start.is_some();
        let current = if starting {
            self.can_confirm_verified_start()
        } else {
            failed.is_some() || report.is_some()
        };
        let title = text(ctx, "verify.title");
        let (mut close, mut confirm) = (false, false);
        let mut navigation = None;
        let response =
            super::form_controls::named_dialog(ctx, egui::Id::new("check-job"), &title, |ui| {
                ui.set_width((ctx.screen_rect().width() - 60.).clamp(280., 640.));
                ui.heading(&title);
                let name = self
                    .doc
                    .active_page_record()
                    .map(|p| p.name.as_str())
                    .unwrap_or_default();
                let scope = if self.daily.options.selected_only {
                    "verify.selection"
                } else {
                    "verify.all"
                };
                ui.label(format!("{name}  ·  {}", text(ctx, scope)));
                ui.add_space(6.);
                egui::ScrollArea::vertical()
                    .max_height((ctx.screen_rect().height() - 190.).clamp(80., 415.))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if !current {
                            ui.label(text(ctx, "verify.stale"));
                            return;
                        }
                        if let Some(f) = failed {
                            ui.colored_label(
                                ui.visuals().error_fg_color,
                                text(ctx, "verify.missing"),
                            );
                            if report.is_none_or(|r| r.rows.is_empty()) {
                                ui.label(
                                    localization::preparation_failure_feedback(
                                        ctx, &self.doc, &f.error,
                                    )
                                    .0,
                                );
                            }
                            ui.collapsing(text(ctx, "ui_review.export_details"), |ui| {
                                ui.label(&f.error);
                            });
                        } else if let Some(e) = self.program_error() {
                            ui.colored_label(
                                ui.visuals().error_fg_color,
                                text(ctx, "verify.bound"),
                            );
                            ui.label(e);
                        } else if let Some(r) = report {
                            ui.strong(text(
                                ctx,
                                if r.rows.is_empty() && !r.partial {
                                    "verify.ok"
                                } else {
                                    "verify.plan"
                                },
                            ));
                        }
                        let Some(r) = report else {
                            ui.spinner();
                            ui.label(text(ctx, "verify.busy"));
                            return;
                        };
                        if self.daily.options.selected_only && !starting {
                            ui.label(text(ctx, "verify.scope_change"));
                        }
                        for (index, item) in r.rows.iter().enumerate().filter(|(_, r)| {
                            self.verification.layer.is_none_or(|id| affects(r, id))
                        }) {
                            self.show_finding(ui, item);
                            if starting {
                                continue;
                            }
                            ui.push_id(index, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    if ui
                                        .add_enabled(
                                            self.editing_pool.is_none(),
                                            egui::Button::new(text(
                                                ctx,
                                                if item.kind == Kind::Open {
                                                    "verify.ends"
                                                } else {
                                                    "verify.show"
                                                },
                                            )),
                                        )
                                        .clicked()
                                    {
                                        navigation = Some((*item, Follow::Show));
                                    }
                                    if ui
                                        .add_enabled(
                                            self.can_select_finding(item),
                                            egui::Button::new(text(ctx, "verify.select")),
                                        )
                                        .clicked()
                                    {
                                        navigation = Some((*item, Follow::Select));
                                    }
                                    if item.kind != Kind::Unassigned
                                        && ui.button(text(ctx, "verify.layer")).clicked()
                                    {
                                        navigation = Some((
                                            *item,
                                            Follow::Layer(
                                                self.verification.layer.unwrap_or(item.layer),
                                            ),
                                        ));
                                    }
                                })
                            });
                        }
                        if r.truncated {
                            ui.label(text(ctx, "verify.limit"));
                        }
                        if r.partial {
                            ui.colored_label(
                                ui.visuals().warn_fg_color,
                                text(ctx, "verify.partial"),
                            );
                        }
                        if r.excluded != 0 {
                            ui.label(format!("{} · {}", text(ctx, "verify.excluded"), r.excluded));
                        }
                        if failed.is_none() {
                            ui.add_space(6.);
                            ui.weak(text(ctx, "verify.scope"));
                        }
                    });
                ui.separator();
                super::editor_footer::EditorFooter::below(ui, |footer, ui| {
                    if starting {
                        let a = footer.actions_with_label(
                            ui,
                            current && self.program_error().is_none(),
                            "verify.confirm",
                        );
                        close = a.cancel;
                        confirm = a.apply;
                    } else {
                        close = footer.close(ui);
                    }
                });
            });
        if close || response.should_close() {
            self.verification.layer = None;
            self.verification.open = false;
            self.verification.start = None;
            if pending {
                self.verification = Default::default();
            }
        } else if let Some((item, action)) = navigation {
            self.follow_finding(ctx, item, action);
        } else if confirm && self.can_confirm_verified_start() {
            self.verification = Default::default();
            if !self.node_workbench_blocks_preparation(ctx) && !self.live_shape_blocks_output() {
                self.start_machine_snapshot(ctx);
            }
        }
    }
}

#[test]
fn verify807_show_is_navigation_only_and_select_is_explicit() {
    let ctx = egui::Context::default();
    let mut app = Studio::initialize(&ctx, false, None);
    let a = app
        .doc
        .add("Same", Geometry::Rectangle, [10., 10.], [20., 20.]);
    let b = app
        .doc
        .add("Same", Geometry::Rectangle, [10., 10.], [20., 20.]);
    let c = app
        .doc
        .add("Same", Geometry::Rectangle, [70., 40.], [10., 10.]);
    app.select_single(Some(c));
    let before = app.doc.clone();
    let proof = preview::calculate(app.doc.clone(), Arc::new(AtomicBool::new(false))).unwrap();
    app.install_daily_preview(&ctx, proof, app.revision, None)
        .unwrap();
    let f = app.current_report().unwrap().rows[0];
    assert_eq!(app.layer_findings(f.layer), 1);
    app.follow_finding(&ctx, f, Follow::Show);
    assert_eq!(app.selected_ids(), vec![c]);
    assert!(app.fit_area.unwrap().contains(kurbo::Point::new(20., 20.)));
    assert!(app.verification.focus.is_some());
    app.follow_finding(&ctx, f, Follow::Select);
    assert_eq!(app.selected_ids(), vec![a, b]);
    assert_eq!(app.doc, before);
    assert!(app.history.undo.is_empty());
    app.revision += 1;
    assert_eq!(app.layer_findings(f.layer), 0);
    app.select_single(Some(c));
    app.follow_finding(&ctx, f, Follow::Select);
    assert_eq!(app.selected_ids(), vec![c]);
}
