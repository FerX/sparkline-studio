//! Laminar group membership. Geometry and poses remain owned only by leaf objects.
use super::*;
use std::collections::HashMap;
pub const MAX_GROUP_DEPTH: usize = 32;
// A proposed reparenting can put a child before its parent. Bound even
// malformed cycles and validate the proposed links before publishing them.
fn indexed_depths(
    parents: &HashMap<GroupId, Option<GroupId>>,
) -> Result<HashMap<GroupId, usize>, String> {
    let mut depths = HashMap::with_capacity(parents.len());
    for &id in parents.keys() {
        let mut depth = 0;
        let mut cursor = Some(id);
        while let Some(parent) = cursor {
            depth += 1;
            if depth > MAX_GROUP_DEPTH {
                return Err("Group hierarchy contains a cycle or exceeds 32 levels".into());
            }
            cursor = *parents.get(&parent).ok_or("Group parent does not exist")?;
        }
        depths.insert(id, depth);
    }
    Ok(depths)
}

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
        if self.groups.is_empty() {
            return None;
        }
        let wanted: HashSet<_> = ids.iter().copied().collect();
        self.groups
            .iter()
            .filter(|g| {
                // A parent is a strict superset. Valid groups contain unique members.
                g.member_ids.len() > wanted.len()
                    && g.member_ids.iter().filter(|id| wanted.contains(id)).count() == wanted.len()
            })
            .max_by_key(|g| self.group_depth(g.id).unwrap_or(0))
            .map(|g| g.id)
    }
    pub fn normalize_group_order(&mut self) -> Result<(), String> {
        let parents = self.groups.iter().map(|g| (g.id, g.parent_id)).collect();
        let depths = indexed_depths(&parents)?;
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
        // A valid table lists parents first. For each leaf its previously
        // visited owner must therefore be the immediate parent, or none
        // for a root. This detects overlapping siblings in one pass.
        let mut previous = HashMap::new();
        let mut preceding: HashMap<GroupId, (&Group, usize)> = HashMap::new();
        for group in &self.groups {
            if self.version < 35 && group.parent_id.is_some() {
                return Err("Nested groups require schema35; use explicit Save As".into());
            }
            let depth = if let Some(id) = group.parent_id {
                let (parent, depth) = preceding
                    .get(&id)
                    .ok_or("Group table must keep parents before children")?;
                if parent.location != group.location || parent.source.is_some() {
                    return Err("Nested group membership or location is inconsistent".into());
                }
                depth + 1
            } else {
                1
            };
            if depth > MAX_GROUP_DEPTH {
                return Err("Group hierarchy contains a cycle or exceeds 32 levels".into());
            }
            if preceding.insert(group.id, (group, depth)).is_some() {
                return Err("Invalid group identity, name or artwork location".into());
            }
            for &id in &group.member_ids {
                let last = previous.insert(id, group.id);
                if last != group.parent_id {
                    if last.is_none() {
                        return Err("Nested group membership or location is inconsistent".into());
                    }
                    return Err("Artwork cannot belong to sibling or unrelated groups".into());
                }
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
        let mut partial = HashSet::new();
        let mut seen = HashSet::new();
        let mut units = Vec::new();
        for group in &self.groups {
            if group.member_ids.iter().all(|id| wanted.contains(id)) {
                if !group.member_ids.iter().any(|id| seen.contains(id)) {
                    seen.extend(group.member_ids.iter().copied());
                    units.push(group.member_ids.clone());
                }
            } else {
                partial.extend(
                    group
                        .member_ids
                        .iter()
                        .copied()
                        .filter(|id| wanted.contains(id)),
                );
            }
        }
        // In a valid hierarchy, a complete group covering a selected leaf of
        // a partial group can only be its descendant. Check that invariant
        // once, rather than searching all descendants per partial group.
        if !partial.is_empty() {
            if !partial.is_subset(&seen) {
                return Err("Select every group member or enter a complete subgroup first".into());
            }
            self.validate_group_hierarchy()?;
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
        let mut missing = wanted.clone();
        for object in self.objects.iter().filter(|o| o.location == location) {
            missing.remove(&object.id);
            if missing.is_empty() {
                break;
            }
        }
        if name.trim().is_empty()
            || ids.is_empty()
            || wanted.len() != ids.len()
            || self.location_job(location).is_none()
            || !missing.is_empty()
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
                || group
                    .member_ids
                    .iter()
                    .filter(|id| wanted.contains(id))
                    .count()
                    != wanted.len()
                || self.group_depth(parent)? >= MAX_GROUP_DEPTH
            {
                return Err("The new group does not fit its parent".into());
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
        let mut parents = HashMap::with_capacity(self.groups.len() + 1);
        for group in &self.groups {
            let next_parent = if group.parent_id == parent
                && group.member_ids.iter().any(|id| wanted.contains(id))
            {
                if group.member_ids.iter().any(|id| !wanted.contains(id)) {
                    return Err("Select complete groups before regrouping".into());
                }
                Some(id)
            } else {
                group.parent_id
            };
            if parents.insert(group.id, next_parent).is_some() {
                return Err("Invalid group identity, name or artwork location".into());
            }
        }
        if parents.insert(id, parent).is_some() {
            return Err("Invalid group identity, name or artwork location".into());
        }
        let depths = indexed_depths(&parents)?;
        for group in &mut self.groups {
            group.parent_id = parents[&group.id];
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
        self.groups.sort_by_key(|g| depths[&g.id]);
        Ok(id)
    }
    /// Remove one level of complete, disjoint units from a validated proposal.
    pub(crate) fn ungroup_units(
        &mut self,
        wanted: &HashSet<u64>,
        scope: Option<GroupId>,
    ) -> Result<(), String> {
        let mut full = HashSet::new();
        let mut removed = HashMap::new();
        for group in &self.groups {
            if (scope.is_none() || group.parent_id == scope)
                && group.member_ids.iter().all(|id| wanted.contains(id))
            {
                full.insert(group.id);
                // Membership is nested. A selected ancestor implies a full
                // immediate parent in the same scope.
                if !group.parent_id.is_some_and(|id| full.contains(&id)) {
                    removed.insert(group.id, (group.parent_id, removed.len()));
                }
            }
        }
        if removed.is_empty() {
            return Err("Select grouped artwork first".into());
        }
        if removed.len() == 1 {
            return self.remove_group(*removed.keys().next().unwrap());
        }
        // Equivalent to the stable depth sort after each removal. Children
        // promoted later follow existing peers at their new depth.
        let mut rank = HashMap::new();
        self.groups.retain_mut(|group| {
            if removed.contains_key(&group.id) {
                return false;
            }
            if let Some(parent) = group.parent_id {
                if let Some(&(grandparent, ordinal)) = removed.get(&parent) {
                    group.parent_id = grandparent;
                    rank.insert(group.id, ordinal);
                } else if let Some(&ordinal) = rank.get(&parent) {
                    rank.insert(group.id, ordinal);
                }
            }
            true
        });
        if !rank.is_empty() {
            self.groups
                .sort_by_key(|g| rank.get(&g.id).copied().unwrap_or_default());
        }
        self.normalize_group_order()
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
    fn ungroup_multiple_branches_preserves_promoted_order_and_selection() {
        let mut d = Document::default();
        let ids: Vec<_> = (0..12)
            .map(|i| d.add("Leaf", Geometry::Rectangle, [i as f64, 3.], [1., 1.]))
            .collect();
        let page = d.active_page;
        let outer = d.create_group(page, "Outer", &ids).unwrap();
        let mut affected = Vec::new();
        for list in ids.chunks_exact(4) {
            affected.push(
                d.create_subgroup(page, "Branch", list, Some(outer))
                    .unwrap(),
            );
        }
        // Insert children in an order different from their parents.
        for i in [2, 0, 1] {
            d.create_subgroup(page, "Inner", &ids[4 * i..4 * i + 2], Some(affected[i]))
                .unwrap();
        }
        d.validate().unwrap();
        for branches in [&[0, 2][..], &[0, 1, 2], &[1, 2]] {
            let mut selected = Vec::new();
            let mut expected = d.clone();
            for &i in branches {
                selected.extend_from_slice(&ids[i * 4..(i + 1) * 4]);
                expected.remove_group(affected[i]).unwrap();
            }
            selected.reverse();
            let p = propose(&d, &selected, ArtworkCommand::UngroupIn { parent: outer }).unwrap();
            assert_eq!(p.selection, selected);
            assert_eq!(p.document, expected);
            let translated =
                propose(&d, &selected, ArtworkCommand::Translate { delta: [1., 2.] }).unwrap();
            assert_eq!(translated.selection, selected);
            assert_eq!(translated.document.groups, d.groups);
        }
        let mut bad = d.clone();
        let last = bad.groups.last_mut().unwrap();
        last.member_ids = vec![ids[0]];
        assert!(bad.validate_group_hierarchy().is_err());
        let before = d.clone();
        assert!(d
            .create_subgroup(page, "Partial", &ids[1..7], Some(outer))
            .is_err());
        assert_eq!(before, d);
    }
    #[test]
    fn deepest_parent_rejects_an_extra_level_without_mutating_the_document() {
        let mut d = Document::default();
        let id = d.add("Leaf", Geometry::Rectangle, [0., 0.], [1., 1.]);
        let mut parent = None;
        for _ in 0..MAX_GROUP_DEPTH {
            parent = Some(
                d.create_subgroup(d.active_page, "G", &[id], parent)
                    .unwrap(),
            );
        }
        d.validate().unwrap();
        let original = d.clone();
        assert!(d
            .create_subgroup(d.active_page, "Overflow", &[id], parent)
            .is_err());
        assert_eq!(d.next_group_id, original.next_group_id);
        assert_eq!(d, original);
    }

    #[test]
    fn quality884_multiple_partial_branches_require_every_selected_leaf_to_be_covered() {
        let mut d = Document::default();
        let mut selection = Vec::new();
        let mut expected = Vec::new();
        for n in 0..64 {
            let ids: Vec<_> = (0..3)
                .map(|i| d.add("Leaf", Geometry::Rectangle, [i as f64, n as f64], [1., 1.]))
                .collect();
            let root = d.create_group(d.active_page, "Root", &ids).unwrap();
            d.create_subgroup(d.active_page, "Child", &ids[..2], Some(root))
                .unwrap();
            selection.extend([ids[1], ids[0]]);
            expected.push(ids[..2].to_vec());
        }
        d.validate().unwrap();
        assert_eq!(d.group_units(&selection).unwrap(), expected);
        selection.pop();
        assert!(d.group_units(&selection).is_err());
    }

    #[test]
    fn units_876_only_complete_descendants_cover_a_partial_parent() {
        let mut d = Document::default();
        let ids: Vec<_> = (0..5)
            .map(|x| d.add("Leaf", Geometry::Rectangle, [x as f64, 0.], [1., 1.]))
            .collect();
        d.create_group(d.active_page, "Left", &ids[..2]).unwrap();
        d.create_group(d.active_page, "Right", &ids[2..4]).unwrap();
        d.create_group(d.active_page, "Parent", &ids).unwrap();
        d.validate().unwrap();
        for mask in 0..32_u32 {
            let selected: Vec<_> = ids
                .iter()
                .enumerate()
                .filter(|(i, _)| mask & (1 << i) != 0)
                .map(|(_, id)| *id)
                .rev()
                .collect();
            let count = crate::commands::arrangement_unit_count(&d, &selected);
            match mask {
                0 => assert_eq!(count, Ok(0)),
                3 | 12 | 31 => assert_eq!(count, Ok(1)),
                15 => assert_eq!(count, Ok(2)),
                _ => assert!(count.is_err(), "mask {mask}"),
            }
        }
        let mut empty = d.clone();
        empty.groups.clear();
        assert_eq!(
            crate::commands::arrangement_unit_count(&empty, &[ids[1], ids[0], ids[1]]),
            Ok(2)
        );
    }

    #[test]
    fn validation_876_rejects_missing_duplicate_and_foreign_members() {
        let (d, ids) = tree();
        d.validate().unwrap();
        let mut duplicate = d.clone();
        duplicate.objects[1].id = ids[0];
        assert!(duplicate.validate().is_err());
        let mut foreign = d.clone();
        let second = foreign
            .add_page(d.active_job, "Other", [90., 90.], [450., 0.])
            .unwrap();
        foreign.objects[0].location = ArtworkLocation::Page(second);
        assert!(foreign.validate().is_err());
        for invalid in [u64::MAX, ids[0]] {
            let mut broken = d.clone();
            broken.groups[0].member_ids.push(invalid);
            assert!(broken.validate().is_err());
        }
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
