//! Exact cached-array independence.
//!
//! Three approaches were considered: splitting the already reviewed cache keeps exact
//! curves and the accepted result; regenerating instances can diverge from that cache;
//! merely dropping the link retains a compound and misses legacy Array flattening.
//! This service therefore separates cached subpaths without tessellation or rewiring.

use crate::{
    document::Document,
    linked_artwork::{self, LinkKind, LinkedProposal},
};
use kurbo::{BezPath, PathEl};
use std::sync::atomic::{AtomicBool, Ordering};

pub fn propose_selected(
    document: &Document,
    output_ids: &[u64],
    cancel: &AtomicBool,
) -> Result<LinkedProposal, String> {
    if output_ids.len() == 1 {
        return propose(document, output_ids[0], cancel);
    }
    checkpoint(cancel)?;
    document.validate()?;
    linked_artwork::require_document_fresh(document)?;
    let selected = output_ids
        .iter()
        .copied()
        .collect::<std::collections::HashSet<_>>();
    if output_ids.is_empty()
        || output_ids.len() > 10_000
        || selected.len() != output_ids.len()
        || output_ids.iter().any(|id| {
            !document
                .linked_artwork
                .iter()
                .any(|link| link.output_id == *id)
        })
    {
        return Err("Select only unique linked outputs to make independent".into());
    }
    let mut draft = document.clone();
    draft
        .linked_artwork
        .retain(|link| !selected.contains(&link.output_id));
    checkpoint(cancel)?;
    draft.validate()?;
    Ok(LinkedProposal {
        links: draft.linked_artwork.clone(),
        next_link_id: draft.next_link_id,
        document: draft,
        selection: output_ids.to_vec(),
    })
}

pub fn propose(
    document: &Document,
    output_id: u64,
    cancel: &AtomicBool,
) -> Result<LinkedProposal, String> {
    checkpoint(cancel)?;
    document.validate()?;
    linked_artwork::require_document_fresh(document)?;
    let link = document
        .linked_artwork
        .iter()
        .find(|link| link.output_id == output_id)
        .cloned()
        .ok_or("Selected artwork is not a linked output")?;

    if matches!(&link.kind, LinkKind::Clone | LinkKind::Offset(_)) {
        let proposal = linked_artwork::make_independent(
            document,
            &document.linked_artwork,
            document.next_link_id,
            output_id,
        )?;
        checkpoint(cancel)?;
        proposal.document.validate()?;
        return Ok(proposal);
    }

    if document
        .linked_artwork
        .iter()
        .any(|candidate| candidate.id != link.id && candidate.input_ids().contains(&output_id))
    {
        return Err(
            "Make dependent linked artwork independent before flattening this Array".into(),
        );
    }
    if document
        .groups
        .iter()
        .any(|group| group.member_ids.contains(&output_id))
    {
        return Err("Ungroup the Array output before making it independent".into());
    }

    let output = document
        .objects
        .iter()
        .find(|object| object.id == output_id)
        .cloned()
        .ok_or("Linked Array output is missing")?;
    let subpaths = split_exact_subpaths(&output.local_path(), cancel)?;
    if subpaths.len() == 1 {
        let proposal = linked_artwork::make_independent(
            document,
            &document.linked_artwork,
            document.next_link_id,
            output_id,
        )?;
        checkpoint(cancel)?;
        proposal.document.validate()?;
        return Ok(proposal);
    }
    let resulting_objects = document
        .objects
        .len()
        .checked_sub(1)
        .and_then(|count| count.checked_add(subpaths.len()))
        .ok_or("Independent Array object count overflow")?;
    if resulting_objects > 10_000 {
        return Err("Independent Array would exceed the 10,000-object document limit".into());
    }

    let mut draft = document.clone();
    draft.objects.retain(|object| object.id != output_id);
    draft
        .linked_artwork
        .retain(|candidate| candidate.id != link.id);
    let mut selection = Vec::with_capacity(subpaths.len());
    for (index, path) in subpaths.into_iter().enumerate() {
        checkpoint(cancel)?;
        let id = draft.next_id;
        draft.next_id = draft
            .next_id
            .checked_add(1)
            .ok_or("Artwork identity space exhausted")?;
        let mut member = output.clone();
        member.id = id;
        member.name = format!("{} {}", output.name, index + 1);
        member.content_source = None;
        member.manual_bridge_anchors.clear();
        crate::commands::replace_local_path(&mut member, path)?;
        draft.objects.push(member);
        selection.push(id);
    }
    checkpoint(cancel)?;
    draft.create_group(
        output.location,
        &format!("{} group", output.name),
        &selection,
    )?;
    draft.validate()?;
    checkpoint(cancel)?;
    Ok(LinkedProposal {
        links: draft.linked_artwork.clone(),
        next_link_id: draft.next_link_id,
        document: draft,
        selection,
    })
}

fn split_exact_subpaths(path: &BezPath, cancel: &AtomicBool) -> Result<Vec<BezPath>, String> {
    let mut paths = Vec::new();
    let mut current = BezPath::new();
    for element in path.elements() {
        checkpoint(cancel)?;
        if matches!(element, PathEl::MoveTo(_)) && !current.elements().is_empty() {
            paths.push(current);
            current = BezPath::new();
        }
        if current.elements().is_empty() && !matches!(element, PathEl::MoveTo(_)) {
            return Err("Linked Array cache starts without a move".into());
        }
        current.push(*element);
    }
    if !current.elements().is_empty() {
        paths.push(current);
    }
    if paths.is_empty() {
        Err("Linked Array cache is empty".into())
    } else {
        Ok(paths)
    }
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Make Independent cancelled".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        document::{Geometry, ImportedFormat, ImportedSource, Op},
        linked_artwork::{LinearArraySpec, LinkedPathArraySpec, RadialArraySpec},
        path_array::{PathArraySpec, PathSpacing},
        placement::AffinePlacement,
    };
    use kurbo::Point;

    fn rectangle_document() -> (Document, u64) {
        let mut document = Document::default();
        let source = document.add("Source", Geometry::Rectangle, [10., 20.], [8., 4.]);
        (document, source)
    }

    fn create_array(document: &Document, source: u64, kind: LinkKind) -> Document {
        linked_artwork::create_in_document(
            document,
            source,
            kind,
            [30., 10.],
            &AtomicBool::new(false),
        )
        .unwrap()
        .document
    }

    #[test]
    fn multiple_outputs_detach_complete_compounds_in_one_draft() {
        let (document, source) = rectangle_document();
        let array = create_array(
            &document,
            source,
            LinkKind::LinearArray(LinearArraySpec {
                columns: 2,
                rows: 1,
                pitch_mm: [20., 0.],
            }),
        );
        let first = array.linked_artwork[0].output_id;
        let chained = create_array(&array, first, LinkKind::Clone);
        let second = chained.linked_artwork[1].output_id;
        let original = chained.clone();
        let proposal =
            propose_selected(&chained, &[first, second], &AtomicBool::new(false)).unwrap();
        assert!(proposal.document.linked_artwork.is_empty());
        assert_eq!(proposal.document.objects, chained.objects);
        assert_eq!(proposal.selection, vec![first, second]);
        assert!(propose_selected(&chained, &[first, source], &AtomicBool::new(false)).is_err());
        assert!(propose_selected(&chained, &[first, first], &AtomicBool::new(false)).is_err());
        assert_eq!(chained, original);
    }

    fn assert_flattened(document: &Document, expected: usize) {
        let output = document.linked_artwork[0].output_id;
        let proposal = propose(document, output, &AtomicBool::new(false)).unwrap();
        assert_eq!(proposal.selection.len(), expected);
        assert!(proposal.document.linked_artwork.is_empty());
        assert!(!proposal
            .document
            .objects
            .iter()
            .any(|object| object.id == output));
        assert_eq!(proposal.document.groups.len(), 1);
        assert_eq!(proposal.document.groups[0].member_ids, proposal.selection);
        proposal.document.validate().unwrap();
    }

    #[test]
    fn linear_radial_and_path_arrays_split_cached_instances() {
        let (document, source) = rectangle_document();
        let linear = create_array(
            &document,
            source,
            LinkKind::LinearArray(LinearArraySpec {
                columns: 3,
                rows: 2,
                pitch_mm: [12., 7.],
            }),
        );
        assert_flattened(&linear, 6);

        let radial = create_array(
            &document,
            source,
            LinkKind::RadialArray(RadialArraySpec {
                count: 4,
                center_mm: [15., 2.],
                start_degrees: 0.,
                step_degrees: 90.,
                rotate_items: true,
            }),
        );
        assert_flattened(&radial, 4);

        let mut path_document = document.clone();
        let guide = path_document.add(
            "Guide",
            Geometry::Path {
                ops: vec![Op::M([0., 0.]), Op::L([1., 0.])],
            },
            [0., 60.],
            [120., 1.],
        );
        let path_array = create_array(
            &path_document,
            source,
            LinkKind::PathArray(LinkedPathArraySpec {
                guide_id: guide,
                creation_frame: AffinePlacement::identity(),
                layout: PathArraySpec {
                    spacing: PathSpacing::Count { count: 3 },
                    ..Default::default()
                },
            }),
        );
        assert_flattened(&path_array, 3);
    }

    #[test]
    fn exact_subpaths_keep_holes_curves_pose_style_assignment_and_provenance() {
        let mut document = Document::default();
        let source = document.add(
            "Curves",
            Geometry::Path {
                ops: vec![
                    Op::M([0., 0.]),
                    Op::L([1., 0.]),
                    Op::L([1., 1.]),
                    Op::Z,
                    Op::M([0.2, 0.2]),
                    Op::Q([0.5, 0.8], [0.8, 0.2]),
                    Op::C([0.8, 0.4], [0.2, 0.6], [0.2, 0.2]),
                    Op::Z,
                ],
            },
            [10., 20.],
            [20., 10.],
        );
        let object = document
            .objects
            .iter_mut()
            .find(|object| object.id == source)
            .unwrap();
        object.placement = AffinePlacement::identity()
            .rotate_about_world(0.3, Point::new(10., 20.))
            .unwrap();
        object.processing_assigned = false;
        object
            .set_imported_contributors([ImportedSource {
                format: ImportedFormat::Svg,
                source_sha256: "a".repeat(64),
                element_id: Some("curve".into()),
                group_ids: vec!["g".into()],
            }])
            .unwrap();
        let array = create_array(
            &document,
            source,
            LinkKind::LinearArray(LinearArraySpec {
                columns: 2,
                rows: 1,
                pitch_mm: [30., 0.],
            }),
        );
        let output_id = array.linked_artwork[0].output_id;
        let output = array
            .objects
            .iter()
            .find(|object| object.id == output_id)
            .unwrap()
            .clone();
        let expected = split_exact_subpaths(&output.local_path(), &AtomicBool::new(false)).unwrap();
        let proposal = propose(&array, output_id, &AtomicBool::new(false)).unwrap();
        assert_eq!(proposal.selection.len(), expected.len());
        for (id, path) in proposal.selection.iter().zip(expected) {
            let member = proposal
                .document
                .objects
                .iter()
                .find(|object| object.id == *id)
                .unwrap();
            assert_eq!(member.local_path(), path);
            assert_eq!(member.placement, output.placement);
            assert_eq!(member.color, output.color);
            assert_eq!(member.layer_id, output.layer_id);
            assert_eq!(member.processing_assigned, output.processing_assigned);
            assert_eq!(
                member.effective_imported_sources(),
                output.effective_imported_sources()
            );
            assert!(member.content_source.is_none() && member.manual_bridge_anchors.is_empty());
        }
    }

    #[test]
    fn stale_missing_dependent_grouped_exhausted_and_cancelled_requests_fail_atomically() {
        let (document, source) = rectangle_document();
        let array = create_array(
            &document,
            source,
            LinkKind::LinearArray(LinearArraySpec {
                columns: 2,
                rows: 1,
                pitch_mm: [12., 0.],
            }),
        );
        let output = array.linked_artwork[0].output_id;
        let before = array.clone();

        assert!(propose(&array, 999, &AtomicBool::new(false)).is_err());
        let mut stale = array.clone();
        stale
            .objects
            .iter_mut()
            .find(|object| object.id == output)
            .unwrap()
            .size[0] += 1.;
        assert!(propose(&stale, output, &AtomicBool::new(false)).is_err());
        let dependent = linked_artwork::create_in_document(
            &array,
            output,
            LinkKind::Clone,
            [10., 0.],
            &AtomicBool::new(false),
        )
        .unwrap()
        .document;
        assert!(propose(&dependent, output, &AtomicBool::new(false)).is_err());
        let mut grouped = array.clone();
        grouped
            .create_group(grouped.objects[0].location, "Existing", &[output])
            .unwrap();
        assert!(propose(&grouped, output, &AtomicBool::new(false)).is_err());
        let mut exhausted = array.clone();
        exhausted.next_id = u64::MAX;
        assert!(propose(&exhausted, output, &AtomicBool::new(false)).is_err());
        assert!(propose(&array, output, &AtomicBool::new(true)).is_err());
        assert_eq!(array, before);
    }

    #[test]
    fn clone_make_independent_retains_one_compound_and_storage_roundtrips_flattened_array() {
        let mut document = Document::default();
        let first = document.add("First", Geometry::Rectangle, [0., 0.], [2., 2.]);
        let second = document.add("Second", Geometry::Ellipse, [5., 0.], [2., 2.]);
        let clone = linked_artwork::create_multi_clone_in_document(
            &document,
            &[first, second],
            [10., 0.],
            &AtomicBool::new(false),
        )
        .unwrap()
        .document;
        let output = clone.linked_artwork[0].output_id;
        let independent = propose(&clone, output, &AtomicBool::new(false)).unwrap();
        assert_eq!(independent.selection, [output]);
        assert!(independent.document.linked_artwork.is_empty());
        assert!(independent
            .document
            .objects
            .iter()
            .any(|object| object.id == output));

        let (document, source) = rectangle_document();
        let array = create_array(
            &document,
            source,
            LinkKind::LinearArray(LinearArraySpec {
                columns: 2,
                rows: 1,
                pitch_mm: [12., 0.],
            }),
        );
        let flattened = propose(
            &array,
            array.linked_artwork[0].output_id,
            &AtomicBool::new(false),
        )
        .unwrap()
        .document;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("flattened.spark");
        crate::project_storage::save(&flattened, &path, None, &AtomicBool::new(false)).unwrap();
        let reopened = crate::project_storage::load(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(reopened.document, flattened);
    }
}
