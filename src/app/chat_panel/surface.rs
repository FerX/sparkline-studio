//! Native conversation: calm transcript, contextual activity and one bottom composer.
use super::{Conversation, Studio};
use crate::app::{icons, localization::text};
use crate::assistant::chat::{ChatMessage, ChatRole};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use std::sync::atomic::Ordering;

use super::connection_controls::{CONTROL_HEIGHT, SELECTORS_MIN_WIDTH};

/// Space under the composer; the other sides of the panel keep 8 points.
const PANEL_BOTTOM: i8 = 6;
const COMPOSER_MARGIN: f32 = 8.;
/// Between the draft and the control line.
const COMPOSER_GAP: f32 = 2.;
/// Frame stroke, the gap above the composer and the spacing around it.
const COMPOSER_OUTSIDE: f32 = 10.;
const DRAFT_MIN_HEIGHT: f32 = 22.;
const ACTION_GAP: f32 = 2.;
/// Extra room that separates send from the secondary actions.
const SEND_GAP: f32 = 4.;
/// Least room worth keeping beside the actions for both selectors.
const MODEL_ROOM: f32 = SELECTORS_MIN_WIDTH + 60.;

impl Studio {
    pub(in crate::app) fn chat_sidebar(&mut self, ctx: &egui::Context) {
        let mut media_action = None;
        let mut send = false;
        let mut dictate = false;
        let mut attach = false;
        let mut capture_reference = None;
        let mut remove_attachment = None;
        let mut retry = false;
        let mut recover = false;
        let mut forget_recovery = false;
        let mut undo = None;
        let mut settings = false;
        let mut deletion_answer = None;
        let mut symbol_choice = None;
        if self.chat.connection_id.is_empty() {
            self.chat.connection_id = self
                .preferences
                .assistant
                .chat
                .default_connection_id
                .clone();
        }
        let document_scope = self.chat_scope();
        let busy = self.chat.voice.is_some()
            || self.chat.job.is_some()
            || self.chat.automations.busy()
            || self.chat.pending_deletion.is_some()
            || self.chat.attachment_flow.is_some()
            || self.chat.recovery_job.is_some()
            || self.chat.media.busy();
        let fill = super::super::ui::panel_fill(ctx);
        super::super::ui::side_panel(ctx, &self.preferences.panels, "sparkline-sidebar")
            .frame(
                egui::Frame::new()
                    .fill(fill)
                    .inner_margin(egui::Margin {
                        bottom: PANEL_BOTTOM,
                        ..egui::Margin::same(8)
                    }),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5., 6.);
                ui.horizontal(|ui| {
                    icons::heading_symbol(
                        ui,
                        "chat-sparkles",
                        &text(ctx, "chat.assistant"),
                        icons::semantic_color(ui.visuals().dark_mode, super::super::ui::TOOL_BLUE),
                        20.,
                    );
                    let heading = text(ctx, "chat.heading");
                    ui.allocate_ui_with_layout(egui::vec2((ui.available_width() - 148.).max(20.), 22.), egui::Layout::left_to_right(egui::Align::Center), |ui| { ui.add(egui::Label::new(RichText::new(&heading).size(14.).strong()).truncate()).on_hover_text(heading); });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::compact_button(ui, "close", &text(ctx, "chat.close"), !busy)
                            .clicked()
                        {
                            self.chat.visible = false;
                            self.chat.voice = None;
                        }
                        let history = icons::compact_button(
                            ui,
                            "chat-history",
                            &text(ctx, "chat.history"),
                            !busy,
                        );
                        let popup = egui::Id::new("internal-chat-history-popup");
                        if history.clicked() {
                            ui.memory_mut(|m| m.toggle_popup(popup));
                        }
                        egui::popup::popup_below_widget(
                            ui,
                            popup,
                            &history,
                            egui::popup::PopupCloseBehavior::CloseOnClickOutside,
                            |ui| {
                                ui.set_width(260.);
                                ui.label(RichText::new(text(ctx, "chat.history")).strong());
                                egui::ScrollArea::vertical()
                                    .max_height(240.)
                                    .show(ui, |ui| {
                                        for (i, conversation) in
                                            self.chat.conversations.iter().enumerate()
                                        {
                                            let title = if conversation.title.is_empty() {
                                                text(ctx, "chat.new")
                                            } else {
                                                conversation.title.clone()
                                            };
                                            if ui
                                                .selectable_label(i == self.chat.active, title)
                                                .clicked()
                                            {
                                                self.chat.active = i;
                                                self.chat.connection_id = self.chat.conversations
                                                    [i]
                                                    .connection_id
                                                    .clone();
                                                if self.chat.connection_id.is_empty() {
                                                    self.chat.connection_id = self
                                                        .preferences
                                                        .assistant
                                                        .chat
                                                        .default_connection_id
                                                        .clone();
                                                }
                                                self.chat.error = None;
                                                ui.close_menu();
                                            }
                                        }
                                    });
                                ui.separator();
                                if ui.button(text(ctx, "chat.delete")).clicked() {
                                    self.chat.conversations.remove(self.chat.active);
                                    if self.chat.conversations.is_empty() {
                                        self.chat.conversations.push(Conversation::default());
                                    }
                                    self.chat.active = 0;
                                    self.chat.history.changed();
                                    ui.close_menu();
                                }
                                if ui.button(text(ctx, "chat.automations.title")).clicked() {
                                    self.chat.automations.open = true;
                                    ui.close_menu();
                                }
                            },
                        );
                        let settings_button = icons::compact_button(ui, "settings", &text(ctx, "chat.settings"), !busy);
                        settings |= settings_button.clicked();
                        #[cfg(test)]
                        ctx.data_mut(|d| d.insert_temp(egui::Id::new("chat-header-settings-rect"), settings_button.rect));
                        if icons::compact_button(
                            ui,
                            "chat-add",
                            &text(ctx, "chat.new"),
                            !busy && self.chat.conversations.len() < 32,
                        )
                        .clicked()
                        {
                            self.new_chat_conversation();
                        }
                    });
                });
                ui.separator();
                if self.has_chat_recovery() {
                    let conversation = &self.chat.conversations[self.chat.active];
                    let checkpoint = conversation.recovery.as_ref().unwrap();
                    let current = crate::assistant::recovery::resources::capture(&conversation.attachments, &conversation.images);
                    let matched = crate::assistant::recovery::resources::matched(&checkpoint.resources, &current);
                    let ready = if checkpoint.resources.is_empty() {
                        conversation.attachment_ids() == checkpoint.attachment_ids
                    } else { current.len() == checkpoint.resources.len() && matched.iter().all(|v| *v) };
                    let verifying = self.chat.recovery_job.is_some();
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(text(ctx, "chat.recovery.available")).small());
                        recover |= ui.add_enabled(verifying || (ready && !busy && !self.chat_edit_busy()),
                            egui::Button::new(text(ctx, if verifying { "chat.cancel" } else { "chat.recovery.resume" })).small()).clicked();
                        forget_recovery |= ui.small_button(text(ctx, "chat.recovery.forget")).clicked();
                    });
                    if !checkpoint.resources.is_empty() {
                        ui.collapsing(text(ctx, "chat.recovery.resources"), |ui| {
                            egui::ScrollArea::vertical().id_salt("recovery-resources").max_height(90.).show(ui, |ui| {
                                for (resource, matched) in checkpoint.resources.iter().zip(matched) {
                                    ui.label(RichText::new(format!("{} · {}", resource.name,
                                        text(ctx, if matched { "chat.recovery.matched" } else { "chat.recovery.missing" }))).small());
                                }
                                if current.len() > checkpoint.resources.len() { ui.small(text(ctx, "chat.recovery.extra")); }
                            });
                        });
                    }
                    if !ready && !verifying { ui.small(text(ctx, "chat.recovery.attachments")); }
                }
                if self.machine_busy() {
                    self.running_machine_strip(ui);
                    ui.separator();
                }
                let attachment_height = ((self.chat.conversations[self.chat.active].attachments.len()
                    + self.chat.conversations[self.chat.active].images.len()).min(3) as f32)
                    * 24.;
                let attachment_space = if attachment_height > 0. {
                    attachment_height + 6.
                } else {
                    0.
                };
                let symbol_space = if self.chat.conversations[self.chat.active].selected_symbol.is_some() { 24. } else { 0. };
                let conversation = &self.chat.conversations[self.chat.active];
                let draft_job = super::inline_references::layout(ui, &conversation.draft, &conversation.references, (ui.available_width()-20.).max(40.));
                let draft_height = ui.fonts(|fonts| fonts.layout_job(draft_job)).size().y.clamp(DRAFT_MIN_HEIGHT,96.);
                let voice_space = if self.chat.voice.is_some() { 24. } else { 0. };
                let actions_width = actions_width(!self.selected_ids().is_empty());
                // The selectors keep their own row when the actions would leave
                // too little for a readable model name. The widest set of
                // actions decides, so a selection never changes the height.
                let stack_controls = ui.available_width() - 2. * COMPOSER_MARGIN
                    < self::actions_width(true) + MODEL_ROOM
                    || self.chat.voice.is_some();
                let controls_space = if stack_controls {
                    CONTROL_HEIGHT + COMPOSER_GAP
                } else {
                    0.
                };
                let chrome = 2. * COMPOSER_MARGIN + COMPOSER_GAP + CONTROL_HEIGHT + COMPOSER_OUTSIDE;
                let body_height = (ui.available_height() - draft_height - chrome - controls_space - voice_space - attachment_space - symbol_space).max(48.);
                let body = ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), body_height),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt(("chat-messages", self.chat.active))
                            .auto_shrink([false, false])
                            .max_height(body_height)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                ui.add_space(6.);
                                let conversation = &self.chat.conversations[self.chat.active];
                                if conversation.messages.is_empty() {
                                    ui.label(
                                        RichText::new(text(ctx, "chat.welcome"))
                                            .small()
                                            .color(ui.visuals().weak_text_color()),
                                    );
                                }
                                let mut message_references: &[crate::assistant::references::Reference] = &[];
                                let mut user_index = None;
                                for (index, message) in conversation.messages.iter().enumerate() {
                                    if message.role == ChatRole::User {
                                        user_index = Some(index);
                                        message_references = conversation.reference_messages.get(&index).map_or(&[],Vec::as_slice);
                                    }
                                    let completed = completed_turn(&conversation.messages, index);
                                    let folded = completed.is_some_and(|(_, end)| index != end && message.role != ChatRole::User);
                                    if !folded && ui.push_id(index, |ui| bubble(
                                        ui,
                                        ctx,
                                        message,
                                        self.can_undo_chat_receipt(index),
                                        message_references,
                                    )).inner {
                                        undo = Some(index);
                                    }
                                    if let Some((start,end)) = completed.filter(|(_,end)| *end == index) {
                                        let undo_index = (start..end).rev().find(|i| self.can_undo_chat_receipt(*i));
                                        ui.push_id(("turn-activity",index), |ui| {
                                            ui.horizontal_wrapped(|ui| {
                                                ui.collapsing(RichText::new(text(ctx,"chat.activity")).size(11.), |ui| {
                                                    for item in &conversation.messages[start..end] {
                                                        if item.role != ChatRole::User {
                                                            ui.label(RichText::new(&item.text).size(12.));
                                                        }
                                                    }
                                                });
                                                if let Some(i) = undo_index {
                                                    if ui.add(egui::Button::new(RichText::new(text(ctx,"chat.undo")).size(11.)).frame(false)).clicked() { undo = Some(i); }
                                                }
                                            });
                                        });
                                    }
                                    for image in conversation.generated_images.iter().filter(|image| image.message_index==index) {
                                        if let Some(action)=super::media::paint(ui,ctx,image,&mut self.chat.image_textures,busy){media_action=Some(action);}
                                    }
                                    if let Some((message_index, choices)) =
                                        &conversation.symbol_choices
                                    {
                                        if *message_index == index {
                                            for (choice_index, choice) in choices.iter().enumerate()
                                            {
                                                ui.horizontal(|ui| {
                                                    choice.paint(ui);
                                                    ui.vertical(|ui| {
                                                        ui.label(&choice.stored.title);
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "{} · {}",
                                                                choice.stored.collection,
                                                                choice.stored.license.spdx
                                                            ))
                                                            .small()
                                                            .weak(),
                                                        )
                                                        .on_hover_text(
                                                            &choice.stored.license.notice,
                                                        );
                                                        if ui
                                                            .add_enabled(
                                                                !busy,
                                                                egui::Button::new(text(
                                                                    ctx,
                                                                    "chat.choose_symbol",
                                                                )),
                                                            )
                                                            .clicked()
                                                        {
                                                            symbol_choice = Some(choice_index);
                                                        }
                                                    });
                                                });
                                            }
                                        }
                                    }
                                    let turn_end = conversation.messages.get(index + 1)
                                        .is_none_or(|next| next.role == ChatRole::User);
                                    if turn_end {
                                        if let Some(usage) = user_index.and_then(|i| conversation.usage_for_turn(i)) {
                                            ui.push_id(("usage", index), |ui| super::usage::info(ui, usage));
                                        }
                                    }
                                }
                                if let Some((_, pending)) = &self.chat.pending_deletion {
                                    ui.separator();
                                    let export = pending
                                        .preparation
                                        .as_ref()
                                        .and_then(|prepared| prepared.export_summary());
                                    let is_export = export.is_some();
                                    ui.label(text(
                                        ctx,
                                        if is_export {
                                            "chat.export.review"
                                        } else {
                                            "chat.delete_review"
                                        },
                                    ));
                                    if let Some(prepared) = &pending.prepared {
                                        for notice in prepared.notices() {
                                            ui.label(format!(
                                                "{}: {}",
                                                notice.code, notice.message
                                            ));
                                        }
                                    }
                                    if let Some(export) = export {
                                        egui::ScrollArea::vertical()
                                            .id_salt("chat-export-destination")
                                            .max_height(120.)
                                            .show(ui, |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(
                                                            export.path.to_string_lossy(),
                                                        )
                                                        .monospace(),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                        ui.label(format!(
                                            "{}: {}",
                                            text(ctx, "chat.export.profile"),
                                            export.profile.profile_name
                                        ));
                                        ui.label(format!(
                                            "{}: {}",
                                            text(ctx, "chat.export.bytes"),
                                            export.bytes
                                        ));
                                        ui.label(text(
                                            ctx,
                                            if export.replacement {
                                                "chat.export.replace"
                                            } else {
                                                "chat.export.new"
                                            },
                                        ));
                                        if export.profile.profile_id.is_none() {
                                            ui.label(text(ctx, "preview_ui.generic_warning"));
                                        }
                                    } else {
                                        ui.label(crate::app::localization::text_with(
                                            ctx,
                                            "chat.delete_count",
                                            &[("count", pending.review_items.len().to_string())],
                                        ));
                                        egui::ScrollArea::vertical()
                                            .id_salt("chat-deletion-targets")
                                            .max_height(180.)
                                            .show_rows(
                                                ui,
                                                20.,
                                                pending.review_items.len(),
                                                |ui, rows| {
                                                    for index in rows {
                                                        let object = &pending.review_items[index];
                                                        ui.add(
                                                            egui::Label::new(format!(
                                                                "{} #{} · {}",
                                                                text(ctx, object.kind_key),
                                                                object.identity,
                                                                object.name
                                                            ))
                                                            .truncate(),
                                                        )
                                                        .on_hover_text(&object.name);
                                                    }
                                                },
                                            );
                                    }
                                    ui.horizontal(|ui| {
                                        if ui.button(text(ctx, "cancel")).clicked() {
                                            deletion_answer = Some(false);
                                        }
                                        if ui
                                            .button(text(
                                                ctx,
                                                if is_export {
                                                    "chat.export.confirm"
                                                } else {
                                                    "chat.confirm_delete"
                                                },
                                            ))
                                            .clicked()
                                        {
                                            deletion_answer = Some(true);
                                        }
                                    });
                                }
                                if let Some(error) = &self.chat.error {
                                    ui.add_space(4.);
                                    egui::Frame::new()
                                        .inner_margin(egui::Margin::same(9))
                                        .corner_radius(7)
                                        .stroke(Stroke::new(1., ui.visuals().error_fg_color))
                                        .show(ui, |ui| {
                                            ui.set_max_width(ui.available_width());
                                            let failure = crate::assistant::chat_failure::HttpFailure::from_message(error);
                                            let summary = failure.map_or_else(|| error.clone(), |f| {
                                                let mut summary = text(ctx, &f.key());
                                                for line in error.lines().skip(2) { summary.push('\n'); summary.push_str(line); }
                                                summary
                                            });
                                            let rejected = self.chat_rejected_view();
                                            // A refused reply explains its form; its text stays folded below.
                                            let details = failure.map_or_else(|| rejected.map_or_else(|| error.clone(), |view| text(ctx, &view.reply.defect.key())), |f| {
                                                format!("{}\n{}: {}\n{}: {}", text(ctx, &format!("{}.help", f.key())),
                                                    text(ctx, "chat.failure.http"), f.status.map_or_else(|| "—".into(), |s| s.to_string()),
                                                    text(ctx, "chat.failure.stage"), text(ctx, &f.stage_key()))
                                            });
                                            ui.label(RichText::new(summary).color(ui.visuals().error_fg_color))
                                                .on_hover_text(details);
                                            if let Some(view) = rejected {
                                                super::rejected_reply::show(ui, view);
                                            }
                                            if self.has_chat_retry() {
                                                retry |= ui
                                                    .add_enabled(
                                                        self.can_continue_chat(),
                                                        egui::Button::new(text(ctx, if !self.can_retry_chat() { "chat.continue_current" } else if self.chat_retry_continues_steps() { "chat.retry" } else { "chat.retry_request" })),
                                                    )
                                                    .on_disabled_hover_text(text(
                                                        ctx,
                                                        "chat.retry_stale",
                                                    ))
                                                    .clicked();
                                            }
                                        });
                                }
                                if !conversation.task.steps.is_empty() {
                                    ui.collapsing(text(ctx, "chat.plan.heading"), |ui| {
                                        egui::ScrollArea::vertical()
                                            .id_salt("chat-task-plan")
                                            .max_height(180.)
                                            .show(ui, |ui| {
                                                ui.label(&conversation.task.goal);
                                                for constraint in &conversation.task.constraints {
                                                    ui.label(constraint);
                                                }
                                                for (index, step) in
                                                    conversation.task.steps.iter().enumerate()
                                                {
                                                    ui.label(format!(
                                                            "{}. {} · {}",
                                                            index + 1,
                                                            step.definition.title,
                                                            text(ctx, step.status.key())
                                                        ))
                                                        .on_hover_text(
                                                            &step.definition.expected_result,
                                                        );
                                                    if !step.prior_receipts.is_empty() {
                                                        ui.label(
                                                            egui::RichText::new(format!(
                                                                "{}: {}",
                                                                text(ctx, "chat.plan.corrections"),
                                                                step.prior_receipts.len()
                                                            ))
                                                            .small(),
                                                        );
                                                    }
                                                }
                                                if !conversation.task.checks.is_empty() {
                                                    let passed = conversation
                                                        .task
                                                        .checks
                                                        .iter()
                                                        .filter(|(_, passed)| *passed)
                                                        .count();
                                                    ui.label(format!(
                                                        "{}: {}/{}",
                                                        text(ctx, "chat.plan.checks"),
                                                        passed,
                                                        conversation.task.checks.len()
                                                    ));
                                                }
                                                ui.label(
                                                    egui::RichText::new(text(
                                                        ctx,
                                                        "chat.plan.historical",
                                                    ))
                                                    .small()
                                                    .color(ui.visuals().weak_text_color()),
                                                );
                                            });
                                    });
                                }
                                if !conversation.disclosure {
                                    ui.add_space(8.);
                                    ui.label(
                                        RichText::new(text(ctx, "chat.disclosure_note"))
                                            .size(11.)
                                            .color(ui.visuals().weak_text_color()),
                                    );
                                }
                                if self.chat.job.is_some() {
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.label(
                                            RichText::new(
                                                self.chat
                                                    .job
                                                    .as_ref()
                                                    .map(|job| job.work.label(ctx))
                                                    .unwrap_or_else(|| text(ctx, "chat.waiting")),
                                            )
                                            .small()
                                            .color(ui.visuals().weak_text_color()),
                                        );
                                        if let Some(job) = &self.chat.job {
                                            if job.work.can_stop()
                                                && ui
                                                    .small_button(text(ctx, "chat.nesting.stop"))
                                                    .clicked()
                                            {
                                                job.work.request_stop();
                                            }
                                        }
                                    });
                                }
                            });
                    },
                );
                #[cfg(test)]
                ctx.data_mut(|d| {
                    d.insert_temp(egui::Id::new("chat-body-test-rect"), body.response.rect)
                });
                #[cfg(not(test))]
                let _ = body;
                ui.add_space(2.);
                let frame = egui::Frame::new()
                    .fill(ui.visuals().extreme_bg_color)
                    .stroke(Stroke::new(
                        1.,
                        ui.visuals().widgets.noninteractive.bg_stroke.color,
                    ))
                    .corner_radius(14)
                    .inner_margin(egui::Margin::same(COMPOSER_MARGIN as i8));
                let composer = frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = COMPOSER_GAP;
                    let selected_title = self.chat.conversations[self.chat.active]
                        .selected_symbol
                        .as_ref()
                        .map(|s| s.title.clone());
                    if let Some(title) = selected_title {
                        ui.horizontal(|ui| {
                            if crate::app::form_controls::describe_button(
                                ui.add_enabled(!busy, egui::Button::new("×").small()),
                                text(ctx, "chat.clear_symbol"),
                            )
                            .clicked()
                            {
                                self.chat.conversations[self.chat.active].selected_symbol = None;
                            }
                            ui.add(egui::Label::new(RichText::new(&title).small()).truncate())
                                .on_hover_text(title);
                        });
                    }
                    if attachment_height > 0. {
                        ui.allocate_ui(Vec2::new(ui.available_width(), attachment_height), |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("chat-attachment-chips")
                                .max_height(attachment_height)
                                .show(ui, |ui| {
                                    for (index, attachment) in self.chat.conversations
                                        [self.chat.active]
                                        .attachments
                                        .iter()
                                        .enumerate()
                                    {
                                        ui.horizontal(|ui| {
                                            if icons::compact_button(
                                                ui,
                                                "close",
                                                &text(ctx, "chat.remove_attachment"),
                                                true,
                                            )
                                            .clicked()
                                            {
                                                remove_attachment = Some(index);
                                            }
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(attachment.display_name())
                                                        .small(),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(format!(
                                                "{}\n{}",
                                                attachment.display_name(),
                                                text(ctx, "chat.attachment_sharing")
                                            ));
                                        });
                                    }
                                    let conversation = &self.chat.conversations[self.chat.active];
                                    for (index, image) in conversation.images.iter().enumerate() {
                                        ui.horizontal(|ui| {
                                            if icons::compact_button(ui, "close", &text(ctx,"chat.remove_attachment"), true).clicked() {
                                                remove_attachment = Some(conversation.attachments.len() + index);
                                            }
                                            let texture = self.chat.image_textures.entry(image.id().to_owned()).or_insert_with(|| {
                                                let thumbnail = &image.thumbnail;
                                                ctx.load_texture(image.id(), egui::ColorImage::from_rgba_unmultiplied(
                                                    [thumbnail.width() as usize, thumbnail.height() as usize], thumbnail.as_raw()), egui::TextureOptions::LINEAR)
                                            });
                                            ui.image((texture.id(), texture.size_vec2() * (20. / texture.size_vec2().max_elem()))).on_hover_ui(|ui| {
                                                ui.image((texture.id(), texture.size_vec2()));
                                                ui.label(format!("{} × {} px", image.dimensions[0], image.dimensions[1]));
                                            });
                                            ui.add(egui::Label::new(RichText::new(image.display_name()).small()).truncate())
                                                .on_hover_text(format!("{}\n{}", text(ctx,"chat.image_sharing"), text(ctx,"chat.image_tokens")));
                                        });
                                    }
                                });
                        });
                    }
                    let input_id = ui.make_persistent_id("internal-chat-composer");
                    if !busy {
                        let conversation = &self.chat.conversations[self.chat.active];
                        if let Some((index, character)) = super::inline_references::deletion(
                            ui,
                            input_id,
                            &conversation.draft,
                            &conversation.references,
                        ) {
                            self.remove_chat_reference(index);
                            super::inline_references::cursor_after_deletion(
                                ctx, input_id, character,
                            );
                        }
                    }
                    let references = self.chat.conversations[self.chat.active].references.clone();
                    let stale = references
                        .iter()
                        .any(|r| !r.current(&self.doc, self.chat.epoch, self.revision));
                    let before_edit = self.chat.conversations[self.chat.active].draft.clone();
                    let edit = egui::ScrollArea::vertical()
                        .id_salt("chat-draft-scroll")
                        .max_height(draft_height)
                        .min_scrolled_height(draft_height)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                    let background = ui.painter().add(egui::Shape::Noop);
                    let mut layouter = |ui: &egui::Ui, value: &str, width: f32| {
                        let job = super::inline_references::layout(ui, value, &references, width);
                        ui.fonts(|fonts| fonts.layout_job(job))
                    };
                    let edit = egui::TextEdit::multiline(
                        &mut self.chat.conversations[self.chat.active].draft,
                    )
                    .id(input_id)
                    .layouter(&mut layouter)
                    .frame(false)
                    .desired_rows(1)
                    .desired_width(f32::INFINITY)
                    .min_size(Vec2::new(0., draft_height))
                    .margin(egui::Margin::symmetric(4, 0))
                    .return_key(egui::KeyboardShortcut::new(
                        egui::Modifiers::SHIFT,
                        egui::Key::Enter,
                    ))
                    .hint_text(text(ctx, "chat.prompt_short"))
                    .show(ui);
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(egui::Id::new("chat-input-text-left"), edit.galley_pos.x)
                    });
                    ui.painter().set(
                        background,
                        egui::Shape::Vec(super::inline_references::shapes(
                            ui,
                            (&edit.galley, edit.galley_pos, edit.text_clip_rect),
                            &self.chat.conversations[self.chat.active].draft,
                            &references,
                            stale,
                        )),
                    );
                            edit
                        }).inner;
                    let input = edit.response;
                    #[cfg(test)]
                    ctx.data_mut(|data| {
                        data.insert_temp(egui::Id::new("chat-input-test-id"), input.id)
                    });
                    if input.changed() {
                        let conversation = &mut self.chat.conversations[self.chat.active];
                        if let Some((value, caret)) = super::inline_references::normalize_edit(
                            &before_edit,
                            &conversation.draft,
                            &references,
                        ) {
                            conversation.draft = value;
                            super::inline_references::cursor_after_deletion(ctx, input.id, caret);
                            ctx.request_repaint();
                        }
                        let present: std::collections::HashSet<_> =
                            super::inline_references::spans(
                                &conversation.draft,
                                &conversation.references,
                            )
                            .into_iter()
                            .map(|(_, index)| index)
                            .collect();
                        conversation.references = conversation
                            .references
                            .iter()
                            .enumerate()
                            .filter(|(index, _)| present.contains(index))
                            .map(|(_, reference)| reference.clone())
                            .collect();
                        if conversation.scope.is_empty() {
                            conversation.scope = document_scope.clone();
                        }
                        self.chat.history.changed();
                    }
                    send |= !busy
                        && input.has_focus()
                        && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
                    if let Some(voice) = &self.chat.voice {
                        ui.horizontal(|ui| {
                            if voice.state == "recording" { ui.label(RichText::new("●").color(ui.visuals().warn_fg_color)); }
                            else { ui.spinner(); }
                            ui.small(text(ctx, &format!("chat.voice.state.{}", voice.state)));
                        });
                    }
                    if stack_controls {
                        ui.horizontal(|ui| {
                            ui.add_enabled_ui(!busy, |ui| {
                                if super::connection_controls::controls(ui, ctx, &self.preferences.assistant.chat.connections,
                                    &mut self.chat.connection_id, &mut self.chat.conversations[self.chat.active], &mut self.chat.model_picker, 0.) {
                                    self.chat.history.changed();
                                }
                            });
                        });
                    }
                    let reserved_actions = actions_width + ui.spacing().item_spacing.x;
                    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), CONTROL_HEIGHT), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        if !stack_controls { ui.add_enabled_ui(!busy, |ui| {
                            if super::connection_controls::controls(
                                ui, ctx, &self.preferences.assistant.chat.connections,
                                &mut self.chat.connection_id, &mut self.chat.conversations[self.chat.active],
                                &mut self.chat.model_picker,
                                reserved_actions,
                            ) { self.chat.history.changed(); }
                        }); }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = ACTION_GAP;
                            if self.chat.voice.is_some() {
                                if ui.small_button(format!("× {}", text(ctx,"chat.voice.cancel"))).on_hover_text(text(ctx,"chat.voice.cancel_help")).clicked() {
                                    self.chat.voice = None;
                                }
                            } else if busy {
                                if composer_action(ui, "chat-stop", &text(ctx, "chat.cancel"), true, false).clicked() {
                                    if let Some(job) = &self.chat.job {
                                        job.cancel.store(true, Ordering::Release);
                                    } else if self.chat.media.busy() {
                                        self.chat.media.cancel();
                                    } else if self.chat.pending_deletion.is_some() {
                                        deletion_answer = Some(false);
                                    } else if self.chat.attachment_flow.is_some() {
                                        self.chat.attachment_flow = None;
                                    }
                                }
                            } else {
                                let enabled = !self.chat.conversations[self.chat.active].draft.trim().is_empty();
                                send |= composer_action(ui, "chat-submit", &text(ctx, "chat.send"), enabled, true)
                                    .on_hover_text(text(ctx, "chat.prompt_help")).clicked();
                            }
                            ui.add_space(SEND_GAP);
                            if let Some(voice) = &mut self.chat.voice {
                                if ui.add_enabled(voice.state == "recording", egui::Button::new(format!("✓ {}",text(ctx,"chat.voice.done"))).small())
                                    .on_hover_text(text(ctx,"chat.voice.stop")).clicked() { voice.stop(); }
                            } else {
                                dictate |= composer_icon(ui, "chat-microphone", &text(ctx,"chat.voice.start"), !busy && super::super::chat_voice::available())
                                    .on_disabled_hover_text(text(ctx,"chat.voice.unavailable"))
                                    .on_hover_text(text(ctx, if super::super::chat_voice::available() { "chat.voice.help" } else { "chat.voice.unavailable" })).clicked();
                            }
                            attach |= composer_icon(
                                ui,
                                "chat-attach",
                                &text(ctx, "chat.attach_file"),
                                !busy,
                            )
                            .clicked();
                            let selection = self.selected_ids();
                            if !selection.is_empty() {
                                let label = crate::app::localization::text_with(ctx, "chat.reference.selection", &[("count",selection.len().to_string())]);
                                let names = selection.iter().filter_map(|id| self.doc.objects.iter().find(|o| o.id == *id))
                                    .take(8).map(|o| o.name.as_str()).collect::<Vec<_>>().join("\n");
                                if composer_icon(ui, "select-all", &label, !busy && !self.chat_edit_busy())
                                    .on_hover_text(names).clicked() {
                                    let cursor = egui::TextEdit::load_state(ctx, input.id)
                                        .and_then(|s| s.cursor.char_range())
                                        .map_or(self.chat.conversations[self.chat.active].draft.chars().count(), |r| r.primary.index);
                                    capture_reference = Some((input.id, cursor));
                                }
                            }
                        });
                    });
                });
                #[cfg(test)]
                ctx.data_mut(|d| {
                    d.insert_temp(
                        egui::Id::new("chat-composer-test-rect"),
                        composer.response.rect,
                    )
                });
                #[cfg(not(test))]
                let _ = composer;
            });
        if let Some(action) = media_action {
            self.generated_media_action(ctx, action);
        }
        self.show_generated_media_windows(ctx);
        if let Some((input, cursor)) = capture_reference {
            self.capture_chat_reference(ctx, input, cursor);
        }
        if let Some(index) = remove_attachment {
            self.remove_chat_attachment(index);
        }
        if attach {
            self.choose_chat_attachment(ctx);
        }
        if let Some(index) = symbol_choice {
            self.choose_chat_symbol(ctx, index);
        }
        if forget_recovery {
            self.forget_chat_recovery();
        }
        if recover {
            self.start_chat_recovery(ctx);
        }
        if retry {
            self.continue_chat(ctx);
        }
        if let Some(approve) = deletion_answer {
            self.resolve_chat_deletion(ctx, approve);
        }
        if let Some(index) = undo {
            if self.can_undo_chat_receipt(index) {
                self.undo_action();
            }
        }
        if settings {
            self.open_ai_settings();
        }
        if dictate {
            self.start_chat_voice();
        }
        if send {
            // The visible first-use note and explicit Send identify the selected recipient.
            self.chat.conversations[self.chat.active].disclosure = true;
            self.send_chat(ctx);
        }
        self.automation_window(ctx);
    }
}

/// A secondary action on the composer line.
fn composer_icon(ui: &mut egui::Ui, key: &str, label: &str, enabled: bool) -> egui::Response {
    let response = icons::sized_button(ui, key, label, enabled, CONTROL_HEIGHT);
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(("chat-action-rect", key)), response.rect));
    response
}

/// Room taken by the actions at the right of the composer line.
fn actions_width(selection: bool) -> f32 {
    // Send, microphone, attach and, with a selection, the reference capture.
    let count = if selection { 4. } else { 3. };
    count * CONTROL_HEIGHT + (count - 1.) * ACTION_GAP + SEND_GAP
}

fn composer_action(
    ui: &mut egui::Ui,
    key: &str,
    label: &str,
    enabled: bool,
    primary: bool,
) -> egui::Response {
    let response = ui
        .add_enabled_ui(enabled, |ui| {
            ui.allocate_response(Vec2::splat(CONTROL_HEIGHT), egui::Sense::click())
        })
        .inner;
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(("chat-action-rect", key)), response.rect));
    let fill = if primary && enabled {
        super::super::BLUE
    } else {
        ui.visuals().widgets.inactive.weak_bg_fill
    };
    ui.painter().rect_filled(response.rect, 6., fill);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_stroke(
            response.rect,
            6.,
            Stroke::new(1., ui.visuals().selection.stroke.color),
            egui::StrokeKind::Inside,
        );
    }
    let color = if primary && enabled {
        Color32::WHITE
    } else if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color()
    };
    icons::paint(
        ui,
        key,
        egui::Rect::from_center_size(response.rect.center(), Vec2::splat(16.)),
        color,
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, label));
    response.on_hover_text(label)
}

fn bubble(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    message: &ChatMessage,
    can_undo: bool,
    references: &[crate::assistant::references::Reference],
) -> bool {
    let mut undo = false;
    if message.role == ChatRole::Result {
        ui.add_space(2.);
        ui.horizontal(|ui| {
            ui.collapsing(
                RichText::new(text(ctx, "chat.activity")).size(11.).weak(),
                |ui| {
                    ui.label(RichText::new(&message.text).size(12.));
                },
            );
            if can_undo {
                undo = ui
                    .add(
                        egui::Button::new(RichText::new(text(ctx, "chat.undo")).size(11.))
                            .frame(false),
                    )
                    .clicked();
            }
        });
        return undo;
    }
    let user = message.role == ChatRole::User;
    let width = ui.available_width();
    ui.add_space(if user { 10. } else { 6. });
    ui.with_layout(
        if user {
            egui::Layout::top_down(egui::Align::Max)
        } else {
            egui::Layout::top_down(egui::Align::Min)
        },
        |ui| {
            let frame = if user {
                egui::Frame::new()
                    .fill(ui.visuals().widgets.inactive.weak_bg_fill)
                    .corner_radius(10)
                    .inner_margin(egui::Margin::same(8))
            } else {
                egui::Frame::new().inner_margin(egui::Margin::symmetric(2, 0))
            };
            frame.show(ui, |ui| {
                ui.set_max_width(if user {
                    (width * 0.88 - 20.).max(80.)
                } else {
                    (width - 4.).max(80.)
                });
                let background = ui.painter().add(egui::Shape::Noop);
                let job = super::inline_references::layout(
                    ui,
                    &message.text,
                    references,
                    ui.available_width(),
                );
                let galley = ui.fonts(|f| f.layout_job(job));
                let response = ui.add(egui::Label::new(galley.clone()).selectable(true));
                response.context_menu(|ui| {
                    if ui.button(text(ctx, "chat.copy_message")).clicked() {
                        ctx.copy_text(message.text.clone());
                        ui.close_menu();
                    }
                });
                ui.painter().set(
                    background,
                    egui::Shape::Vec(super::inline_references::shapes(
                        ui,
                        (&galley, response.rect.min, ui.clip_rect()),
                        &message.text,
                        references,
                        false,
                    )),
                );
            });
        },
    );
    undo
}

/// Completed execution turns have one final answer; everything remains in the disclosure.
fn completed_turn(messages: &[ChatMessage], index: usize) -> Option<(usize, usize)> {
    let start = messages[..=index]
        .iter()
        .rposition(|m| m.role == ChatRole::User)?;
    let end = messages[start + 1..]
        .iter()
        .position(|m| m.role == ChatRole::User)
        .map_or(messages.len(), |i| start + 1 + i)
        .checked_sub(1)?;
    (messages[end].role == ChatRole::Assistant
        && messages[start..end]
            .iter()
            .any(|m| m.role == ChatRole::Result))
    .then_some((start, end))
}

#[cfg(test)]
mod presentation_tests {
    use super::*;
    fn message(role: ChatRole) -> ChatMessage {
        ChatMessage {
            role,
            text: "Retained text".into(),
        }
    }
    #[test]
    fn only_complete_execution_turns_fold_and_indices_remain_original() {
        let mut messages = vec![message(ChatRole::User), message(ChatRole::Assistant)];
        assert_eq!(completed_turn(&messages, 1), None);
        messages.push(message(ChatRole::Result));
        assert_eq!(completed_turn(&messages, 2), None);
        messages.push(message(ChatRole::Assistant));
        assert_eq!(completed_turn(&messages, 1), Some((0, 3)));
        messages.push(message(ChatRole::User));
        messages.push(message(ChatRole::Assistant));
        assert_eq!(completed_turn(&messages, 3), Some((0, 3)));
        assert_eq!(completed_turn(&messages, 5), None);
        assert_eq!(messages.len(), 6);
    }
}
