//! Laminar group membership. Geometry and poses remain owned only by leaf objects.
use super::*;
use std::collections::HashMap;
pub const MAX_GROUP_DEPTH: usize = 32;
impl Document {
    pub fn group_depth(&self, id: GroupId) -> Result<usize, String> {
        let mut cursor = Some(id);
        let mut seen = HashSet::new();
        while let Some(id) = cursor {
            if !seen.insert(id) || seen.len() > MAX_GROUP_DEPTH {
                return Err("Group hierarchy contains a cycle or exceeds 32 levels".into());
            }
            cursor = self
                .groups
                .iter()
                .find(|g| g.id == id)
                .ok_or("Group parent does not exist")?
                .parent_id;
        }
        Ok(seen.len())
    }
    pub fn group_is_ancestor(&self, ancestor: GroupId, child: GroupId) -> bool {
        let mut cursor = Some(child);
        for _ in 0..MAX_GROUP_DEPTH {
            let Some(id) = cursor else { return false };
            if id == ancestor {
                return true;
            }
            cursor = self
                .groups
                .iter()
                .find(|g| g.id == id)
                .and_then(|g| g.parent_id);
        }
        false
    }
    pub fn root_group_for(&self, object: u64) -> Option<&Group> {
        self.groups
            .iter()
            .find(|g| g.parent_id.is_none() && g.member_ids.contains(&object))
    }
    pub fn group_unit_in(&self, object: u64, parent: Option<GroupId>) -> Option<&Group> {
        self.groups
            .iter()
            .find(|g| g.parent_id == parent && g.member_ids.contains(&object))
    }
    pub fn group_parent_for_selection(&self, ids: &[u64]) -> Option<GroupId> {
        self.groups
            .iter()
            .filter(|g| {
                ids.iter().all(|id| g.member_ids.contains(id))
                    && g.member_ids.iter().any(|id| !ids.contains(id))
            })
            .max_by_key(|g| self.group_depth(g.id).unwrap_or(0))
            .map(|g| g.id)
    }
    pub fn normalize_group_order(&mut self) -> Result<(), String> {
        let depths = self
            .groups
            .iter()
            .map(|g| Ok((g.id, self.group_depth(g.id)?)))
            .collect::<Result<HashMap<_, _>, String>>()?;
        self.groups.sort_by_key(|g| depths[&g.id]);
        Ok(())
    }
    pub fn validate_group_hierarchy(&self) -> Result<(), String> {
        if self.groups.len() > 10_000
            || self
                .groups
                .iter()
                .map(|g| g.member_ids.len())
                .sum::<usize>()
                > 320_000
        {
            return Err("Group hierarchy exceeds its resource limits".into());
        }
        let mut memberships: HashMap<u64, Vec<GroupId>> = HashMap::new();
        let mut preceding = HashSet::new();
        for group in &self.groups {
            if self.version < 35 && group.parent_id.is_some() {
                return Err("Nested groups require schema35; use explicit Save As".into());
            }
            self.group_depth(group.id)?;
            if group.parent_id.is_some_and(|id| !preceding.contains(&id)) {
                return Err("Group table must keep parents before children".into());
            }
            preceding.insert(group.id);
            if let Some(parent) = group.parent_id {
                let parent = self
                    .groups
                    .iter()
                    .find(|g| g.id == parent)
                    .ok_or("Group parent is missing")?;
                if parent.location != group.location
                    || parent.source.is_some()
                    || group
                        .member_ids
                        .iter()
                        .any(|id| !parent.member_ids.contains(id))
                {
                    return Err("Nested group membership or location is inconsistent".into());
                }
            }
            for id in &group.member_ids {
                let chain = memberships.entry(*id).or_default();
                if chain.iter().any(|other| {
                    !self.group_is_ancestor(*other, group.id)
                        && !self.group_is_ancestor(group.id, *other)
                }) {
                    return Err("Artwork cannot belong to sibling or unrelated groups".into());
                }
                chain.push(group.id);
            }
        }
        Ok(())
    }
    pub fn regroup_unit_count(&self, ids: &[u64]) -> Result<usize, String> {
        self.regroup_unit_count_in(ids, self.group_parent_for_selection(ids))
    }
    pub fn regroup_unit_count_in(
        &self,
        ids: &[u64],
        parent: Option<GroupId>,
    ) -> Result<usize, String> {
        let wanted: HashSet<_> = ids.iter().copied().collect();
        let mut seen = HashSet::new();
        let mut units = 0;
        for group in self.groups.iter().filter(|g| g.parent_id == parent) {
            if group.member_ids.iter().any(|id| wanted.contains(id)) {
                if !group.member_ids.iter().all(|id| wanted.contains(id)) {
                    return Err("Select every group member before regrouping".into());
                }
                seen.extend(group.member_ids.iter().copied());
                units += 1;
            }
        }
        units += wanted.difference(&seen).count();
        Ok(units)
    }
    pub fn group_units(&self, ids: &[u64]) -> Result<Vec<Vec<u64>>, String> {
        let wanted: HashSet<_> = ids.iter().copied().collect();
        for group in &self.groups {
            let selected: Vec<_> = group
                .member_ids
                .iter()
                .filter(|id| wanted.contains(id))
                .collect();
            if !selected.is_empty()
                && selected.len() != group.member_ids.len()
                && selected.iter().any(|id| {
                    !self.groups.iter().any(|child| {
                        child.id != group.id
                            && self.group_is_ancestor(group.id, child.id)
                            && child.member_ids.contains(id)
                            && child.member_ids.iter().all(|id| wanted.contains(id))
                    })
                })
            {
                return Err("Select every group member or enter a complete subgroup first".into());
            }
        }
        let mut seen = HashSet::new();
        let mut units = Vec::new();
        for group in &self.groups {
            if group.member_ids.iter().all(|id| wanted.contains(id))
                && !group.member_ids.iter().any(|id| seen.contains(id))
            {
                seen.extend(group.member_ids.iter().copied());
                units.push(group.member_ids.clone());
            }
        }
        for id in ids {
            if seen.insert(*id) {
                units.push(vec![*id]);
            }
        }
        Ok(units)
    }
    pub fn create_group(
        &mut self,
        location: impl Into<ArtworkLocation>,
        name: &str,
        ids: &[u64],
    ) -> Result<GroupId, String> {
        self.create_subgroup(location, name, ids, None)
    }
    pub fn create_subgroup(
        &mut self,
        location: impl Into<ArtworkLocation>,
        name: &str,
        ids: &[u64],
        parent: Option<GroupId>,
    ) -> Result<GroupId, String> {
        let location = location.into();
        let wanted: HashSet<_> = ids.iter().copied().collect();
        if name.trim().is_empty()
            || ids.is_empty()
            || wanted.len() != ids.len()
            || self.location_job(location).is_none()
            || ids.iter().any(|id| {
                !self
                    .objects
                    .iter()
                    .any(|o| o.id == *id && o.location == location)
            })
        {
            return Err("A group requires a name and unique artwork in one location".into());
        }
        if let Some(parent) = parent {
            let group = self
                .groups
                .iter()
                .find(|g| g.id == parent)
                .ok_or("Group parent is missing")?;
            if group.location != location
                || group.source.is_some()
                || ids.iter().any(|id| !group.member_ids.contains(id))
                || self.group_depth(parent)? >= MAX_GROUP_DEPTH
            {
                return Err("The new group does not fit its parent".into());
            }
        }
        let children: Vec<_> = self
            .groups
            .iter()
            .filter(|g| g.parent_id == parent && g.member_ids.iter().any(|id| wanted.contains(id)))
            .map(|g| g.id)
            .collect();
        if children.iter().any(|id| {
            self.groups
                .iter()
                .find(|g| g.id == *id)
                .unwrap()
                .member_ids
                .iter()
                .any(|id| !wanted.contains(id))
        }) {
            return Err("Select complete groups before regrouping".into());
        }
        // Check the future extra level before changing any group identity.
        for child in &children {
            if self
                .groups
                .iter()
                .filter(|g| self.group_is_ancestor(*child, g.id))
                .any(|g| self.group_depth(g.id).unwrap_or(MAX_GROUP_DEPTH) >= MAX_GROUP_DEPTH)
            {
                return Err("Group hierarchy exceeds 32 levels".into());
            }
        }
        if self.groups.len() >= 10_000
            || self
                .groups
                .iter()
                .map(|g| g.member_ids.len())
                .sum::<usize>()
                + ids.len()
                > 320_000
        {
            return Err("Group hierarchy exceeds its resource limits".into());
        }
        let id = self.next_group_id;
        let next = id.checked_add(1).ok_or("Group identifier overflow")?;
        for group in &mut self.groups {
            if children.contains(&group.id) {
                group.parent_id = Some(id);
            }
        }
        self.groups.push(Group {
            id,
            parent_id: parent,
            location,
            name: name.into(),
            member_ids: ids.to_vec(),
            source: None,
        });
        self.next_group_id = next;
        self.normalize_group_order()?;
        Ok(id)
    }
    pub fn remove_group(&mut self, id: GroupId) -> Result<(), String> {
        let index = self
            .groups
            .iter()
            .position(|g| g.id == id)
            .ok_or("Group does not exist")?;
        let parent = self.groups[index].parent_id;
        self.groups.remove(index);
        for group in &mut self.groups {
            if group.parent_id == Some(id) {
                group.parent_id = parent;
            }
        }
        self.normalize_group_order()
    }
    pub fn relocate_selected_groups(
        &mut self,
        wanted: &HashSet<u64>,
        location: ArtworkLocation,
    ) -> Result<(), String> {
        let moved: HashSet<_> = self
            .groups
            .iter()
            .filter(|g| g.member_ids.iter().all(|id| wanted.contains(id)))
            .map(|g| g.id)
            .collect();
        for group in &mut self.groups {
            if moved.contains(&group.id) {
                group.location = location;
                group.parent_id = group.parent_id.filter(|id| moved.contains(id));
            } else {
                group.member_ids.retain(|id| !wanted.contains(id));
            }
        }
        self.groups.retain(|g| !g.member_ids.is_empty());
        self.normalize_group_order()
    }
    /// Clone complete subtrees after all leaf identities have been mapped.
    pub fn copy_groups(
        &mut self,
        groups: &[Group],
        object_map: &HashMap<u64, u64>,
        location: Option<ArtworkLocation>,
    ) -> Result<(), String> {
        let chosen: Vec<_> = groups
            .iter()
            .filter(|g| g.member_ids.iter().all(|id| object_map.contains_key(id)))
            .collect();
        let mut mapping = HashMap::new();
        for group in &chosen {
            let id = self.next_group_id;
            self.next_group_id = id.checked_add(1).ok_or("Group identifier overflow")?;
            mapping.insert(group.id, id);
        }
        for group in chosen {
            let mut copy = group.clone();
            copy.id = mapping[&group.id];
            copy.parent_id = group.parent_id.and_then(|id| mapping.get(&id).copied());
            copy.location = location.unwrap_or(group.location);
            copy.member_ids = group.member_ids.iter().map(|id| object_map[id]).collect();
            self.groups.push(copy);
        }
        self.normalize_group_order()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{propose, ArtworkCommand, Axis};
    fn tree() -> (Document, Vec<u64>) {
        let mut d = Document::default();
        let ids = (0..4)
            .map(|i| {
                d.add(
                    "Leaf",
                    Geometry::Rectangle,
                    [i as f64 * 20., 10.],
                    [10., 10.],
                )
            })
            .collect::<Vec<_>>();
        d.create_group(d.active_page, "Inner", &ids[..2]).unwrap();
        d.create_group(d.active_page, "Middle", &ids[..3]).unwrap();
        d.create_group(d.active_page, "Outer", &ids).unwrap();
        d.validate().unwrap();
        (d, ids)
    }
    #[test]
    fn nested_group_commands_keep_three_levels_unique_poses_and_one_level_ungroup() {
        let (d, ids) = tree();
        let before = d.clone();
        assert_eq!(
            d.groups
                .iter()
                .map(|g| d.group_depth(g.id).unwrap())
                .collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        for command in [
            ArtworkCommand::Translate { delta: [3., -7.] },
            ArtworkCommand::Rotate { degrees: 90. },
            ArtworkCommand::ScaleAbout {
                factors: [2., 0.5],
                pivot: [0., 0.],
            },
            ArtworkCommand::Mirror {
                axis: Axis::Horizontal,
            },
        ] {
            let grouped = propose(&d, &ids, command.clone()).unwrap();
            let mut flat = d.clone();
            flat.groups.clear();
            let expected = propose(&flat, &ids, command).unwrap();
            assert_eq!(grouped.document.objects, expected.document.objects);
            assert_eq!(grouped.document.groups, d.groups);
        }
        let separated = propose(&d, &ids, ArtworkCommand::Ungroup).unwrap().document;
        assert_eq!(separated.groups.len(), 2);
        assert_eq!(separated.groups[0].name, "Middle");
        assert!(separated.groups[0].parent_id.is_none());
        assert_eq!(separated.objects, d.objects);
        assert_eq!(d, before);
        let duplicate = propose(&d, &ids, ArtworkCommand::Duplicate { offset: [100., 0.] })
            .unwrap()
            .document;
        duplicate.validate().unwrap();
        assert_eq!(duplicate.groups.len(), 6);
        assert_eq!(
            duplicate
                .groups
                .iter()
                .filter(|g| g.parent_id.is_none())
                .count(),
            2
        );
    }
    #[test]
    fn nested_group_persistence_migration_rejects_cycles_sibling_overlap_and_depth() {
        let (d, _) = tree();
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("tree.spark");
        d.save(&file).unwrap();
        assert_eq!(Document::load(&file).unwrap(), d);
        let mut invalid = d.clone();
        let leaf = invalid.groups.last().unwrap().id;
        invalid.groups[0].parent_id = Some(leaf);
        assert!(invalid.validate().is_err());
        let mut invalid = d.clone();
        invalid.groups[2].parent_id = Some(invalid.groups[0].id);
        assert!(invalid.validate().is_err());
        let mut legacy = Document::default();
        let id = legacy.add("Old", Geometry::Rectangle, [0., 0.], [1., 1.]);
        legacy
            .create_group(legacy.active_page, "Flat", &[id])
            .unwrap();
        legacy.version = 34;
        let encoded = serde_json::to_value(&legacy).unwrap();
        assert!(encoded["groups"][0].get("parent_id").is_none());
        let loaded: Document = serde_json::from_value(encoded).unwrap();
        loaded.validate().unwrap();
        assert_eq!(
            loaded.upgraded_copy().unwrap().version,
            crate::document::CURRENT_VERSION
        );
        let mut deep = Document::default();
        let id = deep.add("Single", Geometry::Rectangle, [0., 0.], [1., 1.]);
        for _ in 0..32 {
            deep.create_group(deep.active_page, "Level", &[id]).unwrap();
        }
        let before = deep.clone();
        assert!(deep
            .create_group(deep.active_page, "Too deep", &[id])
            .is_err());
        assert_eq!(deep, before);
    }
    #[test]
    fn nested_group_clipboard_and_page_copy_remap_parent_and_leaf_identities() {
        let (mut d, ids) = tree();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let snapshot = crate::artwork_clipboard::capture(&d, &ids, &cancel).unwrap();
        assert_eq!(snapshot.ids().len(), 4);
        let before = d.clone();
        let job = d.active_job;
        let page = d.active_page;
        let copied = d
            .copy_page(
                page,
                job,
                "Copy",
                crate::job_layers::LayerTransferPolicy::PreserveRecipes,
            )
            .unwrap();
        d.validate().unwrap();
        assert_eq!(
            d.groups
                .iter()
                .filter(|g| g.location.is_page(copied))
                .count(),
            3
        );
        let inner = before.groups.iter().find(|g| g.name == "Inner").unwrap();
        let snapshot =
            crate::artwork_clipboard::capture(&before, &inner.member_ids, &cancel).unwrap();
        assert_eq!(
            snapshot.ids().len(),
            2,
            "copying selected subgroup must not pull its ancestors"
        );
        let moved = propose(
            &before,
            &inner.member_ids,
            ArtworkCommand::Duplicate { offset: [20., 0.] },
        )
        .unwrap()
        .document;
        moved.validate().unwrap();
        assert_eq!(
            moved
                .groups
                .iter()
                .filter(|g| g.parent_id.is_none())
                .count(),
            2
        );
    }
}
