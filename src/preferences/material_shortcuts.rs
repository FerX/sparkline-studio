//! Only catalog identities are kept locally. No processing parameters are cached here.
use super::PreferenceError;
use crate::material_contract::{LibraryId, RecipeId};
use crate::materials::MaterialLibraries;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

type Entry = (LibraryId, RecipeId);
const RECENT_LIMIT: usize = 10;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MaterialShortcuts {
    favorites: BTreeSet<Entry>,
    recent: Vec<Entry>,
}

impl MaterialShortcuts {
    pub(super) fn is_empty(&self) -> bool {
        self.favorites.is_empty() && self.recent.is_empty()
    }

    pub(super) fn validate(&self) -> Result<(), PreferenceError> {
        if self.recent.len() > RECENT_LIMIT
            || self.recent.iter().collect::<BTreeSet<_>>().len() != self.recent.len()
            || self.favorites.len()
                > crate::materials::MAX_MATERIAL_LIBRARIES
                    * crate::materials::MAX_RECIPES_PER_LIBRARY
        {
            return Err(PreferenceError::Invalid(
                "Invalid material shortcuts".into(),
            ));
        }
        for (library, recipe) in self.favorites.iter().chain(&self.recent) {
            library
                .validate()
                .and_then(|_| recipe.validate())
                .map_err(PreferenceError::Invalid)?;
        }
        Ok(())
    }

    pub fn favorite(&self, library: &LibraryId, recipe: &RecipeId) -> bool {
        self.favorites.contains(&(library.clone(), recipe.clone()))
    }

    pub fn recent(&self, library: &LibraryId, recipe: &RecipeId) -> Option<usize> {
        self.recent
            .iter()
            .position(|(l, r)| l == library && r == recipe)
    }

    pub fn toggle(&mut self, entry: Entry) {
        if !self.favorites.remove(&entry) {
            self.favorites.insert(entry);
        }
    }

    pub fn remember(&mut self, entry: Entry) {
        self.recent.retain(|other| other != &entry);
        self.recent.insert(0, entry);
        self.recent.truncate(RECENT_LIMIT);
    }

    pub fn retain_known(&mut self, libraries: &MaterialLibraries) {
        let known = |(l, r): &Entry| libraries.library(l).and_then(|lib| lib.recipe(r)).is_some();
        self.recent.retain(known);
        self.favorites.retain(known);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn materials872_shortcuts_are_scoped_bounded_and_unique() {
        let mut shortcuts = MaterialShortcuts::default();
        let a = LibraryId::new("one").unwrap();
        let b = LibraryId::new("two").unwrap();
        let r = RecipeId::new("same").unwrap();
        shortcuts.toggle((a.clone(), r.clone()));
        assert!(shortcuts.favorite(&a, &r));
        assert!(!shortcuts.favorite(&b, &r));
        shortcuts.remember((a.clone(), r.clone()));
        for i in 0..10 {
            shortcuts.remember((b.clone(), RecipeId::new(format!("other-{i}")).unwrap()));
        }
        assert_eq!(shortcuts.recent(&a, &r), None);
        shortcuts.remember((b.clone(), r.clone()));
        shortcuts.remember((b.clone(), r.clone()));
        assert_eq!(shortcuts.recent(&b, &r), Some(0));
        assert_eq!(shortcuts.recent.len(), 10);
        shortcuts.validate().unwrap();
        shortcuts.retain_known(&MaterialLibraries::default());
        assert!(shortcuts.is_empty());
    }
}
