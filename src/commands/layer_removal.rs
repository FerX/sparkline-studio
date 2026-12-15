//! Review all references to the active layer, independently of canvas selection.
use super::{propose, ArtworkCommand};
use crate::document::{Document, LayerId};
use std::collections::HashSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Empty,
    Delete,
    Move(LayerId),
}

#[derive(PartialEq, Eq)]
pub(crate) struct Review {
    pub source: LayerId,
    pub pages: usize,
    pub unplaced: usize,
    pub hidden: usize,
    pub linked_outside: bool,
    pub guides: bool,
    pub targets: Vec<LayerId>,
    ids: Vec<u64>,
}

impl Review {
    pub fn count(&self) -> usize {
        self.ids.len()
    }

    pub fn capture(doc: &Document) -> Self {
        let source = doc.active_layer_id();
        let hidden_pages: HashSet<_> = doc
            .pages
            .iter()
            .filter(|p| !p.visible)
            .map(|p| p.id)
            .collect();
        let mut pages = HashSet::new();
        let mut unplaced = 0;
        let mut hidden = 0;
        let mut guides = false;
        let mut ids = Vec::new();
        let mut policies = Vec::new();
        for object in doc.objects.iter().filter(|o| o.layer_id == source) {
            ids.push(object.id);
            let page = object.location.page_id();
            if let Some(id) = page {
                pages.insert(id);
            } else {
                unplaced += 1;
            }
            if !doc.artwork_visible(object) || page.is_some_and(|id| hidden_pages.contains(&id)) {
                hidden += 1;
            }
            guides |= object.drafting.construction || doc.construction_guide(object).is_some();
            if object.processing_assigned && !policies.contains(&object.processing_policy) {
                policies.push(object.processing_policy);
            }
        }
        let targets = doc
            .active_job_layers()
            .filter(|layer| {
                layer.id != source
                    && !guides
                    && policies.iter().all(|p| p.allows_program(&layer.program))
            })
            .map(|layer| layer.id)
            .collect();
        let members: HashSet<_> = ids.iter().copied().collect();
        let linked_outside = doc.linked_artwork.iter().any(|link| {
            let endpoints = link.endpoint_ids();
            endpoints.iter().any(|id| members.contains(id))
                && endpoints.iter().any(|id| !members.contains(id))
        });
        Self {
            source,
            pages: pages.len(),
            unplaced,
            hidden,
            guides,
            targets,
            linked_outside,
            ids,
        }
    }

    pub fn propose(&self, doc: &Document, action: Action) -> Result<Document, String> {
        if *self != Self::capture(doc) {
            return Err("Layer contents changed during review".into());
        }
        let fallback = doc
            .active_job_layers()
            .find(|l| l.id != self.source)
            .ok_or("A Job must keep at least one layer")?
            .id;
        let (mut draft, active) = match action {
            Action::Empty if self.ids.is_empty() => (doc.clone(), fallback),
            Action::Delete if !self.ids.is_empty() && !self.linked_outside => (
                propose(doc, &self.ids, ArtworkCommand::Delete)?.document,
                fallback,
            ),
            Action::Move(id) if !self.ids.is_empty() && self.targets.contains(&id) => {
                let mut draft = doc.clone();
                // Explicit assignment would also turn processing back on for unassigned objects.
                for object in draft
                    .objects
                    .iter_mut()
                    .filter(|o| o.layer_id == self.source)
                {
                    object.layer_id = id;
                }
                (draft, id)
            }
            _ => return Err("This layer removal is unavailable".into()),
        };
        draft.set_active_layer(active)?;
        draft.remove_layer(self.source)?;
        draft.validate()?;
        Ok(draft)
    }
}
