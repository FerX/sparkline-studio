//! Composer connection/model controls and one bounded, profile-bound discovery worker.
use super::Conversation;
use crate::app::localization::text;
use crate::assistant::chat::{ChatConnection, ConnectionKind};
use eframe::egui::{self, RichText};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};

#[derive(Default)]
pub(super) struct ModelPicker {
    current: Option<ChatConnection>,
    models: Vec<String>,
    query: String,
    attempted: bool,
    failed: bool,
    cancelled: bool,
    job: Option<ModelQuery>,
}
struct ModelQuery {
    connection: ChatConnection,
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<Result<Vec<String>, String>>,
}
impl Drop for ModelQuery {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl ModelPicker {
    fn sync(&mut self, connection: Option<&ChatConnection>) {
        if self.current.as_ref() == connection {
            return;
        }
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
        // Retain the old worker until it finishes: switching cannot spawn a queue.
        self.current = connection.cloned();
        self.models.clear();
        self.query.clear();
        self.attempted = false;
        self.failed = false;
        self.cancelled = false;
    }
    fn poll(&mut self, ctx: &egui::Context) {
        let result = self.job.as_ref().and_then(|job| match job.rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Err("Model worker stopped".into())),
        });
        if let Some(result) = result {
            let job = self.job.take().expect("completed model worker");
            if self.current.as_ref() == Some(&job.connection) && !self.cancelled {
                match result {
                    Ok(models) => self.models = models,
                    Err(_) => self.failed = true,
                }
            }
        }
        if self.job.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    fn start(&mut self, connection: &ChatConnection) {
        if self.job.is_some() || self.attempted || connection.kind == ConnectionKind::CustomCli {
            return;
        }
        self.attempted = true;
        self.failed = false;
        self.cancelled = false;
        let snapshot = connection.clone();
        let worker_connection = snapshot.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let spawned = std::thread::Builder::new()
            .name("sparkline-chat-models".into())
            .spawn(move || {
                let secret = if worker_connection.is_cli() {
                    Ok(None)
                } else {
                    crate::assistant_secrets::KeyringSecretStore
                        .load(&worker_connection.id)
                        .map_err(|e| e.to_string())
                };
                let result = secret.and_then(|secret| {
                    crate::assistant::chat_transport::list_models(
                        &worker_connection,
                        secret,
                        &worker_cancel,
                    )
                });
                let _ = tx.send(result);
            });
        if spawned.is_ok() {
            self.job = Some(ModelQuery {
                connection: snapshot,
                cancel,
                rx,
            });
        } else {
            self.failed = true;
        }
    }
}

fn select_connection(conversation: &mut Conversation, id: &str) {
    conversation.disclosure = false;
    conversation.model.clear();
    conversation.reasoning_effort = None;
    conversation.connection_id = id.to_owned();
}
fn effort_label(ctx: &egui::Context, effort: &str) -> String {
    text(
        ctx,
        &format!(
            "chat.controls.effort.{}",
            if effort.is_empty() { "default" } else { effort }
        ),
    )
}

// Keep chat choices visually quiet without changing the application's theme.
fn style_choices(ui: &mut egui::Ui) {
    let text_color = ui.visuals().text_color();
    let fill = ui.visuals().widgets.hovered.weak_bg_fill;
    let visuals = ui.visuals_mut();
    visuals.selection.bg_fill = fill;
    visuals.selection.stroke = egui::Stroke::new(1., text_color);
    visuals.widgets.hovered.bg_stroke = egui::Stroke::NONE;
    visuals.widgets.active.bg_stroke = egui::Stroke::NONE;
}

/// The check mark owns a fixed column, so every label starts on one vertical.
const CHECK_WIDTH: f32 = 18.;

fn choice(ui: &mut egui::Ui, selected: bool, label: &str) -> egui::Response {
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let selection = ui.visuals().selection;
        let color = if selected {
            // The quiet highlight spans the whole row, check mark included.
            ui.painter().rect(
                rect,
                0.,
                selection.bg_fill,
                selection.stroke,
                egui::StrokeKind::Inside,
            );
            selection.stroke.color
        } else {
            ui.visuals().widgets.inactive.text_color()
        };
        if selected {
            ui.painter().text(
                egui::pos2(rect.left() + CHECK_WIDTH * 0.5, rect.center().y),
                egui::Align2::CENTER_CENTER,
                "✓",
                egui::TextStyle::Button.resolve(ui.style()),
                color,
            );
        }
        let galley = egui::WidgetText::from(crate::app::form_controls::selected_text(
            ui, label, selected,
        ))
        .into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (rect.width() - CHECK_WIDTH - 4.).max(0.),
            egui::TextStyle::Button,
        );
        let text = egui::pos2(
            rect.left() + CHECK_WIDTH,
            rect.center().y - galley.size().y * 0.5,
        );
        ui.painter().galley(text, galley, color);
    }
    let enabled = ui.is_enabled();
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, enabled, selected, label)
    });
    response.on_hover_text(label)
}

/// Popup width follows the chat panel between these bounds and stays on screen.
const POPUP_WIDTH: std::ops::RangeInclusive<f32> = 300.0..=360.0;
/// Height shared by the model catalog and the reasoning levels.
const POPUP_CONTENT_HEIGHT: f32 = 300.;

/// Height of every control on the composer line.
pub(super) const CONTROL_HEIGHT: f32 = 24.;
/// The connector shows only its icon.
const CONNECTOR_WIDTH: f32 = 24.;
const CONNECTOR_GAP: f32 = 4.;
/// Widest closed model selector; a longer name is cut.
const MODEL_WIDTH: f32 = 220.;
/// Narrowest room the two selectors can share.
pub(super) const SELECTORS_MIN_WIDTH: f32 = CONNECTOR_WIDTH + CONNECTOR_GAP + 45.;

/// Width that holds the summary with its arrow, and nothing more.
fn model_button_width(ui: &egui::Ui, summary: &str) -> f32 {
    let text = ui.fonts(|fonts| {
        fonts
            .layout_no_wrap(
                summary.to_owned(),
                egui::FontId::proportional(11.),
                ui.visuals().text_color(),
            )
            .size()
            .x
    });
    let spacing = ui.spacing();
    (text + spacing.icon_width + spacing.icon_spacing + 2. * spacing.button_padding.x).ceil() + 1.
}

/// The closed selector keeps the look of the other composer selectors.
fn model_button(ui: &mut egui::Ui, width: f32, summary: &str) -> egui::Response {
    let height = ui.spacing().interact_size.y;
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::click());
    let open = ui.memory(|m| m.is_popup_open(response.id.with("popup")));
    if ui.is_rect_visible(rect) {
        let visuals = if open {
            &ui.visuals().widgets.open
        } else {
            ui.style().interact(&response)
        };
        ui.painter().rect(
            rect.expand(visuals.expansion),
            visuals.corner_radius,
            visuals.weak_bg_fill,
            visuals.bg_stroke,
            egui::StrokeKind::Inside,
        );
        let inner = rect.shrink2(ui.spacing().button_padding);
        let icon = ui.spacing().icon_width;
        let galley = egui::WidgetText::from(RichText::new(summary).size(11.)).into_galley(
            ui,
            Some(egui::TextWrapMode::Truncate),
            (inner.width() - icon - ui.spacing().icon_spacing).max(0.),
            egui::TextStyle::Button,
        );
        let text = egui::Align2::LEFT_CENTER.align_size_within_rect(galley.size(), inner);
        ui.painter().galley(text.min, galley, visuals.text_color());
        // The composer sits at the bottom of the panel, so the list opens upwards.
        let arrow = egui::Rect::from_center_size(
            egui::pos2(inner.right() - icon * 0.5, inner.center().y),
            egui::vec2(icon * 0.7, icon * 0.45),
        );
        ui.painter().add(egui::Shape::convex_polygon(
            vec![
                arrow.left_bottom(),
                arrow.right_bottom(),
                arrow.center_top(),
            ],
            visuals.fg_stroke.color,
            egui::Stroke::NONE,
        ));
    }
    response
}

pub(super) fn controls(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    profiles: &[ChatConnection],
    selected: &mut String,
    conversation: &mut Conversation,
    picker: &mut ModelPicker,
    reserved_actions: f32,
) -> bool {
    let mut changed = false;
    let width = (ui.available_width() - reserved_actions).max(SELECTORS_MIN_WIDTH);
    let model_room = width - CONNECTOR_WIDTH - CONNECTOR_GAP;
    ui.spacing_mut().item_spacing.x = CONNECTOR_GAP;
    let name = profiles
        .iter()
        .find(|c| c.id == *selected)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| text(ctx, "chat.configure"));
    ui.spacing_mut().interact_size.y = CONTROL_HEIGHT;
    ui.spacing_mut().button_padding = egui::vec2(5., 2.);
    ui.visuals_mut().widgets.inactive.weak_bg_fill = egui::Color32::TRANSPARENT;
    ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::NONE;
    let connector_label = format!("{}: {name}", text(ctx, "chat.controls.connector"));
    let connector = ui
        .allocate_ui_with_layout(
            egui::vec2(CONNECTOR_WIDTH, CONTROL_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                // No selected text: the icon alone sits in the middle of the box,
                // on the vertical of the draft text.
                ui.spacing_mut().icon_spacing = 0.;
                egui::ComboBox::from_id_salt("chat-connection")
                    .width(CONNECTOR_WIDTH)
                    .truncate()
                    .selected_text("")
                    .icon(|ui, rect, visuals, _, _| {
                        #[cfg(test)]
                        ui.ctx().data_mut(|d| {
                            d.insert_temp(egui::Id::new("chat-connector-icon-rect"), rect)
                        });
                        crate::app::icons::paint(ui, "gcode", rect, visuals.text_color());
                    })
                    .show_ui(ui, |ui| {
                        style_choices(ui);
                        ui.set_max_width(300.);
                        for profile in profiles {
                            if ui
                                .selectable_label(profile.id == *selected, &profile.name)
                                .clicked()
                            {
                                if *selected != profile.id {
                                    *selected = profile.id.clone();
                                    select_connection(conversation, selected);
                                    changed = true;
                                }
                                ui.close_menu();
                            }
                        }
                    })
                    .response
                    .on_hover_text(&connector_label)
            },
        )
        .inner;
    connector.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::ComboBox,
            ui.is_enabled(),
            &connector_label,
        )
    });
    let profile = profiles.iter().find(|c| c.id == *selected);
    picker.sync(profile);
    picker.poll(ctx);
    let model = profile
        .map(|p| {
            if conversation.model.is_empty() {
                p.model.as_str()
            } else {
                conversation.model.as_str()
            }
        })
        .unwrap_or_default();
    let effective_effort = profile
        .filter(|p| !p.reasoning_levels().is_empty())
        .map(|p| {
            conversation
                .reasoning_effort
                .as_deref()
                .unwrap_or(&p.reasoning_effort)
        });
    let mut summary = if model.is_empty() {
        text(ctx, "chat.controls.model_thinking")
    } else {
        model.to_owned()
    };
    if let Some(effort) = effective_effort.filter(|effort| !effort.is_empty()) {
        summary.push_str(&format!(" · {}", effort_label(ctx, effort)));
    }
    let title = text(ctx, "chat.controls.model_thinking");
    let space = ui.clip_rect().width();
    let model_width = model_button_width(ui, &summary)
        .min(MODEL_WIDTH)
        .min(model_room);
    let model_control = ui
        .allocate_ui_with_layout(
            egui::vec2(model_width, CONTROL_HEIGHT),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                let response = model_button(ui, model_width, &summary);
                let popup = response.id.with("popup");
                if response.clicked() {
                    ui.memory_mut(|m| m.toggle_popup(popup));
                }
                let screen = ui.ctx().screen_rect();
                let frame = egui::Frame::popup(ui.style()).total_margin().sum();
                // Fill the room beside the button, whatever the previous opening
                // measured: a retained size must never limit the next content.
                let above = response.rect.top() - screen.top();
                let below = screen.bottom() - response.rect.bottom();
                let side = if above >= below {
                    egui::AboveOrBelow::Above
                } else {
                    egui::AboveOrBelow::Below
                };
                let room = (above.max(below) - frame.y).max(64.);
                let width = (space - frame.x)
                    .clamp(*POPUP_WIDTH.start(), *POPUP_WIDTH.end())
                    .min(screen.width() - frame.x);
                egui::popup::popup_above_or_below_widget(
                    ui,
                    popup,
                    &response,
                    side,
                    egui::PopupCloseBehavior::CloseOnClickOutside,
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("chat-model-popup")
                            .max_height(room)
                            .min_scrolled_height(room)
                            .show(ui, |ui| {
                                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                                style_choices(ui);
                                ui.set_width(width);
                                let Some(profile) = profile else {
                                    ui.label(text(ctx, "chat.configure"));
                                    return;
                                };
                                if profile.kind != ConnectionKind::CustomCli {
                                    ui.set_height(POPUP_CONTENT_HEIGHT);
                                }
                                picker.start(profile);
                                ui.columns(2, |columns| {
                                    let ui = &mut columns[0];
                                    ui.label(
                                        RichText::new(text(ctx, "chat.model_short")).small().weak(),
                                    );
                                    ui.add(
                                        egui::TextEdit::singleline(&mut picker.query)
                                            .desired_width(f32::INFINITY)
                                            .char_limit(256)
                                            .hint_text(text(ctx, "chat.controls.search_short")),
                                    )
                                    .on_hover_text(text(ctx, "chat.controls.model_input_hint"));
                                    let default_label = if profile.model.is_empty() {
                                        text(ctx, "chat.controls.automatic")
                                    } else {
                                        profile.model.clone()
                                    };
                                    if choice(
                                        ui,
                                        conversation.model.is_empty()
                                            || conversation.model == profile.model,
                                        &default_label,
                                    )
                                    .on_hover_text(text(ctx, "chat.controls.connection_default"))
                                    .clicked()
                                    {
                                        changed |= !conversation.model.is_empty();
                                        conversation.model.clear();
                                    }
                                    let catalog = egui::ScrollArea::vertical()
                                        .id_salt("chat-model-list")
                                        .min_scrolled_height(160.)
                                        .max_height(190.)
                                        .show(ui, |ui| {
                                            let query = picker.query.to_lowercase();
                                            for model in picker.models.iter().filter(|m| {
                                                m.to_lowercase().contains(&query)
                                                    && **m != profile.model
                                            }) {
                                                if choice(ui, conversation.model == *model, model)
                                                    .clicked()
                                                {
                                                    conversation.model = model.clone();
                                                    changed = true;
                                                }
                                            }
                                        });
                                    #[cfg(test)]
                                    ctx.data_mut(|d| {
                                        d.insert_temp(
                                            egui::Id::new("chat-model-list-rect"),
                                            catalog.inner_rect.intersect(ui.clip_rect()),
                                        )
                                    });
                                    #[cfg(not(test))]
                                    let _ = catalog;
                                    if !conversation.model.is_empty()
                                        && conversation.model != profile.model
                                        && !picker.models.contains(&conversation.model)
                                    {
                                        choice(ui, true, &conversation.model);
                                    }
                                    if !picker.query.trim().is_empty()
                                        && ui
                                            .small_button(text(ctx, "chat.controls.use_model"))
                                            .clicked()
                                    {
                                        conversation.model = picker.query.trim().to_owned();
                                        changed = true;
                                    }
                                    if profile.kind == ConnectionKind::CustomCli {
                                        ui.small(text(ctx, "chat.controls.models_manual"));
                                    } else if picker.job.is_some() {
                                        ui.horizontal(|ui| {
                                            ui.spinner();
                                            if ui
                                                .small_button(text(ctx, "chat.cancel_short"))
                                                .clicked()
                                            {
                                                if let Some(job) = &picker.job {
                                                    job.cancel.store(true, Ordering::Release);
                                                }
                                                picker.cancelled = true;
                                            }
                                        });
                                    } else {
                                        if picker.failed {
                                            ui.small(text(ctx, "chat.controls.models_failed"));
                                        }
                                        if picker.cancelled {
                                            ui.small(text(ctx, "chat.controls.models_cancelled"));
                                        }
                                        if ui.small_button(text(ctx, "chat.load_models")).clicked()
                                        {
                                            picker.attempted = false;
                                            picker.start(profile);
                                        }
                                    }
                                    let ui = &mut columns[1];
                                    ui.label(
                                        RichText::new(text(ctx, "chat.controls.thinking"))
                                            .small()
                                            .weak(),
                                    );
                                    if profile.reasoning_levels().is_empty() {
                                        ui.add_enabled(
                                            false,
                                            egui::Label::new(text(
                                                ctx,
                                                "chat.controls.unavailable",
                                            )),
                                        )
                                        .on_disabled_hover_text(text(
                                            ctx,
                                            "chat.controls.reasoning_unavailable",
                                        ));
                                    } else {
                                        let inherited = format!(
                                            "{}: {}",
                                            text(ctx, "chat.controls.connection_default"),
                                            effort_label(ctx, &profile.reasoning_effort)
                                        );
                                        if choice(
                                            ui,
                                            conversation.reasoning_effort.is_none(),
                                            &text(ctx, "chat.controls.inherit_thinking"),
                                        )
                                        .on_hover_text(inherited)
                                        .clicked()
                                        {
                                            changed |= conversation.reasoning_effort.is_some();
                                            conversation.reasoning_effort = None;
                                        }
                                        if choice(
                                            ui,
                                            conversation.reasoning_effort.as_deref() == Some(""),
                                            &text(ctx, "chat.controls.automatic"),
                                        )
                                        .on_hover_text(text(ctx, "chat.controls.effort.default"))
                                        .clicked()
                                        {
                                            changed |= conversation.reasoning_effort.as_deref()
                                                != Some("");
                                            conversation.reasoning_effort = Some(String::new());
                                        }
                                        for effort in profile.reasoning_levels() {
                                            if choice(
                                                ui,
                                                conversation.reasoning_effort.as_deref()
                                                    == Some(*effort),
                                                &effort_label(ctx, effort),
                                            )
                                            .clicked()
                                            {
                                                changed |= conversation.reasoning_effort.as_deref()
                                                    != Some(*effort);
                                                conversation.reasoning_effort =
                                                    Some((*effort).into());
                                            }
                                        }
                                    }
                                });
                            });
                    },
                );
                let enabled = ui.is_enabled();
                response.widget_info(|| {
                    let mut info =
                        egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, enabled, &title);
                    info.current_text_value = Some(summary.clone());
                    info
                });
                response.on_hover_text(format!("{title}\n{summary}"))
            },
        )
        .inner;
    #[cfg(test)]
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::new("chat-connector-control-rect"), connector.rect);
        d.insert_temp(egui::Id::new("chat-model-control-rect"), model_control.rect);
        d.insert_temp(egui::Id::new("chat-model-control-id"), model_control.id);
    });
    #[cfg(not(test))]
    let _ = (connector, model_control);
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changing_connection_resets_only_connection_bound_overrides() {
        let mut conversation = Conversation {
            model: "custom-model".into(),
            reasoning_effort: Some("high".into()),
            draft: "Keep draft".into(),
            disclosure: true,
            ..Default::default()
        };
        select_connection(&mut conversation, "other");
        assert_eq!(conversation.connection_id, "other");
        assert!(conversation.model.is_empty());
        assert!(conversation.reasoning_effort.is_none());
        assert!(!conversation.disclosure);
        assert_eq!(conversation.draft, "Keep draft");
    }
    #[test]
    fn model_discovery_discards_stale_results_and_retains_one_worker() {
        let mut picker = ModelPicker::default();
        let first = ChatConnection::codex();
        picker.sync(Some(&first));
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel(1);
        picker.job = Some(ModelQuery {
            connection: first.clone(),
            cancel: cancel.clone(),
            rx,
        });
        let mut second = first.clone();
        second.id = "other".into();
        picker.sync(Some(&second));
        assert!(cancel.load(Ordering::Acquire));
        assert!(picker.job.is_some());
        picker.start(&second);
        tx.send(Ok(vec!["stale-model".into()])).unwrap();
        picker.poll(&egui::Context::default());
        assert!(picker.models.is_empty());
        assert!(picker.job.is_none());
        assert!(!picker.failed);
    }
    #[test]
    fn long_cli_catalog_keeps_a_readable_viewport_with_or_without_thinking_levels() {
        for profile in [ChatConnection::codex(), ChatConnection::claude()] {
            let ctx = egui::Context::default();
            let mut picker = ModelPicker {
                current: Some(profile.clone()),
                attempted: true,
                models: (0..20).map(|i| format!("model-{i:02}")).collect(),
                ..Default::default()
            };
            let mut selected = profile.id.clone();
            let mut conversation = Conversation::default();
            let mut render = || {
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1280., 850.),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            ui.set_width(370.);
                            ui.horizontal(|ui| {
                                controls(
                                    ui,
                                    ctx,
                                    std::slice::from_ref(&profile),
                                    &mut selected,
                                    &mut conversation,
                                    &mut picker,
                                    100.,
                                );
                            });
                        });
                    },
                );
            };
            render();
            let id = ctx
                .data_mut(|d| d.get_temp::<egui::Id>(egui::Id::new("chat-model-control-id")))
                .unwrap();
            ctx.memory_mut(|m| m.open_popup(id.with("popup")));
            for _ in 0..4 {
                render();
            }
            let rect = ctx
                .data_mut(|d| d.get_temp::<egui::Rect>(egui::Id::new("chat-model-list-rect")))
                .unwrap();
            assert!(
                rect.height() >= 159. && rect.height() <= 191.,
                "{:?}: {rect:?}",
                profile.kind
            );
        }
    }

    /// The selector at the bottom of a window, as in the composer.
    struct Composer {
        ctx: egui::Context,
        profiles: Vec<ChatConnection>,
        selected: String,
        conversation: Conversation,
        picker: ModelPicker,
        screen: egui::Vec2,
        time: f64,
    }
    impl Composer {
        fn new() -> Self {
            let codex = ChatConnection::codex();
            let mut custom = codex.clone();
            custom.id = "custom".into();
            custom.kind = ConnectionKind::CustomCli;
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut composer = Self {
                ctx,
                selected: codex.id.clone(),
                profiles: vec![codex, custom],
                conversation: Conversation::default(),
                picker: ModelPicker::default(),
                screen: egui::vec2(1280., 850.),
                time: 0.,
            };
            composer.frames(3);
            composer
        }
        fn frame(&mut self, events: Vec<egui::Event>) -> egui::FullOutput {
            self.time += 1. / 60.;
            // A prepared catalog: opening the list must not start a provider program.
            if let Some(profile) = self.profiles.iter().find(|p| p.id == self.selected) {
                self.picker.current = Some(profile.clone());
                self.picker.attempted = true;
                self.picker.models = vec!["gpt-4.1".into()];
            }
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.screen)),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            self.ctx.clone().run(input, |ctx| {
                egui::TopBottomPanel::bottom("composer").show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        controls(
                            ui,
                            ctx,
                            &self.profiles,
                            &mut self.selected,
                            &mut self.conversation,
                            &mut self.picker,
                            100.,
                        );
                    });
                });
            })
        }
        fn frames(&mut self, count: usize) -> egui::FullOutput {
            let mut output = self.frame(vec![]);
            for _ in 1..count {
                output = self.frame(vec![]);
            }
            output
        }
        fn click(&mut self, pos: egui::Pos2) {
            let button = |pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            };
            self.frame(vec![egui::Event::PointerMoved(pos)]);
            self.frame(vec![button(true)]);
            self.frame(vec![button(false)]);
        }
        fn control(&self) -> egui::Rect {
            self.ctx
                .data_mut(|d| d.get_temp(egui::Id::new("chat-model-control-rect")))
                .unwrap()
        }
        fn popup(&self) -> egui::Id {
            self.ctx
                .data_mut(|d| d.get_temp::<egui::Id>(egui::Id::new("chat-model-control-id")))
                .unwrap()
                .with("popup")
        }
        fn is_open(&self) -> bool {
            let popup = self.popup();
            self.ctx.memory(|m| m.is_popup_open(popup))
        }
        fn open(&mut self) {
            let center = self.control().center();
            self.click(center);
            self.frames(8);
            assert!(self.is_open());
        }
        fn close(&mut self) {
            self.ctx.memory_mut(|m| m.close_popup());
            self.frames(3);
        }
        fn area(&self) -> egui::Rect {
            let popup = self.popup();
            self.ctx.memory(|m| m.area_rect(popup)).unwrap()
        }
        /// Rect of a painted text that lies completely inside the visible popup.
        fn visible(&mut self, label: &str) -> Option<egui::Rect> {
            fn find(shape: &egui::Shape, label: &str) -> Option<egui::Rect> {
                match shape {
                    egui::Shape::Text(t) if t.galley.text() == label => {
                        Some(t.galley.rect.translate(t.pos.to_vec2()))
                    }
                    egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s, label)),
                    _ => None,
                }
            }
            let output = self.frames(1);
            let area = self.area();
            output.shapes.iter().find_map(|clipped| {
                find(&clipped.shape, label).filter(|rect| {
                    clipped.clip_rect.contains_rect(*rect) && area.contains_rect(*rect)
                })
            })
        }
        fn label(&self, key: &str) -> String {
            text(&self.ctx, key)
        }
    }

    #[test]
    fn popup_height_follows_its_content_after_any_smaller_opening() {
        for smaller in ["missing", "custom"] {
            let mut composer = Composer::new();
            composer.selected = smaller.into();
            composer.frames(3);
            composer.open();
            assert!(composer.area().height() < 250., "{smaller}");
            composer.close();
            composer.selected = ChatConnection::codex().id;
            composer.frames(3);
            composer.open();
            assert!(
                composer.area().height() >= 300.,
                "{smaller}: {:?}",
                composer.area()
            );
            let ultra = composer.label("chat.controls.effort.ultra");
            assert!(composer.visible(&ultra).is_some(), "{smaller}");
            // The same holds when the content changes under an open list.
            composer.selected = "missing".into();
            composer.frames(6);
            composer.selected = ChatConnection::codex().id;
            composer.frames(8);
            assert!(composer.area().height() >= 300., "open {smaller}");
        }
    }

    #[test]
    fn popup_scrolls_in_a_short_window_and_recovers_when_it_grows() {
        let mut composer = Composer::new();
        composer.screen = egui::vec2(1100., 160.);
        composer.frames(3);
        composer.open();
        let area = composer.area();
        assert!(area.top() >= 0. && area.height() <= 160., "{area:?}");
        let ultra = composer.label("chat.controls.effort.ultra");
        assert!(
            composer.visible(&ultra).is_none(),
            "{area:?} {:?}",
            composer.visible(&ultra)
        );
        // Wheel over the reasoning column: the model catalog scrolls on its own.
        let pointer = egui::pos2(area.right() - 60., area.center().y);
        composer.frame(vec![egui::Event::PointerMoved(pointer)]);
        let reached = (0..10).any(|_| {
            composer.frame(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., -40.),
                modifiers: Default::default(),
            }]);
            composer.frames(30);
            composer.visible(&ultra).is_some()
        });
        assert!(reached, "the last choice must be reachable");
        composer.close();
        composer.screen = egui::vec2(1280., 850.);
        composer.frames(3);
        composer.open();
        assert!(composer.area().height() >= 300., "{:?}", composer.area());
    }

    #[test]
    fn popup_choices_align_select_and_close_with_ordinary_input() {
        let mut composer = Composer::new();
        composer.open();
        let area = composer.area();
        assert!(area.right() <= 1280. && area.width() <= 375., "{area:?}");
        let default = ChatConnection::codex().model;
        let chosen = composer.visible(&default).unwrap();
        let other = composer.visible("gpt-4.1").unwrap();
        assert_eq!(chosen.left(), other.left());
        composer.click(other.center());
        assert_eq!(composer.conversation.model, "gpt-4.1");
        assert!(composer.is_open());
        let high = composer.label("chat.controls.effort.high");
        let high = composer.visible(&high).unwrap();
        composer.click(high.center());
        assert_eq!(
            composer.conversation.reasoning_effort.as_deref(),
            Some("high")
        );
        composer.click(egui::pos2(20., 20.));
        composer.frames(2);
        assert!(!composer.is_open());
        composer.open();
        composer.frame(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]);
        composer.frames(2);
        assert!(!composer.is_open());
        // The closed selector opens and closes with its own button.
        composer.open();
        let center = composer.control().center();
        composer.click(center);
        composer.frames(2);
        assert!(!composer.is_open());
    }

    #[test]
    fn overrides_apply_to_a_snapshot_and_reject_ineffective_reasoning() {
        let profile = ChatConnection::codex();
        let conversation = Conversation {
            model: "chosen-model".into(),
            reasoning_effort: Some("high".into()),
            ..Default::default()
        };
        let mut snapshot = profile.clone();
        conversation
            .apply_connection_overrides(&mut snapshot)
            .unwrap();
        assert_eq!(snapshot.model, "chosen-model");
        assert_eq!(snapshot.reasoning_effort, "high");
        assert_ne!(profile, snapshot);
        let mut unsupported = ChatConnection::claude();
        assert!(conversation
            .apply_connection_overrides(&mut unsupported)
            .is_err());
        let default = Conversation {
            reasoning_effort: Some(String::new()),
            ..Default::default()
        };
        default.apply_connection_overrides(&mut snapshot).unwrap();
        assert!(snapshot.reasoning_effort.is_empty());
    }
}
