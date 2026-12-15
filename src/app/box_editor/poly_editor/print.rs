//! Staged, cancellable illustration export. The normal SVG path never receives labels.
use super::{host, tr, Model, PolyEditor, ResultRx};
use crate::{
    plan_export::DestinationReview,
    source_export::{self, SvgExportReview, VerifiedSvgExport},
};
use eframe::egui;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

enum Phase {
    Staging(
        ResultRx<VerifiedSvgExport>,
        SvgExportReview,
        DestinationReview,
    ),
    Saving(ResultRx<()>),
}
pub(super) struct Job {
    phase: Phase,
    cancel: Arc<AtomicBool>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl PolyEditor {
    pub(super) fn print_controls(
        &mut self,
        ui: &mut egui::Ui,
        m: &Arc<Model>,
        layout: &host::Layout,
    ) {
        self.print_page = self.print_page.min(layout.pages - 1);
        if layout.pages > 1 {
            egui::ComboBox::from_id_salt("print-page")
                .selected_text(format!("{} / {}", self.print_page + 1, layout.pages))
                .show_ui(ui, |ui| {
                    for i in 0..layout.pages {
                        ui.selectable_value(
                            &mut self.print_page,
                            i,
                            format!("{} / {}", i + 1, layout.pages),
                        );
                    }
                });
        }
        let title = tr(ui.ctx(), "poly.print");
        if !ui.button(&title).clicked() {
            return;
        }
        let prefix = if host::is_prototype(&m.design) {
            "prototype"
        } else if m.design.wood {
            "sample"
        } else {
            "net"
        };
        let Some(path) = rfd::FileDialog::new()
            .set_title(&title)
            .add_filter("SVG", &["svg"])
            .set_file_name(format!("{prefix}-{}.svg", self.print_page + 1))
            .save_file()
        else {
            return;
        };
        if !path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("svg"))
        {
            self.failure = Some(tr(ui.ctx(), "poly.error_io"));
            return;
        }
        let Ok(target) = DestinationReview::capture(path.clone(), true) else {
            self.failure = Some(tr(ui.ctx(), "poly.error_io"));
            return;
        };
        let Ok(review) = SvgExportReview::new(self.revision, path) else {
            self.failure = Some(tr(ui.ctx(), "poly.error_io"));
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        self.printing = Some(Job {
            phase: Phase::Staging(rx, review.clone(), target),
            cancel: cancel.clone(),
        });
        self.print_notice = None;
        self.failure = None;
        let wake = ui.ctx().clone();
        let m = m.clone();
        let layout = layout.clone();
        let page = self.print_page;
        std::thread::spawn(move || {
            let result = host::sheet_svg(&m, &layout, page)
                .and_then(|svg| source_export::stage_illustration(&svg, review, &cancel))
                .and_then(|file| file.verify_for_publication(&cancel));
            let _ = tx.send(result);
            wake.request_repaint();
        });
    }
    pub(super) fn poll_print(&mut self, ctx: &egui::Context, blocked: bool) {
        if blocked {
            return;
        }
        let Some(job) = &mut self.printing else {
            return;
        };
        match &job.phase {
            Phase::Staging(rx, review, target) => match rx.try_recv() {
                Ok(Ok(staged)) => {
                    let cancel = job.cancel.clone();
                    let wake = ctx.clone();
                    let review = review.clone();
                    let target = target.clone();
                    let (tx, rx) = mpsc::channel();
                    job.phase = Phase::Saving(rx);
                    std::thread::spawn(move || {
                        let _ = tx.send(
                            staged
                                .publish_reviewed(&review, &target, &cancel)
                                .map(|_| ()),
                        );
                        wake.request_repaint();
                    });
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => return,
                _ => self.failure = Some(tr(ctx, "poly.error_io")),
            },
            Phase::Saving(rx) => match rx.try_recv() {
                Ok(Ok(())) => self.print_notice = Some(tr(ctx, "poly.printed")),
                Err(mpsc::TryRecvError::Empty) => return,
                _ => self.failure = Some(tr(ctx, "poly.error_io")),
            },
        }
        self.printing = None;
    }
}
