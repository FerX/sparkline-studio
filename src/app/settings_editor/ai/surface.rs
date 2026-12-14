//! Compact saved-connection list and focused editor, following the MQLens reference.
use super::*;

pub(in crate::app::settings_editor) fn contents(ui: &mut egui::Ui, editor: &mut SettingsEditor) {
    let language = editor.draft.display.language;
    let ai = &mut editor.ai;
    let chat = &mut editor.draft.assistant.chat;
    poll_probe(ui, ai, &chat.connections, language);
    let mut add = None;
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(tr(language, "chat.connections")).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.menu_button(tr(language, "chat.add_connection"), |ui| {
                for (label, kind, endpoint) in [
                    ("Codex CLI", ConnectionKind::CodexCli, ""),
                    ("Claude CLI", ConnectionKind::ClaudeCli, ""),
                    (
                        "OpenAI-compatible API",
                        ConnectionKind::OpenAiCompatible,
                        "https://api.openai.com/v1",
                    ),
                    (
                        "Ollama",
                        ConnectionKind::OpenAiCompatible,
                        "http://localhost:11434/v1",
                    ),
                    (
                        "LM Studio",
                        ConnectionKind::OpenAiCompatible,
                        "http://localhost:1234/v1",
                    ),
                    (
                        "Anthropic-compatible API",
                        ConnectionKind::AnthropicCompatible,
                        "https://api.anthropic.com/v1",
                    ),
                    ("Custom CLI", ConnectionKind::CustomCli, ""),
                ] {
                    if ui.button(label).clicked() {
                        add = Some((label, kind, endpoint));
                        ui.close_menu();
                    }
                }
            });
        });
    });
    if let Some((name, kind, endpoint)) = add {
        if chat.connections.len() < 32 {
            loop {
                ai.next_id += 1;
                if !chat
                    .connections
                    .iter()
                    .any(|c| c.id == format!("chat-custom-{}", ai.next_id))
                {
                    break;
                }
            }
            let mut c = if kind == ConnectionKind::ClaudeCli {
                ChatConnection::claude()
            } else {
                ChatConnection::codex()
            };
            c.id = format!("chat-custom-{}", ai.next_id);
            c.name = name.into();
            c.kind = kind;
            if kind != ConnectionKind::CodexCli {
                c.model.clear();
                c.reasoning_effort.clear();
            }
            c.endpoint = endpoint.into();
            chat.connections.push(c);
            ai.active = chat.connections.len() - 1;
            invalidate(ai);
        }
    }
    ui.separator();
    let mut remove = false;
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(
            egui::vec2(164., 300.),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.set_width(164.);
                egui::ScrollArea::vertical()
                    .max_height(292.)
                    .show(ui, |ui| {
                        for (i, c) in chat.connections.iter().enumerate() {
                            let row = ui.add_sized(
                                [160., 30.],
                                egui::Button::new(crate::app::form_controls::selected_text(
                                    ui,
                                    c.name.as_str(),
                                    i == ai.active,
                                ))
                                .selected(i == ai.active)
                                .frame(i == ai.active),
                            );
                            if row.clicked() && i != ai.active {
                                ai.active = i;
                                invalidate(ai);
                            }
                        }
                    });
            },
        );
        ui.add_space(10.);
        ui.vertical(|ui| {
            ui.set_width(ui.available_width().max(300.));
            let Some(c) = chat.connections.get_mut(ai.active) else {
                ui.label(tr(language, "chat.configure"));
                return;
            };
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(kind_name(c.kind)).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    remove = crate::app::icons::compact_button(
                        ui,
                        "close",
                        &tr(language, "chat.delete_connection"),
                        true,
                    )
                    .clicked();
                });
            });
            ui.label(egui::RichText::new(tr(language, "chat.connection_name")).small());
            ui.add(egui::TextEdit::singleline(&mut c.name).desired_width(f32::INFINITY));
            ui.add_space(4.);
            if !c.is_cli() {
                ui.label(egui::RichText::new(tr(language, "chat.api_key")).small());
                if ui
                    .add(
                        egui::TextEdit::singleline(ai.credentials.entry(c.id.clone()).or_default())
                            .desired_width(f32::INFINITY)
                            .password(true)
                            .hint_text(tr(language, "chat.key_hint")),
                    )
                    .changed()
                {
                    invalidate(ai);
                }
            } else {
                ui.label(
                    egui::RichText::new(tr(language, "chat.cli_auth_short"))
                        .small()
                        .color(ui.visuals().weak_text_color()),
                );
            }
            let is_cli = c.is_cli();
            ui.label(egui::RichText::new(tr(language, "chat.model_short")).small());
            ui.add(
                egui::TextEdit::singleline(&mut c.model)
                    .desired_width(f32::INFINITY)
                    .hint_text(tr(
                        language,
                        if is_cli {
                            "chat.model_default"
                        } else {
                            "chat.choose_model"
                        },
                    )),
            );
            if !ai.models.is_empty() {
                egui::ComboBox::from_id_salt("ai-discovered-models")
                    .width(ui.available_width())
                    .selected_text(tr(language, "chat.choose_model"))
                    .show_ui(ui, |ui| {
                        for model in &ai.models {
                            ui.selectable_value(&mut c.model, model.clone(), model);
                        }
                    });
            }
            ui.add_space(6.);
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        ai.probe.is_none(),
                        egui::Button::new(tr(language, "chat.test_connection")),
                    )
                    .clicked()
                {
                    start_probe(ai, c, false, language);
                }
                if !c.is_cli()
                    && ui
                        .add_enabled(
                            ai.probe.is_none(),
                            egui::Button::new(tr(language, "chat.load_models")),
                        )
                        .clicked()
                {
                    start_probe(ai, c, true, language);
                }
                if let Some(probe) = &ai.probe {
                    ui.spinner();
                    if ui.small_button(tr(language, "chat.cancel_short")).clicked() {
                        probe.cancel.store(true, Ordering::Release);
                    }
                }
            });
            if let Some(feedback) = &ai.feedback {
                ui.label(egui::RichText::new(feedback).small());
            }
            let mut is_default = chat.default_connection_id == c.id;
            if ui
                .checkbox(&mut is_default, tr(language, "chat.default_connection"))
                .changed()
                && is_default
            {
                chat.default_connection_id = c.id.clone();
            }
            ui.add_space(4.);
            egui::CollapsingHeader::new(tr(language, "chat.advanced"))
                .id_salt("ai-advanced")
                .show(ui, |ui| {
                    if c.kind == ConnectionKind::CodexCli {
                        ui.label(tr(language, "chat.reasoning_effort"));
                        egui::ComboBox::from_id_salt("ai-reasoning-effort")
                            .selected_text(if c.reasoning_effort.is_empty() {
                                tr(language, "chat.model_default").to_string()
                            } else {
                                c.reasoning_effort.clone()
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut c.reasoning_effort,
                                    String::new(),
                                    tr(language, "chat.model_default"),
                                );
                                for effort in ["low", "medium", "high", "xhigh", "max", "ultra"] {
                                    ui.selectable_value(
                                        &mut c.reasoning_effort,
                                        effort.to_string(),
                                        effort,
                                    );
                                }
                            });
                    }
                    if c.is_cli() {
                        ui.label(tr(language, "chat.executable"));
                        ui.add(
                            egui::TextEdit::singleline(&mut c.executable)
                                .desired_width(f32::INFINITY),
                        );
                        if c.kind == ConnectionKind::CustomCli {
                            ui.label(tr(language, "chat.arguments"));
                            let mut arguments = c.arguments.join("\n");
                            if ui
                                .add(
                                    egui::TextEdit::multiline(&mut arguments)
                                        .desired_rows(3)
                                        .desired_width(f32::INFINITY),
                                )
                                .changed()
                            {
                                c.arguments = arguments.lines().map(str::to_owned).collect();
                            }
                        }
                    } else {
                        ui.label(tr(language, "chat.endpoint"));
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut c.endpoint)
                                    .desired_width(f32::INFINITY),
                            )
                            .changed()
                        {
                            unbind_key(ai, &c.id);
                        }
                        if ui.small_button(tr(language, "chat.remove_key")).clicked() {
                            unbind_key(ai, &c.id);
                        }
                    }
                });
        });
    });
    if remove && ai.active < chat.connections.len() {
        let c = chat.connections.remove(ai.active);
        unbind_key(ai, &c.id);
        if chat.default_connection_id == c.id {
            chat.default_connection_id = chat
                .connections
                .first()
                .map(|c| c.id.clone())
                .unwrap_or_default();
        }
        ai.active = 0;
    }
    ui.separator();
    egui::CollapsingHeader::new(tr(language, "chat.history_privacy_title")).show(ui, |ui| {
        ui.checkbox(
            &mut chat.persist_history,
            tr(language, "chat.persist_history"),
        );
        if !chat.persist_history {
            chat.persist_recovery = false;
        }
        ui.add_enabled(
            chat.persist_history,
            egui::Checkbox::new(
                &mut chat.persist_recovery,
                tr(language, "chat.recovery.enable"),
            ),
        );
        ui.label(
            egui::RichText::new(tr(language, "chat.recovery.privacy"))
                .small()
                .color(ui.visuals().weak_text_color()),
        );
        ui.label(
            egui::RichText::new(tr(language, "chat.history_privacy"))
                .small()
                .color(ui.visuals().weak_text_color()),
        );
    });
}
