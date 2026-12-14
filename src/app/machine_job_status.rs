//! Job feedback derived from existing runtime evidence; no completion authority.
use super::{localization, machine_status::StatusPresentation};
use crate::machine::{JobStatus, Progress};
use eframe::egui;

pub(super) fn annotate(
    ctx: &egui::Context,
    mut view: StatusPresentation,
    job: JobStatus,
    progress: &Progress,
) -> StatusPresentation {
    let key = match job {
        JobStatus::Running => "machine.lifecycle.running",
        JobStatus::AwaitingCompletion => "machine.job_waiting_final",
        JobStatus::Completed => "machine.job_completed",
    };
    view.summary = localization::text(ctx, key);
    let counts = localization::text_with(
        ctx,
        "machine.progress_acknowledged",
        &[
            ("acknowledged", progress.acknowledged_lines.to_string()),
            ("total", progress.total_lines.to_string()),
        ],
    );
    view.guidance = Some(match view.guidance {
        Some(guidance) => format!("{guidance}\n{counts}"),
        None => counts,
    });
    view
}

#[cfg(test)]
mod tests {
    use super::super::machine_status;
    use super::*;
    use crate::machine::RuntimeState;

    fn progress(ack: usize) -> Progress {
        Progress {
            total_lines: 10,
            fully_written_lines: 10,
            acknowledged_lines: ack,
            reserved_rx_bytes: 0,
        }
    }
    #[test]
    fn job558_localizes_the_reported_job_state_and_acknowledgements() {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            localization::set_locale(&ctx, locale);
            for (job, ack, key) in [
                (JobStatus::Running, 9, "machine.lifecycle.running"),
                (
                    JobStatus::AwaitingCompletion,
                    10,
                    "machine.job_waiting_final",
                ),
                (JobStatus::Completed, 10, "machine.job_completed"),
            ] {
                let base = StatusPresentation {
                    summary: String::new(),
                    detail: None,
                    guidance: None,
                };
                let view = annotate(&ctx, base, job, &progress(ack));
                assert_eq!(view.summary, localization::text(&ctx, key));
                assert!(!view.summary.contains("10 / 10"));
                assert!(view.guidance.unwrap().contains(&format!("{ack} / 10")));
            }
        }
    }

    #[test]
    fn job558_status_and_command_rectangles_remain_identical_without_wrapping() {
        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            for dark in [false, true] {
                for width in [280., 328., 370., 420.] {
                    for height in [24., 32.] {
                        let ctx = egui::Context::default();
                        localization::set_locale(&ctx, locale);
                        ctx.set_visuals(if dark {
                            egui::Visuals::dark()
                        } else {
                            egui::Visuals::light()
                        });
                        let mut anchor = None;
                        for (state, raw, job, ack) in [
                            (RuntimeState::Running, "Running", JobStatus::Running, 4),
                            (
                                RuntimeState::Running,
                                "Running",
                                JobStatus::AwaitingCompletion,
                                10,
                            ),
                            (
                                RuntimeState::Complete,
                                "Execution complete",
                                JobStatus::Completed,
                                10,
                            ),
                        ] {
                            let base =
                                machine_status::presentation(&ctx, raw, None, Some((state, raw)));
                            let view = annotate(&ctx, base, job, &progress(ack));
                            let mut rects = None;
                            for _ in 0..3 {
                                let _ = ctx.run(egui::RawInput::default(), |ctx| {
                                    egui::CentralPanel::default().show(ctx, |ui| {
                                        ui.set_width(width);
                                        ui.spacing_mut().item_spacing.y = 0.;
                                        let strip = ui
                                            .allocate_ui_with_layout(
                                                egui::vec2(width, height),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.set_min_height(height);
                                                    machine_status::compact(
                                                        ui,
                                                        StatusPresentation {
                                                            summary: view.summary.clone(),
                                                            detail: view.detail.clone(),
                                                            guidance: view.guidance.clone(),
                                                        },
                                                        false,
                                                    );
                                                },
                                            )
                                            .response
                                            .rect;
                                        let bar = ui
                                            .add(
                                                egui::ProgressBar::new(0.5)
                                                    .desired_width(width)
                                                    .desired_height(4.),
                                            )
                                            .rect;
                                        let buttons = ui
                                            .horizontal(|ui| {
                                                for label in ["Start", "Pause", "Stop"] {
                                                    ui.add_sized(
                                                        [75., 32.],
                                                        egui::Button::new(label),
                                                    );
                                                }
                                            })
                                            .response
                                            .rect;
                                        assert_eq!(strip.height(), height);
                                        rects = Some((strip, bar, buttons));
                                    });
                                });
                            }
                            if let Some(anchor) = anchor {
                                assert_eq!(rects.unwrap(), anchor);
                            } else {
                                anchor = rects;
                            }
                        }
                    }
                }
            }
        }
    }
}
