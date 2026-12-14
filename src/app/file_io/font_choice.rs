//! Replacements chosen for the fonts an imported SVG asks for and this
//! computer does not have.
use super::{check_cancel, localization, svg_fonts::Installed, PreparedImport};
use crate::svg_io::{self, MissingFont};
use eframe::egui;
use std::{collections::BTreeMap, sync::atomic::AtomicBool};

/// The face already used for a missing font until another is chosen.
const BUNDLED: &str = "Roboto";

#[derive(Debug, Default)]
pub(super) struct FontChoice {
    /// Every imported text set in the bundled face for want of its own.
    pub(super) substitutions: Vec<svg_io::Substitution>,
    /// Installed families offered in the review, listed off the UI thread.
    pub(super) families: Vec<String>,
    /// Missing family to the installed one chosen for it.
    pub(super) chosen: BTreeMap<String, String>,
    /// A chosen family and a text it cannot draw.
    pub(super) refused: Option<(String, String)>,
    query: String,
}

/// Set the texts again in the chosen faces. A face that cannot draw one of
/// them changes nothing and is reported for another choice.
pub(super) fn apply_choices(
    mut prepared: PreparedImport,
    cancel: &AtomicBool,
) -> Result<PreparedImport, String> {
    prepared.fonts.refused = None;
    if prepared.fonts.chosen.is_empty() {
        return Ok(prepared);
    }
    let installed = Installed::new(cancel);
    let mut document = prepared.document.clone();
    for entry in &prepared.fonts.substitutions {
        check_cancel(cancel)?;
        let Some(name) = prepared.fonts.chosen.get(&entry.family) else {
            continue;
        };
        let (weight, italic) = entry.style();
        let set = match installed.find(name, weight, italic) {
            Some(font) => svg_io::substitute_font(&mut document, entry, &font, cancel)?,
            None => false,
        };
        if !set {
            let refused = (name.clone(), entry.text().to_owned());
            prepared.fonts.chosen.remove(&entry.family);
            prepared.fonts.refused = Some(refused);
            return Ok(prepared);
        }
    }
    document.validate()?;
    prepared.document = document;
    prepared.fonts.chosen.clear();
    prepared.fonts.substitutions.clear();
    Ok(prepared)
}

/// One missing family: its texts and the menu choosing what replaces it.
pub(super) fn row(ui: &mut egui::Ui, choice: &mut FontChoice, font: &MissingFont, line: String) {
    ui.add(egui::Label::new(line).wrap());
    let selected = choice
        .chosen
        .get(&font.family)
        .cloned()
        .unwrap_or_else(|| BUNDLED.to_owned());
    let caption = localization::text(ui.ctx(), "svg_import.replace_with");
    ui.horizontal(|ui| {
        // The caption centers on a menu of the field height.
        crate::app::form_controls::compact_fields(ui);
        ui.add_space(10.);
        ui.label(&caption);
        let mut picked = None;
        let query = &mut choice.query;
        let families = &choice.families;
        let selector = egui::ComboBox::from_id_salt(("svg-missing-font", &font.family))
            .close_behavior(egui::popup::PopupCloseBehavior::CloseOnClickOutside)
            .width(220.)
            .truncate()
            .selected_text(&selected)
            .show_ui(ui, |ui| {
                let search = localization::text(ui.ctx(), "font_browser.search");
                ui.add(egui::TextEdit::singleline(query).hint_text(search));
                let wanted = query.to_lowercase();
                let visible: Vec<&str> = std::iter::once(BUNDLED)
                    .chain(families.iter().map(String::as_str))
                    .filter(|name| name.to_lowercase().contains(&wanted))
                    .collect();
                egui::ScrollArea::vertical().max_height(220.).show_rows(
                    ui,
                    22.,
                    visible.len(),
                    |ui, rows| {
                        for row in rows {
                            let name = visible[row];
                            if ui.selectable_label(name == selected, name).clicked() {
                                picked = Some(name.to_owned());
                            }
                        }
                    },
                );
                picked.is_some()
            });
        crate::app::form_controls::finish_named_combo_choice(
            selector,
            &format!("{caption} · {}", font.family),
            &selected,
        );
        if let Some(name) = picked {
            if name == BUNDLED {
                choice.chosen.remove(&font.family);
            } else {
                choice.chosen.insert(font.family.clone(), name);
            }
            choice.refused = None;
        }
    });
}
