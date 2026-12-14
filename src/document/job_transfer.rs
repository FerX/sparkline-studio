//! Jobs carried between projects. A foreign Job always arrives as an additional
//! Job with its own layers, so nothing in the receiving project is merged or
//! renamed. The same remapping helpers as Duplicate Job are used.

use super::box_copies::{record_copies, BoxLineageSnapshot};
use super::workspace::{reassign_stage_ids, take};
use super::{ArtworkLocation, Document, Job, JobId, Page, CURRENT_VERSION};
use std::collections::{HashMap, HashSet};

const NAME_LIMIT: usize = 128;

/// `name`, or `name 2`, `name 3`… when a Job already has it.
fn free_job_name(document: &Document, name: &str) -> String {
    let taken = |candidate: &str| document.jobs.iter().any(|job| job.name == candidate);
    if !taken(name) {
        return name.into();
    }
    (2u32..)
        .map(|number| {
            let suffix = format!(" {number}");
            let room = NAME_LIMIT.saturating_sub(suffix.chars().count());
            let base: String = name.chars().take(room).collect();
            format!("{}{suffix}", base.trim_end())
        })
        .find(|candidate| !taken(candidate))
        .expect("an unused number exists")
}

impl Document {
    /// The untouched first Job of a new project: nothing drawn, nothing set up.
    fn placeholder_job(&self) -> Option<JobId> {
        let [job] = self.jobs.as_slice() else {
            return None;
        };
        let untouched = self.objects.is_empty()
            && self.groups.is_empty()
            && self.variable_templates.is_empty()
            && self.pages.len() == 1
            && self.layers.len() == 1
            && job.optimization.is_none();
        untouched.then_some(job.id)
    }

    /// Add every Job of `source`, in its order, as additional Jobs. Returns the
    /// new identifiers. The whole import is one validated change.
    pub fn import_jobs(&mut self, source: &Document) -> Result<Vec<JobId>, String> {
        if self.version != CURRENT_VERSION {
            return Err("Save this project in the current format before importing Jobs".into());
        }
        let upgraded;
        let source = if source.version == CURRENT_VERSION {
            source
        } else {
            upgraded = source.canonical_container_copy()?;
            &upgraded
        };
        if source.jobs.is_empty() {
            return Err("The project has no Jobs".into());
        }
        self.workspace_transaction(|d| {
            let placeholder = d.placeholder_job();
            let mut imported = Vec::with_capacity(source.jobs.len());
            for job in &source.jobs {
                imported.push(d.import_job(source, job)?);
            }
            if let Some(placeholder) = placeholder {
                // The imported rows take the place the empty Job had.
                let anchor = d
                    .pages
                    .iter()
                    .find(|page| page.job_id == placeholder)
                    .map(|page| page.origin)
                    .ok_or("Workspace has no Pages")?;
                d.delete_job(placeholder)?;
                d.reflow_from(anchor)?;
            }
            let first = imported[0];
            d.active_job = first;
            d.active_page = d
                .pages
                .iter()
                .find(|page| page.job_id == first)
                .map(|page| page.id)
                .ok_or("Imported Job has no Pages")?;
            Ok(imported)
        })
    }

    fn import_job(&mut self, source: &Document, job: &Job) -> Result<JobId, String> {
        let pages: Vec<&Page> = source
            .pages
            .iter()
            .filter(|page| page.job_id == job.id)
            .collect();
        if pages.is_empty() {
            return Err("Imported Job has no Pages".into());
        }
        let row_size = pages.iter().fold([0.0_f64, 0.0_f64], |size, page| {
            [size[0].max(page.size[0]), size[1].max(page.size[1])]
        });
        let row_origin = crate::workspace_canvas::suggest_job_origin(self, row_size);
        let new_job = take(&mut self.next_job_id, "Job")?;
        let mut layer_map = HashMap::new();
        for layer in source.layers.iter().filter(|layer| layer.job_id == job.id) {
            let mut layer = layer.clone();
            let old = layer.id;
            layer.id = take(&mut self.next_layer_id, "layer")?;
            layer.job_id = new_job;
            reassign_stage_ids(self, &mut layer)?;
            layer_map.insert(old, layer.id);
            self.layers.push(layer);
        }
        let active_layer = *layer_map
            .get(&job.active_layer)
            .ok_or("Imported Job active layer is missing")?;
        let name = free_job_name(self, &job.name);
        self.jobs.push(Job {
            id: new_job,
            name,
            active_layer,
            ..job.clone()
        });
        let pool = ArtworkLocation::Unplaced {
            unplaced_job: job.id,
        };
        let mut locations = HashMap::from([(
            pool,
            ArtworkLocation::Unplaced {
                unplaced_job: new_job,
            },
        )]);
        for page in pages {
            let id = take(&mut self.next_page_id, "Page")?;
            locations.insert(page.id.into(), id.into());
            self.pages.push(Page {
                id,
                job_id: new_job,
                ..page.clone()
            });
        }
        let mut objects = HashMap::new();
        for object in &source.objects {
            let Some(&location) = locations.get(&object.location) else {
                continue;
            };
            let mut object = object.clone();
            let old = object.id;
            object.id = take(&mut self.next_id, "object")?;
            object.location = location;
            object.layer_id = *layer_map
                .get(&object.layer_id)
                .ok_or("Imported artwork uses a layer of another Job")?;
            objects.insert(old, object.id);
            self.objects.push(object);
        }
        for (from, to) in &locations {
            let groups: Vec<_> = source
                .groups
                .iter()
                .filter(|group| group.location == *from)
                .cloned()
                .collect();
            self.copy_groups(&groups, &objects, Some(*to))?;
        }
        let links = crate::linked_artwork::remap_links(
            &source.linked_artwork,
            &objects,
            &mut self.next_link_id,
        )?;
        self.linked_artwork.extend(links);
        let lineage =
            BoxLineageSnapshot::capture(source, &objects.keys().copied().collect::<HashSet<_>>());
        record_copies(self, &lineage, &objects, true, None, true, true)?;
        crate::workspace_canvas::move_job_row_origin(self, new_job, row_origin)?;
        Ok(new_job)
    }

    /// A current-format copy that keeps only `job_id`, for its own project file.
    /// The open project is not changed.
    pub fn single_job_copy(&self, job_id: JobId) -> Result<Self, String> {
        let mut copy = self.canonical_container_copy()?;
        let job = copy
            .jobs
            .iter()
            .find(|job| job.id == job_id)
            .ok_or("Job does not exist")?;
        copy.name = job.name.clone();
        let others: Vec<_> = copy
            .jobs
            .iter()
            .map(|job| job.id)
            .filter(|id| *id != job_id)
            .collect();
        for other in others {
            copy.delete_job(other)?;
        }
        Ok(copy)
    }
}

#[cfg(test)]
mod tests {
    use super::super::Geometry;
    use super::*;

    fn project(name: &str) -> Document {
        let mut d = Document::default();
        d.jobs[0].name = name.into();
        d.add("Square", Geometry::Rectangle, [10., 10.], [20., 20.]);
        d.add("Round", Geometry::Ellipse, [40., 30.], [12., 8.]);
        let ids: Vec<_> = d.objects.iter().map(|object| object.id).collect();
        d.create_group(d.active_page, "Pair", &ids).unwrap();
        d
    }

    #[test]
    fn foreign_jobs_arrive_as_additional_jobs_with_their_own_layers() {
        let mut target = project("Sign");
        let before = target.clone();
        let mut source = project("Sign");
        source.add_job("Back").unwrap();
        source.add("Label", Geometry::Rectangle, [5., 5.], [8., 8.]);
        let ids = target.import_jobs(&source).unwrap();
        assert_eq!(ids.len(), 2);
        assert_eq!(target.jobs.len(), 3);
        let names: Vec<_> = target.jobs.iter().map(|job| job.name.as_str()).collect();
        assert_eq!(names, ["Sign", "Sign 2", "Back"]);
        // What was there is untouched.
        assert_eq!(target.objects[..2], before.objects[..]);
        assert_eq!(target.layers[..before.layers.len()], before.layers[..]);
        for (new, old) in ids.iter().zip(&source.jobs) {
            let count = |d: &Document, job| {
                d.objects
                    .iter()
                    .filter(|object| d.location_job(object.location) == Some(job))
                    .count()
            };
            assert_eq!(count(&target, *new), count(&source, old.id));
            assert_eq!(
                target.job_layers(*new).count(),
                source.job_layers(old.id).count()
            );
            // Imported artwork only uses layers of its own Job.
            assert!(target
                .objects
                .iter()
                .filter(|object| target.location_job(object.location) == Some(*new))
                .all(|object| target
                    .job_layers(*new)
                    .any(|layer| layer.id == object.layer_id)));
        }
        assert_eq!(target.groups.len(), 2);
        assert_eq!(target.active_job, ids[0]);
        target.validate().unwrap();
        // Rows do not overlap the existing Job.
        let rows: HashSet<_> = target
            .pages
            .iter()
            .map(|page| page.origin[1].to_bits())
            .collect();
        assert_eq!(rows.len(), 3);
    }

    #[test]
    fn an_untouched_new_project_is_replaced_by_the_imported_jobs() {
        let mut target = Document::default();
        let source = project("Sign");
        let ids = target.import_jobs(&source).unwrap();
        assert_eq!(target.jobs.len(), 1);
        assert_eq!(target.jobs[0].id, ids[0]);
        assert_eq!(target.jobs[0].name, "Sign");
        assert_eq!(target.objects.len(), 2);
        assert_eq!(target.pages.len(), 1);
        assert_eq!(target.pages[0].origin, Document::default().pages[0].origin);
        target.validate().unwrap();
    }

    #[test]
    fn a_failed_import_changes_nothing() {
        let mut target = project("Sign");
        let before = target.clone();
        let mut source = project("Other");
        source.jobs[0].active_layer = 999;
        assert!(target.import_jobs(&source).is_err());
        assert_eq!(target, before);
    }

    #[test]
    fn a_single_job_copy_keeps_that_job_and_leaves_the_project_alone() {
        let mut d = project("Front");
        let back = d.add_job("Back").unwrap();
        d.add("Label", Geometry::Rectangle, [5., 5.], [8., 8.]);
        let before = d.clone();
        let copy = d.single_job_copy(back).unwrap();
        assert_eq!(d, before);
        assert_eq!(copy.jobs.len(), 1);
        assert_eq!(copy.jobs[0].name, "Back");
        assert_eq!(copy.name, "Back");
        assert_eq!(copy.objects.len(), 1);
        assert!(copy.layers.iter().all(|layer| layer.job_id == back));
        copy.validate().unwrap();
        // Round trip into a fresh project gives the same Job back.
        let mut fresh = Document::default();
        fresh.import_jobs(&copy).unwrap();
        assert_eq!(fresh.jobs.len(), 1);
        assert_eq!(fresh.jobs[0].name, "Back");
        assert_eq!(fresh.objects.len(), 1);
        assert!(d.single_job_copy(999).is_err());
    }

    #[test]
    fn job_settings_change_name_format_and_notes_together_and_notes_travel() {
        let mut d = project("Front");
        let job = d.active_job;
        let before = d.clone();
        d.apply_job_settings(
            job,
            " Sign ",
            [200., 100.],
            true,
            true,
            "3 mm birch\r\nfocus 4 mm\n\n",
        )
        .unwrap();
        assert_eq!(d.jobs[0].name, "Sign");
        assert_eq!(d.jobs[0].notes, "3 mm birch\nfocus 4 mm");
        assert_eq!(d.jobs[0].default_page_size_mm, Some([200., 100.]));
        assert_eq!(d.page_size(), [200., 100.]);
        // Notes never reach the artwork, the layers or the plan.
        assert_eq!(d.objects, before.objects);
        assert_eq!(d.layers, before.layers);
        // A refused value changes nothing.
        let kept = d.clone();
        assert!(d
            .apply_job_settings(job, "", [200., 100.], true, false, "x")
            .is_err());
        assert!(d
            .apply_job_settings(job, "Sign", [200., 100.], true, false, &"x".repeat(4_001))
            .is_err());
        assert_eq!(d, kept);
        // Duplicate, export and import carry the notes.
        let copy = d.copy_job(job, "Sign copy").unwrap();
        assert_eq!(
            d.jobs.iter().find(|j| j.id == copy).unwrap().notes,
            d.jobs[0].notes
        );
        let file = d.single_job_copy(job).unwrap();
        let mut other = Document::default();
        other.import_jobs(&file).unwrap();
        assert_eq!(other.jobs[0].notes, "3 mm birch\nfocus 4 mm");
        // An older schema refuses notes instead of dropping them on save.
        let mut old = d.clone();
        old.version = 37;
        assert!(old.validate().unwrap_err().contains("schema 38"));
        // Writing a note in an older open project brings it to the current
        // schema in the same change; a refused change leaves it as it was.
        let mut older = Document {
            version: 37,
            ..Document::default()
        };
        let before = older.clone();
        let (id, name) = (older.jobs[0].id, older.jobs[0].name.clone());
        assert!(older
            .apply_job_settings(id, "", [240., 180.], false, false, "note")
            .is_err());
        assert_eq!(older, before);
        older
            .apply_job_settings(id, &name, [240., 180.], false, false, "")
            .unwrap();
        assert_eq!(older.version, 37);
        older
            .apply_job_settings(id, &name, [240., 180.], false, false, "note")
            .unwrap();
        assert_eq!(older.version, crate::document::CURRENT_VERSION);
        assert!(older.requires_save_as());
        assert_eq!(older.jobs[0].notes, "note");
        older.validate().unwrap();
    }

    #[test]
    fn duplicate_names_get_the_first_free_number() {
        let mut d = Document::default();
        d.jobs[0].name = "Sign".into();
        assert_eq!(free_job_name(&d, "Box"), "Box");
        assert_eq!(free_job_name(&d, "Sign"), "Sign 2");
        d.add_job("Sign 2").unwrap();
        assert_eq!(free_job_name(&d, "Sign"), "Sign 3");
        let long = "x".repeat(128);
        d.add_job(&long).unwrap();
        let renamed = free_job_name(&d, &long);
        assert_eq!(renamed.chars().count(), 128);
        assert!(renamed.ends_with(" 2"));
    }
}
