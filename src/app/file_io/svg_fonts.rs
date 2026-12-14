//! Installed fonts for the text of an imported SVG.
use crate::{
    font_catalog::{FontCatalog, FontStyle},
    svg_io::SvgFont,
};
use std::{
    cell::{OnceCell, RefCell},
    collections::BTreeMap,
    sync::atomic::AtomicBool,
};

type Request = (String, u16, bool);

/// Looks a family up by the names inside the installed fonts, and reads only
/// the file chosen. Listing names takes milliseconds; reading every font on
/// the computer takes seconds.
pub(super) struct Installed<'a> {
    cancel: &'a AtomicBool,
    names: OnceCell<fontdb::Database>,
    found: RefCell<BTreeMap<Request, Option<SvgFont>>>,
}

/// Family names are compared without case, spaces or punctuation.
fn key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

impl<'a> Installed<'a> {
    pub(super) fn new(cancel: &'a AtomicBool) -> Self {
        Self {
            cancel,
            names: OnceCell::new(),
            found: Default::default(),
        }
    }

    fn names(&self) -> &fontdb::Database {
        self.names.get_or_init(|| {
            let mut names = fontdb::Database::new();
            names.load_system_fonts();
            names
        })
    }

    /// Installed family names, once each, in reading order.
    pub(super) fn families(&self) -> Vec<String> {
        let mut families: Vec<String> = self
            .names()
            .faces()
            .filter_map(|face| face.families.first().map(|(name, _)| name.clone()))
            // Names starting with a dot are the system's private faces.
            .filter(|name| !name.starts_with('.'))
            .collect();
        families.sort_by_key(|name| name.to_lowercase());
        families.dedup();
        families
    }

    pub(super) fn find(&self, family: &str, weight: u16, italic: bool) -> Option<SvgFont> {
        let request = (key(family), weight, italic);
        if request.0.is_empty() {
            return None;
        }
        if let Some(found) = self.found.borrow().get(&request) {
            return found.clone();
        }
        let found = self.load(&request);
        self.found.borrow_mut().insert(request, found.clone());
        found
    }

    fn load(&self, (wanted, weight, italic): &Request) -> Option<SvgFont> {
        // The bundled face answers for its own name.
        if wanted == "roboto" {
            return None;
        }
        let names = self.names();
        // A full PostScript name picks that face; a family name picks the
        // closest weight and slant.
        let face = names
            .faces()
            .filter_map(|face| {
                let exact = key(&face.post_script_name) == *wanted;
                (exact || face.families.iter().any(|(name, _)| key(name) == *wanted))
                    .then_some((exact, face))
            })
            .min_by_key(|(exact, face)| {
                (
                    !exact,
                    (face.style != fontdb::Style::Normal) != *italic,
                    face.weight.0.abs_diff(*weight),
                )
            })?
            .1;
        let path = match &face.source {
            fontdb::Source::File(path) | fontdb::Source::SharedFile(path, _) => path.clone(),
            fontdb::Source::Binary(_) => return None,
        };
        let catalog = FontCatalog::from_files(&[path]).ok()?;
        let entry = catalog
            .entries()
            .iter()
            .find(|entry| entry.face_index == face.index)?;
        let loaded = catalog.load_cancellable(entry.id, self.cancel).ok()?;
        Some(SvgFont {
            family: entry.family.clone(),
            style_name: entry.style_name.clone(),
            weight: entry.weight,
            italic: entry.style != FontStyle::Normal,
            bytes: loaded.bytes,
            face_index: loaded.face_index,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_and_bundled_names_fall_through_to_the_bundled_face() {
        let cancel = AtomicBool::new(false);
        let fonts = Installed::new(&cancel);
        assert!(fonts.find("", 400, false).is_none());
        assert!(fonts.find("Roboto", 400, false).is_none());
        assert!(fonts.find("No Such Face 0c1d", 400, false).is_none());
        assert!(fonts.find("No Such Face 0c1d", 400, false).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn installed_family_and_postscript_names_are_found() {
        let cancel = AtomicBool::new(false);
        let fonts = Installed::new(&cancel);
        let family = fonts.find("Snell Roundhand", 400, false).unwrap();
        assert_eq!(family.family, "Snell Roundhand");
        assert!(family.weight <= 500);
        let exact = fonts.find("SnellRoundhand-Black", 400, false).unwrap();
        assert!(exact.weight >= 700, "{}", exact.weight);
    }
}
