use super::*;
use crate::app::{form_controls, icons};
use crate::preferences::material_shortcuts::MaterialShortcuts;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Filter {
    #[default]
    All,
    Favorites,
    Recent,
}
impl Filter {
    fn key(self) -> &'static str {
        match self {
            Self::All => "materials.all",
            Self::Favorites => "materials.favorites",
            Self::Recent => "materials.recent",
        }
    }
}

enum Term {
    Thickness(f64),
    Text(String),
}

fn terms(query: &str) -> Vec<Term> {
    let mut words = query.split_whitespace().map(str::to_lowercase).peekable();
    let mut terms = Vec::new();
    while let Some(word) = words.next() {
        // Preserve matching rows while typing the final unit, with or
        // without a space. A longer word like MDF remains a name filter.
        let last = words.peek().is_none();
        if last && word == "m" && matches!(terms.last(), Some(Term::Thickness(_))) {
            break;
        }
        let n = word
            .strip_suffix("mm")
            .or_else(|| if last { word.strip_suffix('m') } else { None })
            .unwrap_or(&word);
        if n.bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b','))
        {
            if let Ok(value) = n.replace(',', ".").parse::<f64>() {
                if n == word && words.peek().is_some_and(|s| s == "mm") {
                    words.next();
                }
                terms.push(Term::Thickness(value));
                continue;
            }
        }
        terms.push(Term::Text(word));
    }
    terms
}

fn matches_terms(recipe: &MaterialRecipe, terms: &[Term]) -> bool {
    if terms.is_empty() {
        return true;
    }
    let name = format!("{} {}", recipe.material, recipe.name).to_lowercase();
    terms.iter().all(|t| match t {
        Term::Thickness(mm) => recipe.thickness_mm == Some(*mm),
        Term::Text(s) => name.contains(s),
    })
}

fn results<'a>(
    library: &'a MaterialLibrary,
    query: &str,
    filter: Filter,
    shortcuts: &MaterialShortcuts,
) -> Vec<&'a MaterialRecipe> {
    let terms = terms(query);
    let mut rows: Vec<_> = library
        .recipes()
        .iter()
        .filter(|r| {
            matches_terms(r, &terms)
                && match filter {
                    Filter::All => true,
                    Filter::Favorites => shortcuts.favorite(&library.id, &r.id),
                    Filter::Recent => shortcuts.recent(&library.id, &r.id).is_some(),
                }
        })
        .collect();
    if filter == Filter::Recent {
        rows.sort_by_key(|r| shortcuts.recent(&library.id, &r.id));
    }
    rows
}

impl MaterialsPanel {
    pub(super) fn browse(
        &mut self,
        ui: &mut egui::Ui,
        input: MaterialsPanelInput<'_>,
        actions: &mut Vec<MaterialsAction>,
    ) {
        let ctx = ui.ctx().clone();
        ui.spacing_mut().item_spacing.y = 4.;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - ui.spacing().item_spacing.x - 28.).max(1.);
            ui.allocate_ui_with_layout(
                egui::vec2(width, 28.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    self.library_selector(ui, input, actions);
                },
            );
            if icons::sized_button(ui, "settings", &text(&ctx, "materials_manage"), true, 28.)
                .clicked()
            {
                self.manager_open = true;
            }
        });
        if let Some(library) = self.selected_library(input.libraries) {
            reference_label(ui, library, input.active_machine);
        }
        let previous = self.filter;
        let mut changed = false;
        ui.horizontal(|ui| {
            let width = (ui.available_width() - ui.spacing().item_spacing.x - 101.).max(1.);
            ui.allocate_ui_with_layout(
                egui::vec2(width, 24.),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    material_field(ui, "materials_search", |ui, caption| {
                        changed = form_controls::text_field(
                            ui,
                            egui::TextEdit::singleline(&mut self.search)
                                .char_limit(180)
                                .hint_text(text(&ctx, "materials.search_hint")),
                        )
                        .labelled_by(caption)
                        .on_hover_text(text(&ctx, "materials_search_hint"))
                        .changed();
                    });
                },
            );
            let filter_name = text(&ctx, "materials.filter");
            let combo = egui::ComboBox::from_id_salt("recipe-filter")
                .width(101.)
                .truncate()
                .selected_text(text(&ctx, self.filter.key()))
                .show_ui(ui, |ui| {
                    let mut clicked = false;
                    for f in [Filter::All, Filter::Favorites, Filter::Recent] {
                        clicked |= ui
                            .selectable_value(&mut self.filter, f, text(&ctx, f.key()))
                            .clicked();
                    }
                    clicked
                });
            form_controls::finish_named_combo_choice(
                combo,
                &filter_name,
                &text(&ctx, self.filter.key()),
            )
            .on_hover_text(filter_name);
        });
        let Some(library) = self.selected_library(input.libraries) else {
            ui.label(text(&ctx, "materials_no_library_available"));
            if ui.button(text(&ctx, "materials_import_library")).clicked() {
                actions.push(MaterialsAction::ImportLibrary);
            }
            return;
        };
        let rows = results(library, &self.search, self.filter, input.shortcuts);
        if !rows
            .iter()
            .any(|r| Some(&r.id) == self.selected_recipe.as_ref())
        {
            self.selected_recipe = None;
        }
        // Leave space for the common single-stage comparison. At the top of
        // the list, show complete catalog rows with no trailing row fragment.
        let gap = ui.spacing().item_spacing.y;
        let stride = 28. + gap;
        let visible = ((ui.available_height() - 100. + gap) / stride)
            .floor()
            .clamp(2., 8.);
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt("materials-recipes")
            .min_scrolled_height(28.)
            .max_height(visible * stride - gap)
            .auto_shrink([false, true]);
        if changed || previous != self.filter {
            scroll = scroll.vertical_scroll_offset(0.);
        }
        scroll.show(ui, |ui| {
            if rows.is_empty() {
                let key = if !self.search.trim().is_empty() {
                    "materials_no_search_results"
                } else {
                    match self.filter {
                        Filter::All => "materials_no_recipes",
                        Filter::Favorites => "materials.no_favorites",
                        Filter::Recent => "materials.no_recent",
                    }
                };
                ui.label(text(&ctx, key));
            }
            for recipe in rows {
                ui.push_id((&library.id, &recipe.id), |ui| {
                    ui.horizontal(|ui| {
                        let favorite = input.shortcuts.favorite(&library.id, &recipe.id);
                        let tip = text_with(
                            &ctx,
                            if favorite {
                                "materials.unstar"
                            } else {
                                "materials.star"
                            },
                            &[("name", recipe.name.clone())],
                        );
                        let can_edit = !input.machine_busy
                            && !input.storage_busy
                            && input.pending_import.is_none();
                        if icons::toggle(
                            ui,
                            "star",
                            &tip,
                            can_edit,
                            favorite,
                            egui::Vec2::splat(28.),
                        )
                        .clicked()
                        {
                            actions.push(MaterialsAction::Favorite {
                                library_id: library.id.clone(),
                                recipe_id: recipe.id.clone(),
                            });
                        }
                        let label = recipe_label(&ctx, recipe);
                        let response = form_controls::catalog_row(
                            ui,
                            self.selected_recipe.as_ref() == Some(&recipe.id),
                            &label,
                            ui.available_width(),
                        )
                        .on_hover_text(format!("{label}\n{}", recipe.description));
                        if response.clicked() {
                            self.selected_recipe = Some(recipe.id.clone());
                        }
                    })
                });
            }
        });
    }
}

pub(super) fn recipe_label(ctx: &egui::Context, recipe: &MaterialRecipe) -> String {
    let thickness = recipe.thickness_mm.map_or_else(
        || text(ctx, "materials_any_thickness"),
        |mm| format!("{mm} mm"),
    );
    let mut label = format!("{} · {thickness}", recipe.name);
    if !recipe.material.is_empty() {
        label.push_str(" · ");
        label.push_str(&recipe.material);
    }
    label
}

fn reference_label(ui: &mut egui::Ui, library: &MaterialLibrary, active: Option<&str>) {
    let Some(reference) = library.reference_machine.as_ref() else {
        ui.small(text(ui.ctx(), "materials_reference_none"));
        return;
    };
    let key = match active {
        Some(id) if id == reference.id => "materials.reference_match",
        Some(_) => "materials.reference_other",
        None => "materials.reference_unknown",
    };
    let value = text_with(ui.ctx(), key, &[("name", reference.name.clone())]);
    let color = if active.is_some_and(|id| id != reference.id) {
        ui.visuals().warn_fg_color
    } else {
        ui.visuals().text_color()
    };
    ui.add(egui::Label::new(egui::RichText::new(&value).color(color)).truncate())
        .on_hover_text(value);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn materials872_numbers_are_exact_and_names_are_searchable() {
        let mut recipe = MaterialRecipe {
            id: RecipeId::new("one").unwrap(),
            name: "Cut 30W".into(),
            material: "Birch".into(),
            thickness_mm: Some(3.),
            description: String::new(),
            program: super::super::tests::program(&[crate::document::LayerMode::Line], 1),
        };
        for term in [
            "3",
            "3.00",
            "3m",
            "3 m",
            "3mm",
            "birch 3,00 MM",
            "cut 30w 3",
        ] {
            assert!(matches_terms(&recipe, &terms(term)), "{term}");
        }
        assert!(!matches_terms(&recipe, &terms("3 MDF")));
        for mm in [None, Some(13.), Some(30.), Some(3.001)] {
            recipe.thickness_mm = mm;
            assert!(!matches_terms(&recipe, &terms("3")));
            assert!(matches_terms(&recipe, &terms("30W")));
        }
    }

    #[test]
    fn materials872_recents_follow_usage_not_catalog_order_and_combine_with_search() {
        let id = LibraryId::new("wood").unwrap();
        let mut library = MaterialLibrary::new(id.clone(), "Wood").unwrap();
        let mut shortcuts = MaterialShortcuts::default();
        for (i, mm) in [3., 13., 3.].into_iter().enumerate() {
            let recipe = MaterialRecipe {
                id: RecipeId::new(format!("r{i}")).unwrap(),
                name: format!("Cut {i}"),
                material: "Birch".into(),
                thickness_mm: Some(mm),
                description: String::new(),
                program: super::super::tests::program(&[crate::document::LayerMode::Line], 1),
            };
            shortcuts.remember((id.clone(), recipe.id.clone()));
            if i == 2 {
                shortcuts.toggle((id.clone(), recipe.id.clone()));
            }
            library = library.with_recipe(recipe).unwrap();
        }
        let visible = |filter| {
            results(&library, "birch 3mm", filter, &shortcuts)
                .into_iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(visible(Filter::Recent), ["r2", "r0"]);
        assert_eq!(visible(Filter::Favorites), ["r2"]);
        assert_eq!(visible(Filter::All), ["r0", "r2"]);
    }
}
