//! Atomic ownership transfers. Unplaced geometry uses workspace coordinates.
use super::{ArtworkLocation, Document, JobId, PageId};
use std::collections::{HashMap, HashSet};

impl Document {
    pub fn unplaced_objects(&self, job: JobId) -> impl Iterator<Item = &super::Object> {
        self.objects
            .iter()
            .filter(move |o| o.location == ArtworkLocation::Unplaced { unplaced_job: job })
    }
    /// Default Page deletion retains its complete artwork in the Job pool.
    pub fn delete_page(&mut self, page_id: PageId) -> Result<(), String> {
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
            let ids = d
                .objects
                .iter()
                .filter(|o| o.location.is_page(page_id))
                .map(|o| o.id)
                .collect::<Vec<_>>();
            if !ids.is_empty() {
                d.move_objects_to_unplaced(&ids)?;
            }
            d.remove_page_record(page_id);
            if d.active_page == page_id {
                d.active_page = d
                    .pages
                    .iter()
                    .find(|p| p.job_id == page.job_id)
                    .ok_or("Job has no remaining Page")?
                    .id;
                d.active_job = page.job_id;
            }
            Ok(())
        })
    }
    pub fn move_objects_to_unplaced(&mut self, ids: &[u64]) -> Result<(), String> {
        let requested = ids.iter().copied().collect::<HashSet<_>>();
        if requested.is_empty() || requested.len() != ids.len() {
            return Err("Select unique artwork to detach".into());
        }
        let closure = crate::linked_artwork::dependency_closure(&self.linked_artwork, ids);
        if closure.len() != requested.len() || closure.iter().any(|id| !requested.contains(id)) {
            return Err("Move each linked source, guide and result together".into());
        }
        self.workspace_transaction(|d| {
            let jobs = ids
                .iter()
                .map(|id| {
                    let object = d
                        .objects
                        .iter()
                        .find(|o| o.id == *id)
                        .ok_or("Selected artwork does not exist")?;
                    d.location_job(object.location)
                        .ok_or("Artwork owner does not exist")
                })
                .collect::<Result<HashSet<_>, _>>()?;
            if jobs.len() != 1 {
                return Err("Move artwork from one Job at a time".into());
            }
            d.group_units(ids)?;
            let job = *jobs.iter().next().unwrap();
            let origins = d
                .pages
                .iter()
                .map(|p| (p.id, p.origin))
                .collect::<HashMap<_, _>>();
            let mut deltas = HashMap::new();
            for object in &mut d.objects {
                if !requested.contains(&object.id) {
                    continue;
                }
                if let ArtworkLocation::Page(page) = object.location {
                    let delta = *origins.get(&page).ok_or("Artwork Page does not exist")?;
                    object.placement = object.placement.translate_world(delta)?;
                    deltas.insert(object.id, delta);
                }
                object.location = ArtworkLocation::Unplaced { unplaced_job: job };
            }
            d.relocate_selected_groups(
                &requested,
                ArtworkLocation::Unplaced { unplaced_job: job },
            )?;
            d.translate_link_frames(&deltas)
        })
    }
    pub(super) fn translate_link_frames(
        &mut self,
        deltas: &HashMap<u64, [f64; 2]>,
    ) -> Result<(), String> {
        for link in &mut self.linked_artwork {
            if let Some(delta) = deltas.get(&link.output_id) {
                if link
                    .endpoint_ids()
                    .iter()
                    .any(|id| deltas.get(id) != Some(delta))
                {
                    return Err("Linked artwork must cross coordinate frames together".into());
                }
                if let crate::linked_artwork::LinkKind::PathArray(spec) = &mut link.kind {
                    spec.creation_frame = spec.creation_frame.translate_world(*delta)?;
                }
                if let Some(frame) = &mut link.clone_frame {
                    frame.coordinate_frame = frame.coordinate_frame.translate_world(*delta)?;
                    frame.accepted_primary_placement =
                        frame.accepted_primary_placement.translate_world(*delta)?;
                }
            }
        }
        Ok(())
    }
    pub(super) fn copy_unplaced_inner(
        &mut self,
        source: JobId,
        target: JobId,
        layers: &HashMap<u64, u64>,
    ) -> Result<HashMap<u64, u64>, String> {
        let objects = self.unplaced_objects(source).cloned().collect::<Vec<_>>();
        let mut map = HashMap::new();
        for mut object in objects {
            let old = object.id;
            object.id = super::workspace::take(&mut self.next_id, "object")?;
            object.location = ArtworkLocation::Unplaced {
                unplaced_job: target,
            };
            object.layer_id = *layers
                .get(&object.layer_id)
                .ok_or("Missing pool layer mapping")?;
            map.insert(old, object.id);
            self.objects.push(object);
        }
        let groups = self
            .groups
            .iter()
            .filter(|g| {
                g.location
                    == ArtworkLocation::Unplaced {
                        unplaced_job: source,
                    }
            })
            .cloned()
            .collect::<Vec<_>>();
        self.copy_groups(
            &groups,
            &map,
            Some(ArtworkLocation::Unplaced {
                unplaced_job: target,
            }),
        )?;
        let links =
            crate::linked_artwork::remap_links(&self.linked_artwork, &map, &mut self.next_link_id)?;
        self.linked_artwork.extend(links);
        Ok(map)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::{Geometry, MoveCoordinates},
        job_layers::LayerTransferPolicy,
        linked_artwork::{self, LinkKind, LinkedPathArraySpec},
    };
    use std::sync::atomic::AtomicBool;
    fn fixture() -> (Document, Vec<u64>, u64) {
        let mut d = Document::default();
        d.pages[0].origin = [-37.25, 215.125];
        let a = d.add("Source", Geometry::Rectangle, [10.125, 20.25], [8., 4.]);
        let b = d.add("Companion", Geometry::Ellipse, [40., 30.], [9., 9.]);
        let group = d.create_group(d.active_page, "Rigid", &[a, b]).unwrap();
        (d, vec![a, b], group)
    }
    #[test]
    fn pool_transfer_to_another_job_preserves_recipe_and_one_history_snapshot() {
        let (mut d, ids, _) = fixture();
        let owner = d.active_job;
        let target_job = d.add_job("Destination").unwrap();
        let target = d.active_page;
        d.set_active_page(d.pages.iter().find(|p| p.job_id == owner).unwrap().id)
            .unwrap();
        let before = d.clone();
        let mut history = super::super::History::default();
        d.move_objects_to_unplaced(&ids).unwrap();
        history.record(before.clone(), &d);
        assert_eq!(history.undo.len(), 1);
        history.undo(&mut d);
        assert_eq!(d, before);
        history.redo(&mut d);
        assert_eq!(d.unplaced_objects(owner).count(), 2);
        let recipe = d.layer(d.objects[0].layer_id).unwrap().program.clone();
        d.move_objects_to_page(
            &ids,
            target,
            MoveCoordinates::PreserveWorkspace,
            LayerTransferPolicy::PreserveRecipes,
        )
        .unwrap();
        for o in &d.objects {
            assert_eq!(d.location_job(o.location), Some(target_job));
            assert_eq!(
                d.layer(o.layer_id).unwrap().program.stages()[0].recipe,
                recipe.stages()[0].recipe
            );
        }
        assert_eq!(d.unplaced_objects(owner).count(), 0);
    }
    #[test]
    fn pool_linked_copy_remaps_source_output_and_preserves_originals() {
        let mut d = Document::default();
        let source = d.add("Source", Geometry::Rectangle, [10., 20.], [8., 4.]);
        d = linked_artwork::create_linked(
            &d,
            &[],
            1,
            source,
            LinkKind::Clone,
            [20., 0.],
            &AtomicBool::new(false),
        )
        .unwrap()
        .document;
        let ids = d.objects.iter().map(|o| o.id).collect::<Vec<_>>();
        d.move_objects_to_unplaced(&ids).unwrap();
        let before = d.clone();
        let old_job = d.active_job;
        let job = d.copy_job(old_job, "Pool copy").unwrap();
        linked_artwork::require_document_fresh(&d).unwrap();
        assert_eq!(d.linked_artwork.len(), 2);
        let copied = d
            .unplaced_objects(job)
            .map(|o| o.id)
            .collect::<HashSet<_>>();
        let link = d
            .linked_artwork
            .iter()
            .find(|l| copied.contains(&l.output_id))
            .unwrap();
        assert!(copied.contains(&link.source_id));
        assert!(!ids.contains(&link.source_id));
        assert_eq!(
            d.unplaced_objects(old_job).cloned().collect::<Vec<_>>(),
            before.objects
        );
        d.delete_job(job).unwrap();
        assert_eq!(d.objects, before.objects);
        assert_eq!(d.linked_artwork, before.linked_artwork);
    }

    #[test]
    fn multi_parent_clone_frame_crosses_page_pool_and_remaps_with_job_copy() {
        let mut d = Document::default();
        d.pages[0].origin = [-37.25, 215.125];
        let first = d.add("First", Geometry::Rectangle, [10., 20.], [8., 4.]);
        let second = d.add("Second", Geometry::Ellipse, [40., 30.], [9., 9.]);
        d = linked_artwork::create_multi_clone_in_document(
            &d,
            &[first, second],
            [20., 0.],
            &AtomicBool::new(false),
        )
        .unwrap()
        .document;
        let output = d.linked_artwork[0].output_id;
        let before = d.linked_artwork[0].clone_frame.clone().unwrap();
        d.move_objects_to_unplaced(&[first, second, output])
            .unwrap();
        linked_artwork::require_document_fresh(&d).unwrap();
        let moved = d.linked_artwork[0].clone_frame.clone().unwrap();
        assert_eq!(
            moved.coordinate_frame,
            before
                .coordinate_frame
                .translate_world([-37.25, 215.125])
                .unwrap()
        );
        assert_eq!(
            moved.accepted_primary_placement,
            before
                .accepted_primary_placement
                .translate_world([-37.25, 215.125])
                .unwrap()
        );

        let copied_job = d.copy_job(d.active_job, "Copied").unwrap();
        linked_artwork::require_document_fresh(&d).unwrap();
        let copied_ids = d
            .unplaced_objects(copied_job)
            .map(|object| object.id)
            .collect::<HashSet<_>>();
        let copied = d
            .linked_artwork
            .iter()
            .find(|link| copied_ids.contains(&link.output_id))
            .unwrap();
        assert!(copied_ids.contains(&copied.source_id));
        assert!(copied
            .additional_source_ids
            .iter()
            .all(|id| copied_ids.contains(id)));
        assert_eq!(copied.clone_frame, Some(moved));
    }
    #[test]
    fn pool_assets_roundtrip_in_the_real_container_and_invalid_owner_fails() {
        use std::sync::Arc;
        let (mut d, mut ids, _) = fixture();
        let pixels = Arc::new(vec![20, 40, 60, 255]);
        for _ in 0..2 {
            ids.push(d.add(
                "Image",
                Geometry::Image {
                    width: 1,
                    height: 1,
                    rgba: pixels.clone(),
                },
                [0., 0.],
                [10., 10.],
            ));
        }
        d.move_objects_to_unplaced(&ids).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("pool.spark");
        let receipt =
            crate::project_storage::save(&d, &path, None, &AtomicBool::new(false)).unwrap();
        assert_eq!(receipt.unique_assets, 1);
        let loaded = crate::project_storage::load(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(loaded.document, d);
        assert_eq!(loaded.document.active_objects().count(), 0);
        assert_eq!(loaded.document.unplaced_objects(d.active_job).count(), 4);
        let before = d.clone();
        d.objects[0].location = ArtworkLocation::Unplaced { unplaced_job: 999 };
        assert!(d.validate().is_err());
        d = before;
        let other = d.add_job("Other").unwrap();
        d.objects[0].location = ArtworkLocation::Unplaced {
            unplaced_job: other,
        };
        assert!(d.validate().is_err());
    }
    #[test]
    fn detach_and_adopt_preserve_workspace_geometry_and_assignment() {
        let (mut d, ids, group) = fixture();
        let original = d.clone();
        let world = crate::workspace_canvas::WorkspaceLayout::from_document(&d)
            .object_workspace_path(&d.objects[0])
            .unwrap();
        d.move_objects_to_unplaced(&ids).unwrap();
        assert_eq!(d.active_objects().count(), 0);
        assert_eq!(d.unplaced_objects(d.active_job).count(), 2);
        assert_eq!(
            d.groups.iter().find(|g| g.id == group).unwrap().location,
            ArtworkLocation::Unplaced {
                unplaced_job: d.active_job
            }
        );
        assert_eq!(d.objects[0].path(), world);
        assert_eq!(d.objects[0].geometry, original.objects[0].geometry);
        assert_eq!(d.objects[0].origin, original.objects[0].origin);
        assert_eq!(d.objects[0].layer_id, original.objects[0].layer_id);
        assert_eq!(
            d.objects[0].processing_assigned,
            original.objects[0].processing_assigned
        );
        let detached = d.clone();
        d.move_objects_to_unplaced(&ids).unwrap();
        assert_eq!(d, detached);
        assert!(d
            .move_objects_to_page(
                &ids,
                d.active_page,
                MoveCoordinates::PreservePageLocal,
                LayerTransferPolicy::PreserveRecipes
            )
            .is_err());
        assert_eq!(d, detached);
        d.move_objects_to_page(
            &ids,
            d.active_page,
            MoveCoordinates::PreserveWorkspace,
            LayerTransferPolicy::PreserveRecipes,
        )
        .unwrap();
        assert_eq!(d, original);
    }
    #[test]
    fn invalid_partial_or_cross_job_detachment_rolls_back_completely() {
        let (mut d, ids, _) = fixture();
        let before = d.clone();
        for selection in [vec![], vec![ids[0]], vec![ids[0], ids[0]], vec![999]] {
            assert!(d.move_objects_to_unplaced(&selection).is_err());
            assert_eq!(d, before);
        }
        let old_job = d.active_job;
        d.add_job("Second").unwrap();
        let other = d.add("Other", Geometry::Rectangle, [0., 0.], [10., 10.]);
        let before = d.clone();
        let mut mixed = ids.clone();
        mixed.push(other);
        assert!(d.move_objects_to_unplaced(&mixed).is_err());
        assert_eq!(d, before);
        assert_eq!(d.location_job(d.objects[0].location), Some(old_job));
    }
    #[test]
    fn deletion_keeps_artwork_by_default_and_explicit_removal_is_separate() {
        let (mut d, ids, _) = fixture();
        let page = d.active_page;
        let other = d
            .add_page(d.active_job, "Other", [100., 100.], [500., 0.])
            .unwrap();
        d.delete_page(page).unwrap();
        assert_eq!(d.active_page, other);
        assert_eq!(d.objects.len(), ids.len());
        assert_eq!(d.unplaced_objects(d.active_job).count(), 2);
        d.validate().unwrap();
        assert!(d.delete_page(other).is_err());
        let (mut destructive, _, _) = fixture();
        let page = destructive.active_page;
        destructive
            .add_page(destructive.active_job, "Other", [100., 100.], [500., 0.])
            .unwrap();
        destructive.delete_page_and_artwork(page).unwrap();
        assert!(destructive.objects.is_empty());
        assert!(destructive.groups.is_empty());
    }
    #[test]
    fn copying_and_deleting_a_job_includes_its_pool_without_touching_originals() {
        let (mut d, ids, _) = fixture();
        let original_job = d.active_job;
        d.move_objects_to_unplaced(&ids).unwrap();
        let original = d.clone();
        let copied = d.copy_job(original_job, "Copy").unwrap();
        assert_eq!(d.unplaced_objects(copied).count(), 2);
        let copy_ids = d
            .unplaced_objects(copied)
            .map(|o| o.id)
            .collect::<HashSet<_>>();
        assert!(copy_ids.iter().all(|id| !ids.contains(id)));
        for object in d.unplaced_objects(copied) {
            assert_eq!(d.layer(object.layer_id).unwrap().job_id, copied);
        }
        d.delete_job(copied).unwrap();
        assert_eq!(d.objects, original.objects);
        assert_eq!(d.groups, original.groups);
        assert_eq!(d.layers, original.layers);
        d.validate().unwrap();
    }
    #[test]
    fn path_array_frame_crosses_page_pool_and_page_boundaries_with_its_guide() {
        let mut d = Document::default();
        d.pages[0].origin = [-37.25, 215.125];
        let source = d.add("Source", Geometry::Rectangle, [0., 0.], [8., 4.]);
        let guide = d.add(
            "Guide",
            Geometry::Curve {
                points: [[0., 0.], [0.2, 0.8], [0.8, 0.2], [1., 1.]],
            },
            [10., 20.],
            [100., 40.],
        );
        let proposal = linked_artwork::create_linked(
            &d,
            &[],
            1,
            source,
            LinkKind::PathArray(LinkedPathArraySpec {
                guide_id: guide,
                creation_frame: Default::default(),
                layout: Default::default(),
            }),
            [0., 0.],
            &AtomicBool::new(false),
        )
        .unwrap();
        d = proposal.document;
        let ids = d.objects.iter().map(|o| o.id).collect::<Vec<_>>();
        let before = d.clone();
        assert!(d.move_objects_to_unplaced(&[source]).is_err());
        assert_eq!(d, before);
        d.move_objects_to_unplaced(&ids).unwrap();
        linked_artwork::require_document_fresh(&d).unwrap();
        let target = d
            .add_page(d.active_job, "Target", [300., 220.], [315.5, -102.25])
            .unwrap();
        d.move_objects_to_page(
            &ids,
            target,
            MoveCoordinates::PreserveWorkspace,
            LayerTransferPolicy::PreserveRecipes,
        )
        .unwrap();
        linked_artwork::require_document_fresh(&d).unwrap();
        for object in &d.objects {
            let old = before.objects.iter().find(|o| o.id == object.id).unwrap();
            assert_eq!(object.geometry, old.geometry);
            assert_eq!(object.origin, old.origin);
            let before_world = old
                .placement
                .translate_world(before.pages[0].origin)
                .unwrap()
                .map_path(old.local_path());
            let after_world = object
                .placement
                .translate_world([315.5, -102.25])
                .unwrap()
                .map_path(object.local_path());
            assert_eq!(before_world, after_world);
        }
        let copied = d.copy_job(d.active_job, "Linked copy").unwrap();
        assert!(d.pages.iter().any(|p| p.job_id == copied));
        linked_artwork::require_document_fresh(&d).unwrap();
    }
    #[test]
    fn schema8_roundtrip_and_schema7_mislabel_protection_are_explicit() {
        let (mut d, ids, _) = fixture();
        let mut old = d.clone();
        old.version = 7;
        old.validate().unwrap();
        assert!(old.requires_save_as());
        let bytes = serde_json::to_vec(&old).unwrap();
        let loaded =
            Document::load_legacy_bytes(&bytes, std::path::PathBuf::from("legacy.spark")).unwrap();
        assert_eq!(loaded.version, 7);
        assert!(loaded.requires_save_as());
        d.move_objects_to_unplaced(&ids).unwrap();
        let bytes = serde_json::to_vec(&d).unwrap();
        let loaded =
            Document::load_legacy_bytes(&bytes, std::path::PathBuf::from("new.spark")).unwrap();
        assert_eq!(loaded, d);
        d.version = 7;
        assert!(d.validate().unwrap_err().contains("schema 8"));
        assert!(Document::load_legacy_bytes(
            &serde_json::to_vec(&d).unwrap(),
            std::path::PathBuf::from("bad.spark")
        )
        .is_err());
    }
}
