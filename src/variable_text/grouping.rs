//! Batch preflight for ordinary rigid groups on freshly published logical copies.
use super::{update::group_fingerprint, GeneratedObjectOwnership};
use crate::document::{Document, Group};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::atomic::{AtomicBool, Ordering},
};

/// Call only in the publication transaction or on a private proposal. Existing parts are excluded
/// by `fresh_ids`; all validation and hashing precedes the first mutation.
pub(crate) fn attach_new_items(
    document: &mut Document,
    ownership: &mut [GeneratedObjectOwnership],
    fresh_ids: &HashSet<u64>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let check_cancel = || {
        if cancel.load(Ordering::Acquire) {
            Err("Variable copy grouping cancelled".to_string())
        } else {
            Ok(())
        }
    };
    check_cancel()?;
    let objects: HashMap<_, _> = document
        .objects
        .iter()
        .map(|o| (o.id, o.location))
        .collect();
    let pages: HashSet<_> = document.pages.iter().map(|p| p.id).collect();
    let mut existing = HashMap::new();
    for group in &document.groups {
        check_cancel()?;
        for id in &group.member_ids {
            if let Some(previous) = existing.get(id) {
                let previous: &&Group = previous;
                if document.group_is_ancestor(previous.id, group.id) {
                    existing.insert(*id, group);
                } else if !document.group_is_ancestor(group.id, previous.id) {
                    return Err("Artwork belongs to unrelated groups".into());
                }
            } else {
                existing.insert(*id, group);
            }
        }
    }
    let mut items = BTreeMap::<&str, Vec<usize>>::new();
    let mut seen = HashSet::new();
    for (index, part) in ownership.iter().enumerate() {
        check_cancel()?;
        if !seen.insert(part.object_id) {
            return Err("Variable copy ownership contains duplicate artwork".into());
        }
        items.entry(&part.item_key).or_default().push(index);
    }
    let mut next_id = document.next_group_id;
    let mut additions = Vec::new();
    let mut baselines = Vec::new();
    for (_key, indices) in items {
        check_cancel()?;
        if !indices
            .iter()
            .any(|i| fresh_ids.contains(&ownership[*i].object_id))
        {
            continue;
        }
        if !indices
            .iter()
            .all(|i| fresh_ids.contains(&ownership[*i].object_id))
        {
            return Err("A fresh variable copy must contain all its parts".into());
        }
        let first = &ownership[indices[0]];
        if !pages.contains(&first.page_id)
            || indices.iter().any(|i| {
                let part = &ownership[*i];
                part.page_id != first.page_id
                    || objects.get(&part.object_id) != Some(&first.page_id.into())
            })
        {
            return Err("Variable copy parts must exist together on one Page".into());
        }
        let mut ids: Vec<_> = indices.iter().map(|i| ownership[*i].object_id).collect();
        ids.sort_unstable();
        let grouped = indices
            .iter()
            .filter_map(|i| existing.get(&ownership[*i].object_id))
            .next();
        let group = if let Some(group) = grouped {
            let mut members = group.member_ids.clone();
            members.sort_unstable();
            if members != ids || !group.location.is_page(first.page_id) {
                return Err("A generated group contains foreign or missing artwork".into());
            }
            (**group).clone()
        } else if ids.len() > 1 {
            let id = next_id;
            next_id = next_id.checked_add(1).ok_or("Group identifier overflow")?;
            let group = Group {
                parent_id: None,
                id,
                location: first.page_id.into(),
                name: format!("Copy {id}"),
                member_ids: ids,
                source: None,
            };
            additions.push(group.clone());
            group
        } else {
            continue;
        };
        let fingerprint = group_fingerprint(&group).map_err(|e| e.to_string())?;
        baselines.push((indices, (group.id, fingerprint)));
    }
    check_cancel()?;
    document.groups.extend(additions);
    document.next_group_id = next_id;
    for (indices, signature) in baselines {
        for index in indices {
            if let Some(baseline) = &mut ownership[index].baseline {
                baseline.groups = vec![signature];
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::Geometry,
        variable_text::{object_fingerprint, update::OutputBaseline},
    };
    fn fixture() -> (Document, Vec<GeneratedObjectOwnership>, HashSet<u64>) {
        let mut doc = Document::default();
        for n in 0..5 {
            doc.add("part", Geometry::Rectangle, [n as f64 * 10., 0.], [5., 5.]);
        }
        let parts = doc
            .objects
            .iter()
            .enumerate()
            .map(|(n, o)| GeneratedObjectOwnership {
                item_key: format!("row:{}", n / 2),
                page_id: doc.active_page,
                object_id: o.id,
                source_object_id: o.id,
                object_fingerprint: object_fingerprint(o).unwrap(),
                baseline: Some(OutputBaseline::capture(&doc, o).unwrap()),
            })
            .collect();
        let fresh = doc.objects.iter().map(|o| o.id).collect();
        (doc, parts, fresh)
    }
    #[test]
    fn multipart_copies_are_independent_rigid_groups_with_exact_baselines() {
        let (mut doc, mut parts, fresh) = fixture();
        let objects = doc.objects.clone();
        attach_new_items(&mut doc, &mut parts, &fresh, &AtomicBool::new(false)).unwrap();
        assert_eq!(doc.objects, objects);
        assert_eq!(doc.groups.len(), 2);
        assert_eq!(doc.groups[0].member_ids, vec![1, 2]);
        assert_eq!(doc.groups[1].member_ids, vec![3, 4]);
        assert!(parts[4].baseline.as_ref().unwrap().groups.is_empty());
        for part in &parts {
            let object = doc.objects.iter().find(|o| o.id == part.object_id).unwrap();
            assert_eq!(
                part.baseline.as_ref().unwrap(),
                &OutputBaseline::capture(&doc, object).unwrap()
            );
        }
        let roundtrip: Document =
            serde_json::from_slice(&serde_json::to_vec(&doc).unwrap()).unwrap();
        assert_eq!(roundtrip, doc);
    }
    #[test]
    fn cancellation_overflow_foreign_group_and_partial_copy_are_atomic() {
        for mode in 0..4 {
            let (mut doc, mut parts, mut fresh) = fixture();
            if mode == 1 {
                doc.next_group_id = u64::MAX;
            }
            if mode == 2 {
                doc.create_group(doc.active_page, "foreign", &[1, 3])
                    .unwrap();
            }
            if mode == 3 {
                fresh.remove(&2);
            }
            let before = doc.clone();
            let ledger = parts.clone();
            assert!(
                attach_new_items(&mut doc, &mut parts, &fresh, &AtomicBool::new(mode == 0))
                    .is_err()
            );
            assert_eq!(doc, before);
            assert_eq!(parts, ledger);
        }
    }
    #[test]
    fn existing_safe_group_and_unchanged_legacy_output_keep_identity() {
        let (mut doc, mut parts, mut fresh) = fixture();
        doc.create_group(doc.active_page, "My renamed copy", &[1, 2])
            .unwrap();
        fresh.remove(&3);
        fresh.remove(&4);
        let original = doc.groups.clone();
        let counter = doc.next_group_id;
        attach_new_items(&mut doc, &mut parts, &fresh, &AtomicBool::new(false)).unwrap();
        assert_eq!(doc.groups, original);
        assert_eq!(doc.next_group_id, counter);
        assert!(parts[2].baseline.as_ref().unwrap().groups.is_empty());
    }
    #[test]
    fn split_page_copy_is_rejected_before_allocating_any_group() {
        let (mut doc, mut parts, fresh) = fixture();
        let page = doc
            .add_page(doc.active_job, "Other", [400., 400.], [420., 0.])
            .unwrap();
        doc.objects[3].location = page.into();
        parts[3].page_id = page;
        let before = doc.clone();
        let ledger = parts.clone();
        assert!(attach_new_items(&mut doc, &mut parts, &fresh, &AtomicBool::new(false)).is_err());
        assert_eq!(doc, before);
        assert_eq!(parts, ledger);
    }
}
