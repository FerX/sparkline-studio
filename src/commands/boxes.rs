//! Immutable native box preparation for background application workers.
use crate::{
    box_host::{BoxDocumentProposal, BoxPublicationOptions},
    document::Document,
};
use sparkline_box_design::{BoxDefinition, BoxHostAdapter, CancellationToken, GenerateRequest};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::Duration;

/// Exact native editor defaults, shared with lazy parameter discovery.
pub fn default_definition() -> BoxDefinition {
    BoxDefinition {
        width: 180.0,
        depth: 120.0,
        height: 60.0,
        front_height: None,
        floor_rise: None,
        thickness: 3.0,
        compartments: true,
        columns: 3,
        rows: 2,
        divider_height: 45.0,
        removed: Vec::new(),
        wall_layout: None,
        wall_links: None,
        finger_width: Some(6.0),
        finger_space: Some(6.0),
        joint_clearance: 0.0,
        lid_style: sparkline_box_design::LidStyle::Flat,
        lid_handle: sparkline_box_design::LidHandle::None,
        lid_clearance: 0.1,
        lid_play: 0.3,
        lid_height: 12.0,
        brim_height: 3.0,
        handle_height: 24.0,
        fitted_handles: true,
        handle_width: 0.0,
        handle_axis: sparkline_box_design::HandleAxis::Horizontal,
        handle_clearance: 0.0,
        fang_size: 0.0,
        inset_openings: Vec::new(),
        inset_slot_placement: Default::default(),
        inset_hole_diameter: 20.0,
        inset_slot_length: 30.0,
        inset_slot_width: 10.0,
        inset_slot_inset: 15.0,
        assembly_references: false,
        reference_height: 3.0,
        reference_margin: 2.0,
        split: None,
    }
}

/// Reject omitted native fields instead of silently resetting them to serde defaults.
pub fn parse_definition_json(input: &str) -> Result<BoxDefinition, String> {
    let definition: BoxDefinition = serde_json::from_str(input)
        .map_err(|error| format!("Invalid native box definition: {error}"))?;
    let provided: serde_json::Value =
        serde_json::from_str(input).map_err(|error| error.to_string())?;
    let canonical = serde_json::to_value(&definition).map_err(|error| error.to_string())?;
    fn complete(canonical: &serde_json::Value, provided: &serde_json::Value) -> bool {
        match (canonical, provided) {
            (serde_json::Value::Object(expected), serde_json::Value::Object(actual)) => {
                expected.iter().all(|(key, value)| {
                    actual
                        .get(key)
                        .is_some_and(|actual| complete(value, actual))
                })
            }
            (serde_json::Value::Array(expected), serde_json::Value::Array(actual)) => {
                expected.len() == actual.len()
                    && expected.iter().zip(actual).all(|(a, b)| complete(a, b))
            }
            _ => true,
        }
    }
    if !complete(&canonical, &provided) {
        return Err("Box definition must contain every native field, including nested settings; read the complete source/defaults first".into());
    }
    Ok(definition)
}

/// No defaults are inferred at this boundary; callers own explicit publication intent.
pub struct Request<'a> {
    pub document_id: &'a str,
    pub document_revision: u64,
    pub generation: u64,
    pub definition: &'a BoxDefinition,
    pub family_id: Option<&'a str>,
    pub family_version: Option<&'a str>,
    pub group_panels: bool,
    pub create_reference_sheet: bool,
    pub refresh_copies: bool,
}

/// Fingerprint native parameters, ownership and current member snapshots without blobs.
pub fn family_version(
    document: &Document,
    id: &str,
    cancel: &AtomicBool,
) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let family = document
        .box_families
        .iter()
        .find(|family| family.id == id)
        .ok_or("The box family no longer exists")?;
    let copies = document
        .box_copies
        .iter()
        .filter(|copy| copy.family_id == id)
        .collect::<Vec<_>>();
    let hash =
        crate::variable_text::bounded_fingerprint(&(family, &copies), 64 * 1024 * 1024, cancel)
            .map_err(|error| error.to_string())?;
    let mut digest = Sha256::new();
    digest.update(b"sparkline-box-family-v1");
    digest.update(hash);
    let objects = document
        .objects
        .iter()
        .map(|object| (object.id, object))
        .collect::<std::collections::HashMap<_, _>>();
    for member in family
        .members
        .iter()
        .chain(copies.iter().map(|copy| &copy.member))
    {
        if cancel.load(Ordering::Acquire) {
            return Err("Box fingerprint cancelled".into());
        }
        digest.update(member.object_id.to_le_bytes());
        if let Some(object) = objects.get(&member.object_id) {
            digest.update([1]);
            digest.update(
                crate::variable_text::object_fingerprint_cancel(object, cancel)
                    .map_err(|error| error.to_string())?,
            );
        } else {
            digest.update([0]);
        }
    }
    Ok(format!("{:x}", digest.finalize()))
}

fn with_cancellation<T>(
    cancel: &AtomicBool,
    operation: impl FnOnce(&CancellationToken) -> Result<T, String>,
) -> Result<T, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Box preparation cancelled".into());
    }
    std::thread::scope(|scope| {
        let token = CancellationToken::new();
        let watcher_token = token.clone();
        let (stop, receiver) = mpsc::channel::<()>();
        let watcher = std::thread::Builder::new()
            .name("box-cancellation".into())
            .spawn_scoped(scope, move || loop {
                if cancel.load(Ordering::Acquire) {
                    watcher_token.cancel();
                    break;
                }
                match receiver.recv_timeout(Duration::from_millis(5)) {
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    _ => break,
                }
            })
            .map_err(|error| format!("Could not start box cancellation bridge: {error}"))?;
        let result = operation(&token);
        drop(stop);
        watcher
            .join()
            .map_err(|_| "Box cancellation bridge failed")?;
        if cancel.load(Ordering::Acquire) {
            return Err("Box preparation cancelled".into());
        }
        result
    })
}

/// Runs the same generation/normalization/publication path as the native editor.
/// This can be expensive: invoke on a worker, then apply the proposal once.
pub fn prepare(
    document: &Document,
    request: Request<'_>,
    cancel: &AtomicBool,
) -> Result<BoxDocumentProposal, String> {
    with_cancellation(cancel, |token| {
        match (request.family_id, request.family_version) {
            (Some(id), Some(expected)) if family_version(document, id, cancel)? == expected => {}
            (None, None) => {}
            _ => {
                return Err(
                    "Box family version is missing or stale; read the current family again".into(),
                )
            }
        }
        document.validate()?;
        if request.refresh_copies && request.family_id.is_none() {
            return Err("Copy refresh requires an existing original box family".into());
        }
        if let Some(id) = request.family_id {
            let family = document
                .box_families
                .iter()
                .find(|family| family.id == id)
                .ok_or("The box family no longer exists")?;
            crate::box_family_host::validate_editable(document, family)?;
        }
        let native = GenerateRequest {
            schema: sparkline_box_design::SCHEMA_V1,
            operation_id: format!("application-box-{}", request.generation),
            document_id: request.document_id.into(),
            document_revision: request.document_revision,
            generation: request.generation,
            definition: request.definition.clone(),
        };
        let publication = BoxHostAdapter::default()
            .prepare(&native, token)
            .map_err(|error| error.to_string())?;
        if !(sparkline_box_design::PublicationGuard {
            document_id: request.document_id,
            document_revision: request.document_revision,
            generation: request.generation,
        })
        .accepts(&publication.proposal)
        {
            return Err("Box generation returned a stale publication".into());
        }
        let prepared = crate::box_host::prepare_box_geometry(publication, token)?;
        crate::box_copy_host::propose(
            document,
            &prepared,
            &BoxPublicationOptions {
                select_results: true,
                group_panels: request.group_panels,
            },
            request.definition,
            request.create_reference_sheet,
            request.family_id,
            request.refresh_copies,
            token,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cancellation_is_forwarded_during_work_and_checked_before_and_after() {
        let cancelled = AtomicBool::new(true);
        assert!(with_cancellation(&cancelled, |_| -> Result<(), String> {
            panic!("must not start")
        })
        .is_err());
        let cancel = AtomicBool::new(false);
        let start = std::time::Instant::now();
        let result = with_cancellation(&cancel, |token| {
            cancel.store(true, Ordering::Release);
            while !token.is_cancelled() {
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "cancellation was not forwarded"
                );
                std::thread::yield_now();
            }
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(
            with_cancellation(&AtomicBool::new(false), |_| Ok(42)).unwrap(),
            42
        );
        assert_eq!(
            with_cancellation(&AtomicBool::new(false), |_| Err::<(), _>(
                "native error".into()
            ))
            .unwrap_err(),
            "native error"
        );
    }
    #[test]
    fn native_box_creation_and_revision_are_immutable_validated_proposals() {
        let mut document = Document::default();
        document.add(
            "Preserved peer",
            crate::document::Geometry::Rectangle,
            [10., 10.],
            [5., 5.],
        );
        let before = document.clone();
        let cancel = AtomicBool::new(false);
        let mut definition:BoxDefinition=serde_json::from_value(serde_json::json!({"width":80.123456789,"depth":60.,"height":35.,"thickness":3.,"compartments":false,"columns":1,"rows":1,"divider_height":25.,"finger_width":6.,"finger_space":6.,"joint_clearance":0.,"lid_style":"flat","lid_handle":"none"})).unwrap();
        let result = prepare(
            &document,
            Request {
                document_id: "box-worker-fixture",
                document_revision: 1,
                generation: 1,
                definition: &definition,
                family_id: None,
                family_version: None,
                group_panels: true,
                create_reference_sheet: false,
                refresh_copies: false,
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(document, before);
        result.proposal.document.validate().unwrap();
        assert_eq!(result.proposal.document.box_families.len(), 1);
        assert!(!result.proposal.selection.is_empty());
        let family = &result.proposal.document.box_families[0];
        assert_eq!(family.definition, definition);
        let family_id = family.id.clone();
        let original_ids = family
            .members
            .iter()
            .map(|m| m.object_id)
            .collect::<Vec<_>>();
        let created = result.proposal.document;
        let version = family_version(&created, &family_id, &cancel).unwrap();
        definition.width = 95.25;
        let overlapping = prepare(
            &created,
            Request {
                document_id: "box-worker-fixture",
                document_revision: 1,
                generation: 1,
                definition: &definition,
                family_id: Some(&family_id),
                family_version: Some(&version),
                group_panels: true,
                create_reference_sheet: false,
                refresh_copies: false,
            },
            &cancel,
        );
        assert!(overlapping.is_err());
        assert_eq!(created.box_families[0].definition.width, 80.123456789);
        definition.width = 75.25;
        let revised = prepare(
            &created,
            Request {
                document_id: "box-worker-fixture",
                document_revision: 1,
                generation: 1,
                definition: &definition,
                family_id: Some(&family_id),
                family_version: Some(&version),
                group_panels: true,
                create_reference_sheet: false,
                refresh_copies: false,
            },
            &cancel,
        )
        .unwrap();
        revised.proposal.document.validate().unwrap();
        let revised_family = &revised.proposal.document.box_families[0];
        assert_eq!(revised_family.id, family_id);
        assert_eq!(revised_family.definition.width, 75.25);
        assert_eq!(
            revised_family
                .members
                .iter()
                .map(|m| m.object_id)
                .collect::<Vec<_>>(),
            original_ids
        );
        assert_eq!(created.box_families[0].definition.width, 80.123456789);
        assert_eq!(
            revised
                .proposal
                .document
                .objects
                .iter()
                .find(|o| o.id == before.objects[0].id),
            Some(&before.objects[0])
        );
        let mut history = crate::document::History::default();
        history.record(before.clone(), &created);
        history.record(created.clone(), &revised.proposal.document);
        let mut live = revised.proposal.document.clone();
        history.undo(&mut live);
        assert_eq!(live, created);
        history.undo(&mut live);
        assert_eq!(live, before);
        history.redo(&mut live);
        assert_eq!(live, created);
        history.redo(&mut live);
        assert_eq!(live, revised.proposal.document);
        assert_ne!(
            family_version(&revised.proposal.document, &family_id, &cancel).unwrap(),
            version
        );
        let mut moved = created.clone();
        let member_id = moved.box_families[0].members[0].object_id;
        moved
            .objects
            .iter_mut()
            .find(|object| object.id == member_id)
            .unwrap()
            .origin[0] += 1.;
        assert_ne!(
            family_version(&moved, &family_id, &cancel).unwrap(),
            version
        );
        assert!(prepare(
            &moved,
            Request {
                document_id: "box-worker-fixture",
                document_revision: 1,
                generation: 1,
                definition: &definition,
                family_id: Some(&family_id),
                family_version: Some(&version),
                group_panels: true,
                create_reference_sheet: false,
                refresh_copies: false
            },
            &cancel
        )
        .is_err());
        definition.thickness = -1.;
        assert!(prepare(
            &created,
            Request {
                document_id: "box-worker-fixture",
                document_revision: 1,
                generation: 1,
                definition: &definition,
                family_id: Some(&family_id),
                family_version: Some(&version),
                group_panels: true,
                create_reference_sheet: false,
                refresh_copies: false
            },
            &cancel
        )
        .is_err());
        assert_eq!(created.box_families[0].definition.width, 80.123456789);
    }
}
