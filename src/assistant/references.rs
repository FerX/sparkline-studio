//! Scoped native identities; labels are presentation, never name-based targeting.
use crate::document::Document;
use serde::Serialize;
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Reference {
    #[serde(skip)]
    pub valid: bool,
    pub key: String,
    pub object_ids: Vec<u64>,
    #[serde(skip)]
    pub names: Vec<String>,
    #[serde(skip)]
    pub epoch: u64,
    #[serde(skip)]
    pub revision: u64,
}
impl Reference {
    pub fn capture(
        document: &Document,
        epoch: u64,
        revision: u64,
        number: u64,
        ids: &[u64],
    ) -> Result<Self, String> {
        if ids.is_empty() || ids.len() > super::MAX_TARGETS {
            return Err("Select one or more objects to capture a reference".into());
        }
        let mut object_ids = ids.to_vec();
        object_ids.sort_unstable();
        object_ids.dedup();
        let requested: std::collections::HashSet<_> = object_ids.iter().copied().collect();
        let objects: std::collections::HashMap<_, _> = document
            .objects
            .iter()
            .filter(|o| requested.contains(&o.id))
            .map(|o| (o.id, o))
            .collect();
        let names = object_ids
            .iter()
            .map(|id| {
                objects
                    .get(id)
                    .map(|o| o.name.chars().take(128).collect::<String>())
                    .ok_or("Reference object is missing")
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            valid: true,
            key: format!("ref{number}"),
            object_ids,
            names,
            epoch,
            revision,
        })
    }
    pub fn current(&self, _document: &Document, epoch: u64, revision: u64) -> bool {
        // Native document identity/revision owns changes; capture already validated every ID.
        self.valid && self.epoch == epoch && self.revision == revision
    }
    pub fn marker(&self) -> String {
        format!("@{}", self.key)
    }
}
/// Egui cursors count Unicode scalar values, not byte offsets.
pub fn insert_marker(draft: &mut String, character: usize, marker: &str) -> usize {
    let count = draft.chars().count();
    let character = character.min(count);
    let offset = draft
        .char_indices()
        .nth(character)
        .map_or(draft.len(), |(i, _)| i);
    let prefix = if character > 0 && !draft[..offset].ends_with(char::is_whitespace) {
        " "
    } else {
        ""
    };
    let value = format!("{prefix}{marker} ");
    draft.insert_str(offset, &value);
    character + value.chars().count()
}
pub fn remove_marker(draft: &mut String, marker: &str) {
    let ranges: Vec<_> = draft
        .match_indices(marker)
        .filter(|(i, _)| {
            draft[i + marker.len()..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric() && c != '_')
        })
        .map(|(i, _)| i..i + marker.len())
        .collect();
    for range in ranges.into_iter().rev() {
        draft.replace_range(range, "");
    }
}

/// A restored/edited text marker cannot silently acquire a different object binding.
pub fn has_unbound_marker(draft: &str, references: &[Reference]) -> bool {
    for (index, _) in draft.match_indices("@ref") {
        let tail = &draft[index + 4..];
        let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            continue;
        }
        let end = index + 4 + digits.len();
        if draft[end..]
            .chars()
            .next()
            .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        if !references.iter().any(|r| r.key == format!("ref{digits}")) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identity_capture_is_compact_and_rejects_document_changes() {
        let mut doc = Document::default();
        let first = doc.add(
            "Same name",
            crate::document::Geometry::Rectangle,
            [1., 2.],
            [3., 4.],
        );
        let second = doc.add(
            "Same name",
            crate::document::Geometry::Ellipse,
            [20., 2.],
            [3., 4.],
        );
        let reference = Reference::capture(&doc, 7, 11, 1, &[second, first, first]).unwrap();
        assert_eq!(reference.object_ids, vec![first, second]);
        assert!(reference.current(&doc, 7, 11));
        assert!(!reference.current(&doc, 8, 11));
        assert!(!reference.current(&doc, 7, 12));
        let encoded = serde_json::to_value(&reference).unwrap();
        assert_eq!(encoded["object_ids"], serde_json::json!([first, second]));
        assert!(encoded.get("names").is_none());
        assert!(encoded.get("geometry").is_none());
    }
    #[test]
    fn unicode_caret_and_removal_do_not_damage_other_markers() {
        let mut draft = "allìnea ora".to_owned();
        let caret = insert_marker(&mut draft, 7, "@ref1");
        assert_eq!(draft, "allìnea @ref1  ora");
        assert_eq!(caret, 14);
        draft.push_str(" @ref10 @ref1");
        remove_marker(&mut draft, "@ref1");
        assert!(draft.contains("@ref10"));
        assert!(!draft.contains("@ref1 "));
        assert!(has_unbound_marker(&draft, &[]));
    }
}
