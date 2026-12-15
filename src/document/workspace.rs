//! Atomic Job/Page lifecycle operations over the canonical flat object tables.

use super::{ArtworkLocation, Document, Job, JobId, Page, PageId};
use crate::job_layers::LayerTransferPolicy;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MoveCoordinates {
    /// Keep the object's page-local coordinates unchanged.
    PreservePageLocal,
    /// Adjust page-local coordinates so the object keeps the same workspace position.
    PreserveWorkspace,
}

impl Document {
    pub(super) fn workspace_transaction<R>(
        &mut self,
        edit: impl FnOnce(&mut Document) -> Result<R, String>,
    ) -> Result<R, String> {
        let mut next = self.clone();
        let result = edit(&mut next)?;
        next.validate()?;
        *self = next;
        Ok(result)
    }
    fn first_layout_anchor(&self) -> Result<[f64; 2], String> {
        let job = self.jobs.first().ok_or("Workspace has no Jobs")?;
        self.pages
            .iter()
            .find(|page| page.job_id == job.id)
            .map(|page| page.origin)
            .ok_or_else(|| "Workspace has no Pages".into())
    }

    pub(super) fn reflow_from(&mut self, anchor: [f64; 2]) -> Result<(), String> {
        for (id, origin) in crate::workspace_canvas::arranged_origins_at(self, anchor)? {
            self.pages
                .iter_mut()
                .find(|page| page.id == id)
                .ok_or("Page does not exist")?
                .origin = origin;
        }
        Ok(())
    }

    pub fn reorder_page(&mut self, id: PageId, direction: i8) -> Result<(), String> {
        self.workspace_transaction(|document| {
            if !matches!(direction, -1 | 1) {
                return Err("Choose Move Left or Move Right".into());
            }
            let anchor = document.first_layout_anchor()?;
            let job_id = document
                .pages
                .iter()
                .find(|page| page.id == id)
                .ok_or("Page does not exist")?
                .job_id;
            let slots: Vec<_> = document
                .pages
                .iter()
                .enumerate()
                .filter(|(_, page)| page.job_id == job_id)
                .map(|(index, _)| index)
                .collect();
            let position = slots
                .iter()
                .position(|index| document.pages[*index].id == id)
                .ok_or("Page does not exist")?;
            let target = position
                .checked_add_signed(direction as isize)
                .filter(|index| *index < slots.len())
                .ok_or("This Page is already at the end of its row")?;
            document.pages.swap(slots[position], slots[target]);
            document.reflow_from(anchor)
        })
    }

    pub fn reorder_job(&mut self, id: JobId, direction: i8) -> Result<(), String> {
        self.workspace_transaction(|document| {
            if !matches!(direction, -1 | 1) {
                return Err("Choose Move Up or Move Down".into());
            }
            let anchor = document.first_layout_anchor()?;
            let position = document
                .jobs
                .iter()
                .position(|job| job.id == id)
                .ok_or("Job does not exist")?;
            let target = position
                .checked_add_signed(direction as isize)
                .filter(|index| *index < document.jobs.len())
                .ok_or("This Job is already at the end of the list")?;
            document.jobs.swap(position, target);
            document.reflow_from(anchor)
        })
    }

    pub fn rename_job(&mut self, id: JobId, name: &str) -> Result<(), String> {
        let name = valid_name(name, "Job")?;
        self.workspace_transaction(|d| {
            d.jobs
                .iter_mut()
                .find(|j| j.id == id)
                .ok_or("Job does not exist")?
                .name = name;
            Ok(())
        })
    }
    pub fn rename_page(&mut self, id: PageId, name: &str) -> Result<(), String> {
        let name = valid_name(name, "Page")?;
        self.workspace_transaction(|d| {
            d.pages
                .iter_mut()
                .find(|p| p.id == id)
                .ok_or("Page does not exist")?
                .name = name;
            Ok(())
        })
    }

    pub fn resize_page(
        &mut self,
        id: PageId,
        size: [f64; 2],
        name: Option<&str>,
    ) -> Result<(), String> {
        super::validate_page_size(size)?;
        let name = name.map(|value| valid_name(value, "Page")).transpose()?;
        self.workspace_transaction(|document| {
            let index = document
                .pages
                .iter()
                .position(|page| page.id == id)
                .ok_or("Page does not exist")?;
            let (pages, following) = document.pages.split_at_mut(index + 1);
            let page = &mut pages[index];
            let delta = size[0] - page.size[0];
            page.size = size;
            if let Some(name) = name {
                page.name = name;
            }
            if delta != 0.0 {
                for next in following
                    .iter_mut()
                    .filter(|next| next.job_id == page.job_id)
                {
                    next.origin[0] += delta;
                }
            }
            Ok(())
        })
    }

    pub fn job_page_format(&self, id: JobId) -> Option<(&Page, [f64; 2])> {
        let job = self.jobs.iter().find(|job| job.id == id)?;
        let page = self
            .pages
            .iter()
            .find(|page| page.id == self.active_page && page.job_id == id)
            .or_else(|| self.pages.iter().find(|page| page.job_id == id))?;
        Some((page, job.default_page_size_mm.unwrap_or(page.size)))
    }

    pub fn apply_job_page_size(
        &mut self,
        id: JobId,
        size: [f64; 2],
        fixed: bool,
        resize_existing: bool,
    ) -> Result<(), String> {
        super::validate_page_size(size)?;
        self.workspace_transaction(|document| {
            document.set_job_page_size(id, size, fixed, resize_existing)
        })
    }

    fn set_job_page_size(
        &mut self,
        id: JobId,
        size: [f64; 2],
        fixed: bool,
        resize_existing: bool,
    ) -> Result<(), String> {
        self.jobs
            .iter_mut()
            .find(|job| job.id == id)
            .ok_or("Job does not exist")?
            .default_page_size_mm = fixed.then_some(size);
        if resize_existing {
            let mut offset_x = 0.;
            for page in self.pages.iter_mut().filter(|page| page.job_id == id) {
                page.origin[0] += offset_x;
                offset_x += size[0] - page.size[0];
                page.size = size;
            }
        }
        Ok(())
    }

    /// Everything the Job settings window edits, as one validated change:
    /// name, Page format and notes.
    pub fn apply_job_settings(
        &mut self,
        id: JobId,
        name: &str,
        size: [f64; 2],
        fixed: bool,
        resize_existing: bool,
        notes: &str,
    ) -> Result<(), String> {
        let name = valid_name(name, "Job")?;
        super::validate_page_size(size)?;
        let notes = notes.replace("\r\n", "\n").trim_end().to_owned();
        if notes.chars().count() > super::MAX_JOB_NOTES_CHARS {
            return Err(format!(
                "Job notes must contain at most {} characters",
                super::MAX_JOB_NOTES_CHARS
            ));
        }
        self.workspace_transaction(|document| {
            // Notes need the current schema: an older project is brought to it
            // in memory, as Save would do, inside this same undoable change.
            if !notes.is_empty() && document.version < super::JOB_NOTES_VERSION {
                *document = document.upgraded_copy()?;
            }
            let job = document
                .jobs
                .iter_mut()
                .find(|job| job.id == id)
                .ok_or("Job does not exist")?;
            job.name = name;
            job.notes = notes;
            document.set_job_page_size(id, size, fixed, resize_existing)
        })
    }

    pub fn copy_page(
        &mut self,
        page_id: PageId,
        target_job: JobId,
        name: &str,
        layer_policy: LayerTransferPolicy,
    ) -> Result<PageId, String> {
        let name = valid_name(name, "Page")?;
        self.workspace_transaction(|d| {
            let source = d
                .pages
                .iter()
                .find(|page| page.id == page_id)
                .ok_or("Page does not exist")?;
            let used = d
                .objects
                .iter()
                .filter(|object| object.location.is_page(page_id))
                .map(|object| object.layer_id)
                .collect::<HashSet<_>>();
            let layer_map = d.layer_transfer_map(source.job_id, target_job, &used, layer_policy)?;
            let lineage = super::box_copies::BoxLineageSnapshot::capture(
                d,
                &d.objects
                    .iter()
                    .filter(|o| o.location.is_page(page_id))
                    .map(|o| o.id)
                    .collect(),
            );
            let (page, mapping) = d.copy_page_inner(page_id, target_job, name, &layer_map)?;
            super::box_copies::record_copies(d, &lineage, &mapping, true, None, false, true)?;
            Ok(page)
        })
    }
    fn copy_page_inner(
        &mut self,
        page_id: PageId,
        target_job: JobId,
        name: String,
        layer_map: &HashMap<u64, u64>,
    ) -> Result<(PageId, HashMap<u64, u64>), String> {
        if !self.jobs.iter().any(|j| j.id == target_job) {
            return Err("Target Job does not exist".into());
        }
        let source = self
            .pages
            .iter()
            .find(|p| p.id == page_id)
            .cloned()
            .ok_or("Page does not exist")?;
        let new_page_id = take(&mut self.next_page_id, "Page")?;
        self.pages.push(Page {
            polyhedron: source.polyhedron.clone(),
            id: new_page_id,
            job_id: target_job,
            name,
            size: source.size,
            origin: source.origin,
            visible: source.visible,
        });
        let mut object_ids = HashMap::new();
        let source_objects: Vec<_> = self
            .objects
            .iter()
            .filter(|o| o.location.is_page(page_id))
            .cloned()
            .collect();
        for mut object in source_objects {
            let old = object.id;
            object.id = take(&mut self.next_id, "object")?;
            object.location = (new_page_id).into();
            object.layer_id = *layer_map
                .get(&object.layer_id)
                .ok_or("Missing destination layer mapping")?;
            object_ids.insert(old, object.id);
            self.objects.push(object);
        }
        let source_groups: Vec<_> = self
            .groups
            .iter()
            .filter(|g| g.location.is_page(page_id))
            .cloned()
            .collect();
        self.copy_groups(&source_groups, &object_ids, Some(new_page_id.into()))?;
        let remapped = crate::linked_artwork::remap_links(
            &self.linked_artwork,
            &object_ids,
            &mut self.next_link_id,
        )?;
        self.linked_artwork.extend(remapped);
        self.active_job = target_job;
        self.active_page = new_page_id;
        Ok((new_page_id, object_ids))
    }

    pub fn copy_job(&mut self, job_id: JobId, name: &str) -> Result<JobId, String> {
        let name = valid_name(name, "Job")?;
        self.workspace_transaction(|d| {
            let source_pages: Vec<_> = d
                .pages
                .iter()
                .filter(|p| p.job_id == job_id)
                .map(|p| p.id)
                .collect();
            if source_pages.is_empty() {
                return Err("Job does not exist or has no Pages".into());
            }
            let new_job = take(&mut d.next_job_id, "Job")?;
            let source_layers = d
                .layers
                .iter()
                .filter(|layer| layer.job_id == job_id)
                .cloned()
                .collect::<Vec<_>>();
            let source = d
                .jobs
                .iter()
                .find(|job| job.id == job_id)
                .ok_or("Job does not exist")?;
            let source_active = source.active_layer;
            let default_page_size_mm = source.default_page_size_mm;
            let notes = source.notes.clone();
            let mut layer_map = HashMap::new();
            for mut layer in source_layers {
                let old = layer.id;
                layer.id = take(&mut d.next_layer_id, "layer")?;
                layer.job_id = new_job;
                reassign_stage_ids(d, &mut layer)?;
                layer_map.insert(old, layer.id);
                d.layers.push(layer);
            }
            let active_layer = *layer_map
                .get(&source_active)
                .ok_or("Source Job active layer is missing")?;
            let optimization = d
                .jobs
                .iter()
                .find(|job| job.id == job_id)
                .and_then(|job| job.optimization.clone());
            let confirmed_s_max = d
                .jobs
                .iter()
                .find(|job| job.id == job_id)
                .and_then(|job| job.confirmed_s_max);
            d.jobs.push(Job {
                id: new_job,
                name,
                active_layer,
                optimization,
                confirmed_s_max,
                default_page_size_mm,
                notes,
            });
            let lineage = super::box_copies::BoxLineageSnapshot::capture(
                d,
                &d.objects
                    .iter()
                    .filter(|o| d.location_job(o.location) == Some(job_id))
                    .map(|o| o.id)
                    .collect(),
            );
            let mut mapping = HashMap::new();
            let mut first = None;
            for page_id in source_pages {
                let page_name = d
                    .pages
                    .iter()
                    .find(|p| p.id == page_id)
                    .unwrap()
                    .name
                    .clone();
                let (copied, ids) = d.copy_page_inner(page_id, new_job, page_name, &layer_map)?;
                mapping.extend(ids);
                first.get_or_insert(copied);
            }
            mapping.extend(d.copy_unplaced_inner(job_id, new_job, &layer_map)?);
            super::box_copies::record_copies(d, &lineage, &mapping, true, None, false, true)?;
            d.active_job = new_job;
            d.active_page = first.unwrap();
            Ok(new_job)
        })
    }

    /// Drop a Page record and close its column. Callers settle its artwork first and
    /// own the transaction.
    pub(super) fn remove_page_record(&mut self, page_id: PageId) {
        let Some(index) = self.pages.iter().position(|page| page.id == page_id) else {
            return;
        };
        let removed = self.pages.remove(index);
        crate::workspace_canvas::close_page_column(
            &mut self.pages,
            removed.job_id,
            removed.origin[0],
        );
    }

    pub fn delete_page_and_artwork(&mut self, page_id: PageId) -> Result<(), String> {
        self.workspace_transaction(|d| {
            let page = d
                .pages
                .iter()
                .find(|p| p.id == page_id)
                .cloned()
                .ok_or("Page does not exist")?;
            if d.pages.iter().filter(|p| p.job_id == page.job_id).count() == 1 {
                return Err("A Job must keep at least one Page".into());
            }
            let removed: HashSet<_> = d
                .objects
                .iter()
                .filter(|o| o.location.is_page(page_id))
                .map(|o| o.id)
                .collect();
            d.linked_artwork
                .retain(|link| link.endpoint_ids().iter().all(|id| !removed.contains(id)));
            d.objects.retain(|o| !o.location.is_page(page_id));
            d.groups.retain(|g| {
                !g.location.is_page(page_id) && !g.member_ids.iter().any(|id| removed.contains(id))
            });
            super::box_copies::prune_removed(d);
            d.remove_page_record(page_id);
            if d.active_page == page_id {
                let next = d
                    .pages
                    .iter()
                    .find(|p| p.job_id == page.job_id)
                    .ok_or("Job has no remaining Page")?;
                d.active_job = next.job_id;
                d.active_page = next.id;
            }
            Ok(())
        })
    }
    pub fn delete_job(&mut self, job_id: JobId) -> Result<(), String> {
        self.workspace_transaction(|d| {
            if d.jobs.len() == 1 {
                return Err("A document must keep at least one Job".into());
            }
            if !d.jobs.iter().any(|j| j.id == job_id) {
                return Err("Job does not exist".into());
            }
            let pages: HashSet<_> = d
                .pages
                .iter()
                .filter(|p| p.job_id == job_id)
                .map(|p| p.id)
                .collect();
            let removed: HashSet<_> = d
                .objects
                .iter()
                .filter(|object| d.location_job(object.location) == Some(job_id))
                .map(|object| object.id)
                .collect();
            d.linked_artwork
                .retain(|link| link.endpoint_ids().iter().all(|id| !removed.contains(id)));
            d.objects.retain(|o| !removed.contains(&o.id));
            d.groups
                .retain(|g| !g.member_ids.iter().any(|id| removed.contains(id)));
            super::box_copies::prune_removed(d);
            d.pages.retain(|p| !pages.contains(&p.id));
            d.jobs.retain(|j| j.id != job_id);
            d.layers.retain(|layer| layer.job_id != job_id);
            if d.active_job == job_id {
                let next_job = &d.jobs[0];
                let next_page = d.pages.iter().find(|p| p.job_id == next_job.id).unwrap();
                d.active_job = next_job.id;
                d.active_page = next_page.id;
            }
            Ok(())
        })
    }

    pub fn move_objects_to_page(
        &mut self,
        ids: &[u64],
        target: PageId,
        coordinates: MoveCoordinates,
        layer_policy: LayerTransferPolicy,
    ) -> Result<(), String> {
        let requested: HashSet<_> = ids.iter().copied().collect();
        if requested.is_empty() || requested.len() != ids.len() {
            return Err("Select unique artwork to move".into());
        }
        let linked_closure = crate::linked_artwork::dependency_closure(&self.linked_artwork, ids);
        if linked_closure.len() != requested.len()
            || linked_closure.iter().any(|id| !requested.contains(id))
        {
            return Err("Move each linked source and result together".into());
        }
        self.workspace_transaction(|d| {
            let target_page = d
                .pages
                .iter()
                .find(|p| p.id == target)
                .cloned()
                .ok_or("Target Page does not exist")?;
            let source_jobs = requested
                .iter()
                .map(|id| {
                    let object = d
                        .objects
                        .iter()
                        .find(|object| object.id == *id)
                        .ok_or("One or more selected objects do not exist")?;
                    d.location_job(object.location)
                        .ok_or("Selected artwork owner does not exist")
                })
                .collect::<Result<HashSet<_>, _>>()?;
            if source_jobs.len() != 1 {
                return Err("Move artwork from one source Job at a time".into());
            }
            let source_job = *source_jobs.iter().next().unwrap();
            let used = d
                .objects
                .iter()
                .filter(|object| requested.contains(&object.id))
                .map(|object| object.layer_id)
                .collect::<HashSet<_>>();
            let layer_map =
                d.layer_transfer_map(source_job, target_page.job_id, &used, layer_policy)?;
            if requested
                .iter()
                .any(|id| !d.objects.iter().any(|o| o.id == *id))
            {
                return Err("One or more selected objects do not exist".into());
            }
            d.group_units(ids)?;
            if coordinates == MoveCoordinates::PreservePageLocal
                && d.objects
                    .iter()
                    .any(|o| requested.contains(&o.id) && o.location.page_id().is_none())
            {
                return Err(
                    "Unplaced artwork has no Page-local position; keep Document position".into(),
                );
            }
            let origins: HashMap<_, _> = d
                .pages
                .iter()
                .map(|p| (ArtworkLocation::Page(p.id), p.origin))
                .chain(
                    d.jobs
                        .iter()
                        .map(|j| (ArtworkLocation::Unplaced { unplaced_job: j.id }, [0., 0.])),
                )
                .collect();
            let mut deltas = HashMap::new();
            for object in &mut d.objects {
                if requested.contains(&object.id) {
                    if coordinates == MoveCoordinates::PreserveWorkspace {
                        let source = origins[&object.location];
                        let delta = [
                            source[0] - target_page.origin[0],
                            source[1] - target_page.origin[1],
                        ];
                        object.placement = object.placement.translate_world(delta)?;
                        deltas.insert(object.id, delta);
                    }
                    object.location = (target).into();
                    object.layer_id = *layer_map
                        .get(&object.layer_id)
                        .ok_or("Missing destination layer mapping")?;
                }
            }
            d.relocate_selected_groups(&requested, ArtworkLocation::Page(target))?;
            d.translate_link_frames(&deltas)?;
            d.active_job = target_page.job_id;
            d.active_page = target;
            Ok(())
        })
    }

    fn layer_transfer_map(
        &mut self,
        source_job: JobId,
        target_job: JobId,
        used: &HashSet<u64>,
        _policy: LayerTransferPolicy,
    ) -> Result<HashMap<u64, u64>, String> {
        if !self.jobs.iter().any(|job| job.id == target_job) {
            return Err("Target Job does not exist".into());
        }
        if source_job == target_job {
            return Ok(used.iter().map(|id| (*id, *id)).collect());
        }
        let sources = used
            .iter()
            .map(|id| {
                self.layers
                    .iter()
                    .find(|layer| layer.id == *id && layer.job_id == source_job)
                    .cloned()
                    .ok_or("Source layer does not belong to the source Job")
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut mapping = HashMap::new();
        for source in sources {
            if let Some(existing) = self.layers.iter().find(|candidate| {
                candidate.job_id == target_job
                    && crate::job_layers::recipe_equivalent(&source, candidate)
            }) {
                mapping.insert(source.id, existing.id);
                continue;
            }
            if source.palette_key.is_some_and(|key| {
                self.layers
                    .iter()
                    .any(|layer| layer.job_id == target_job && layer.palette_key == Some(key))
            }) {
                return Err("The destination Job already uses this palette color with a different recipe; resolve the layer conflict before transferring artwork".into());
            }
            let mut cloned = source.clone();
            cloned.id = take(&mut self.next_layer_id, "layer")?;
            cloned.job_id = target_job;
            reassign_stage_ids(self, &mut cloned)?;
            cloned.name =
                crate::job_layers::unique_layer_name(&cloned.name, target_job, self.layers.iter());
            mapping.insert(source.id, cloned.id);
            self.layers.push(cloned);
        }
        Ok(mapping)
    }
}

pub(super) fn reassign_stage_ids(
    document: &mut Document,
    layer: &mut super::Layer,
) -> Result<(), String> {
    let mut stages = Vec::with_capacity(layer.program.stages().len());
    for source in layer.program.stages() {
        let mut stage = source.clone();
        stage.id = take(&mut document.next_stage_id, "stage")?;
        stages.push(stage);
    }
    layer.program = super::ProcessingProgram::new(stages, layer.program.global_passes())?;
    Ok(())
}

fn valid_name(value: &str, kind: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 128 {
        return Err(format!("{kind} name must contain 1-128 characters"));
    }
    Ok(trimmed.into())
}
pub(super) fn take(value: &mut u64, kind: &str) -> Result<u64, String> {
    let id = *value;
    *value = id
        .checked_add(1)
        .ok_or_else(|| format!("{kind} identifier overflow"))?;
    Ok(id)
}

impl Document {
    /// Remove only reviewed generated pages that are still empty and unprotected.
    /// User content, the active page, template pages and each Job's final page win.
    pub fn remove_pages_if_empty(&mut self, ids: &[PageId]) -> Result<Vec<PageId>, String> {
        self.workspace_transaction(|draft| {
            let mut removed = Vec::new();
            for &id in ids {
                let Some(page) = draft.pages.iter().find(|page| page.id == id) else {
                    continue;
                };
                if id == draft.active_page
                    || draft
                        .variable_templates
                        .iter()
                        .any(|template| template.template_page_id == id)
                    || draft
                        .objects
                        .iter()
                        .any(|object| object.location.is_page(id))
                    || draft.groups.iter().any(|group| group.location.is_page(id))
                    || draft
                        .pages
                        .iter()
                        .filter(|other| other.job_id == page.job_id)
                        .count()
                        <= 1
                {
                    continue;
                }
                draft.remove_page_record(id);
                removed.push(id);
            }
            Ok(removed)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calibration::{CalibrationConfig, StoredCalibration};
    use crate::document::{ContentSource, EffectSource, GeneratorSource, TextSource};
    use crate::generators::StoredCode;
    use crate::geometry::Geometry;
    use crate::linked_artwork::{self, LinkKind};
    use crate::material_contract::{LibraryId, MaterialFamilyLink, ProcessingFamily, RecipeId};
    use crate::material_operations::family_fingerprint;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    fn text_source() -> TextSource {
        TextSource {
            font_style: "Regular".into(),
            font_weight: 400,
            italic: false,
            welded: false,
            bend_angle_degrees: 0.0,
            content: "Editable".into(),
            font_family: "Test".into(),
            font_data: Arc::new(vec![1, 2, 3]),
            face_index: 0,
            monoline: false,
            height_mm: 10.,
            line_height_mm: 12.,
            letter_spacing_mm: 0.,
            horizontal_align: 0,
            vertical_align: 0,
            uppercase: false,
        }
    }

    fn populated() -> Document {
        let mut d = Document::default();
        let a = d.add("A", Geometry::Rectangle, [5., 6.], [10., 11.]);
        let b = d.add("B", Geometry::Rectangle, [20., 8.], [8., 9.]);
        let c = d.add("Code", Geometry::Rectangle, [35., 8.], [12., 12.]);
        let group = d.create_group(d.active_page, "Pair", &[a, b]).unwrap();
        d.groups
            .iter_mut()
            .find(|item| item.id == group)
            .unwrap()
            .source = Some(GeneratorSource::Calibration(Box::new(StoredCalibration {
            schema_version: 1,
            publication: None,
            config: CalibrationConfig::default(),
            results: Vec::new(),
        })));
        d.objects[0].content_source = Some(ContentSource::Text(text_source()));
        d.objects[1].content_source = Some(ContentSource::Effects(Box::new(EffectSource {
            enabled: true,
            source_geometry: Geometry::Rectangle,
            source_origin: [20., 8.],
            source_size: [8., 9.],
            source_text: Some(text_source()),
            source_content: None,
            stages: Vec::new(),
            tolerance_mm: 0.05,
        })));
        d.objects[2].content_source =
            Some(ContentSource::Code(Box::new(StoredCode::qr("ABC-123"))));
        assert_eq!(c, d.objects[2].id);
        d
    }

    fn linked_page() -> (Document, u64, u64) {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [5.0, 6.0], [10.0, 11.0]);
        let proposal = linked_artwork::create_in_document(
            &document,
            source,
            LinkKind::Clone,
            [25.0, 0.0],
            &AtomicBool::new(false),
        )
        .unwrap();
        (proposal.document, source, proposal.selection[0])
    }
    #[test]
    fn reordering_reflows_mixed_pages_and_jobs_without_touching_local_artwork() {
        let mut document = populated();
        let first = document.active_page;
        let job = document.active_job;
        document.pages[0].origin = [-30.5, 200.25];
        document.pages[0].size = [100., 80.];
        let second = document
            .add_page(job, "Wide", [200., 60.], [800., 900.])
            .unwrap();
        let other_job = document.add_job("Other").unwrap();
        let objects = document.objects.clone();
        let groups = document.groups.clone();
        let layers = document.layers.clone();
        let active = (document.active_job, document.active_page);
        document.reorder_page(second, -1).unwrap();
        assert_eq!(
            document
                .pages
                .iter()
                .filter(|page| page.job_id == job)
                .map(|page| page.id)
                .collect::<Vec<_>>(),
            vec![second, first]
        );
        assert_eq!(
            document
                .pages
                .iter()
                .find(|page| page.id == second)
                .unwrap()
                .origin,
            [-30.5, 200.25]
        );
        assert_eq!(
            document
                .pages
                .iter()
                .find(|page| page.id == first)
                .unwrap()
                .origin,
            [189.5, 200.25]
        );
        assert_eq!(document.objects, objects);
        assert_eq!(document.groups, groups);
        assert_eq!(document.layers, layers);
        assert_eq!((document.active_job, document.active_page), active);
        document.reorder_job(other_job, -1).unwrap();
        assert_eq!(document.jobs[0].id, other_job);
        assert_eq!(
            document
                .pages
                .iter()
                .find(|page| page.job_id == other_job)
                .unwrap()
                .origin,
            [-30.5, 200.25]
        );
        assert_eq!(document.objects, objects);
        let roundtrip: Document =
            serde_json::from_slice(&serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(roundtrip, document);
        let before = document.clone();
        assert!(document.reorder_job(other_job, -1).is_err());
        assert!(document.reorder_page(second, -1).is_err());
        assert!(document.reorder_page(99999, 1).is_err());
        assert!(document.reorder_job(job, 0).is_err());
        assert_eq!(document, before);
    }

    #[test]
    fn copied_page_has_new_identities_and_preserves_editable_sources() {
        let mut d = populated();
        let source = d.active_page;
        let job = d.active_job;
        let source_objects: Vec<_> = d
            .objects
            .iter()
            .filter(|o| o.location.is_page(source))
            .cloned()
            .collect();
        let asset = match &source_objects[0].content_source {
            Some(ContentSource::Text(t)) => t.font_data.clone(),
            _ => panic!(),
        };
        let copy = d
            .copy_page(source, job, "Copy", LayerTransferPolicy::PreserveRecipes)
            .unwrap();
        assert_ne!(copy, source);
        let copied: Vec<_> = d
            .objects
            .iter()
            .filter(|o| o.location.is_page(copy))
            .collect();
        assert_eq!(copied.len(), 3);
        assert!(copied
            .iter()
            .all(|o| !source_objects.iter().any(|x| x.id == o.id)));
        let copied_asset = match &copied[0].content_source {
            Some(ContentSource::Text(t)) => &t.font_data,
            _ => panic!(),
        };
        assert!(Arc::ptr_eq(&asset, copied_asset));
        assert!(matches!(
            copied[1].content_source,
            Some(ContentSource::Effects(_))
        ));
        assert!(matches!(
            copied[2].content_source,
            Some(ContentSource::Code(_))
        ));
        for (original, copied) in source_objects.iter().zip(copied.iter()) {
            assert_eq!(original.content_source, copied.content_source);
            assert_eq!(original.origin, copied.origin);
            assert_eq!(original.size, copied.size);
        }
        let source_group = d
            .groups
            .iter()
            .find(|g| g.location.is_page(source))
            .unwrap();
        let copied_group = d.groups.iter().find(|g| g.location.is_page(copy)).unwrap();
        assert_ne!(source_group.id, copied_group.id);
        assert_eq!(copied_group.member_ids.len(), 2);
        assert_eq!(source_group.source, copied_group.source);
    }

    #[test]
    fn page_and_job_copy_remap_linked_dependencies_to_fresh_identities() {
        let (mut document, source, output) = linked_page();
        let original_page = document.active_page;
        let original_job = document.active_job;
        let copied_page = document
            .copy_page(
                original_page,
                original_job,
                "Linked copy",
                LayerTransferPolicy::PreserveRecipes,
            )
            .unwrap();
        assert_eq!(document.linked_artwork.len(), 2);
        let copied_link = document
            .linked_artwork
            .iter()
            .find(|link| link.source_id != source && link.output_id != output)
            .unwrap();
        assert_eq!(
            document
                .objects
                .iter()
                .find(|object| object.id == copied_link.source_id)
                .unwrap()
                .location,
            ArtworkLocation::Page(copied_page)
        );
        assert_eq!(
            document
                .objects
                .iter()
                .find(|object| object.id == copied_link.output_id)
                .unwrap()
                .location,
            ArtworkLocation::Page(copied_page)
        );
        linked_artwork::require_document_fresh(&document).unwrap();

        let copied_job = document.copy_job(original_job, "Linked Job").unwrap();
        assert!(document.pages.iter().any(|page| page.job_id == copied_job));
        assert_eq!(document.linked_artwork.len(), 4);
        linked_artwork::require_document_fresh(&document).unwrap();
    }

    #[test]
    fn linked_move_and_delete_are_complete_atomic_operations() {
        let (mut document, source, output) = linked_page();
        let source_page = document.active_page;
        let target = document
            .add_page(document.active_job, "Target", [300.0, 220.0], [300.0, 0.0])
            .unwrap();
        let before = document.clone();
        assert!(document
            .move_objects_to_page(
                &[output],
                target,
                MoveCoordinates::PreservePageLocal,
                LayerTransferPolicy::PreserveRecipes,
            )
            .unwrap_err()
            .contains("source and result"));
        assert_eq!(document, before);
        document
            .move_objects_to_page(
                &[source, output],
                target,
                MoveCoordinates::PreservePageLocal,
                LayerTransferPolicy::PreserveRecipes,
            )
            .unwrap();
        assert!(document
            .objects
            .iter()
            .filter(|object| object.id == source || object.id == output)
            .all(|object| object.location.is_page(target)));
        linked_artwork::require_document_fresh(&document).unwrap();

        document.delete_page(source_page).unwrap();
        assert_eq!(document.linked_artwork.len(), 1);
        document.delete_page(target).unwrap_err();
    }
    fn row(origins: &[[f64; 2]]) -> (Document, Vec<PageId>) {
        let mut d = Document::default();
        d.pages[0].size = [100., 80.];
        d.pages[0].origin = origins[0];
        let mut ids = vec![d.pages[0].id];
        for origin in &origins[1..] {
            ids.push(
                d.add_page(d.active_job, "Next", [100., 80.], *origin)
                    .unwrap(),
            );
        }
        (d, ids)
    }

    fn origins(d: &Document) -> Vec<[f64; 2]> {
        d.pages.iter().map(|page| page.origin).collect()
    }

    #[test]
    fn every_page_removal_closes_its_column_and_keeps_the_row_start() {
        // Uneven gaps and a stray Y: only the removed slot closes.
        let base = [[-30.5, 7.], [89.5, 7.], [260.25, 12.]];
        for (removed, expected) in [
            (0, vec![[-30.5, 7.], [140.25, 12.]]),
            (1, vec![[-30.5, 7.], [89.5, 12.]]),
            (2, vec![[-30.5, 7.], [89.5, 7.]]),
        ] {
            let (d, ids) = row(&base);
            let mut destructive = d.clone();
            destructive.delete_page_and_artwork(ids[removed]).unwrap();
            assert_eq!(origins(&destructive), expected, "delete {removed}");
            let mut retained = d.clone();
            retained.delete_page(ids[removed]).unwrap();
            assert_eq!(origins(&retained), expected, "retain {removed}");
            let mut generated = d.clone();
            generated
                .set_active_page(ids[(removed + 1) % ids.len()])
                .unwrap();
            assert_eq!(
                generated.remove_pages_if_empty(&[ids[removed]]).unwrap(),
                [ids[removed]]
            );
            assert_eq!(origins(&generated), expected, "empty {removed}");
        }
    }

    #[test]
    fn page_removal_follows_positions_rather_than_list_order() {
        let (mut d, ids) = row(&[[240., 0.], [0., 0.], [120., 0.]]);
        d.delete_page_and_artwork(ids[1]).unwrap();
        assert_eq!(origins(&d), [[120., 0.], [0., 0.]]);
    }

    #[test]
    fn an_occupied_column_and_an_only_page_leave_positions_alone() {
        let (mut d, ids) = row(&[[0., 0.], [0., 100.], [120., 0.]]);
        d.delete_page_and_artwork(ids[0]).unwrap();
        assert_eq!(origins(&d), [[0., 100.], [120., 0.]]);

        let (mut d, ids) = row(&[[55., 3.]]);
        d.add_job("Other").unwrap();
        let before = d.clone();
        assert!(d.delete_page_and_artwork(ids[0]).is_err());
        assert!(d.delete_page(ids[0]).is_err());
        assert!(d.remove_pages_if_empty(&ids).unwrap().is_empty());
        assert_eq!(d, before);
    }

    #[test]
    fn failed_delete_and_partial_group_move_are_atomic() {
        let mut d = populated();
        let before = d.clone();
        assert!(d.delete_page(d.active_page).is_err());
        assert_eq!(d, before);
        let target = d
            .add_page(d.active_job, "Second", [300., 220.], [300., 0.])
            .unwrap();
        assert!(d
            .move_objects_to_page(
                &[d.objects[0].id],
                target,
                MoveCoordinates::PreservePageLocal,
                LayerTransferPolicy::PreserveRecipes,
            )
            .is_err());
        assert_eq!(d.objects, before.objects);
    }
    #[test]
    fn workspace_preserving_move_adjusts_page_local_coordinates() {
        let mut d = populated();
        let ids: Vec<_> = d.objects.iter().map(|o| o.id).collect();
        let target = d
            .add_page(d.active_job, "Second", [300., 220.], [100., 50.])
            .unwrap();
        let original = d.objects[0].origin;
        d.move_objects_to_page(
            &ids,
            target,
            MoveCoordinates::PreserveWorkspace,
            LayerTransferPolicy::PreserveRecipes,
        )
        .unwrap();
        assert_eq!(d.objects[0].origin, original);
        assert_eq!(
            d.objects[0]
                .placement
                .map_point(kurbo::Point::new(original[0], original[1])),
            kurbo::Point::new(original[0] - 100., original[1] - 50.)
        );
        assert_eq!(d.groups[0].location, ArtworkLocation::Page(target));
    }
    #[test]
    fn page_local_move_and_undo_snapshot_do_not_rewrite_geometry() {
        let mut d = populated();
        let undo = d.clone();
        let ids: Vec<_> = d.objects.iter().map(|o| o.id).collect();
        let target = d
            .add_page(d.active_job, "Second", [300., 220.], [100., 50.])
            .unwrap();
        let original_geometry: Vec<_> = d
            .objects
            .iter()
            .map(|o| (o.origin, o.size, o.geometry.clone()))
            .collect();
        d.move_objects_to_page(
            &ids,
            target,
            MoveCoordinates::PreservePageLocal,
            LayerTransferPolicy::PreserveRecipes,
        )
        .unwrap();
        let moved_geometry: Vec<_> = d
            .objects
            .iter()
            .map(|o| (o.origin, o.size, o.geometry.clone()))
            .collect();
        assert_eq!(moved_geometry, original_geometry);
        assert_eq!(undo, populated());
        assert!(undo
            .objects
            .iter()
            .all(|object| object.location.is_page(undo.active_page)));
    }
    #[test]
    fn copied_job_and_deletion_activate_deterministically() {
        let mut d = populated();
        let original = d.active_job;
        let original_layers = d.job_layers(original).cloned().collect::<Vec<_>>();
        let copy = d.copy_job(original, "Copy Job").unwrap();
        assert_eq!(d.active_job, copy);
        let copied_layers = d.job_layers(copy).cloned().collect::<Vec<_>>();
        assert_eq!(copied_layers.len(), original_layers.len());
        assert!(copied_layers
            .iter()
            .zip(&original_layers)
            .all(|(new, old)| new.id != old.id
                && new.job_id == copy
                && crate::job_layers::recipe_equivalent(new, old)));
        assert!(d
            .objects
            .iter()
            .filter(|object| d
                .pages
                .iter()
                .any(|page| object.location.is_page(page.id) && page.job_id == copy))
            .all(|object| d.layer(object.layer_id).unwrap().job_id == copy));
        d.delete_job(copy).unwrap();
        assert_eq!(d.active_job, original);
        assert!(d.layers.iter().all(|layer| layer.job_id != copy));
        assert_eq!(
            d.active_page,
            d.pages.iter().find(|p| p.job_id == original).unwrap().id
        );
    }

    #[test]
    fn cross_job_page_copy_preserves_recipe_with_an_explicit_layer_map() {
        let mut document = populated();
        let source_page = document.active_page;
        let source_layer = document.active_layer_id();
        document
            .layers
            .iter_mut()
            .find(|layer| layer.id == source_layer)
            .unwrap()
            .update_primary_stage(|stage| stage.speed_mm_min = 777.)
            .unwrap();
        let source = document.layer(source_layer).unwrap();
        let source_link = MaterialFamilyLink {
            library_id: LibraryId::new("workshop").unwrap(),
            recipe_id: RecipeId::new("birch-cut").unwrap(),
            applied_fingerprint: family_fingerprint(&source.program, ProcessingFamily::Vector)
                .unwrap(),
        };
        document
            .layers
            .iter_mut()
            .find(|layer| layer.id == source_layer)
            .unwrap()
            .material_links
            .vector = Some(source_link.clone());
        let target_job = document.add_job("Destination").unwrap();
        let copied_page = document
            .copy_page(
                source_page,
                target_job,
                "Imported recipe",
                LayerTransferPolicy::PreserveRecipes,
            )
            .unwrap();
        let copied_objects = document
            .objects
            .iter()
            .filter(|object| object.location.is_page(copied_page))
            .collect::<Vec<_>>();
        assert!(!copied_objects.is_empty());
        assert!(copied_objects.iter().all(|object| {
            let layer = document.layer(object.layer_id).unwrap();
            layer.job_id == target_job && layer.speed_mm_min == 777.
        }));
        assert!(copied_objects
            .iter()
            .all(|object| object.layer_id != source_layer));
        let copied_layer = document.layer(copied_objects[0].layer_id).unwrap();
        assert_eq!(copied_layer.material_links.vector, Some(source_link));
        assert_ne!(
            copied_layer.program.stages()[0].id,
            document.layer(source_layer).unwrap().program.stages()[0].id
        );
        document.validate().unwrap();
    }

    #[test]
    fn same_recipe_with_different_material_links_is_not_reused_across_jobs() {
        let mut document = populated();
        let source_page = document.active_page;
        let source_layer = document.active_layer_id();
        let source = document.layer(source_layer).unwrap();
        let link = MaterialFamilyLink {
            library_id: LibraryId::new("library").unwrap(),
            recipe_id: RecipeId::new("recipe").unwrap(),
            applied_fingerprint: family_fingerprint(&source.program, ProcessingFamily::Vector)
                .unwrap(),
        };
        document
            .layers
            .iter_mut()
            .find(|layer| layer.id == source_layer)
            .unwrap()
            .material_links
            .vector = Some(link.clone());
        let target_job = document.add_job("Destination").unwrap();
        let target_default = document
            .jobs
            .iter()
            .find(|job| job.id == target_job)
            .unwrap()
            .active_layer;
        let copied_page = document
            .copy_page(
                source_page,
                target_job,
                "Linked recipe",
                LayerTransferPolicy::PreserveRecipes,
            )
            .unwrap();
        let copied_layer_id = document
            .objects
            .iter()
            .find(|object| object.location.is_page(copied_page))
            .unwrap()
            .layer_id;
        assert_ne!(copied_layer_id, target_default);
        assert_eq!(
            document
                .layer(copied_layer_id)
                .unwrap()
                .material_links
                .vector,
            Some(link)
        );
    }
}
