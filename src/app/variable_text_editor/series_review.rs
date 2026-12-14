//! Temporary series review: immutable worker inputs, explicit choices, one proposal.
use super::*;
use crate::{
    app::{
        editor_footer::EditorFooter,
        form_controls,
        localization::{text as tr, text_with},
    },
    variable_text::{
        update::Conflict,
        update_plan::{self, ChangeKind, Decision, DesiredItem, Request, Review},
    },
};
use std::{
    collections::HashMap,
    sync::{atomic::Ordering, Arc},
};

enum Reply {
    Review(Box<Review>),
    Proposal(Box<Document>),
    Error(String),
}
struct Job {
    cancel: Arc<AtomicBool>,
    receiver: mpsc::Receiver<Reply>,
    proposing: bool,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
pub(super) enum Action {
    None,
    Cancel,
    Apply(Box<Document>),
}
pub(super) struct SeriesReview {
    revision: u64,
    generation: u64,
    job: Option<Job>,
    review: Option<Arc<Review>>,
    decisions: HashMap<String, Decision>,
    proposal: Option<Box<Document>>,
    error: Option<String>,
}
impl SeriesReview {
    pub(super) fn new(
        document: Document,
        record: PersistedVariableTemplate,
        definition: PersistedVariableTemplate,
        batch: Arc<PreparedBatch>,
        relayout: bool,
        revision: u64,
        generation: u64,
    ) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let request = (|| {
                let mut items = Vec::with_capacity(batch.items.len());
                if batch.items.len() != batch.destinations.len() {
                    return Err("Incomplete variable destinations".to_owned());
                }
                for (item, destination) in batch.items.iter().zip(&batch.destinations) {
                    if stop.load(Ordering::Acquire) {
                        return Err("Variable update cancelled".to_owned());
                    }
                    items.push(DesiredItem::from_prepared(item.clone(), *destination));
                }
                Ok(Request {
                    document,
                    record,
                    definition,
                    items,
                    relayout,
                })
            })();
            let reply = match request.and_then(|request| update_plan::review(request, &stop)) {
                Ok(review) if !stop.load(Ordering::Acquire) => Reply::Review(Box::new(review)),
                Ok(_) => Reply::Error("Variable update cancelled".into()),
                Err(error) => Reply::Error(error),
            };
            let _ = sender.send(reply);
        });
        Self {
            revision,
            generation,
            job: Some(Job {
                cancel,
                receiver,
                proposing: false,
            }),
            review: None,
            decisions: HashMap::new(),
            proposal: None,
            error: None,
        }
    }
    pub(super) fn matches(&self, revision: u64, generation: u64) -> bool {
        self.revision == revision && self.generation == generation
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(job) = self.job.take() else {
            return;
        };
        match job.receiver.try_recv() {
            Ok(Reply::Review(review)) => self.review = Some(Arc::new(*review)),
            Ok(Reply::Proposal(proposal)) => self.proposal = Some(proposal),
            Ok(Reply::Error(error)) => self.error = Some(error),
            Err(mpsc::TryRecvError::Empty) => {
                self.job = Some(job);
                ctx.request_repaint_after(std::time::Duration::from_millis(30));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.error = Some(tr(ctx, "variable.update.worker_stopped"))
            }
        }
    }
    #[cfg(test)]
    pub(super) fn ready(&self) -> bool {
        self.review.is_some() && self.job.is_none()
    }
    #[cfg(test)]
    pub(super) fn confirm_conflicts(&mut self, choice: Decision) {
        for change in &self.review.as_ref().unwrap().changes {
            if change.conflict.is_some() {
                self.decisions.insert(change.key.clone(), choice);
            }
        }
        self.propose();
    }
    fn propose(&mut self) {
        let Some(review) = self.review.as_ref().cloned() else {
            return;
        };
        let decisions = self.decisions.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let reply = match review.propose(&decisions, &stop) {
                Ok(proposal) if !stop.load(Ordering::Acquire) => {
                    Reply::Proposal(Box::new(proposal))
                }
                Ok(_) => Reply::Error("Variable update cancelled".into()),
                Err(error) => Reply::Error(error),
            };
            let _ = sender.send(reply);
        });
        self.error = None;
        self.job = Some(Job {
            cancel,
            receiver,
            proposing: true,
        });
    }
    pub(super) fn show(&mut self, ctx: &egui::Context) -> Action {
        self.poll(ctx);
        // Escape wins even if a completed proposal arrived in this frame.
        if ctx.input(|input| input.key_pressed(Key::Escape)) {
            return Action::Cancel;
        }
        if let Some(proposal) = self.proposal.take() {
            return Action::Apply(proposal);
        }
        let mut cancel = false;
        let mut apply = false;
        let width = (ctx.screen_rect().width() - 64.).clamp(620., 940.);
        let height = (ctx.screen_rect().height() - 64.).clamp(380., 640.);
        let modal = egui::Modal::new(egui::Id::new("variable-update-review"))
            .frame(crate::app::form_controls::dialog_frame(ctx))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.set_height(height);
                ui.heading(tr(ctx, "variable.update.title"));
                let footer = EditorFooter::reserve(ui);
                let mut body = footer.body(ui);
                body.label(tr(ctx, "variable.update.help"));
                body.add_space(8.);
                if let Some(job) = &self.job {
                    body.horizontal(|ui| {
                        ui.spinner();
                        ui.label(tr(
                            ctx,
                            if job.proposing {
                                "variable.update.proposing"
                            } else {
                                "variable.update.comparing"
                            },
                        ));
                    });
                }
                if let Some(review) = &self.review {
                    body.horizontal_wrapped(|ui| {
                        for kind in [
                            ChangeKind::Added,
                            ChangeKind::Removed,
                            ChangeKind::Changed,
                            ChangeKind::Unchanged,
                            ChangeKind::Detached,
                        ] {
                            let count = review
                                .changes
                                .iter()
                                .filter(|change| change.kind == kind)
                                .count();
                            ui.label(format!("{}: {}", tr(ctx, kind_key(kind)), count));
                        }
                        let moved = review.changes.iter().filter(|change| change.moved).count();
                        ui.label(text_with(
                            ctx,
                            "variable.update.moved_count",
                            &[("count", moved.to_string())],
                        ));
                    });
                    if review.input_baselines_missing {
                        body.label(tr(ctx, "variable.update.refresh_older"));
                    }
                    let enabled = self.job.is_none();
                    body.add_space(8.);
                    let scroll = &body.spacing().scroll;
                    let available = (body.available_width()
                        - scroll.bar_width
                        - scroll.bar_inner_margin
                        - scroll.bar_outer_margin)
                        .max(0.);
                    let widths = [available * 0.22, available * 0.27, available * 0.51 - 16.];
                    body.horizontal(|ui| {
                        for (key, width) in [
                            "variable.update.change",
                            "variable.update.item",
                            "variable.update.decision",
                        ]
                        .into_iter()
                        .zip(widths)
                        {
                            cell(ui, width, 24., |ui| {
                                ui.strong(tr(ctx, key));
                            });
                        }
                    });
                    body.separator();
                    let remaining = (body.available_height()
                        - if self.error.is_some() { 192. } else { 0. })
                    .max(60.);
                    egui::ScrollArea::vertical()
                        .id_salt("variable-update-items")
                        .max_height(remaining)
                        .auto_shrink([false, false])
                        .show_rows(&mut body, 72., review.changes.len(), |ui, range| {
                            ui.add_enabled_ui(enabled, |ui| {
                                for index in range {
                                    let change = &review.changes[index];
                                    ui.horizontal_top(|ui| {
                                        cell(ui, widths[0], 72., |ui| {
                                            ui.label(tr(ctx, kind_key(change.kind)));
                                            if change.moved {
                                                ui.label(tr(ctx, "variable.update.moved"));
                                            }
                                        });
                                        cell(ui, widths[1], 72., |ui| {
                                            let label = change
                                                .row_index
                                                .map(|row| {
                                                    text_with(
                                                        ctx,
                                                        "variable.update.row",
                                                        &[("row", row.to_string())],
                                                    )
                                                })
                                                .unwrap_or_else(|| {
                                                    tr(ctx, "variable.update.detached_item")
                                                });
                                            ui.label(label);
                                            if let Some(ordinal) =
                                                change.key.rsplit(':').next().filter(|last| {
                                                    last.chars().all(|c| c.is_ascii_digit())
                                                })
                                            {
                                                ui.small(text_with(
                                                    ctx,
                                                    "variable.update.copy",
                                                    &[("copy", ordinal.to_owned())],
                                                ));
                                            }
                                        });
                                        cell(ui, widths[2], 72., |ui| {
                                            if let Some(conflict) = change.conflict {
                                                let reason = tr(ctx, conflict_key(conflict));
                                                let mut label = egui::text::LayoutJob::simple(
                                                    reason.clone(),
                                                    egui::TextStyle::Body.resolve(ui.style()),
                                                    ui.visuals().text_color(),
                                                    widths[2] - 12.,
                                                );
                                                label.wrap.max_rows = 1;
                                                label.wrap.break_anywhere = true;
                                                ui.add(egui::Label::new(label))
                                                    .on_hover_text(&reason);
                                                let mut choice =
                                                    self.decisions.get(&change.key).copied();
                                                egui::ComboBox::from_id_salt((
                                                    "variable-update-choice",
                                                    &change.key,
                                                ))
                                                .width(widths[2] - 12.)
                                                .selected_text(tr(
                                                    ctx,
                                                    match choice {
                                                        None => "variable.update.choose",
                                                        Some(Decision::Detach) => {
                                                            "variable.update.detach"
                                                        }
                                                        Some(Decision::Replace) => {
                                                            "variable.update.replace"
                                                        }
                                                    },
                                                ))
                                                .show_ui(ui, |ui| {
                                                    ui.selectable_value(
                                                        &mut choice,
                                                        None,
                                                        tr(ctx, "variable.update.choose"),
                                                    );
                                                    ui.selectable_value(
                                                        &mut choice,
                                                        Some(Decision::Detach),
                                                        tr(ctx, "variable.update.detach"),
                                                    );
                                                    if change.can_replace {
                                                        ui.selectable_value(
                                                            &mut choice,
                                                            Some(Decision::Replace),
                                                            tr(ctx, "variable.update.replace"),
                                                        );
                                                    }
                                                });
                                                match choice {
                                                    Some(value) => {
                                                        self.decisions
                                                            .insert(change.key.clone(), value);
                                                    }
                                                    None => {
                                                        self.decisions.remove(&change.key);
                                                    }
                                                }
                                            } else {
                                                ui.label(tr(ctx, "variable.update.no_conflict"));
                                            }
                                        });
                                    });
                                }
                            });
                        });
                }
                if let Some(error) = &self.error {
                    form_controls::error_details(&mut body, "variable.update.error", error);
                }
                let resolved = self.review.as_ref().is_some_and(|review| {
                    review.changes.iter().all(|change| {
                        change.conflict.is_none()
                            || self.decisions.get(&change.key).is_some_and(|choice| {
                                *choice == Decision::Detach || change.can_replace
                            })
                    })
                });
                let buttons = footer.actions(ui, resolved && self.job.is_none());
                cancel = buttons.cancel;
                apply = buttons.apply;
            });
        if cancel || modal.should_close() {
            return Action::Cancel;
        }
        if apply {
            self.propose();
            ctx.request_repaint();
        }
        Action::None
    }
}
fn cell<R>(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    contents: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::InnerResponse<R> {
    ui.allocate_ui_with_layout(
        Vec2::new(width, height),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            ui.set_min_height(height);
            contents(ui)
        },
    )
}
fn kind_key(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Added => "variable.update.added",
        ChangeKind::Removed => "variable.update.removed",
        ChangeKind::Changed => "variable.update.changed",
        ChangeKind::Unchanged => "variable.update.unchanged",
        ChangeKind::Detached => "variable.update.detached",
    }
}
fn conflict_key(conflict: Conflict) -> &'static str {
    match conflict {
        Conflict::MissingPart => "variable.update.missing_part",
        Conflict::ForeignOwnership => "variable.update.foreign",
        Conflict::InvalidPage => "variable.update.page",
        Conflict::ContentEdited => "variable.update.edited",
        Conflict::GroupEdited => "variable.update.group",
        Conflict::IndependentMovement => "variable.update.independent",
        Conflict::MissingBaseline => "variable.update.old_baseline",
        Conflict::DependentArtwork => "variable.update.dependent",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn escape_discards_a_ready_proposal_instead_of_publishing_it() {
        let ctx = egui::Context::default();
        let mut review = SeriesReview {
            revision: 1,
            generation: 1,
            job: None,
            review: None,
            decisions: HashMap::new(),
            proposal: Some(Box::new(Document::default())),
            error: None,
        };
        let mut action = Action::None;
        let _ = ctx.run(
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: Some(Key::Escape),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ctx| {
                action = review.show(ctx);
            },
        );
        assert!(matches!(action, Action::Cancel));
        assert!(review.proposal.is_some());
    }
    #[test]
    fn review_columns_keep_their_declared_width_and_align_headers_with_rows() {
        for locale in [
            crate::app::localization::UiLocale::English,
            crate::app::localization::UiLocale::Italian,
        ] {
            let ctx = egui::Context::default();
            crate::app::localization::set_locale(&ctx, locale);
            let mut header = Vec::new();
            let mut row = Vec::new();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1710., 1017.),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            for width in [180., 220., 400.] {
                                header.push(
                                    cell(ui, width, 24., |ui| {
                                        ui.strong(tr(ctx, "variable.update.item"))
                                    })
                                    .response
                                    .rect,
                                );
                            }
                        });
                        ui.horizontal_top(|ui| {
                            for width in [180., 220., 400.] {
                                row.push(
                                    cell(ui, width, 72., |ui| {
                                        ui.label(tr(ctx, "variable.update.changed"))
                                    })
                                    .response
                                    .rect,
                                );
                            }
                        });
                    });
                },
            );
            for (index, width) in [180., 220., 400.].into_iter().enumerate() {
                assert!(header[index].width() >= width);
                assert!(row[index].width() >= width);
                assert!((header[index].left() - row[index].left()).abs() < 0.01);
                assert!(row[index].height() >= 72.);
            }
            assert!(header[1].left() >= header[0].right());
            assert!(row[2].left() >= row[1].right());
        }
    }
}
