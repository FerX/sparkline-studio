//! Shared arrangement choices for toolbar and menu; document mutations use commands.
use super::*;
use crate::commands::{Alignment, ArtworkCommand, Axis};

#[cfg(test)]
thread_local! {
    static REFERENCE_MINIMA: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REFERENCE_KEYS: std::cell::RefCell<Vec<(u64, String)>> = const { std::cell::RefCell::new(Vec::new()) };
    static PANEL_COUNTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn alignment_choices() -> [(&'static str, ArtworkCommand); 7] {
    [
        (
            "arrange.left",
            ArtworkCommand::Align {
                axis: Axis::Horizontal,
                alignment: Alignment::Start,
            },
        ),
        (
            "arrange.center_x",
            ArtworkCommand::Align {
                axis: Axis::Horizontal,
                alignment: Alignment::Center,
            },
        ),
        (
            "arrange.right",
            ArtworkCommand::Align {
                axis: Axis::Horizontal,
                alignment: Alignment::End,
            },
        ),
        (
            "arrange.top",
            ArtworkCommand::Align {
                axis: Axis::Vertical,
                alignment: Alignment::Start,
            },
        ),
        (
            "arrange.center_y",
            ArtworkCommand::Align {
                axis: Axis::Vertical,
                alignment: Alignment::Center,
            },
        ),
        (
            "arrange.bottom",
            ArtworkCommand::Align {
                axis: Axis::Vertical,
                alignment: Alignment::End,
            },
        ),
        ("arrange.centers", ArtworkCommand::AlignCenters),
    ]
}
pub(super) fn alignment_label(node_mode: bool, key: &'static str) -> &'static str {
    if !node_mode {
        return key;
    }
    match key {
        "arrange.left" => "node.arrange.left",
        "arrange.center_x" => "node.arrange.center_x",
        "arrange.right" => "node.arrange.right",
        "arrange.top" => "node.arrange.top",
        "arrange.center_y" => "node.arrange.center_y",
        "arrange.bottom" => "node.arrange.bottom",
        "arrange.centers" => "node.arrange.centers",
        "arrange.distribute_x" => "node.arrange.distribute_x",
        "arrange.distribute_y" => "node.arrange.distribute_y",
        _ => key,
    }
}

#[derive(Default, PartialEq, Eq, Clone, Copy)]
enum ReferenceMode {
    #[default]
    Selection,
    Page,
    Object,
}
#[derive(Default)]
pub(super) struct ArrangementOptions {
    reference: ReferenceMode,
    key: Option<u64>,
    owner: Option<crate::document::ArtworkLocation>,
    scope: Option<crate::document::GroupId>,
    as_block: bool,
    gap: [f64; 2],
    /// Exact spacing queues everything together instead of row by row.
    single_line: bool,
}
pub(super) struct ArrangementJob {
    revision: u64,
    ids: Vec<u64>,
    owner: crate::document::ArtworkLocation,
    scope: Option<crate::document::GroupId>,
    panel_open: bool,
    pub(super) positioning_context: Option<(crate::machine::MachineProfile, Option<u64>)>,
    pub(super) nesting_recovery: Option<Box<super::nesting_editor::NestingEditor>>,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<crate::commands::Proposal, String>>,
}
impl Drop for ArrangementJob {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Studio {
    pub(super) fn clear_arrangement_reference(&mut self) {
        self.arrangement_options.key = None;
        self.arrangement_options.owner = None;
    }
    pub(super) fn cancel_arrangement(&mut self) {
        if let Some(job) = &self.arrangement_job {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }
    pub(super) fn start_arrangement(&mut self, command: ArtworkCommand) {
        if self.arrangement_job.is_some() || !self.selection_transform_available() {
            return;
        }
        self.finish_edit();
        self.cancel_drag();
        let ids = self.selected_ids();
        let document = self.doc.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let scope = self.current_group_scope();
        let worker_ids = ids.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        if let Err(error) = std::thread::Builder::new()
            .name("arrangement".into())
            .spawn(move || {
                let _ = tx.send(crate::commands::propose_in_scope(
                    &document,
                    &worker_ids,
                    command,
                    scope,
                    Some(&worker_cancel),
                ));
            })
        {
            self.fail_notice("command.notice.failed", error.to_string());
            return;
        }
        self.arrangement_job = Some(ArrangementJob {
            revision: self.revision,
            ids,
            owner: self.editing_location(),
            scope: self.current_group_scope(),
            panel_open: self.arrangement_panel_open,
            positioning_context: None,
            nesting_recovery: None,
            cancel,
            rx,
        });
        self.notice = localization::text_for(
            localization::locale_for_preference(self.preferences.display.language),
            "arrange.working",
        );
    }

    pub(super) fn start_nesting_fill_publication(
        &mut self,
        capture: Arc<crate::nesting_host::CapturedNestingDraft>,
        outcome: sparkline_nesting::NestOutcome,
        settings: crate::nesting_host::NestingSettings,
    ) -> bool {
        if self.arrangement_job.is_some() || !self.selection_transform_available() {
            self.fail_notice(
                "command.notice.failed",
                "Finish or cancel the current operation before applying the layout",
            );
            return false;
        }
        let document = self.doc.clone();
        let revision = self.revision;
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let (tx, rx) = mpsc::sync_channel(1);
        if let Err(error) = std::thread::Builder::new()
            .name("nesting-fill-publication".into())
            .spawn(move || {
                let result = crate::nesting_host::publish_layout_cancellable(
                    &document,
                    revision,
                    &capture,
                    &outcome,
                    &settings,
                    &worker_cancel,
                )
                .map(|p| crate::commands::Proposal {
                    document: p.document,
                    selection: p.selected_ids,
                });
                let _ = tx.send(result);
            })
        {
            self.fail_notice("command.notice.failed", error.to_string());
            return false;
        }
        self.arrangement_job = Some(ArrangementJob {
            revision,
            ids: self.selected_ids(),
            owner: self.editing_location(),
            scope: self.current_group_scope(),
            panel_open: self.arrangement_panel_open,
            positioning_context: None,
            nesting_recovery: None,
            cancel,
            rx,
        });
        self.notice = self.notice_text("nesting.fill.applying");
        true
    }
    pub(super) fn poll_arrangement(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.arrangement_job else {
            return;
        };
        let current = job.revision == self.revision
            && job.ids == self.selected_ids()
            && job.owner == self.editing_location()
            && job.scope == self.current_group_scope()
            && job.panel_open == self.arrangement_panel_open
            && self.selection_transform_available()
            && job
                .positioning_context
                .as_ref()
                .is_none_or(|(profile, epoch)| {
                    self.active_machine_profile().as_ref() == Some(profile)
                        && self.machine_action_epoch() == *epoch
                        && !self.machine_busy()
                        && (epoch.is_none() || self.positioning_work_position().is_ok())
                })
            && !ctx.input(|i| i.viewport().close_requested());
        if !current || ctx.input(|i| i.key_pressed(Key::Escape)) {
            job.cancel.store(true, Ordering::Relaxed);
        }
        let cancelled = job.cancel.load(Ordering::Relaxed);
        match job.rx.try_recv() {
            Ok(result) => {
                let mut completed = self.arrangement_job.take().unwrap();
                let recovery = completed.nesting_recovery.take();
                if cancelled {
                    self.notice = localization::text(ctx, "arrange.cancelled");
                    if current {
                        self.nesting_editor = recovery.map(|editor| *editor);
                    }
                } else {
                    match result {
                        Ok(proposal) => {
                            self.adopt_artwork_proposal(proposal);
                            if recovery.is_some() {
                                self.geometry_reads.borrow_mut().clear();
                                self.fit = true;
                            }
                        }
                        Err(error) => {
                            self.nesting_editor = recovery.map(|mut editor| {
                                editor.publication_error(error.clone());
                                *editor
                            });
                            self.fail_notice("command.notice.failed", error);
                        }
                    }
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                let mut completed = self.arrangement_job.take().unwrap();
                if current {
                    self.nesting_editor = completed.nesting_recovery.take().map(|editor| *editor);
                }
                self.notice = localization::text(
                    ctx,
                    if cancelled {
                        "arrange.cancelled"
                    } else {
                        "arrange.worker_failed"
                    },
                );
            }
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(16));
            }
        }
    }
}

impl Studio {
    fn arrangement_key_candidates(
        &self,
        owner: crate::document::ArtworkLocation,
    ) -> Vec<(u64, String)> {
        use std::collections::{HashMap, HashSet};
        let scope = self.current_group_scope();
        let members = scope.and_then(|id| {
            self.doc
                .groups
                .iter()
                .find(|g| g.id == id)
                .map(|g| g.member_ids.iter().copied().collect::<HashSet<_>>())
        });
        // Only direct children are units. The first object in document order
        // places a group in the list, but its smallest member ID is the key.
        let mut units = HashMap::new();
        for group in self
            .doc
            .groups
            .iter()
            .filter(|g| g.location == owner && g.parent_id == scope)
        {
            for &id in &group.member_ids {
                units.insert(id, group);
            }
        }
        let mut seen = HashSet::new();
        self.doc
            .objects
            .iter()
            .filter(|o| {
                o.location == owner && members.as_ref().is_none_or(|ids| ids.contains(&o.id))
            })
            .filter_map(|o| {
                let Some(group) = units.get(&o.id) else {
                    return Some((o.id, o.name.clone()));
                };
                if !seen.insert(group.id) {
                    return None;
                }
                #[cfg(test)]
                REFERENCE_MINIMA.set(REFERENCE_MINIMA.get() + 1);
                Some((*group.member_ids.iter().min()?, group.name.clone()))
            })
            .collect()
    }
    /// Compact inspector; action labels live in tooltips and accessibility.
    pub(super) fn arrangement_panel_ui(&mut self, ui: &mut egui::Ui) {
        use super::localization::text;
        use crate::commands::ArrangementReference;
        let ctx = ui.ctx().clone();
        ui.spacing_mut().item_spacing.y = 4.;
        let owner = self.editing_location();
        let scope = self.current_group_scope();
        if self.arrangement_options.owner != Some(owner) || self.arrangement_options.scope != scope
        {
            self.arrangement_options.scope = scope;
            self.arrangement_options.owner = Some(owner);
            self.arrangement_options.key = None;
        }
        let busy = self.arrangement_job.is_some();
        let old_reference = self.arrangement_options.reference;
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(text(&ctx, "arrange.reference"));
                egui::ComboBox::from_id_salt("arrangement-reference")
                    .width(185.)
                    .selected_text(text(
                        &ctx,
                        match self.arrangement_options.reference {
                            ReferenceMode::Selection => "arrange.selection_bounds",
                            ReferenceMode::Page => "arrange.page_reference",
                            ReferenceMode::Object => "arrange.key_reference",
                        },
                    ))
                    .show_ui(ui, |ui| {
                        for (mode, key) in [
                            (ReferenceMode::Selection, "arrange.selection_bounds"),
                            (ReferenceMode::Page, "arrange.page_reference"),
                            (ReferenceMode::Object, "arrange.key_reference"),
                        ] {
                            ui.selectable_value(
                                &mut self.arrangement_options.reference,
                                mode,
                                text(&ctx, key),
                            );
                        }
                    });
            });
            if self.arrangement_options.reference == ReferenceMode::Object {
                let candidates = self.arrangement_key_candidates(owner);
                if self
                    .arrangement_options
                    .key
                    .is_some_and(|key| !candidates.iter().any(|(id, _)| *id == key))
                {
                    self.arrangement_options.key = None;
                }
                #[cfg(test)]
                REFERENCE_KEYS.with(|keys| keys.borrow_mut().clone_from(&candidates));
                let current = candidates
                    .iter()
                    .find(|(id, _)| Some(*id) == self.arrangement_options.key);
                let name = current.map_or_else(
                    || text(&ctx, "arrange.choose_key"),
                    |(_, name)| name.clone(),
                );
                egui::ComboBox::from_id_salt("arrangement-key")
                    .truncate()
                    .width(ui.available_width() - 12.)
                    .selected_text(egui::RichText::new(&name))
                    .show_ui(ui, |ui| {
                        ui.set_max_width(300.);
                        for (id, name) in candidates {
                            ui.selectable_value(&mut self.arrangement_options.key, Some(id), &name)
                                .on_hover_text(&name);
                        }
                    })
                    .response
                    .on_hover_text(&name);
            }
            if self.arrangement_options.reference == ReferenceMode::Selection {
                self.arrangement_options.as_block = false;
            }
            ui.add_enabled_ui(
                self.arrangement_options.reference != ReferenceMode::Selection,
                |ui| {
                    ui.checkbox(
                        &mut self.arrangement_options.as_block,
                        text(&ctx, "arrange.as_block"),
                    )
                    .on_hover_text(text(&ctx, "arrange.as_block_hint"));
                },
            );
        });
        if old_reference != self.arrangement_options.reference {
            self.cancel_arrangement();
        }
        ui.add_space(6.);
        super::form_controls::section(ui, "arrange.align");
        let reference = match self.arrangement_options.reference {
            ReferenceMode::Selection => Some(ArrangementReference::Selection),
            ReferenceMode::Page => match owner {
                crate::document::ArtworkLocation::Page(id) => Some(ArrangementReference::Page(id)),
                _ => None,
            },
            ReferenceMode::Object => self
                .arrangement_options
                .key
                .filter(|id| {
                    self.doc
                        .objects
                        .iter()
                        .any(|o| o.id == *id && o.location == owner)
                })
                .map(ArrangementReference::Object),
        };
        // Only the count is shared. Starting a worker must still disable later buttons.
        let units = self.panel_arrangement_units();
        let mut align_reason = self.panel_arrangement_reason(
            units,
            if matches!(reference, Some(ArrangementReference::Selection)) {
                2
            } else {
                1
            },
        );
        if reference.is_none() {
            align_reason = Some(
                if self.arrangement_options.reference == ReferenceMode::Page {
                    "arrange.need_page"
                } else {
                    "arrange.choose_key"
                },
            );
        }
        if self.arrangement_options.as_block
            && matches!(reference,Some(ArrangementReference::Object(id)) if self.selected_ids().contains(&id))
        {
            align_reason = Some("arrange.key_outside_block");
        }
        let choices = alignment_choices();
        for (label, indices) in [
            ("arrange.horizontal", &[0, 1, 2, 6][..]),
            ("arrange.vertical", &[3, 4, 5][..]),
        ] {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.;
                super::form_controls::label_cell(ui, text(&ctx, label), 96.);
                for &index in indices {
                    let (key, _) = &choices[index];
                    let axis = if index == 6 {
                        None
                    } else if index < 3 {
                        Some(Axis::Horizontal)
                    } else {
                        Some(Axis::Vertical)
                    };
                    let alignment = if index == 6 {
                        Alignment::Center
                    } else {
                        match index % 3 {
                            0 => Alignment::Start,
                            1 => Alignment::Center,
                            _ => Alignment::End,
                        }
                    };
                    self.arrangement_panel_icon(
                        ui,
                        index,
                        key,
                        ArtworkCommand::AlignTo {
                            axis,
                            alignment,
                            reference: reference.unwrap_or_default(),
                            as_block: self.arrangement_options.as_block,
                        },
                        align_reason,
                    );
                }
            });
        }
        if let Some(reason) = align_reason {
            ui.small(text(&ctx, reason));
        }
        ui.add_space(8.);
        ui.separator();
        super::form_controls::section(ui, "arrange.distribute");
        ui.horizontal_wrapped(|ui| {
            super::form_controls::label_cell(ui, text(&ctx, "arrange.centers_label"), 96.);
            for (index, axis, key) in [
                (7, Axis::Horizontal, "arrange.distribute_x"),
                (8, Axis::Vertical, "arrange.distribute_y"),
            ] {
                self.arrangement_panel_icon(
                    ui,
                    index,
                    key,
                    ArtworkCommand::Distribute { axis },
                    self.panel_arrangement_reason(units, 3),
                );
            }
        });
        ui.horizontal_wrapped(|ui| {
            super::form_controls::label_cell(ui, text(&ctx, "arrange.gaps_label"), 96.);
            for (index, axis, key) in [
                (11, Axis::Horizontal, "arrange.equal_gaps_x"),
                (12, Axis::Vertical, "arrange.equal_gaps_y"),
            ] {
                self.arrangement_panel_icon(
                    ui,
                    index,
                    key,
                    ArtworkCommand::DistributeGaps {
                        axis,
                        gap_mm: None,
                        single_line: true,
                    },
                    self.panel_arrangement_reason(units, 3),
                );
            }
        });
        ui.add_space(8.);
        ui.separator();
        ui.label(super::typography::emphasis(
            ui,
            text(&ctx, "arrange.exact_gap"),
        ))
        .on_hover_text(text(&ctx, "arrange.gap_anchor_hint"));
        for (slot, index, axis, key, label) in [
            (
                0,
                13,
                Axis::Horizontal,
                "arrange.apply_gap_x",
                "arrange.horizontal",
            ),
            (
                1,
                14,
                Axis::Vertical,
                "arrange.apply_gap_y",
                "arrange.vertical",
            ),
        ] {
            ui.horizontal_wrapped(|ui| {
                super::form_controls::label_cell(ui, text(&ctx, label), 96.);
                ui.add_enabled_ui(!busy, |ui| {
                    super::form_controls::numeric_field(
                        ui,
                        super::numeric_stepper::DragValue::new(
                            &mut self.arrangement_options.gap[slot],
                        )
                        .range(0. ..=f64::MAX)
                        .clamp_existing_to_range(false)
                        .speed(0.1)
                        .max_decimals(6)
                        .suffix(" mm"),
                        120.,
                    );
                });
                self.arrangement_panel_icon(
                    ui,
                    index,
                    key,
                    ArtworkCommand::DistributeGaps {
                        axis,
                        gap_mm: Some(self.arrangement_options.gap[slot]),
                        single_line: self.arrangement_options.single_line,
                    },
                    self.panel_arrangement_reason(units, 2),
                );
            });
        }
        ui.add_enabled_ui(!busy, |ui| {
            ui.checkbox(
                &mut self.arrangement_options.single_line,
                text(&ctx, "arrange.gap_single_line"),
            )
            .on_hover_text(text(&ctx, "arrange.gap_single_line_hint"));
        });
        ui.add_space(8.);
        ui.separator();
        ui.label(super::typography::emphasis(
            ui,
            text(&ctx, "arrange.equal_size"),
        ))
        .on_hover_text(text(&ctx, "arrange.match_hint"));
        ui.horizontal_wrapped(|ui| {
            for (index, axis, key) in [
                (9, Axis::Horizontal, "arrange.match_width"),
                (10, Axis::Vertical, "arrange.match_height"),
            ] {
                self.arrangement_panel_icon(
                    ui,
                    index,
                    key,
                    ArtworkCommand::MatchSize { axis },
                    self.panel_arrangement_reason(units, 2),
                );
            }
        });
        if busy {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(text(&ctx, "arrange.working"));
                if ui.button(text(&ctx, "arrange.cancel")).clicked() {
                    self.cancel_arrangement();
                }
            });
        }
    }
    fn panel_arrangement_units(&self) -> Result<usize, &'static str> {
        if self.arrangement_job.is_some() {
            return Err("arrange.working");
        }
        if !self.selection_transform_available() {
            return Err("arrange.finish_editor");
        }
        let mut ids = self.selected_ids();
        if ids.is_empty() {
            return Err("arrange.need_one");
        }
        // selected_ids puts the primary first. Sort only this temporary count input.
        ids.sort_unstable();
        let owner = self.editing_location();
        if self
            .doc
            .objects
            .iter()
            .any(|o| o.location != owner && ids.binary_search(&o.id).is_ok())
        {
            return Err("arrange.same_owner");
        }
        #[cfg(test)]
        PANEL_COUNTS.set(PANEL_COUNTS.get() + 1);
        crate::commands::arrangement_unit_count_in(&self.doc, &ids, self.current_group_scope())
            .map_err(|_| "arrange.complete_groups")
    }
    fn panel_arrangement_reason(
        &self,
        units: Result<usize, &'static str>,
        minimum: usize,
    ) -> Option<&'static str> {
        if self.arrangement_job.is_some() {
            return Some("arrange.working");
        }
        match units {
            Err(reason) => Some(reason),
            Ok(count) if count < minimum => Some(if minimum == 3 {
                "arrange.need_three"
            } else {
                "arrange.need_two"
            }),
            _ => None,
        }
    }
    fn arrangement_panel_icon(
        &mut self,
        ui: &mut egui::Ui,
        index: usize,
        key: &str,
        command: ArtworkCommand,
        reason: Option<&str>,
    ) {
        let title = super::localization::text(ui.ctx(), key);
        let tooltip = match reason {
            Some(reason) => format!("{title}\n{}", super::localization::text(ui.ctx(), reason)),
            None => title,
        };
        let response = super::icons::button(
            ui,
            &format!("arrangement-{index}"),
            &tooltip,
            reason.is_none(),
            false,
            super::ui::TOOL_BLUE,
            Vec2::splat(32.),
        );
        #[cfg(test)]
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                egui::Id::new(("arrangement-panel-action", index)),
                response.rect,
            )
        });
        if response.clicked() {
            self.apply_artwork(command);
        }
    }
    pub(super) fn arrangement_reason(&self, minimum: usize) -> Option<&'static str> {
        if self.node_editor.is_some() {
            return self.node_arrangement_reason(minimum);
        }
        if !self.selection_transform_available() {
            return Some("arrange.finish_editor");
        }
        let required = if minimum == 3 {
            "arrange.need_three"
        } else {
            "arrange.need_two"
        };
        let Some(selection) = self.numeric_selection() else {
            return Some(required);
        };
        match crate::commands::arrangement_unit_count_in(
            &self.doc,
            &selection.ids,
            self.current_group_scope(),
        ) {
            Err(_) => Some("arrange.complete_groups"),
            Ok(count) if count < minimum => Some(required),
            Ok(_) => None,
        }
    }
    pub(super) fn grouping_available(&self, ungroup: bool) -> bool {
        if !self.selection_transform_available() {
            return false;
        }
        let Some(selection) = self.numeric_selection() else {
            return false;
        };
        if ungroup {
            let scope = self.current_group_scope();
            self.doc.groups.iter().any(|g| {
                (scope.is_none() || g.parent_id == scope)
                    && g.member_ids
                        .iter()
                        .all(|id| selection.ids.binary_search(id).is_ok())
            })
        } else {
            self.doc
                .regroup_unit_count_in(
                    &selection.ids,
                    self.current_group_scope()
                        .or_else(|| self.doc.group_parent_for_selection(&selection.ids)),
                )
                .is_ok_and(|count| count >= 2)
        }
    }

    fn grouping_reason(&self, ungroup: bool) -> Option<&'static str> {
        if self.grouping_available(ungroup) {
            None
        } else if !self.selection_transform_available() {
            Some("arrange.finish_editor")
        } else {
            Some(if ungroup {
                "arrange.need_group"
            } else {
                "arrange.need_ungrouped"
            })
        }
    }
    pub(super) fn object_in_group_scope(&self, object: u64) -> bool {
        self.current_group_scope().is_none_or(|id| {
            self.doc
                .groups
                .iter()
                .any(|group| group.id == id && group.member_ids.contains(&object))
        })
    }
    pub(super) fn current_group_scope(&self) -> Option<crate::document::GroupId> {
        self.group_scope.filter(|id| {
            self.doc
                .groups
                .iter()
                .any(|g| g.id == *id && g.location == self.editing_location())
        })
    }
    fn selected_group_unit(&self) -> Option<crate::document::GroupId> {
        if self.doc.groups.is_empty() {
            return None;
        }
        let mut ids = self.selected_ids();
        ids.sort_unstable();
        let scope = self.current_group_scope();
        let owner = self.editing_location();
        self.doc
            .groups
            .iter()
            .find(|g| {
                g.source.is_none()
                    && g.parent_id == scope
                    && g.location == owner
                    && g.member_ids.len() == ids.len()
                    && g.member_ids.iter().all(|id| ids.binary_search(id).is_ok())
            })
            .map(|g| g.id)
    }
    pub(super) fn group_navigation_ui(&mut self, ui: &mut egui::Ui) {
        let scope = self.current_group_scope();
        self.group_scope = scope;
        let enter = self.selected_group_unit();
        if scope.is_none() && enter.is_none() {
            return;
        }
        if let Some(id) = scope {
            if let Some(group) = self.doc.groups.iter().find(|g| g.id == id) {
                ui.label(&group.name);
            }
        }
        let idle = self.document_editors_idle()
            && self.import_job.is_none()
            && self.import_review.is_none();
        if ui
            .add_enabled(
                idle && enter.is_some(),
                egui::Button::new(localization::text(ui.ctx(), "groups.enter")),
            )
            .clicked()
        {
            self.group_scope = enter;
            self.select_single(None);
        }
        if scope.is_some()
            && ui
                .add_enabled(
                    idle,
                    egui::Button::new(localization::text(ui.ctx(), "groups.exit")),
                )
                .clicked()
        {
            let group = self
                .doc
                .groups
                .iter()
                .find(|g| Some(g.id) == scope)
                .cloned();
            if let Some(group) = group {
                self.group_scope = group.parent_id;
                self.selection = group.member_ids.iter().copied().collect();
                self.selected = group.member_ids.first().copied();
            }
        }
    }
    pub(super) fn grouping_menu(&mut self, ui: &mut egui::Ui) {
        for (ungroup, key, command) in [
            (false, "arrange.group", ArtworkCommand::Group),
            (true, "arrange.ungroup", ArtworkCommand::Ungroup),
        ] {
            let reason = self.grouping_reason(ungroup);
            let response = ui
                .add_enabled(
                    reason.is_none(),
                    egui::Button::new(super::localization::text(ui.ctx(), key)),
                )
                .on_hover_text(super::localization::text(
                    ui.ctx(),
                    if ungroup {
                        "arrange.ungroup_help"
                    } else {
                        "arrange.group_help"
                    },
                ))
                .on_disabled_hover_text(super::localization::text(
                    ui.ctx(),
                    reason.unwrap_or("arrange.need_group"),
                ));
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    egui::Id::new(("grouping-overflow-test", ungroup)),
                    response.rect,
                )
            });
            if response.clicked() {
                self.apply_artwork(command);
                ui.close_menu();
            }
        }
        self.group_navigation_ui(ui);
    }
    pub(super) fn grouping_toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, size: Vec2) {
        for (ungroup, icon, key, command) in [
            (false, "group", "arrange.group", ArtworkCommand::Group),
            (true, "ungroup", "arrange.ungroup", ArtworkCommand::Ungroup),
        ] {
            let reason = self.grouping_reason(ungroup);
            let response = super::icons::button(
                ui,
                icon,
                &format!(
                    "{}\n{}",
                    super::ui::toolbar_action_tooltip(
                        ctx,
                        key,
                        reason.is_none(),
                        reason.unwrap_or("arrange.need_group")
                    ),
                    super::localization::text(
                        ctx,
                        if ungroup {
                            "arrange.ungroup_help"
                        } else {
                            "arrange.group_help"
                        }
                    )
                ),
                reason.is_none(),
                false,
                super::ui::TOOL_BLUE,
                size,
            );
            #[cfg(test)]
            ctx.data_mut(|data| {
                data.insert_temp(
                    egui::Id::new(("grouping-toolbar-test", ungroup)),
                    response.rect,
                )
            });
            if response.clicked() {
                self.apply_artwork(command);
            }
        }
    }
    pub(super) fn distribution_size_choices_ui(&mut self, ui: &mut egui::Ui, size_mode: bool) {
        super::icons::menu_row_style(ui);
        let keys = if size_mode {
            ["arrange.match_width", "arrange.match_height"]
        } else {
            ["arrange.distribute_x", "arrange.distribute_y"]
        };
        let labels = keys.map(|key| {
            super::localization::text(ui.ctx(), alignment_label(self.node_editor.is_some(), key))
        });
        let width =
            super::menu_style::content_width(ui, labels.iter().map(String::as_str), false, false);
        ui.set_width(if self.node_editor.is_some() {
            width.max(240.)
        } else {
            width
        });
        if self.node_editor.is_some() && !size_mode {
            ui.small(super::localization::text(
                ui.ctx(),
                "node.arrange.spacing_help",
            ));
            ui.separator();
        }
        let reason = if size_mode && self.node_editor.is_some() {
            Some("node.arrange.finish_gesture")
        } else {
            self.arrangement_reason(if size_mode { 2 } else { 3 })
        };
        let enabled = reason.is_none();
        for axis in [Axis::Horizontal, Axis::Vertical] {
            let horizontal = matches!(axis, Axis::Horizontal);
            let key = match (size_mode, horizontal) {
                (false, true) => "arrange.distribute_x",
                (false, false) => "arrange.distribute_y",
                (true, true) => "arrange.match_width",
                (true, false) => "arrange.match_height",
            };
            let response = ui.add_enabled(
                enabled,
                egui::Button::new(super::localization::text(
                    ui.ctx(),
                    alignment_label(self.node_editor.is_some(), key),
                )),
            );
            let response = response.on_disabled_hover_text(super::localization::text(
                ui.ctx(),
                reason.unwrap_or("arrange.need_two"),
            ));
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(
                    egui::Id::new(("arrangement-choice-test", key)),
                    response.rect,
                )
            });
            if response.clicked() {
                self.apply_artwork(if size_mode {
                    ArtworkCommand::MatchSize { axis }
                } else {
                    ArtworkCommand::Distribute { axis }
                });
                ui.memory_mut(|memory| memory.close_popup());
                ui.close_menu();
            }
        }
    }
    pub(super) fn distribution_size_disclosures(&mut self, ui: &mut egui::Ui) {
        for (size_mode, key) in [(false, "arrange.distribute"), (true, "arrange.equal_size")] {
            let title = super::localization::text(
                ui.ctx(),
                alignment_label(self.node_editor.is_some(), key),
            );
            super::menu_style::disclosure(ui, &title, key, |ui| {
                self.distribution_size_choices_ui(ui, size_mode);
            });
        }
    }
    pub(super) fn alignment_choices_ui(&mut self, ui: &mut egui::Ui) -> Option<egui::Id> {
        super::icons::menu_row_style(ui);
        let labels = alignment_choices().map(|(key, _)| {
            super::localization::text(ui.ctx(), alignment_label(self.node_editor.is_some(), key))
        });
        let width =
            super::menu_style::content_width(ui, labels.iter().map(String::as_str), false, false);
        ui.set_width(if self.node_editor.is_some() {
            width.max(240.)
        } else {
            width
        });
        self.node_arrangement_reference_ui(ui);
        let reason = self.arrangement_reason(2);
        let enabled = reason.is_none();
        let mut last = None;
        for (key, command) in alignment_choices() {
            let response = ui.add_enabled(
                enabled,
                egui::Button::new(super::localization::text(
                    ui.ctx(),
                    alignment_label(self.node_editor.is_some(), key),
                )),
            );
            let response = response.on_disabled_hover_text(super::localization::text(
                ui.ctx(),
                reason.unwrap_or("arrange.need_two"),
            ));
            if response.enabled() {
                last = Some(response.id);
            }
            #[cfg(test)]
            ui.ctx().data_mut(|data| {
                data.insert_temp(egui::Id::new(("alignment-choice-test", key)), response.rect)
            });
            if response.clicked() {
                self.apply_artwork(command);
                ui.memory_mut(|memory| memory.close_popup());
                ui.close_menu();
            }
        }
        last
    }
    /// Set the exact-spacing draft and dispatch what its apply button dispatches.
    pub(super) fn press_exact_gap(&mut self, axis: Axis, gap: f64, single_line: bool) {
        let slot = usize::from(matches!(axis, Axis::Vertical));
        self.arrangement_options.gap[slot] = gap;
        self.arrangement_options.single_line = single_line;
        self.apply_artwork(ArtworkCommand::DistributeGaps {
            axis,
            gap_mm: Some(gap),
            single_line,
        });
    }
    pub(super) fn open_arrangement_panel(&mut self) {
        if !self.selection_transform_available() {
            return;
        }
        self.finish_edit();
        self.begin_editor(EditorKind::Arrangement);
        self.arrangement_panel_open = true;
    }
    pub(super) fn arrangement_sidebar(&mut self, ctx: &egui::Context) {
        let mut close = false;
        super::ui::side_panel(ctx, &self.preferences.panels, "preparation").show(ctx, |ui| {
            super::ui::header(ui, &super::localization::text(ctx, "arrange.panel_title"));
            let footer = super::editor_footer::EditorFooter::reserve(ui);
            let mut body = footer.body(ui);
            egui::ScrollArea::vertical()
                .id_salt("arrangement-inspector")
                .show(&mut body, |ui| {
                    self.arrangement_panel_ui(ui);
                });
            close = footer.close(ui);
        });
        if close {
            self.cancel_arrangement();
            self.arrangement_panel_open = false;
        }
    }
    pub(super) fn alignment_toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, size: Vec2) {
        if self.node_editor.is_some() {
            let popup = ui.id().with("node-alignment-toolbar-popup");
            let reason = self.node_arrangement_reason(1);
            let response = super::icons::button(
                ui,
                "align",
                &super::localization::text(ctx, "node.arrange.title"),
                reason.is_none(),
                ui.memory(|m| m.is_popup_open(popup)),
                super::ui::TOOL_BLUE,
                size,
            )
            .on_disabled_hover_text(super::localization::text(
                ctx,
                reason.unwrap_or("node.arrange.need_two"),
            ));
            #[cfg(test)]
            ctx.data_mut(|data| {
                data.insert_temp(egui::Id::new("alignment-toolbar-test"), response.rect)
            });
            if response.clicked() {
                ui.memory_mut(|m| m.toggle_popup(popup));
            }
            egui::popup::popup_below_widget(
                ui,
                popup,
                &response,
                egui::popup::PopupCloseBehavior::CloseOnClickOutside,
                |ui| self.alignment_choices_ui(ui),
            );
            return;
        }
        let enabled = self.selection_transform_available();
        let response = super::icons::button(
            ui,
            "align",
            &super::localization::text(ctx, "arrange.panel_title"),
            enabled,
            self.arrangement_panel_open,
            super::ui::TOOL_BLUE,
            size,
        )
        .on_disabled_hover_text(super::localization::text(ctx, "arrange.finish_editor"));
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("alignment-toolbar-test"), response.rect)
        });
        if response.clicked() {
            if self.arrangement_panel_open {
                self.arrangement_panel_open = false;
            } else {
                self.open_arrangement_panel();
            }
        }
    }

    pub(super) fn distribution_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        size: Vec2,
    ) {
        let reason = self.arrangement_reason(3);
        let popup = ui.id().with("distribution-toolbar-popup");
        let key = if self.node_editor.is_some() {
            "node.arrange.distribute"
        } else {
            "arrange.distribute"
        };
        let response = super::icons::button(
            ui,
            "distribute",
            &super::localization::text(ctx, key),
            reason.is_none(),
            ui.memory(|m| m.is_popup_open(popup)),
            super::ui::TOOL_BLUE,
            size,
        )
        .on_disabled_hover_text(super::localization::text(
            ctx,
            reason.unwrap_or("arrange.need_three"),
        ));
        #[cfg(test)]
        ctx.data_mut(|data| {
            data.insert_temp(egui::Id::new("distribution-toolbar-test"), response.rect)
        });
        if response.clicked() {
            ui.memory_mut(|m| m.toggle_popup(popup));
        }
        egui::popup::popup_below_widget(
            ui,
            popup,
            &response,
            egui::popup::PopupCloseBehavior::CloseOnClickOutside,
            |ui| self.distribution_size_choices_ui(ui, false),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (Studio, egui::Context) {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut app = Studio::initialize(&ctx, false, None);
        let a = app
            .doc
            .add("A", Geometry::Rectangle, [10., 20.], [30., 10.]);
        let b = app.doc.add("B", Geometry::Ellipse, [70., 50.], [20., 20.]);
        app.select_single(Some(a));
        app.selection.insert(b);
        (app, ctx)
    }
    fn scoped_fixture() -> (Studio, egui::Context, u64) {
        let (mut app, ctx) = fixture();
        let owner = app.editing_location();
        // Keep the first two objects from the fixture outside the active group.
        for (name, x) in [("A1", 20.), ("A2", 40.), ("Anchor", 100.), ("Left", 5.)] {
            app.doc.add(name, Geometry::Rectangle, [x, 10.], [10., 10.]);
        }
        let parent = app
            .doc
            .create_group(owner, "Parent", &[3, 4, 5, 6])
            .unwrap();
        app.doc
            .create_subgroup(owner, "Pair", &[3, 4], Some(parent))
            .unwrap();
        app.group_scope = Some(parent);
        app.select_single(Some(3));
        app.selection.insert(4);
        (app, ctx, 5)
    }

    fn align_left_to(id: u64, as_block: bool) -> ArtworkCommand {
        ArtworkCommand::AlignTo {
            axis: Some(Axis::Horizontal),
            alignment: Alignment::Start,
            reference: crate::commands::ArrangementReference::Object(id),
            as_block,
        }
    }

    #[test]
    fn quality884_key_uses_the_visible_unit_instead_of_its_parent() {
        for block in [true, false] {
            let (mut app, ctx, key) = scoped_fixture();
            let before = app.doc.clone();
            assert!(reference_keys(&mut app, &ctx)
                .0
                .iter()
                .any(|(id, _)| *id == key));
            app.apply_artwork(align_left_to(key, block));
            settle_arrangement(&mut app, &ctx);
            assert_eq!(app.history.undo.len(), 1, "{}", app.notice);
            for (i, x) in [(2, 100.), (3, 120.)] {
                assert!(
                    (app.doc.objects[i].bounds().x0 - x).abs() < 1e-9,
                    "{:?}",
                    app.doc.objects[i].bounds()
                );
            }
            assert_eq!(&app.doc.objects[4..], &before.objects[4..]);
            assert_eq!(app.doc.groups, before.groups);
            app.undo_action();
            assert_eq!(app.doc, before);
        }
    }

    #[test]
    fn quality884_key_and_worker_cannot_cross_the_entered_group() {
        let (mut app, ctx, key) = scoped_fixture();
        let before = app.doc.clone();
        let scope = app.group_scope.take();
        reference_keys(&mut app, &ctx);
        app.arrangement_options.key = Some(1);
        app.group_scope = scope;
        reference_keys(&mut app, &ctx);
        assert!(app.arrangement_options.key.is_none());
        app.apply_artwork(align_left_to(1, false));
        settle_arrangement(&mut app, &ctx);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
        app.apply_artwork(align_left_to(key, false));
        assert!(app.arrangement_job.is_some());
        app.group_scope = None;
        settle_arrangement(&mut app, &ctx);
        assert_eq!(app.doc, before);
        assert!(app.history.undo.is_empty());
    }

    #[test]
    fn quality884_inside_a_group_only_direct_children_are_arrangement_units() {
        let (mut app, ctx, _) = scoped_fixture();
        app.selection.extend([5, 6]);
        assert_eq!(app.panel_arrangement_units(), Ok(3));
        assert_eq!(app.arrangement_reason(3), None);
        app.apply_artwork(ArtworkCommand::Align {
            axis: Axis::Horizontal,
            alignment: Alignment::Start,
        });
        settle_arrangement(&mut app, &ctx);
        assert_eq!(app.history.undo.len(), 1, "{}", app.notice);
        for (i, x) in [(2, 5.), (3, 25.), (4, 5.), (5, 5.)] {
            assert!((app.doc.objects[i].bounds().x0 - x).abs() < 1e-9);
        }
        app.undo_action();
        app.select_single(Some(3));
        app.selection.insert(5);
        assert!(app.panel_arrangement_units().is_err());
        app.apply_artwork(align_left_to(6, false));
        settle_arrangement(&mut app, &ctx);
        assert!(app.history.undo.is_empty());
    }

    fn settle_arrangement(app: &mut Studio, ctx: &egui::Context) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while app.arrangement_job.is_some() {
            app.poll_arrangement(ctx);
            assert!(
                std::time::Instant::now() < deadline,
                "arrangement worker did not finish"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    #[test]
    fn closing_editor_context_clears_explicit_key_before_id_reuse_324() {
        let (mut app, _) = fixture();
        app.arrangement_options.key = Some(1);
        app.arrangement_options.owner = Some(app.editing_location());
        app.begin_editor(EditorKind::Measure);
        assert_eq!(app.arrangement_options.key, None);
        app.arrangement_options.key = Some(1);
        app.set_tool(Tool::Select);
        assert_eq!(app.arrangement_options.key, None);
    }
    #[test]
    fn explicit_arrangement_worker_cancels_and_rejects_stale_inputs_324() {
        for mode in 0..4 {
            let (mut app, ctx) = fixture();
            let before = app.doc.clone();
            let ids = app.selected_ids();
            let proposal = crate::commands::propose(
                &app.doc,
                &ids,
                ArtworkCommand::DistributeGaps {
                    axis: Axis::Horizontal,
                    gap_mm: Some(5.),
                    single_line: true,
                },
            )
            .unwrap();
            let (tx, rx) = mpsc::sync_channel(1);
            tx.send(Ok(proposal)).unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            app.arrangement_job = Some(ArrangementJob {
                revision: app.revision,
                ids,
                owner: app.editing_location(),
                scope: app.current_group_scope(),
                panel_open: false,
                positioning_context: None,
                nesting_recovery: None,
                cancel: cancel.clone(),
                rx,
            });
            match mode {
                0 => app.cancel_arrangement(),
                1 => {
                    app.revision += 1;
                }
                2 => app.select_single(None),
                _ => app.arrangement_panel_open = true,
            }
            app.poll_arrangement(&ctx);
            assert!(app.arrangement_job.is_none());
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
            assert!(cancel.load(Ordering::Relaxed));
        }
    }
    #[test]
    fn failed_fill_publication_restores_current_review_and_discards_stale_review() {
        for stale in [false, true] {
            let (mut app, ctx) = fixture();
            let before = app.doc.clone();
            let (tx, rx) = mpsc::sync_channel(1);
            tx.send(Err("Synthetic publication refusal".into()))
                .unwrap();
            app.arrangement_job = Some(ArrangementJob {
                revision: app.revision,
                ids: app.selected_ids(),
                owner: app.editing_location(),
                scope: app.current_group_scope(),
                panel_open: app.arrangement_panel_open,
                positioning_context: None,
                nesting_recovery: Some(Box::new(super::super::nesting_editor::NestingEditor::new(
                    None,
                    Default::default(),
                ))),
                cancel: Arc::new(AtomicBool::new(false)),
                rx,
            });
            if stale {
                app.revision += 1;
            }
            app.poll_arrangement(&ctx);
            assert_eq!(app.doc, before);
            assert_eq!(app.nesting_editor.is_some(), !stale);
            assert!(app.arrangement_job.is_none());
            assert!(app.history.undo.is_empty());
        }
    }
    #[test]
    fn exact_gap_icon_spaces_rows_apart_by_default_with_one_undo_742() {
        let (mut app, ctx) = fixture();
        let c = app.doc.add("C", Geometry::Rectangle, [60., 22.], [10., 8.]);
        let d = app
            .doc
            .add("D", Geometry::Rectangle, [20., 52.], [10., 15.]);
        app.selection.insert(c);
        app.selection.insert(d);
        app.arrangement_options.gap[0] = 1.;
        assert!(!app.arrangement_options.single_line);
        let before = app.doc.clone();
        let mut time = 0.;
        let mut frame = |app: &mut Studio, events| {
            time += 0.05;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(370., 900.))),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.arrangement_panel_ui(ui));
                },
            );
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![]);
        let rect = ctx
            .data(|data| data.get_temp::<Rect>(egui::Id::new(("arrangement-panel-action", 13))))
            .unwrap();
        assert!(rect.max.x <= 370. && rect.max.y < 900.);
        frame(&mut app, vec![egui::Event::PointerMoved(rect.center())]);
        frame(&mut app, vec![button(rect.center(), true)]);
        frame(&mut app, vec![button(rect.center(), false)]);
        settle_arrangement(&mut app, &ctx);
        assert_eq!(app.history.undo.len(), 1);
        let x0 = |id: u64| {
            app.doc
                .objects
                .iter()
                .find(|object| object.id == id)
                .unwrap()
                .bounds()
                .x0
        };
        // Row one: A stays, C follows it. Row two: D stays, B follows it.
        for (id, expected) in [(1, 10.), (c, 41.), (d, 20.), (2, 31.)] {
            assert!((x0(id) - expected).abs() < 1e-9, "{id}: {}", x0(id));
        }
        app.undo_action();
        assert_eq!(app.doc, before);
    }
    #[test]
    fn page_reference_accepts_one_unit_and_async_apply_is_one_undo_redo_324() {
        let (mut app, ctx) = fixture();
        app.select_single(Some(1));
        let before = app.doc.clone();
        app.apply_artwork(ArtworkCommand::AlignTo {
            axis: None,
            alignment: Alignment::Center,
            reference: crate::commands::ArrangementReference::Page(app.doc.active_page),
            as_block: false,
        });
        assert!(app.arrangement_job.is_some());
        assert_eq!(app.doc, before);
        settle_arrangement(&mut app, &ctx);
        assert_eq!(app.history.undo.len(), 1);
        let after = app.doc.clone();
        app.undo_action();
        assert_eq!(app.doc, before);
        app.redo_action();
        assert_eq!(app.doc, after);
    }
    #[test]
    fn inspector_actions_use_one_transaction_and_disabled_distribution_preserves_document_322() {
        for dark in [false, true] {
            let (mut app, ctx) = fixture();
            ctx.set_visuals(if dark {
                egui::Visuals::dark()
            } else {
                egui::Visuals::light()
            });
            let before = app.doc.clone();
            let mut time = 0.;
            let mut frame = |app: &mut Studio, events| {
                time += 0.05;
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(370., 900.))),
                        time: Some(time),
                        events,
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| app.arrangement_panel_ui(ui));
                    },
                );
            };
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(&mut app, vec![]);
            for index in [7_usize, 0] {
                let rect = ctx
                    .data(|data| {
                        data.get_temp::<Rect>(egui::Id::new(("arrangement-panel-action", index)))
                    })
                    .unwrap();
                assert!(rect.min.x >= 0. && rect.max.x <= 370. && rect.max.y < 900.);
                frame(&mut app, vec![egui::Event::PointerMoved(rect.center())]);
                frame(&mut app, vec![button(rect.center(), true)]);
                frame(&mut app, vec![button(rect.center(), false)]);
                if index == 7 {
                    assert_eq!(app.doc, before);
                    assert!(app.history.undo.is_empty());
                }
            }
            settle_arrangement(&mut app, &ctx);
            assert_ne!(app.doc, before);
            assert_eq!(app.history.undo.len(), 1);
            app.undo_action();
            assert_eq!(app.doc, before);
        }
    }
    #[test]
    fn grouping_guidance_matches_existing_admission_in_both_locales_276() {
        for locale in [
            super::super::localization::UiLocale::English,
            super::super::localization::UiLocale::Italian,
        ] {
            let (mut app, ctx) = fixture();
            super::super::localization::set_locale(&ctx, locale);
            let before = app.doc.clone();
            assert_eq!(app.grouping_reason(false), None);
            assert_eq!(app.grouping_reason(true), Some("arrange.need_group"));
            app.select_single(None);
            for ungroup in [false, true] {
                let reason = app.grouping_reason(ungroup).unwrap();
                assert!(!app.grouping_available(ungroup));
                let translated = super::super::localization::text(&ctx, reason);
                assert_ne!(translated, reason);
                assert!(!translated.is_empty());
            }
            app.select_single(Some(before.objects[0].id));
            app.open_modifier(super::super::modifiers::ModifierKind::Offset);
            for ungroup in [false, true] {
                assert_eq!(app.grouping_reason(ungroup), Some("arrange.finish_editor"));
            }
            assert_eq!(app.doc, before);
            assert!(app.history.undo.is_empty());
        }
    }

    #[test]
    fn batch117_arrangement_reasons_follow_units_and_editor_ownership() {
        let (mut app, _) = fixture();
        assert_eq!(app.arrangement_reason(2), None);
        assert_eq!(app.arrangement_reason(3), Some("arrange.need_three"));
        app.open_modifier(super::super::modifiers::ModifierKind::Offset);
        assert_eq!(app.arrangement_reason(2), Some("arrange.finish_editor"));
        app.modifier = None;
        app.selection.clear();
        app.selected = None;
        assert_eq!(app.arrangement_reason(2), Some("arrange.need_two"));
    }
    #[test]
    fn panel_876_counts_units_once_per_pass_and_refreshes() {
        let (mut app, ctx) = fixture();
        let third = app.doc.add("C", Geometry::Rectangle, [22., 2.], [1., 1.]);
        app.selection.insert(third);
        let draw = |app: &mut Studio, expected: usize| {
            let _ = ctx.run(Default::default(), |ctx| {
                PANEL_COUNTS.set(0);
                egui::CentralPanel::default().show(ctx, |ui| app.arrangement_panel_ui(ui));
                assert_eq!(PANEL_COUNTS.get(), expected);
            });
        };
        draw(&mut app, 1);
        app.selection.clear();
        app.selected = None;
        draw(&mut app, 0);
        app.select_single(Some(third));
        draw(&mut app, 1);
    }

    fn reference_keys(app: &mut Studio, ctx: &egui::Context) -> (Vec<(u64, String)>, usize) {
        app.arrangement_options.reference = ReferenceMode::Object;
        let _ = ctx.run(Default::default(), |ctx| {
            REFERENCE_MINIMA.set(0);
            REFERENCE_KEYS.with(|keys| keys.borrow_mut().clear());
            egui::CentralPanel::default().show(ctx, |ui| app.arrangement_panel_ui(ui));
        });
        (
            REFERENCE_KEYS.with(|keys| keys.take()),
            REFERENCE_MINIMA.get(),
        )
    }

    #[test]
    fn reference_keys_keep_order_and_compute_one_minimum_per_direct_group_877() {
        let (mut app, ctx) = fixture();
        let a = app.doc.objects[0].id;
        let b = app.doc.objects[1].id;
        let c = app.doc.add("C", Geometry::Rectangle, [12., 3.], [1., 1.]);
        let d = app.doc.add("D", Geometry::Rectangle, [15., 3.], [1., 1.]);
        let e = app.doc.add("B", Geometry::Rectangle, [18., 3.], [1., 1.]);
        app.doc.objects[4].visible = false;
        app.doc.objects.swap(0, 3);
        let owner = app.editing_location();
        let outer = app.doc.create_group(owner, "Outer", &[d, c, a]).unwrap();
        let inner = app
            .doc
            .create_subgroup(owner, "Inner", &[d, c], Some(outer))
            .unwrap();
        let page = app.doc.active_page;
        let other = app
            .doc
            .add_page(app.doc.active_job, "Other", [90., 90.], [450., 0.])
            .unwrap();
        app.doc.active_page = other;
        let f = app.doc.add("F", Geometry::Rectangle, [1., 1.], [2., 2.]);
        let g = app.doc.add("G", Geometry::Rectangle, [5., 1.], [2., 2.]);
        let foreign = app.doc.create_group(other, "Foreign", &[g, f]).unwrap();
        app.doc.active_page = page;
        let before = app.doc.clone();
        let selection = app.selected_ids();
        app.arrangement_options.owner = Some(owner);
        app.arrangement_options.key = Some(a);
        let (root, nr) = reference_keys(&mut app, &ctx);
        assert_eq!(
            root,
            vec![(a, "Outer".into()), (b, "B".into()), (e, "B".into())]
        );
        assert_eq!(app.arrangement_options.key, Some(a));
        app.group_scope = Some(outer);
        let (in_outer, no) = reference_keys(&mut app, &ctx);
        assert_eq!(in_outer, vec![(c, "Inner".into()), (a, "A".into())]);
        app.group_scope = Some(inner);
        let (in_inner, ni) = reference_keys(&mut app, &ctx);
        assert_eq!(in_inner, vec![(d, "D".into()), (c, "C".into())]);
        app.group_scope = Some(foreign);
        let (stale, ns) = reference_keys(&mut app, &ctx);
        assert_eq!(stale, root);
        assert_eq!(app.doc, before);
        assert_eq!(app.selected_ids(), selection);
        assert!(app.history.undo.is_empty() && app.history.redo.is_empty());
        assert_eq!((nr, no, ni, ns), (1, 1, 0, 1));
    }

    #[test]
    fn reference_keys_do_not_rescan_a_large_group_per_member_877() {
        let (mut app, ctx) = fixture();
        for x in 0..254 {
            app.doc
                .add("C", Geometry::Rectangle, [x as f64, 2.], [1., 1.]);
        }
        let ids: Vec<_> = app.doc.objects.iter().rev().map(|o| o.id).collect();
        let owner = app.editing_location();
        let group = app.doc.create_group(owner, "Many", &ids).unwrap();
        let (keys, scans) = reference_keys(&mut app, &ctx);
        assert_eq!(keys, vec![(*ids.last().unwrap(), "Many".into())]);
        assert_eq!(scans, 1);
        app.group_scope = Some(group);
        let (members, scans) = reference_keys(&mut app, &ctx);
        assert_eq!(members.len(), ids.len());
        assert!(members
            .iter()
            .map(|choice| choice.0)
            .eq(ids.iter().rev().copied()));
        assert_eq!(scans, 0);
    }

    #[test]
    fn groups_876_unsorted_primary_nested_scope_and_incomplete_selection() {
        let (mut app, _) = fixture();
        for x in 0..30 {
            app.doc
                .add("C", Geometry::Rectangle, [x as f64, 2.], [1., 1.]);
        }
        let owner = app.editing_location();
        let ids: Vec<_> = app.doc.objects.iter().rev().map(|o| o.id).collect();
        let outer = app.doc.create_group(owner, "Outer", &ids).unwrap();
        let inner = app
            .doc
            .create_subgroup(owner, "Inner", &ids[4..], Some(outer))
            .unwrap();
        app.selection = ids.iter().copied().collect();
        app.selected = Some(ids[0]);
        assert_eq!(app.selected_group_unit(), Some(outer));
        assert!(app.grouping_available(true));
        assert_eq!(app.doc.group_parent_for_selection(&ids), None);
        app.group_scope = Some(outer);
        app.selection = ids[4..].iter().copied().collect();
        app.selected = Some(ids[4]);
        assert_eq!(app.selected_group_unit(), Some(inner));
        assert!(app.grouping_available(true));
        assert_eq!(app.doc.group_parent_for_selection(&ids[4..]), Some(outer));
        assert_eq!(app.doc.group_parent_for_selection(&ids[5..]), Some(inner));
        assert_eq!(
            app.doc.group_parent_for_selection(&[ids[7]; 8]),
            Some(inner)
        );
        assert_eq!(
            app.doc.group_parent_for_selection(&[ids[7], u64::MAX]),
            None
        );
        app.selection.remove(&ids[7]);
        assert_eq!(app.selected_group_unit(), None);
        assert!(!app.grouping_available(true));
        assert_eq!(app.arrangement_reason(2), Some("arrange.complete_groups"));
        app.selection.insert(ids[7]);
        assert_eq!(app.arrangement_reason(2), Some("arrange.need_two"));
        assert_eq!(app.selected_ids()[0], ids[4]);
    }

    #[test]
    fn complete_group_alignment_is_one_undo_and_never_collapses_members() {
        let (mut app, _) = fixture();
        let third = app.doc.add("C", Geometry::Rectangle, [45., 25.], [5., 5.]);
        let first = app.doc.objects[0].id;
        app.doc
            .create_group(app.doc.objects[0].location, "Pair", &[first, third])
            .unwrap();
        app.selection.insert(third);
        let before = app.doc.clone();
        app.apply_artwork(ArtworkCommand::AlignCenters);
        assert_eq!(app.history.undo.len(), 1);
        let a = app.doc.objects[0].bounds().center() - before.objects[0].bounds().center();
        let b = app.doc.objects[2].bounds().center() - before.objects[2].bounds().center();
        assert!((a - b).hypot() < 1e-10);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn partial_group_alignment_refuses_without_document_or_history_change() {
        let (mut app, _) = fixture();
        let first = app.doc.objects[0].id;
        let grouped_peer = app
            .doc
            .add("Grouped peer", Geometry::Rectangle, [45., 25.], [5., 5.]);
        app.doc
            .create_group(app.doc.objects[0].location, "Pair", &[first, grouped_peer])
            .unwrap();
        let ungrouped = app.doc.objects[1].id;
        app.selected = Some(first);
        app.selection = [first, ungrouped].into_iter().collect();
        let before = app.doc.clone();
        let selection_before = app.selected_ids();

        app.apply_artwork(ArtworkCommand::Align {
            axis: Axis::Horizontal,
            alignment: Alignment::Start,
        });

        assert_eq!(app.doc, before);
        assert_eq!(app.selected_ids(), selection_before);
        assert!(app.history.undo.is_empty());
        assert!(app.has_notice_details());
        assert!(app.notice_detail().unwrap().contains("every group member"));
    }

    #[test]
    fn matching_width_then_height_keeps_primary_reference_and_source_geometry() {
        let (mut app, _) = fixture();
        let reference = app.doc.objects[1].id;
        let other = app.doc.objects[0].id;
        app.select_single(Some(reference));
        app.selection.insert(other);
        let before = app.doc.clone();
        for axis in [Axis::Horizontal, Axis::Vertical] {
            app.apply_artwork(ArtworkCommand::MatchSize { axis });
            assert_eq!(app.selected, Some(reference));
        }
        for (old, new) in before.objects.iter().zip(&app.doc.objects) {
            assert_eq!(old.geometry, new.geometry);
            assert_eq!(old.origin, new.origin);
            assert_eq!(old.size, new.size);
            assert!((new.bounds().width() - 20.).abs() < 1e-8);
            assert!((new.bounds().height() - 20.).abs() < 1e-8);
        }
        assert_eq!(app.history.undo.len(), 2);
        app.undo_action();
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn compact_panel_distribution_and_dimensions_fit_and_dispatch_once_324() {
        for locale in [
            super::super::localization::UiLocale::English,
            super::super::localization::UiLocale::Italian,
        ] {
            for dark in [false, true] {
                for index in [7_usize, 8, 9, 10] {
                    let (mut app, ctx) = fixture();
                    super::super::localization::set_locale(&ctx, locale);
                    ctx.set_visuals(if dark {
                        egui::Visuals::dark()
                    } else {
                        egui::Visuals::light()
                    });
                    let third = app.doc.add("C", Geometry::Rectangle, [45., 25.], [5., 5.]);
                    app.selection.insert(third);
                    let before = app.doc.clone();
                    let mut time = 0.;
                    let mut frame = |app: &mut Studio, events| {
                        time += 0.05;
                        let _ = ctx.run(
                            egui::RawInput {
                                screen_rect: Some(Rect::from_min_size(
                                    Pos2::ZERO,
                                    Vec2::new(370., 900.),
                                )),
                                time: Some(time),
                                events,
                                ..Default::default()
                            },
                            |ctx| {
                                egui::CentralPanel::default()
                                    .show(ctx, |ui| app.arrangement_panel_ui(ui));
                            },
                        );
                    };
                    let button = |pos, pressed| egui::Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    };
                    frame(&mut app, vec![]);
                    let rect = ctx
                        .data(|data| {
                            data.get_temp::<Rect>(egui::Id::new((
                                "arrangement-panel-action",
                                index,
                            )))
                        })
                        .unwrap();
                    assert!(
                        rect.width() <= 36. && rect.height() <= 36.,
                        "compact icon hit target: {rect:?}"
                    );
                    assert!(rect.max.x <= 370. && rect.max.y < 900.);
                    frame(&mut app, vec![egui::Event::PointerMoved(rect.center())]);
                    frame(&mut app, vec![button(rect.center(), true)]);
                    frame(&mut app, vec![button(rect.center(), false)]);
                    assert_eq!(app.history.undo.len(), 1);
                    for (old, new) in before.objects.iter().zip(&app.doc.objects) {
                        assert_eq!(old.geometry, new.geometry);
                    }
                    app.undo_action();
                    assert_eq!(app.doc, before);
                }
            }
        }
    }

    #[test]
    fn group_and_ungroup_commands_preserve_artwork_and_each_has_one_undo() {
        let (mut app, _) = fixture();
        let before = app.doc.clone();
        assert!(app.grouping_available(false));
        assert!(!app.grouping_available(true));
        app.apply_artwork(ArtworkCommand::Group);
        assert_eq!(app.doc.objects, before.objects);
        assert_eq!(app.doc.groups.len(), 1);
        assert_eq!(app.history.undo.len(), 1);
        assert!(!app.grouping_available(false));
        assert!(app.grouping_available(true));
        let grouped = app.doc.clone();
        app.apply_artwork(ArtworkCommand::Group);
        assert_eq!(app.doc, grouped);
        assert_eq!(app.history.undo.len(), 1);
        app.apply_artwork(ArtworkCommand::Ungroup);
        assert_eq!(app.doc.objects, before.objects);
        assert!(app.doc.groups.is_empty());
        assert_eq!(app.history.undo.len(), 2);
        app.undo_action();
        assert_eq!(app.doc, grouped);
        app.undo_action();
        assert_eq!(app.doc, before);
    }

    #[test]
    fn direct_group_buttons_fit_toolbar_and_dispatch_once() {
        // At 1000px editing actions deliberately move into More; direct controls
        // are qualified at normal desktop widths after the larger anchor change.
        for width in [1280., 1710.] {
            let (mut app, ctx) = fixture();
            let before = app.doc.clone();
            let mut time = 0.;
            let mut frame = |app: &mut Studio, events| {
                time += 0.05;
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 700.))),
                        time: Some(time),
                        events,
                        ..Default::default()
                    },
                    |ctx| app.top(ctx),
                );
            };
            let button = |pos, pressed| egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(&mut app, vec![]);
            for ungroup in [false, true] {
                let rect = ctx
                    .data(|data| {
                        data.get_temp::<Rect>(egui::Id::new(("grouping-toolbar-test", ungroup)))
                    })
                    .unwrap();
                assert!(
                    rect.min.x >= 0. && rect.max.x <= width && rect.max.y <= 108.,
                    "group buttons must fit the toolbar"
                );
                frame(&mut app, vec![egui::Event::PointerMoved(rect.center())]);
                frame(&mut app, vec![button(rect.center(), true)]);
                frame(&mut app, vec![button(rect.center(), false)]);
                assert_eq!(app.history.undo.len(), if ungroup { 2 } else { 1 });
                assert_eq!(app.doc.groups.len(), if ungroup { 0 } else { 1 });
                assert_eq!(app.doc.objects, before.objects);
            }
        }
    }

    #[test]
    fn both_centres_use_original_aggregate_center_and_one_undo() {
        let (mut app, _) = fixture();
        let before = app.doc.clone();
        let bounds = before.objects[0].bounds().union(before.objects[1].bounds());
        app.apply_artwork(ArtworkCommand::AlignCenters);
        for (old, new) in before.objects.iter().zip(&app.doc.objects) {
            assert_eq!(old.geometry, new.geometry);
            assert_eq!(old.size, new.size);
            assert_eq!(old.origin, new.origin);
            assert_eq!(old.location, new.location);
            assert!(new.bounds().center().distance(bounds.center()) < 1e-10);
        }
        assert_eq!(app.history.undo.len(), 1);
        app.undo_action();
        assert_eq!(app.doc, before);
    }
    #[test]
    fn toolbar_opens_all_seven_choices_and_dispatches_selected_command_once() {
        let (mut app, ctx) = fixture();
        let before = app.doc.clone();
        let mut time = 0.;
        let mut frame = |app: &mut Studio, events| {
            time += 0.05;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280., 820.))),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    app.top(ctx);
                    if app.arrangement_panel_open {
                        app.arrangement_sidebar(ctx);
                    }
                },
            );
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, vec![]);
        let rect = ctx
            .data(|data| data.get_temp::<Rect>(egui::Id::new("alignment-toolbar-test")))
            .unwrap();
        frame(&mut app, vec![egui::Event::PointerMoved(rect.center())]);
        frame(&mut app, vec![button(rect.center(), true)]);
        frame(&mut app, vec![button(rect.center(), false)]);
        frame(&mut app, vec![]);
        assert_eq!(app.doc, before);
        for index in 0_usize..7 {
            let choice = ctx
                .data(|data| {
                    data.get_temp::<Rect>(egui::Id::new(("arrangement-panel-action", index)))
                })
                .unwrap();
            assert!(
                choice.height() <= 60.,
                "choice must not wrap down the screen"
            );
            assert!(
                choice.min.y >= 0. && choice.max.y <= 820.,
                "all choices must remain visible"
            );
        }
        let target = ctx
            .data(|data| {
                data.get_temp::<Rect>(egui::Id::new(("arrangement-panel-action", 6_usize)))
            })
            .unwrap();
        frame(&mut app, vec![egui::Event::PointerMoved(target.center())]);
        frame(&mut app, vec![button(target.center(), true)]);
        frame(&mut app, vec![button(target.center(), false)]);
        settle_arrangement(&mut app, &ctx);
        assert_eq!(app.history.undo.len(), 1);
        assert!(
            app.doc.objects[0]
                .bounds()
                .center()
                .distance(app.doc.objects[1].bounds().center())
                < 1e-10
        );
    }
}
