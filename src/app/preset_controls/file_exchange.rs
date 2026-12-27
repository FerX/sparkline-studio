//! Export and import of the presets of one editor as a JSON file.

use super::{tr, PresetControlsState};
use crate::preferences::exchange::{
    read_preset_file, write_preset_file, PresetFileError, PresetImport,
};
use crate::preferences::{LanguagePreference, PreferenceError, Preferences};
use eframe::egui;
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;

/// Renamed presets listed one by one before the report only counts them.
const LISTED_RENAMES: usize = 5;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum FileOutcome {
    Exported(usize),
    Imported(PresetImport),
    Failed(PresetFileError),
}

fn review_id() -> egui::Id {
    egui::Id::new("preset-file-review")
}

/// Show a sample report in the next list opened by the diagnostic bridge.
/// No file or preset is read or written. False for an unknown sample.
pub(in crate::app) fn review_file_outcome(ctx: &egui::Context, sample: &str) -> bool {
    let outcome = match sample {
        "imported" => FileOutcome::Imported(PresetImport {
            added: 3,
            skipped: 2,
            renamed: vec![("MDF 3 mm".into(), "MDF 3 mm (2)".into())],
        }),
        "rejected" => FileOutcome::Failed(PresetFileError::InvalidPreset {
            name: "Plexiglass 3 mm portaoggetti".into(),
            detail: "Invalid value".into(),
        }),
        _ => return false,
    };
    ctx.data_mut(|data| data.insert_temp(review_id(), outcome));
    true
}

pub(super) fn take_review(ctx: &egui::Context) -> Option<FileOutcome> {
    ctx.data_mut(|data| {
        let outcome = data.get_temp(review_id());
        data.remove::<FileOutcome>(review_id());
        outcome
    })
}

/// The editor's own reader, run on an isolated store holding only the value.
pub(in crate::app) fn admitting<'a, T, F>(
    namespace: &'a str,
    load: &'a F,
) -> impl Fn(&Value) -> Result<Value, String> + 'a
where
    T: Serialize,
    F: Fn(&Preferences, &str, &str) -> Result<T, PreferenceError>,
{
    move |value| {
        let mut candidate = Preferences::default();
        candidate
            .save_preset(namespace, "Draft", value)
            .map_err(|error| error.to_string())?;
        let read = load(&candidate, namespace, "Draft").map_err(|error| error.to_string())?;
        serde_json::to_value(read).map_err(|error| error.to_string())
    }
}

/// Take the presets `source` holds for an editor through a file and back, with
/// that editor's reader.
#[cfg(test)]
pub(in crate::app) fn assert_file_round_trip<T, F>(source: &Preferences, namespace: &str, load: F)
where
    T: Serialize + PartialEq + std::fmt::Debug,
    F: Fn(&Preferences, &str, &str) -> Result<T, PreferenceError>,
{
    let admit = admitting(namespace, &load);
    let bytes = source.export_presets(namespace, &admit).unwrap();
    let mut target = Preferences::default();
    let report = target.import_presets(namespace, &bytes, &admit).unwrap();
    let names = source.preset_names(namespace).unwrap();
    assert!(!names.is_empty());
    assert_eq!(report.added, names.len());
    assert_eq!(target.preset_names(namespace).unwrap(), names);
    for name in &names {
        assert_eq!(
            load(&target, namespace, name).unwrap(),
            load(source, namespace, name).unwrap()
        );
    }
    // Importing again changes nothing, and no other editor takes the file.
    let before = target.clone();
    let again = target.import_presets(namespace, &bytes, &admit).unwrap();
    assert_eq!((again.added, again.skipped), (0, names.len()));
    assert_eq!(
        target.import_presets("another-editor", &bytes, &admit),
        Err(PresetFileError::OtherNamespace(namespace.into()))
    );
    // An unknown setting is refused, not dropped.
    let mut file: Value = serde_json::from_slice(&bytes).unwrap();
    file["presets"][0]["value"]["unknown_setting"] = Value::Bool(true);
    let bytes = serde_json::to_vec(&file).unwrap();
    assert!(matches!(
        Preferences::default().import_presets(namespace, &bytes, &admit),
        Err(PresetFileError::InvalidPreset { .. })
    ));
    assert_eq!(target, before);
}

/// The two file commands of the preset list. True when presets were added.
pub(super) fn commands<T, F>(
    ui: &mut egui::Ui,
    language: LanguagePreference,
    preferences: &mut Preferences,
    namespace: &str,
    state: &mut PresetControlsState,
    load: &F,
    has_presets: bool,
) -> bool
where
    T: Serialize,
    F: Fn(&Preferences, &str, &str) -> Result<T, PreferenceError>,
{
    let admit = admitting(namespace, load);
    let import = ui
        .add(egui::SelectableLabel::new(
            false,
            tr(language, "preset_import"),
        ))
        .on_hover_text(tr(language, "preset_import_help"));
    let export = ui
        .add_enabled(
            has_presets,
            egui::SelectableLabel::new(false, tr(language, "preset_export")),
        )
        .on_hover_text(tr(language, "preset_export_help"))
        .on_disabled_hover_text(tr(language, "preset_export_empty"));
    #[cfg(test)]
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::new(("preset-file-test", namespace)),
            (import.rect, export.rect),
        )
    });
    if import.clicked() {
        if let Some(path) = pick(state, language, None) {
            state.error = None;
            let result = read_preset_file(&path)
                .and_then(|bytes| preferences.import_presets(namespace, &bytes, &admit));
            let added = matches!(&result, Ok(report) if report.added > 0);
            state.file_outcome = Some(match result {
                Ok(report) => FileOutcome::Imported(report),
                Err(error) => FileOutcome::Failed(error),
            });
            return added;
        }
    } else if export.clicked() {
        let suggested = format!("sparkline-preset-{namespace}.json");
        if let Some(path) = pick(state, language, Some(&suggested)) {
            state.error = None;
            let result = crate::plan_export::DestinationReview::capture(path, true)
                .map_err(PresetFileError::Write)
                .and_then(|destination| {
                    let bytes = preferences.export_presets(namespace, &admit)?;
                    write_preset_file(&destination, &bytes)
                });
            state.file_outcome = Some(match result {
                Ok(()) => FileOutcome::Exported(
                    preferences
                        .preset_names(namespace)
                        .map_or(0, |names| names.len()),
                ),
                Err(error) => FileOutcome::Failed(error),
            });
        }
    }
    false
}

/// Ask for the file to read, or with a suggested name for the file to write.
#[cfg(not(test))]
fn pick(
    _state: &mut PresetControlsState,
    language: LanguagePreference,
    save_as: Option<&str>,
) -> Option<PathBuf> {
    let dialog = rfd::FileDialog::new().add_filter(tr(language, "file_filter.presets"), &["json"]);
    match save_as {
        Some(name) => dialog.set_file_name(name).save_file(),
        None => dialog.pick_file(),
    }
}

#[cfg(test)]
fn pick(
    state: &mut PresetControlsState,
    _language: LanguagePreference,
    _save_as: Option<&str>,
) -> Option<PathBuf> {
    state.chosen_file.take()
}

pub(super) fn show_outcome(ui: &mut egui::Ui, language: LanguagePreference, outcome: &FileOutcome) {
    match outcome {
        FileOutcome::Failed(error) => {
            let (summary, detail) = failure(language, error);
            ui.colored_label(ui.visuals().error_fg_color, summary);
            if let Some(detail) = detail {
                super::super::form_controls::exact_details(ui, "preset-file", &detail);
            }
        }
        _ => {
            for line in report_lines(language, outcome) {
                ui.label(line);
            }
        }
    }
}

fn filled(language: LanguagePreference, key: &str, values: &[(&str, String)]) -> String {
    super::super::localization::text_with_for(
        super::super::localization::locale_for_preference(language),
        key,
        values,
    )
}

fn counted(language: LanguagePreference, key: &str, count: usize) -> String {
    super::super::localization::counted_for(
        super::super::localization::locale_for_preference(language),
        key,
        count,
    )
}

fn report_lines(language: LanguagePreference, outcome: &FileOutcome) -> Vec<String> {
    match outcome {
        FileOutcome::Exported(count) => {
            vec![counted(language, "preset_file.exported", *count)]
        }
        FileOutcome::Imported(report) => {
            let mut lines = vec![if report.added == 0 {
                tr(language, "preset_file.imported.none")
            } else {
                counted(language, "preset_file.imported", report.added)
            }];
            if report.skipped > 0 {
                lines.push(counted(language, "preset_file.skipped", report.skipped));
            }
            for (from, to) in report.renamed.iter().take(LISTED_RENAMES) {
                lines.push(filled(
                    language,
                    "preset_file.renamed",
                    &[("from", from.clone()), ("to", to.clone())],
                ));
            }
            let unlisted = report.renamed.len().saturating_sub(LISTED_RENAMES);
            if unlisted > 0 {
                lines.push(counted(language, "preset_file.renamed_more", unlisted));
            }
            lines
        }
        FileOutcome::Failed(error) => vec![failure(language, error).0],
    }
}

/// The translated summary and, when there is one, the exact technical detail.
fn failure(language: LanguagePreference, error: &PresetFileError) -> (String, Option<String>) {
    let plain = |key: &str| tr(language, key);
    match error {
        PresetFileError::Read(detail) => (plain("preset_file.error.read"), Some(detail.clone())),
        PresetFileError::Write(detail) => (plain("preset_file.error.write"), Some(detail.clone())),
        PresetFileError::TooLarge => (plain("preset_file.error.large"), None),
        PresetFileError::NotPresetFile(detail) => {
            (plain("preset_file.error.format"), Some(detail.clone()))
        }
        PresetFileError::UnsupportedVersion(version) => (
            filled(
                language,
                "preset_file.error.version",
                &[("version", version.to_string())],
            ),
            None,
        ),
        PresetFileError::OtherNamespace(namespace) => (
            filled(
                language,
                "preset_file.error.editor",
                &[("editor", editor_name(language, namespace))],
            ),
            Some(namespace.clone()),
        ),
        PresetFileError::Empty => (plain("preset_file.error.empty"), None),
        PresetFileError::DuplicateName(name) => (
            filled(
                language,
                "preset_file.error.duplicate",
                &[("name", name.clone())],
            ),
            None,
        ),
        PresetFileError::InvalidPreset { name, detail } => (
            filled(
                language,
                "preset_file.error.preset",
                &[("name", name.clone())],
            ),
            Some(detail.clone()),
        ),
        PresetFileError::TooManyPresets => (plain("preset_file.error.full"), None),
    }
}

/// The operator's name for the editor that owns a namespace.
fn editor_name(language: LanguagePreference, namespace: &str) -> String {
    let key = match namespace {
        "box_design" => "preset_file.editor.box",
        "layer-recipes" => "preset_file.editor.layer",
        "material-tests" => "preset_file.editor.calibration",
        "image-processing" => "preset_file.editor.image",
        "modifier-offset" => "preset_file.editor.offset",
        "effects-stack" => "preset_file.editor.effects",
        "code-qr" => "preset_file.editor.qr",
        "code-128" => "preset_file.editor.code128",
        "text-outline-layout" => "preset_file.editor.text_outline",
        "text-single-line-layout" => "preset_file.editor.text_single_line",
        _ => return namespace.to_owned(),
    };
    tr(language, key)
}

#[cfg(test)]
mod tests;
