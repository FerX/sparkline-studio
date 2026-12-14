use super::super::{
    persist_preset_controls, show_preset_controls_with_loader, PresetControlsState, PresetEvent,
};
use super::*;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    value: f64,
}

fn load(preferences: &Preferences, namespace: &str, name: &str) -> Result<Draft, PreferenceError> {
    preferences.load_preset(namespace, name)
}

/// The preset list driven with real pointer input.
struct Menu {
    ctx: egui::Context,
    language: LanguagePreference,
    preferences: Preferences,
    draft: Draft,
    state: PresetControlsState,
    texts: Vec<(String, egui::Pos2)>,
}

impl Menu {
    fn new(language: LanguagePreference) -> Self {
        let mut menu = Self {
            ctx: egui::Context::default(),
            language,
            preferences: Preferences::default(),
            draft: Draft { value: 1. },
            state: PresetControlsState::menu(),
            texts: Vec::new(),
        };
        menu.frame(vec![]);
        menu
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> PresetEvent {
        let mut event = PresetEvent::None;
        let output = self.ctx.run(
            egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800., 700.),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    event = show_preset_controls_with_loader(
                        ui,
                        self.language,
                        &mut self.preferences,
                        "box_design",
                        &mut self.draft,
                        &mut self.state,
                        load,
                    );
                });
            },
        );
        self.texts = output
            .shapes
            .iter()
            .filter_map(|entry| match &entry.shape {
                egui::Shape::Text(shape) => Some((
                    shape.galley.text().to_owned(),
                    shape.visual_bounding_rect().center(),
                )),
                _ => None,
            })
            .collect();
        event
    }

    fn settle(&mut self) {
        for _ in 0..3 {
            self.frame(vec![]);
        }
    }

    fn open(&mut self) {
        self.state.reveal();
        self.settle();
        self.settle();
    }

    fn shows(&self, text: &str) -> bool {
        self.texts.iter().any(|(shown, _)| shown == text)
    }

    fn text(&self, key: &str) -> String {
        tr(self.language, key)
    }

    fn click(&mut self, key: &str) -> PresetEvent {
        let label = self.text(key);
        let position = self
            .texts
            .iter()
            .rev()
            .find(|(shown, _)| *shown == label)
            .unwrap_or_else(|| panic!("{label:?} is not shown in {:?}", self.texts))
            .1;
        let button = |pressed| egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let pressed = self.frame(vec![egui::Event::PointerMoved(position), button(true)]);
        let released = self.frame(vec![button(false)]);
        self.settle();
        if released == PresetEvent::None {
            pressed
        } else {
            released
        }
    }

    fn choose(&mut self, path: &Path) {
        self.state.chosen_file = Some(path.to_owned());
    }
}

#[test]
fn export_then_import_through_the_list_reports_each_result_in_both_languages() {
    for language in [LanguagePreference::Italian, LanguagePreference::English] {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("presets.json");
        let mut source = Menu::new(language);
        for (name, value) in [("Oak", 0.1 + 0.2), ("Pine", 2.)] {
            source
                .preferences
                .save_preset("box_design", name, &Draft { value })
                .unwrap();
        }
        source.open();
        source.choose(&path);
        let before = source.preferences.clone();
        assert_eq!(source.click("preset_export"), PresetEvent::None);
        assert_eq!(source.preferences, before);
        assert!(path.is_file());
        // The list stays open and says what happened.
        assert!(source.shows(&counted(language, "preset_file.exported", 2)));

        let mut target = Menu::new(language);
        target
            .preferences
            .save_preset("box_design", "Oak", &Draft { value: 7. })
            .unwrap();
        target.open();
        target.choose(&path);
        assert_eq!(
            target.click("preset_import"),
            PresetEvent::PreferencesChanged
        );
        assert_eq!(
            target.preferences.preset_names("box_design").unwrap(),
            ["Oak", "Oak (2)", "Pine"]
        );
        assert_eq!(
            load(&target.preferences, "box_design", "Oak").unwrap(),
            Draft { value: 7. }
        );
        // Importing loads nothing: the draft and the choice are untouched.
        assert_eq!(target.draft, Draft { value: 1. });
        assert!(target.state.selected.is_empty());
        assert!(target.shows(&counted(language, "preset_file.imported", 2)));
        assert!(!target.shows(&tr(language, "preset_import")));
        // Back to the list, which now holds the added presets.
        target.click("preset_file.back");
        assert!(target.shows("Oak (2)"));

        // The same file again adds nothing and reports no change to persist.
        target.choose(&path);
        assert_eq!(target.click("preset_import"), PresetEvent::None);
        assert!(target.shows(&tr(language, "preset_file.imported.none")));
        assert!(target.shows(&counted(language, "preset_file.skipped", 2)));
        target.click("preset_file.back");
        assert!(target.state.file_outcome.is_none());
    }
}

#[test]
fn a_cancelled_file_window_and_an_empty_list_change_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("presets.json");
    let mut menu = Menu::new(LanguagePreference::English);
    menu.open();
    // Nothing to export: the command is disabled.
    menu.choose(&path);
    assert_eq!(menu.click("preset_export"), PresetEvent::None);
    assert!(!path.exists() && menu.state.file_outcome.is_none());
    menu.state.chosen_file = None;
    assert_eq!(menu.click("preset_import"), PresetEvent::None);
    assert!(menu.state.file_outcome.is_none());
    assert_eq!(menu.preferences, Preferences::default());
    assert!(menu.shows(&menu.text("preset_import")));
}

#[test]
fn a_refused_file_is_explained_in_the_list_and_forgotten_when_it_closes() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("presets.json");
    let mut other = Preferences::default();
    other
        .save_preset("effects-stack", "Stack", &Draft { value: 1. })
        .unwrap();
    let admit = |value: &Value| Ok(value.clone());
    std::fs::write(&path, other.export_presets("effects-stack", admit).unwrap()).unwrap();
    for language in [LanguagePreference::Italian, LanguagePreference::English] {
        let mut menu = Menu::new(language);
        menu.open();
        menu.choose(&path);
        assert_eq!(menu.click("preset_import"), PresetEvent::None);
        assert_eq!(menu.preferences, Preferences::default());
        let (summary, detail) = failure(
            language,
            &PresetFileError::OtherNamespace("effects-stack".into()),
        );
        assert!(summary.contains(&tr(language, "preset_file.editor.effects")));
        assert_eq!(detail.as_deref(), Some("effects-stack"));
        assert!(
            menu.texts
                .iter()
                .any(|(shown, _)| shown.replace('\n', " ") == summary),
            "{:?}",
            menu.texts
        );
        menu.frame(vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Default::default(),
        }]);
        menu.settle();
        assert!(menu.state.file_outcome.is_none());
        menu.open();
        assert!(!menu.shows(&summary));
    }
}

#[test]
fn a_failed_preference_write_undoes_the_import_and_its_report() {
    let folder = tempfile::tempdir().unwrap();
    let exported = folder.path().join("presets.json");
    let damaged = folder.path().join("preferences.json");
    std::fs::write(&damaged, b"{broken").unwrap();
    let mut source = Preferences::default();
    source
        .save_preset("box_design", "Oak", &Draft { value: 2. })
        .unwrap();
    let admit = |value: &Value| Ok(value.clone());
    std::fs::write(
        &exported,
        source.export_presets("box_design", admit).unwrap(),
    )
    .unwrap();
    let mut menu = Menu::new(LanguagePreference::English);
    menu.open();
    menu.choose(&exported);
    let before = menu.preferences.clone();
    let event = menu.click("preset_import");
    assert_eq!(event, PresetEvent::PreferencesChanged);
    persist_preset_controls(
        &damaged,
        before.clone(),
        &mut menu.preferences,
        event,
        &mut menu.state,
    );
    assert_eq!(menu.preferences, before);
    assert!(menu.state.file_outcome.is_none() && menu.state.error.is_some());
    assert_eq!(std::fs::read(&damaged).unwrap(), b"{broken");
}

#[test]
fn every_editor_namespace_has_a_translated_name_and_long_reports_are_bounded() {
    for namespace in [
        "box_design",
        "layer-recipes",
        "material-tests",
        "image-processing",
        "modifier-offset",
        "effects-stack",
        "code-qr",
        "code-128",
        "text-outline-layout",
        "text-single-line-layout",
    ] {
        for language in [LanguagePreference::Italian, LanguagePreference::English] {
            assert_ne!(editor_name(language, namespace), namespace);
        }
    }
    let report = FileOutcome::Imported(PresetImport {
        added: 9,
        skipped: 1,
        renamed: (0..9)
            .map(|n| (format!("P{n}"), format!("P{n} (2)")))
            .collect(),
    });
    let lines = report_lines(LanguagePreference::English, &report);
    assert_eq!(lines.len(), 2 + LISTED_RENAMES + 1);
    assert_eq!(lines.last().unwrap(), "4 more presets received a number.");
}

#[test]
fn bridge_samples_are_shown_once_and_unknown_ones_refused() {
    let ctx = egui::Context::default();
    assert!(!review_file_outcome(&ctx, "other"));
    assert!(take_review(&ctx).is_none());
    for sample in ["imported", "rejected"] {
        assert!(review_file_outcome(&ctx, sample));
        assert!(take_review(&ctx).is_some());
        assert!(take_review(&ctx).is_none());
    }
}

#[test]
fn a_short_window_keeps_the_commands_and_host_entries_on_screen() {
    let ctx = egui::Context::default();
    let mut preferences = Preferences::default();
    for n in 0..30 {
        preferences
            .save_preset("box_design", &format!("Preset {n}"), &Draft { value: 1. })
            .unwrap();
    }
    let mut draft = Draft { value: 1. };
    let mut state = PresetControlsState::menu();
    state.reveal();
    let screen = egui::vec2(800., 600.);
    let mut bottom = f32::MAX;
    for _ in 0..8 {
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen)),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::super::show_preset_controls_with_row_tail(
                        ui,
                        LanguagePreference::English,
                        &mut preferences,
                        "box_design",
                        &mut draft,
                        &mut state,
                        (
                            load,
                            Some(|ui: &mut egui::Ui| {
                                for entry in ["First", "Second", "Third", "Last entry"] {
                                    let _ = ui.selectable_label(false, entry);
                                }
                            }),
                        ),
                    );
                });
            },
        );
        bottom = output
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                egui::Shape::Text(text) if text.galley.text() == "Last entry" => {
                    Some(text.visual_bounding_rect().bottom())
                }
                _ => None,
            })
            .unwrap_or(f32::MAX);
    }
    assert!(bottom <= screen.y, "{bottom}");
}
