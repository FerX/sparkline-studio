//! Bounded application-local material library values.
//!
//! A material recipe owns a complete canonical processing program. This module
//! deliberately has no document, UI, machine or filesystem dependencies; applying
//! a recipe to a document is a separate transaction boundary.

use crate::document::ProcessingProgram;
pub use crate::material_contract::{LibraryId, RecipeId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::fmt;

pub const MAX_MATERIAL_LIBRARIES: usize = 20;
pub const MAX_RECIPES_PER_LIBRARY: usize = 200;
pub const MAX_LIBRARY_FILE_BYTES: usize = 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineReference {
    pub id: String,
    pub name: String,
}

impl MachineReference {
    pub fn validate(&self) -> Result<(), MaterialError> {
        validate_text(&self.id, 100, "reference machine identity", false)?;
        validate_text(&self.name, 200, "reference machine name", false)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialRecipe {
    pub id: RecipeId,
    pub name: String,
    pub material: String,
    pub thickness_mm: Option<f64>,
    pub description: String,
    pub program: ProcessingProgram,
}

impl MaterialRecipe {
    pub fn validate(&self) -> Result<(), MaterialError> {
        validate_identity(self.id.as_str(), "recipe")?;
        validate_text(&self.name, 200, "recipe name", false)?;
        validate_text(&self.material, 200, "material name", true)?;
        validate_description(&self.description)?;
        if let Some(value) = self.thickness_mm {
            if !value.is_finite() || !(0.001..=10_000.0).contains(&value) {
                return Err(MaterialError::Invalid(
                    "Material thickness must be between 0.001 and 10,000 mm or unset".into(),
                ));
            }
        }
        self.program.validate().map_err(MaterialError::Invalid)
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialLibrary {
    pub id: LibraryId,
    pub name: String,
    pub loaded: bool,
    pub reference_machine: Option<MachineReference>,
    recipes: Vec<MaterialRecipe>,
}

impl MaterialLibrary {
    pub fn new(id: LibraryId, name: impl Into<String>) -> Result<Self, MaterialError> {
        let library = Self {
            id,
            name: name.into(),
            loaded: true,
            reference_machine: None,
            recipes: Vec::new(),
        };
        library.validate()?;
        Ok(library)
    }

    pub fn recipes(&self) -> &[MaterialRecipe] {
        &self.recipes
    }

    pub fn recipe(&self, id: &RecipeId) -> Option<&MaterialRecipe> {
        self.recipes.iter().find(|recipe| &recipe.id == id)
    }

    pub fn with_recipe(&self, recipe: MaterialRecipe) -> Result<Self, MaterialError> {
        recipe.validate()?;
        let mut next = self.clone();
        if let Some(existing) = next
            .recipes
            .iter_mut()
            .find(|existing| existing.id == recipe.id)
        {
            *existing = recipe;
        } else {
            if next.recipes.len() >= MAX_RECIPES_PER_LIBRARY {
                return Err(MaterialError::Limit(format!(
                    "A material library may contain at most {MAX_RECIPES_PER_LIBRARY} recipes"
                )));
            }
            next.recipes.push(recipe);
        }
        next.validate()?;
        Ok(next)
    }

    pub fn without_recipe(&self, id: &RecipeId) -> Result<Self, MaterialError> {
        let mut next = self.clone();
        let index = next
            .recipes
            .iter()
            .position(|recipe| &recipe.id == id)
            .ok_or_else(|| MaterialError::NotFound("Material recipe does not exist".into()))?;
        next.recipes.remove(index);
        next.validate()?;
        Ok(next)
    }

    pub fn validate(&self) -> Result<(), MaterialError> {
        validate_identity(self.id.as_str(), "library")?;
        validate_text(&self.name, 200, "library name", false)?;
        if self.recipes.len() > MAX_RECIPES_PER_LIBRARY {
            return Err(MaterialError::Limit(format!(
                "A material library may contain at most {MAX_RECIPES_PER_LIBRARY} recipes"
            )));
        }
        if let Some(reference) = &self.reference_machine {
            reference.validate()?;
        }
        let mut identities = HashSet::new();
        for recipe in &self.recipes {
            recipe.validate()?;
            if !identities.insert(recipe.id.clone()) {
                return Err(MaterialError::Conflict(format!(
                    "Duplicate recipe identity '{}'",
                    recipe.id.as_str()
                )));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialLibraries {
    libraries: Vec<MaterialLibrary>,
    pub active_library: Option<LibraryId>,
}

impl MaterialLibraries {
    pub fn libraries(&self) -> &[MaterialLibrary] {
        &self.libraries
    }

    pub fn library(&self, id: &LibraryId) -> Option<&MaterialLibrary> {
        self.libraries.iter().find(|library| &library.id == id)
    }

    pub fn active(&self) -> Option<&MaterialLibrary> {
        self.active_library
            .as_ref()
            .and_then(|id| self.library(id))
            .filter(|library| library.loaded)
    }

    pub fn with_library(&self, library: MaterialLibrary) -> Result<Self, MaterialError> {
        library.validate()?;
        let mut next = self.clone();
        if let Some(existing) = next
            .libraries
            .iter_mut()
            .find(|existing| existing.id == library.id)
        {
            *existing = library;
        } else {
            if next.libraries.len() >= MAX_MATERIAL_LIBRARIES {
                return Err(MaterialError::Limit(format!(
                    "At most {MAX_MATERIAL_LIBRARIES} material libraries are supported"
                )));
            }
            next.libraries.push(library);
        }
        next.repair_active_selection();
        next.validate()?;
        Ok(next)
    }

    pub fn without_library(&self, id: &LibraryId) -> Result<Self, MaterialError> {
        let mut next = self.clone();
        let index = next
            .libraries
            .iter()
            .position(|library| &library.id == id)
            .ok_or_else(|| MaterialError::NotFound("Material library does not exist".into()))?;
        next.libraries.remove(index);
        next.repair_active_selection();
        next.validate()?;
        Ok(next)
    }

    pub fn select_library(&self, id: &LibraryId) -> Result<Self, MaterialError> {
        let library = self
            .library(id)
            .ok_or_else(|| MaterialError::NotFound("Material library does not exist".into()))?;
        if !library.loaded {
            return Err(MaterialError::Invalid(
                "A hidden material library cannot be selected".into(),
            ));
        }
        let mut next = self.clone();
        next.active_library = Some(id.clone());
        next.validate()?;
        Ok(next)
    }

    pub fn search(&self, query: &str) -> Vec<RecipeSearchResult> {
        let terms = query
            .split_whitespace()
            .map(|term| term.to_lowercase())
            .collect::<Vec<_>>();
        let mut found = Vec::new();
        for library in self.libraries.iter().filter(|library| library.loaded) {
            for recipe in &library.recipes {
                let thickness = recipe
                    .thickness_mm
                    .map(|value| value.to_string())
                    .unwrap_or_default();
                let haystack = format!(
                    "{} {} {} {}",
                    library.name, recipe.material, thickness, recipe.name
                )
                .to_lowercase();
                if terms.iter().all(|term| haystack.contains(term)) {
                    found.push(RecipeSearchResult {
                        library_id: library.id.clone(),
                        library_name: library.name.clone(),
                        recipe_id: recipe.id.clone(),
                        recipe_name: recipe.name.clone(),
                        material: recipe.material.clone(),
                        thickness_mm: recipe.thickness_mm,
                    });
                }
            }
        }
        found.sort_by(|left, right| {
            left.library_name
                .to_lowercase()
                .cmp(&right.library_name.to_lowercase())
                .then_with(|| {
                    left.material
                        .to_lowercase()
                        .cmp(&right.material.to_lowercase())
                })
                .then_with(|| compare_thickness(left.thickness_mm, right.thickness_mm))
                .then_with(|| {
                    left.recipe_name
                        .to_lowercase()
                        .cmp(&right.recipe_name.to_lowercase())
                })
                .then_with(|| left.recipe_id.cmp(&right.recipe_id))
        });
        found
    }

    pub fn validate(&self) -> Result<(), MaterialError> {
        if self.libraries.len() > MAX_MATERIAL_LIBRARIES {
            return Err(MaterialError::Limit(format!(
                "At most {MAX_MATERIAL_LIBRARIES} material libraries are supported"
            )));
        }
        let mut identities = HashSet::new();
        let mut names = BTreeSet::new();
        for library in &self.libraries {
            library.validate()?;
            if !identities.insert(library.id.clone()) {
                return Err(MaterialError::Conflict(format!(
                    "Duplicate library identity '{}'",
                    library.id.as_str()
                )));
            }
            if !names.insert(library.name.trim().to_lowercase()) {
                return Err(MaterialError::Conflict(format!(
                    "Duplicate material library name '{}'",
                    library.name
                )));
            }
        }
        match &self.active_library {
            Some(id) if self.library(id).is_some_and(|library| library.loaded) => Ok(()),
            Some(_) => Err(MaterialError::Invalid(
                "The active material library must exist and be visible".into(),
            )),
            None if self.libraries.iter().any(|library| library.loaded) => Err(
                MaterialError::Invalid("A visible material library must be selected".into()),
            ),
            None => Ok(()),
        }
    }

    fn repair_active_selection(&mut self) {
        if self
            .active_library
            .as_ref()
            .is_some_and(|id| self.library(id).is_some_and(|library| library.loaded))
        {
            return;
        }
        self.active_library = self
            .libraries
            .iter()
            .find(|library| library.loaded)
            .map(|library| library.id.clone());
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecipeSearchResult {
    pub library_id: LibraryId,
    pub library_name: String,
    pub recipe_id: RecipeId,
    pub recipe_name: String,
    pub material: String,
    pub thickness_mm: Option<f64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecipeConflictPolicy {
    KeepExisting,
    Replace,
    KeepBoth,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ImportReport {
    pub added: usize,
    pub replaced: usize,
    pub kept: usize,
    pub forked: usize,
    pub library_id_changed: bool,
    pub library_name_changed: bool,
}

/// Merge recipes into one existing library. Library identity, display name and
/// reference-machine metadata remain owned by the destination library.
pub fn merge_library_recipes(
    destination: &MaterialLibrary,
    incoming: &MaterialLibrary,
    policy: RecipeConflictPolicy,
) -> Result<(MaterialLibrary, ImportReport), MaterialError> {
    destination.validate()?;
    incoming.validate()?;
    let mut merged = destination.clone();
    let mut report = ImportReport::default();
    for recipe in &incoming.recipes {
        match merged.recipe(&recipe.id) {
            None => {
                merged = merged.with_recipe(recipe.clone())?;
                report.added += 1;
            }
            Some(existing) if existing == recipe => report.kept += 1,
            Some(_) => match policy {
                RecipeConflictPolicy::KeepExisting => report.kept += 1,
                RecipeConflictPolicy::Replace => {
                    merged = merged.with_recipe(recipe.clone())?;
                    report.replaced += 1;
                }
                RecipeConflictPolicy::KeepBoth => {
                    let mut fork = recipe.clone();
                    fork.id = next_recipe_id(&merged, recipe.id.as_str())?;
                    fork.name = imported_name(
                        &recipe.name,
                        merged.recipes.iter().map(|item| item.name.as_str()),
                        200,
                    )?;
                    merged = merged.with_recipe(fork)?;
                    report.forked += 1;
                }
            },
        }
    }
    merged.validate()?;
    Ok((merged, report))
}

/// Import a complete library as a separate local library. Conflicting library
/// identity or display name is forked explicitly and reported; recipes are not
/// silently merged with an existing library.
pub fn import_library_as_new(
    destination: &MaterialLibraries,
    incoming: &MaterialLibrary,
) -> Result<(MaterialLibraries, ImportReport), MaterialError> {
    destination.validate()?;
    incoming.validate()?;
    let mut imported = incoming.clone();
    imported.loaded = true;
    let mut report = ImportReport {
        added: imported.recipes.len(),
        ..ImportReport::default()
    };
    if destination.library(&imported.id).is_some() {
        imported.id = next_library_id(destination, imported.id.as_str())?;
        report.library_id_changed = true;
    }
    if destination
        .libraries
        .iter()
        .any(|library| library.name.eq_ignore_ascii_case(&imported.name))
    {
        imported.name = imported_name(
            &imported.name,
            destination
                .libraries
                .iter()
                .map(|library| library.name.as_str()),
            200,
        )?;
        report.library_name_changed = true;
    }
    let next = destination
        .with_library(imported.clone())?
        .select_library(&imported.id)?;
    Ok((next, report))
}

#[derive(Debug)]
pub enum MaterialError {
    Invalid(String),
    Limit(String),
    Conflict(String),
    NotFound(String),
    Io(std::io::Error),
    Json(serde_json::Error),
    ExistingStorageInvalid(String),
}

impl fmt::Display for MaterialError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(message)
            | Self::Limit(message)
            | Self::Conflict(message)
            | Self::NotFound(message) => formatter.write_str(message),
            Self::Io(error) => write!(formatter, "material library I/O error: {error}"),
            Self::Json(error) => write!(formatter, "invalid material library JSON: {error}"),
            Self::ExistingStorageInvalid(error) => write!(
                formatter,
                "existing material library is invalid and was preserved: {error}"
            ),
        }
    }
}

impl std::error::Error for MaterialError {}

impl From<std::io::Error> for MaterialError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value)
    }
}

impl From<serde_json::Error> for MaterialError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

impl From<String> for MaterialError {
    fn from(value: String) -> Self {
        Self::Invalid(value)
    }
}

fn validate_identity(value: &str, label: &str) -> Result<(), MaterialError> {
    validate_text(value, 100, &format!("{label} identity"), false)
}

fn validate_text(
    value: &str,
    maximum: usize,
    label: &str,
    empty_allowed: bool,
) -> Result<(), MaterialError> {
    let length = value.chars().count();
    if (!empty_allowed && value.trim().is_empty())
        || length > maximum
        || value.chars().any(char::is_control)
    {
        return Err(MaterialError::Invalid(format!(
            "Invalid {label}; expected {} to {maximum} plain characters",
            usize::from(!empty_allowed)
        )));
    }
    Ok(())
}

fn validate_description(value: &str) -> Result<(), MaterialError> {
    if value.chars().count() > 2_000
        || value
            .chars()
            .any(|character| character.is_control() && !matches!(character, '\n' | '\r' | '\t'))
    {
        return Err(MaterialError::Invalid(
            "Invalid recipe description; expected at most 2,000 text characters".into(),
        ));
    }
    Ok(())
}

fn next_recipe_id(library: &MaterialLibrary, base: &str) -> Result<RecipeId, MaterialError> {
    for index in 1..=MAX_RECIPES_PER_LIBRARY {
        let candidate = bounded_suffix(base, &format!("-imported-{index}"), 100);
        let id = RecipeId::new(candidate)?;
        if library.recipe(&id).is_none() {
            return Ok(id);
        }
    }
    Err(MaterialError::Limit(
        "Could not allocate a distinct imported recipe identity".into(),
    ))
}

fn next_library_id(libraries: &MaterialLibraries, base: &str) -> Result<LibraryId, MaterialError> {
    for index in 1..=MAX_MATERIAL_LIBRARIES {
        let candidate = bounded_suffix(base, &format!("-imported-{index}"), 100);
        let id = LibraryId::new(candidate)?;
        if libraries.library(&id).is_none() {
            return Ok(id);
        }
    }
    Err(MaterialError::Limit(
        "Could not allocate a distinct imported library identity".into(),
    ))
}

fn imported_name<'a>(
    base: &str,
    existing: impl Iterator<Item = &'a str>,
    maximum: usize,
) -> Result<String, MaterialError> {
    let existing = existing.map(str::to_lowercase).collect::<BTreeSet<_>>();
    for index in 1..=MAX_RECIPES_PER_LIBRARY {
        let name = bounded_suffix(base, &format!(" imported {index}"), maximum);
        if !existing.contains(&name.to_lowercase()) {
            validate_text(&name, maximum, "imported name", false)?;
            return Ok(name);
        }
    }
    Err(MaterialError::Limit(
        "Could not allocate a distinct imported name".into(),
    ))
}

fn bounded_suffix(base: &str, suffix: &str, maximum: usize) -> String {
    let keep = maximum.saturating_sub(suffix.chars().count());
    let prefix = base.chars().take(keep).collect::<String>();
    format!("{prefix}{suffix}")
}

fn compare_thickness(left: Option<f64>, right: Option<f64>) -> std::cmp::Ordering {
    match (left, right) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (Some(left), Some(right)) => left.total_cmp(&right),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{LayerMode, ProcessingStage, StageRecipe};

    fn recipe(id: &str, name: &str, material: &str, thickness: Option<f64>) -> MaterialRecipe {
        let mode = if id.contains("image") {
            LayerMode::Image
        } else {
            LayerMode::Line
        };
        let program = ProcessingProgram::single(ProcessingStage {
            id: 1,
            name: "Primary".into(),
            enabled: true,
            recipe: StageRecipe {
                image_tone: None,
                mode,
                speed_mm_min: 1_234.567_89,
                power_percent: 23.456_789,
                passes: 2,
                sample_interval_mm: 0.123_456_789,
                fill: crate::fill::FillSettings::default(),
                cut: crate::cut_settings::CutSettings::default(),
            },
        })
        .unwrap();
        MaterialRecipe {
            id: RecipeId::new(id).unwrap(),
            name: name.into(),
            material: material.into(),
            thickness_mm: thickness,
            description: "Reviewed fixture".into(),
            program,
        }
    }

    fn library() -> MaterialLibrary {
        MaterialLibrary::new(LibraryId::new("library-a").unwrap(), "Workshop")
            .unwrap()
            .with_recipe(recipe("cut-3", "Cut", "Plywood", Some(3.0)))
            .unwrap()
            .with_recipe(recipe("image-paper", "Photo", "Paper", None))
            .unwrap()
    }

    #[test]
    fn complete_program_and_precision_round_trip_without_defaults() {
        let mut source = library();
        source.recipes[0].description = "First line\nSecond line".into();
        let bytes = serde_json::to_vec(&source).unwrap();
        let decoded: MaterialLibrary = serde_json::from_slice(&bytes).unwrap();
        decoded.validate().unwrap();
        assert_eq!(decoded, source);
        assert_eq!(
            decoded.recipes()[0].program.primary().speed_mm_min,
            1_234.567_89
        );
        assert!(MaterialLibraries::default().libraries().is_empty());
    }

    #[test]
    fn search_is_loaded_only_multi_term_and_deterministic() {
        let visible = library();
        let mut hidden =
            MaterialLibrary::new(LibraryId::new("hidden").unwrap(), "Hidden collection")
                .unwrap()
                .with_recipe(recipe("hidden-cut", "Cut", "Plywood", Some(3.0)))
                .unwrap();
        hidden.loaded = false;
        let books = MaterialLibraries::default()
            .with_library(hidden)
            .unwrap()
            .with_library(visible)
            .unwrap();
        let result = books.search("plywood 3 cut");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].library_name, "Workshop");
        assert_eq!(result[0].recipe_id.as_str(), "cut-3");
        assert!(books.search("no match").is_empty());
    }

    #[test]
    fn conflict_policies_are_explicit_and_do_not_mutate_inputs() {
        let destination = library();
        let mut changed = recipe("cut-3", "Changed", "Plywood", Some(3.0));
        changed.program = changed.program.with_global_passes(3).unwrap();
        let incoming = MaterialLibrary::new(LibraryId::new("incoming").unwrap(), "Incoming")
            .unwrap()
            .with_recipe(changed.clone())
            .unwrap();

        let (kept, report) =
            merge_library_recipes(&destination, &incoming, RecipeConflictPolicy::KeepExisting)
                .unwrap();
        assert_eq!(kept, destination);
        assert_eq!(report.kept, 1);

        let (replaced, report) =
            merge_library_recipes(&destination, &incoming, RecipeConflictPolicy::Replace).unwrap();
        assert_eq!(replaced.recipe(&changed.id), Some(&changed));
        assert_eq!(report.replaced, 1);

        let (forked, report) =
            merge_library_recipes(&destination, &incoming, RecipeConflictPolicy::KeepBoth).unwrap();
        assert_eq!(forked.recipes().len(), destination.recipes().len() + 1);
        assert_eq!(report.forked, 1);
        assert_eq!(destination.recipe(&changed.id).unwrap().name, "Cut");
    }

    #[test]
    fn importing_whole_library_reports_identity_and_name_forks() {
        let original = library();
        let books = MaterialLibraries::default()
            .with_library(original.clone())
            .unwrap();
        let (imported, report) = import_library_as_new(&books, &original).unwrap();
        assert_eq!(imported.libraries().len(), 2);
        assert!(report.library_id_changed);
        assert!(report.library_name_changed);
        assert_eq!(report.added, 2);
        assert_ne!(imported.active().unwrap().id, original.id);
    }

    #[test]
    fn invalid_nested_program_and_duplicate_library_names_fail_closed() {
        let mut invalid = recipe("bad", "Bad", "", None);
        // A non-finite thickness supplies a corrupt in-memory fixture without
        // weakening ProcessingProgram's private validated representation.
        invalid.thickness_mm = Some(f64::NAN);
        assert!(invalid.validate().is_err());

        let first = library();
        let duplicate_name =
            MaterialLibrary::new(LibraryId::new("library-b").unwrap(), "workSHOP").unwrap();
        let books = MaterialLibraries {
            libraries: vec![first, duplicate_name],
            active_library: Some(LibraryId::new("library-a").unwrap()),
        };
        assert!(books.validate().is_err());
    }
}
