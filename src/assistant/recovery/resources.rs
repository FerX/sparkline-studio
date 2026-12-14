//! Checkpoint descriptors and explicit rebinding of already admitted immutable inputs.
use crate::assistant::{dataset_attachment::DatasetAttachment, image_attachment::ImageAttachment};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Dataset,
    Image,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub sha256: String,
}
impl Binding {
    fn key(&self) -> (Kind, &str, &str) {
        (self.kind, &self.name, &self.sha256)
    }
}

pub struct Rebound {
    pub datasets: Arc<Vec<DatasetAttachment>>,
    pub images: Arc<Vec<ImageAttachment>>,
}

pub fn capture(datasets: &[DatasetAttachment], images: &[ImageAttachment]) -> Vec<Binding> {
    datasets
        .iter()
        .map(|a| Binding {
            id: a.id().into(),
            kind: Kind::Dataset,
            name: a.display_name().into(),
            sha256: a.recovery_digest().into(),
        })
        .chain(images.iter().map(|a| Binding {
            id: a.id().into(),
            kind: Kind::Image,
            name: a.display_name().into(),
            sha256: a.file_digest(),
        }))
        .collect()
}

pub fn validate(bindings: &[Binding], ids: &[String]) -> Result<(), String> {
    // Legacy checkpoints do not contain content identity. Rebinding does not infer it.
    if bindings.is_empty() {
        return Ok(());
    }
    if bindings.iter().map(|b| &b.id).ne(ids.iter()) {
        return Err("Recovery resource descriptors do not match their identities".into());
    }
    let mut unique = BTreeSet::new();
    for b in bindings {
        let prefix = match b.kind {
            Kind::Dataset => "dataset-",
            Kind::Image => "image-",
        };
        if !unique.insert(&b.id)
            || !b
                .id
                .strip_prefix(prefix)
                .is_some_and(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            || b.name.is_empty()
            || b.name.contains(['/', '\\'])
            || b.name.chars().any(char::is_control)
            || b.sha256.len() != 64
            || !b.sha256.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return Err("Invalid recovery resource identity".into());
        }
    }
    Ok(())
}

fn slots(bindings: &[Binding]) -> BTreeMap<(Kind, &str, &str), VecDeque<usize>> {
    let mut slots = BTreeMap::new();
    for (i, b) in bindings.iter().enumerate() {
        slots
            .entry(b.key())
            .or_insert_with(VecDeque::new)
            .push_back(i);
    }
    slots
}

/// One status per original resource, including duplicate multiplicity. No hashing or IO.
pub fn matched(expected: &[Binding], current: &[Binding]) -> Vec<bool> {
    let mut slots = slots(current);
    expected
        .iter()
        .map(|b| {
            slots
                .get_mut(&b.key())
                .and_then(VecDeque::pop_front)
                .is_some()
        })
        .collect()
}

pub fn rebind(
    expected: &[Binding],
    ids: &[String],
    datasets: Arc<Vec<DatasetAttachment>>,
    images: Arc<Vec<ImageAttachment>>,
    cancel: &AtomicBool,
) -> Result<Rebound, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Recovery verification cancelled".into());
    }
    validate(expected, ids)?;
    let current = capture(&datasets, &images);
    if expected.is_empty() {
        if current.iter().map(|b| &b.id).ne(ids.iter()) {
            return Err(
                "Legacy recovery has no attachment content identity; send a new request".into(),
            );
        }
        return Ok(Rebound { datasets, images });
    }
    if expected.len() != current.len() {
        return Err("Reattach exactly the resources listed for this interrupted task".into());
    }
    let mut slots = slots(&current);
    let mut rebound = Rebound {
        datasets: Arc::new(Vec::new()),
        images: Arc::new(Vec::new()),
    };
    for b in expected {
        if cancel.load(Ordering::Acquire) {
            return Err("Recovery verification cancelled".into());
        }
        let i = slots.get_mut(&b.key()).and_then(VecDeque::pop_front)
            .ok_or("An attachment differs from the interrupted task; check its name, content and import options")?;
        match b.kind {
            Kind::Dataset => Arc::make_mut(&mut rebound.datasets)
                .push(datasets[i].with_recovery_id(&b.id, cancel)?),
            Kind::Image => Arc::make_mut(&mut rebound.images)
                .push(images[i - datasets.len()].with_recovery_id(&b.id)),
        }
    }
    if capture(&rebound.datasets, &rebound.images) != expected {
        return Err("Recovery resource ordering is invalid".into());
    }
    Ok(rebound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assistant::dataset_attachment::{capture as read_dataset, DatasetEncoding};
    fn data(name: &str, bytes: &[u8]) -> DatasetAttachment {
        DatasetAttachment::admit(
            name,
            bytes,
            DatasetEncoding::Utf8,
            ',',
            &AtomicBool::new(false),
        )
        .unwrap()
    }
    fn ids(bindings: &[Binding]) -> Vec<String> {
        bindings.iter().map(|b| b.id.clone()).collect()
    }
    #[test]
    fn exact_readmitted_data_and_images_restore_original_ids_without_payload_persistence() {
        let old = vec![data("a.csv", b"Code\n0007"), data("b.csv", b"Code\n0008")];
        let image = crate::assistant::image_attachment::fixture();
        let expected = capture(&old, std::slice::from_ref(&image));
        let fresh_image = ImageAttachment::admit(
            image.display_name(),
            image.bytes().to_vec(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_ne!(image.id(), fresh_image.id());
        let inputs = Arc::new(vec![
            data("b.csv", b"Code\n0008"),
            data("a.csv", b"Code\n0007"),
        ]);
        let result = rebind(
            &expected,
            &ids(&expected),
            inputs.clone(),
            Arc::new(vec![fresh_image]),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(capture(&result.datasets, &result.images), expected);
        assert_eq!(result.datasets[0].dataset(), old[0].dataset());
        assert_eq!(result.datasets[1].dataset(), old[1].dataset());
        assert_ne!(inputs[0].id(), result.datasets[1].id());
        assert_eq!(result.images[0].bytes(), image.bytes());
        let rows = read_dataset(
            &result.datasets,
            &format!("{}:rows", old[0].id()),
            0,
            10,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(rows.to_string().contains("0007"));
        // IDs may coincidentally contain cell text; privacy is a structural property.
        let mut metadata = expected.clone();
        metadata[0].id = "attachment-0007".into();
        let encoded = serde_json::to_value(&metadata).unwrap();
        for binding in encoded.as_array().unwrap() {
            let keys: BTreeSet<_> = binding
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(
                keys,
                BTreeSet::from(["id", "kind", "name", "sha256"]),
                "Recovery persists descriptors only, never attachment payloads or paths"
            );
            let hash = binding["sha256"].as_str().unwrap();
            assert_eq!(hash.len(), 64);
            assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
        }
    }
    #[test]
    fn changed_content_interpretation_missing_extra_and_cancel_are_rejected() {
        let expected = capture(&[data("a.csv", b"Code\n0007")], &[]);
        let ids = ids(&expected);
        for input in [
            vec![],
            vec![data("a.csv", b"Code\n0008")],
            vec![data("renamed.csv", b"Code\n0007")],
            vec![data("a.csv", b"Code\n0007"), data("extra.csv", b"Code\n1")],
            vec![DatasetAttachment::admit(
                "a.csv",
                b"Code\n0007",
                DatasetEncoding::Latin1,
                ',',
                &AtomicBool::new(false),
            )
            .unwrap()],
        ] {
            assert!(rebind(
                &expected,
                &ids,
                Arc::new(input),
                Default::default(),
                &AtomicBool::new(false)
            )
            .is_err());
        }
        assert!(rebind(
            &expected,
            &ids,
            Arc::new(vec![data("a.csv", b"Code\n0007")]),
            Default::default(),
            &AtomicBool::new(true)
        )
        .is_err());
        let mut changed = expected.clone();
        changed[0].id = "image-wrong".into();
        assert!(validate(&changed, &ids).is_err());
        changed = expected.clone();
        changed[0].sha256 = "not-a-digest".into();
        assert!(validate(&changed, &ids).is_err());
    }
    #[test]
    fn duplicate_resources_match_one_to_one_and_legacy_never_guesses_content() {
        let old = vec![data("a.csv", b"Code\n0007"), data("a.csv", b"Code\n0007")];
        let expected = capture(&old, &[]);
        let ids = ids(&expected);
        let fresh = Arc::new(vec![
            data("a.csv", b"Code\n0007"),
            data("a.csv", b"Code\n0007"),
        ]);
        assert_eq!(
            matched(&expected, &capture(&fresh[..1], &[])),
            vec![true, false]
        );
        assert!(rebind(
            &expected,
            &ids,
            fresh.clone(),
            Default::default(),
            &AtomicBool::new(false)
        )
        .is_ok());
        assert!(rebind(
            &[],
            &ids,
            fresh,
            Default::default(),
            &AtomicBool::new(false)
        )
        .is_err());
        assert!(rebind(
            &[],
            &ids,
            Arc::new(old),
            Default::default(),
            &AtomicBool::new(false)
        )
        .is_ok());
        let mut invalid = expected.clone();
        invalid[1].id = invalid[0].id.clone();
        assert!(validate(
            &invalid,
            &invalid.iter().map(|b| b.id.clone()).collect::<Vec<_>>()
        )
        .is_err());
    }
}
