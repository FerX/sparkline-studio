//! First launch for a local profile. No browser activity until a link is clicked.
use super::{egui, form_controls, text, Action, Status, Studio};
use crate::app::{
    editor_footer::EditorFooter,
    localization::{self, UiLocale},
};
use crate::preferences::{staged::StagedSave, LanguagePreference, Preferences};
use std::{
    path::Path,
    sync::{atomic::AtomicBool, mpsc},
};

pub(super) fn community(ui: &mut egui::Ui) {
    ui.horizontal_wrapped(|ui| {
        ui.hyperlink_to(
            text(ui.ctx(), "welcome.star"),
            "https://github.com/FerX/sparkline-studio",
        );
        ui.hyperlink_to("YouTube", "https://www.youtube.com/@SparklineStudioLaser");
        ui.hyperlink_to(
            "Instagram",
            "https://www.instagram.com/sparkline.studio.laser/",
        );
    });
}

pub(super) struct Wizard {
    page: usize,
    usage: Option<bool>,
    launches: Option<bool>,
    restore: bool,
    language: LanguagePreference,
    preview: bool,
    saving: Option<mpsc::Receiver<bool>>,
    failed: bool,
}

fn save_language(path: &Path, current: &Preferences, language: LanguagePreference) -> bool {
    let mut draft = current.clone();
    draft.display.language = language;
    let cancel = AtomicBool::new(false);
    StagedSave::prepare(path, Some(current), &draft, &cancel)
        .and_then(|save| save.publish(&cancel))
        .is_ok()
}

impl Studio {
    pub(in crate::app) fn welcome_open(&self) -> bool {
        self.support.welcome.is_some()
    }

    pub(in crate::app) fn preview_welcome(
        &mut self,
        ctx: &egui::Context,
    ) -> Result<(), &'static str> {
        if !self.support_allowed() || self.support.job.is_some() {
            return Err("The dialog is disabled in the current state");
        }
        self.start_welcome(ctx, true);
        Ok(())
    }

    pub(super) fn start_welcome(&mut self, ctx: &egui::Context, preview: bool) {
        self.support.status = Status::Quiet;
        self.support.welcome = Some(Wizard {
            page: 0,
            usage: None,
            launches: (!preview && self.launch_default()).then_some(true),
            restore: false,
            language: self.preferences.display.language,
            preview,
            saving: None,
            failed: false,
        });
        ctx.request_repaint();
    }

    pub(super) fn welcome_frame(&mut self, ctx: &egui::Context) -> bool {
        let Some(mut wizard) = self.support.welcome.take() else {
            return false;
        };
        if let Some(rx) = &wizard.saving {
            match rx.try_recv() {
                Ok(true) => {
                    self.support.restore = wizard.restore;
                    self.preferences.display.language = wizard.language;
                    if wizard.launches.is_some() {
                        self.launch_choice(wizard.launches);
                    }
                    if wizard.usage.is_some() {
                        self.usage_choice(wizard.usage);
                    }
                    self.support
                        .launch(ctx, &self.preferences_path, Action::FinishWelcome);
                    return true;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                _ => {
                    wizard.saving = None;
                    wizard.failed = true;
                }
            }
        }
        if wizard.saving.is_none()
            && (self.menu_modal_open() || self.daily_machine_connected() || self.machine_busy())
        {
            localization::set_locale(
                ctx,
                localization::locale_for_preference(self.preferences.display.language),
            );
            return false;
        }
        let page = wizard.page;
        let finish = wizard.draw(ctx);
        if finish || page != wizard.page {
            ctx.request_repaint();
        }
        if !finish {
            self.support.welcome = Some(wizard);
        } else if wizard.preview || wizard.failed {
            localization::set_locale(
                ctx,
                localization::locale_for_preference(self.preferences.display.language),
            );
        } else if wizard.language == self.preferences.display.language {
            self.support.restore = wizard.restore;
            if wizard.launches.is_some() {
                self.launch_choice(wizard.launches);
            }
            if wizard.usage.is_some() {
                self.usage_choice(wizard.usage);
            }
            self.support
                .launch(ctx, &self.preferences_path, Action::FinishWelcome);
        } else {
            let path = self.preferences_path.clone();
            let prefs = self.preferences.clone();
            let language = wizard.language;
            let (tx, rx) = mpsc::channel();
            let wake = ctx.clone();
            wizard.saving = Some(rx);
            wizard.failed = std::thread::Builder::new()
                .name("sparkline-welcome".into())
                .spawn(move || {
                    let _ = tx.send(save_language(&path, &prefs, language));
                    wake.request_repaint();
                })
                .is_err();
            self.support.welcome = Some(wizard);
        }
        true
    }
}

impl Wizard {
    fn draw(&mut self, ctx: &egui::Context) -> bool {
        let title = text(
            ctx,
            [
                "welcome.title",
                "welcome.limits",
                "usage.title",
                "welcome.follow",
            ][self.page],
        );
        let mut finish = false;
        form_controls::named_dialog(ctx, egui::Id::new("sparkline-welcome"), &title, |ui| {
            ui.set_width(460_f32.min(ctx.screen_rect().width() - 48.).max(1.));
            ui.spacing_mut().item_spacing.y = 9.;
            ui.horizontal(|ui| {
                ui.strong("SparkLine Studio");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(format!("{} / 4", self.page + 1));
                });
            });
            ui.add(egui::ProgressBar::new((self.page + 1) as f32 / 4.).desired_height(4.));
            if self.saving.is_some() {
                ui.disable();
            }
            let max_height = if self.page == 2 && self.launches.is_some() {
                305.
            } else {
                156.
            };
            let h = (ctx.screen_rect().height() - 165.).clamp(48., max_height);
            egui::ScrollArea::vertical()
                .id_salt(self.page)
                .max_height(h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.heading(&title);
                    match self.page {
                        0 => {
                            ui.label(text(ctx, "welcome.language"));
                            ui.horizontal_wrapped(|ui| {
                                let width =
                                    (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
                                for (lang, loc, label) in [
                                    (
                                        LanguagePreference::Italian,
                                        UiLocale::Italian,
                                        "language_italian",
                                    ),
                                    (
                                        LanguagePreference::English,
                                        UiLocale::English,
                                        "language_english",
                                    ),
                                ] {
                                    if ui
                                        .add_sized(
                                            [width, form_controls::ACTION_HEIGHT],
                                            egui::Button::new(text(ctx, label))
                                                .selected(localization::locale(ctx) == loc),
                                        )
                                        .clicked()
                                    {
                                        self.language = lang;
                                        localization::set_locale(ctx, loc);
                                        ctx.request_repaint();
                                    }
                                }
                            });
                            ui.weak(text(ctx, "welcome.settings"));
                        }
                        1 => {
                            ui.label(text(ctx, "welcome.development"));
                            ui.label(text(ctx, "welcome.diagnostics"));
                            ui.checkbox(&mut self.restore, text(ctx, "profile.welcome"));
                        }
                        2 => {
                            if let Some(value) = &mut self.launches {
                                ui.checkbox(value, text(ctx, "launch.title"));
                                ui.label(text(ctx, "launch.help"));
                                ui.separator();
                                ui.label(text(ctx, "launch.unique"));
                            }
                            ui.label(text(ctx, "usage.help"));
                            ui.horizontal(|ui| {
                                ui.radio_value(&mut self.usage, Some(false), text(ctx, "usage.no"));
                                ui.radio_value(&mut self.usage, Some(true), text(ctx, "usage.yes"));
                            });
                        }
                        _ => {
                            ui.label(text(ctx, "welcome.invite"));
                            community(ui);
                            ui.weak(text(ctx, "welcome.optional"));
                        }
                    }
                });
            if self.failed {
                ui.label(text(ctx, "welcome.error"));
            }
            ui.separator();
            let actions = EditorFooter::below(ui, |footer, ui| {
                footer.actions_with_text(
                    ui,
                    !self.failed,
                    &text(
                        ctx,
                        if self.page == 0 || self.failed {
                            "welcome.skip"
                        } else {
                            "welcome.back"
                        },
                    ),
                    &text(
                        ctx,
                        if self.page == 3 {
                            "welcome.start"
                        } else {
                            "welcome.next"
                        },
                    ),
                )
            });
            if actions.cancel {
                if self.page == 0 || self.failed {
                    self.restore = false;
                    self.launches = None;
                    self.usage = None;
                    finish = true;
                } else {
                    self.page -= 1;
                }
            } else if actions.apply {
                if self.page == 3 {
                    finish = true;
                } else {
                    self.page += 1;
                }
            }
        });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.restore = false;
            self.launches = None;
            self.usage = None;
            finish = true;
        }
        self.saving.is_none() && finish
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn language_save_preserves_preferences_and_rejects_stale_updates() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("settings.json");
        let mut prefs = Preferences::default();
        prefs.display.high_contrast = true;
        assert!(save_language(&p, &prefs, LanguagePreference::Italian));
        assert!(!save_language(&p, &prefs, LanguagePreference::English));
        prefs.display.language = LanguagePreference::Italian;
        assert_eq!(crate::preferences::load_preferences(&p).preferences, prefs);
    }
}
