//! Original-family regeneration proposals; no document mutation or UI ownership.
use crate::{
    box_host::{self, BoxDocumentProposal, BoxPublicationOptions, PreparedBoxGeometry},
    document::{BoxFamily, BoxFamilyMember, Document},
};
use sparkline_box_design::BoxDefinition;
use std::collections::{BTreeMap, BTreeSet};

/// No selected family means ordinary creation. Mixed family/artwork selections
/// are rejected rather than choosing an arbitrary generator to overwrite.
pub(crate) fn selected_family<'a>(
    document: &'a Document,
    ids: &[u64],
) -> Result<Option<&'a BoxFamily>, String> {
    let wanted: BTreeSet<_> = ids.iter().copied().collect();
    let mut matches = document.box_families.iter().filter(|family| {
        family
            .members
            .iter()
            .any(|member| wanted.contains(&member.object_id))
    });
    let Some(family) = matches.next() else {
        if document
            .box_copies
            .iter()
            .any(|c| wanted.contains(&c.member.object_id))
        {
            return Err("Select the original box to update recorded copies".into());
        }
        return Ok(None);
    };
    if matches.next().is_some()
        || wanted
            .iter()
            .any(|id| !family.members.iter().any(|member| member.object_id == *id))
    {
        return Err("Select artwork belonging to one box only".into());
    }
    validate_editable(document, family)?;
    Ok(Some(family))
}

pub(crate) fn validate_editable(document: &Document, family: &BoxFamily) -> Result<(), String> {
    let members: BTreeSet<_> = family.members.iter().map(|m| m.object_id).collect();
    for member in &family.members {
        let object = document
            .objects
            .iter()
            .find(|object| object.id == member.object_id)
            .ok_or("Some box parts are missing; keep this artwork and create a new box")?;
        if crate::document::box_geometry_digest(&object.geometry)? != member.geometry_sha256
            || object.content_source.is_some()
            || !object.manual_bridge_anchors.is_empty()
        {
            return Err("Box parts were modified; keep this artwork and create a new box".into());
        }
    }
    if document
        .linked_artwork
        .iter()
        .any(|link| link.endpoint_ids().iter().any(|id| members.contains(id)))
        || document.groups.iter().any(|group| {
            group.member_ids.iter().any(|id| members.contains(id))
                && (group.source.is_some()
                    || group.member_ids.iter().any(|id| !members.contains(id)))
        })
    {
        return Err("Other artwork depends on these box parts; detach it before updating".into());
    }
    Ok(())
}

pub(crate) fn propose(
    source: &Document,
    prepared: &PreparedBoxGeometry,
    options: &BoxPublicationOptions,
    definition: &BoxDefinition,
    create_reference_sheet: bool,
    family_id: Option<&str>,
    cancel: &sparkline_box_design::CancellationToken,
) -> Result<BoxDocumentProposal, String> {
    check_cancel(cancel)?;
    if source.version < crate::document::CURRENT_VERSION {
        return Err("Editable boxes require the current project schema; use Save As first".into());
    }
    let previous = family_id
        .map(|id| {
            source
                .box_families
                .iter()
                .find(|family| family.id == id)
                .ok_or_else(|| "The box family no longer exists".to_string())
                .and_then(|family| {
                    validate_editable(source, family)?;
                    Ok(family)
                })
        })
        .transpose()?;
    check_cancel(cancel)?;
    // Release original-family capacity on the private proposal clone before
    // generating replacements. An unchanged update must work at the object limit.
    let mut generation_source = source.clone();
    if let Some(family) = previous {
        let ids: BTreeSet<_> = family.members.iter().map(|m| m.object_id).collect();
        generation_source.objects.retain(|o| !ids.contains(&o.id));
        generation_source
            .groups
            .retain(|g| !g.member_ids.iter().any(|id| ids.contains(id)));
        generation_source.box_families.retain(|f| f.id != family.id);
        generation_source
            .reference_sheets
            .retain(|sheet| !family.reference_sheet_ids.contains(&sheet.id));
    }
    let mut result = box_host::propose_prepared_publication(&generation_source, prepared, options)?;
    check_cancel(cancel)?;
    let original_ids: BTreeSet<_> = source.objects.iter().map(|o| o.id).collect();
    let generated: Vec<_> = result
        .proposal
        .document
        .objects
        .iter()
        .filter(|o| !original_ids.contains(&o.id))
        .cloned()
        .collect();
    let first_sheet = generation_source.reference_sheets.len();
    let reference_sheet_ids = result.proposal.document.reference_sheets[first_sheet..]
        .iter()
        .map(|sheet| sheet.id.clone())
        .collect();
    let mut members = generated
        .iter()
        .map(BoxFamilyMember::capture)
        .collect::<Result<Vec<_>, _>>()?;
    crate::document::box_copies::capture_origins(&mut members, &generated)?;
    let id = if let Some(previous) = previous {
        reconcile_originals(
            source,
            &mut result,
            previous,
            &generated,
            &mut members,
            cancel,
        )?;
        result
            .proposal
            .document
            .reference_sheets
            .retain(|sheet| !previous.reference_sheet_ids.contains(&sheet.id));
        result
            .proposal
            .document
            .box_families
            .retain(|family| family.id != previous.id);
        previous.id.clone()
    } else {
        let mut sequence = source.next_id;
        loop {
            let id = format!("box-family/{sequence}");
            if !source.box_families.iter().any(|family| family.id == id) {
                break id;
            }
            sequence = sequence
                .checked_add(1)
                .ok_or("Box family identity exhausted")?;
        }
    };
    result.proposal.document.box_families.push(BoxFamily {
        version: 1,
        id,
        definition: definition.clone(),
        members,
        create_reference_sheet,
        group_panels: options.group_panels,
        reference_sheet_ids,
    });
    check_cancel(cancel)?;
    result.proposal.document.validate()?;
    if previous.is_some() {
        let mut unchanged = result.proposal.document.clone();
        unchanged.next_id = source.next_id;
        unchanged.next_group_id = source.next_group_id;
        unchanged.next_page_id = source.next_page_id;
        if unchanged == *source {
            result.proposal.document = unchanged;
        }
    }
    Ok(result)
}

fn reconcile_originals(
    source: &Document,
    result: &mut BoxDocumentProposal,
    family: &BoxFamily,
    generated: &[crate::document::Object],
    members: &mut [BoxFamilyMember],
    cancel: &sparkline_box_design::CancellationToken,
) -> Result<(), String> {
    let old_by_key: BTreeMap<_, _> = family.members.iter().map(|m| (m.key.as_str(), m)).collect();
    let mut remap = BTreeMap::new();
    let old_ids: BTreeSet<_> = family.members.iter().map(|m| m.object_id).collect();
    let generated_ids: BTreeSet<_> = generated.iter().map(|o| o.id).collect();
    let draft = &mut result.proposal.document;
    let mut replacements = Vec::new();
    for (new, member) in generated.iter().zip(members.iter_mut()) {
        check_cancel(cancel)?;
        if let Some(old_member) = old_by_key.get(member.key.as_str()) {
            let old = source
                .objects
                .iter()
                .find(|o| o.id == old_member.object_id)
                .ok_or("A box member disappeared")?;
            let mut replacement = old.clone();
            replacement.geometry = new.geometry.clone();
            replacement.node_coupling = new.node_coupling.clone();
            let baseline_origin = match old_member.nominal_origin_mm {
                Some(origin) => origin,
                None => crate::document::box_copies::relative_origin(
                    old_member,
                    &family.members,
                    &source.objects,
                )?,
            };
            let new_origin = member
                .nominal_origin_mm
                .ok_or("Generated Box origin baseline is missing")?;
            // Match copy reconciliation: an unchanged unscaled member has an
            // exact unit ratio, avoiding multiplication/division roundoff drift.
            let scale = [
                old.size[0] / old_member.nominal_size_mm[0],
                old.size[1] / old_member.nominal_size_mm[1],
            ];
            replacement.origin = [
                old.origin[0] + (new_origin[0] - baseline_origin[0]) * scale[0],
                old.origin[1] + (new_origin[1] - baseline_origin[1]) * scale[1],
            ];
            replacement.size = [new.size[0] * scale[0], new.size[1] * scale[1]];
            member.object_id = old.id;
            remap.insert(new.id, old.id);
            replacements.push(replacement);
        } else {
            remap.insert(new.id, new.id);
        }
    }
    let reused: BTreeSet<_> = remap.values().copied().collect();
    let replacements: BTreeMap<_, _> = replacements.into_iter().map(|o| (o.id, o)).collect();
    let additions: Vec<_> = draft
        .objects
        .iter()
        .filter(|o| generated_ids.contains(&o.id) && remap.get(&o.id) == Some(&o.id))
        .cloned()
        .collect();
    draft.objects = source
        .objects
        .iter()
        .filter_map(|old| {
            if let Some(replacement) = replacements.get(&old.id) {
                Some(replacement.clone())
            } else if old_ids.contains(&old.id) {
                None
            } else {
                Some(old.clone())
            }
        })
        .chain(additions)
        .collect();
    let old_groups: Vec<_> = source
        .groups
        .iter()
        .filter(|g| g.member_ids.iter().any(|id| old_ids.contains(id)))
        .cloned()
        .collect();
    // Rebuild only generator-owned groups; unrelated dependencies were refused.
    draft
        .groups
        .retain(|g| !old_groups.iter().any(|old| old.id == g.id));
    let mut reused_groups = BTreeSet::new();
    for group in &mut draft.groups {
        if group.member_ids.iter().all(|id| generated_ids.contains(id)) {
            for id in &mut group.member_ids {
                *id = remap[id];
            }
            let locations: BTreeSet<_> = group
                .member_ids
                .iter()
                .filter_map(|id| {
                    draft
                        .objects
                        .iter()
                        .find(|o| o.id == *id)
                        .and_then(|o| o.location.page_id())
                })
                .collect();
            if locations.len() != 1 {
                return Err("Updated box group no longer shares one Page".into());
            }
            group.location = (*locations.first().unwrap()).into();
            if let Some(old) = old_groups.iter().find(|old| {
                !reused_groups.contains(&old.id)
                    && old
                        .member_ids
                        .iter()
                        .any(|id| group.member_ids.contains(id))
            }) {
                reused_groups.insert(old.id);
                group.id = old.id;
                group.name = old.name.clone();
            }
        }
    }
    // Discard only newly created Pages left empty by identity-preserving update.
    let original_pages: BTreeSet<_> = source.pages.iter().map(|p| p.id).collect();
    draft.pages.retain(|page| {
        original_pages.contains(&page.id)
            || draft
                .objects
                .iter()
                .any(|object| object.location.is_page(page.id))
    });
    draft.active_job = source.active_job;
    draft.active_page = source.active_page;
    result.proposal.selection = result
        .proposal
        .selection
        .iter()
        .map(|id| remap[id])
        .collect();
    // New geometry must still fit its actual destination Page, never scale to fit.
    for member in members.iter() {
        let object = draft
            .objects
            .iter()
            .find(|o| o.id == member.object_id)
            .ok_or("Box member is missing")?;
        let page = object
            .location
            .page_id()
            .and_then(|id| draft.pages.iter().find(|p| p.id == id))
            .ok_or("Move box parts to a Page before updating")?;
        let b = object.bounds();
        if b.x0 < -1e-7 || b.y0 < -1e-7 || b.x1 > page.size[0] + 1e-7 || b.y1 > page.size[1] + 1e-7
        {
            return Err(
                "An updated box part exceeds its Page; provide more space before updating".into(),
            );
        }
    }
    verify_updated_material(draft, &reused, cancel)?;
    Ok(())
}

/// Exact same planar service used by manufacturing geometry, with bounding boxes
/// used only to skip disjoint pairs. Rendering meshes are never admission data.
fn verify_updated_material(
    document: &Document,
    changed: &BTreeSet<u64>,
    cancel: &sparkline_box_design::CancellationToken,
) -> Result<(), String> {
    use crate::geometry_services::{
        boolean_closed, BooleanOperation, GeometryError, PlanarOptions,
    };
    let material: Vec<_> = document
        .objects
        .iter()
        .filter(|object| {
            object.nesting_role == crate::document::ArtworkNestingRole::Material
                && !matches!(object.geometry, crate::document::Geometry::Image { .. })
        })
        .map(|object| (object, object.bounds()))
        .collect();
    let mut checked = 0usize;
    for (a, ab) in material
        .iter()
        .filter(|(object, _)| changed.contains(&object.id))
    {
        for (b, bb) in &material {
            check_cancel(cancel)?;
            if a.id == b.id
                || (changed.contains(&b.id) && b.id < a.id)
                || a.location != b.location
                || ab.intersect(*bb).area() <= 1e-12
            {
                continue;
            }
            checked += 1;
            if checked > 100_000 {
                return Err("Box update collision review exceeds the pair budget".into());
            }
            let ap = a.path();
            let bp = b.path();
            // Open engraving lines are not material obstacles.
            if !ap
                .elements()
                .iter()
                .any(|el| matches!(el, kurbo::PathEl::ClosePath))
                || !bp
                    .elements()
                    .iter()
                    .any(|el| matches!(el, kurbo::PathEl::ClosePath))
            {
                continue;
            }
            match boolean_closed(
                &[ap],
                &[bp],
                BooleanOperation::Intersection,
                PlanarOptions {
                    flatten_tolerance_mm: 0.0001,
                    grid_mm: 0.000001,
                },
            ) {
                Err(GeometryError::EmptyResult) => {}
                Ok(_) => {
                    return Err(format!(
                        "Updated box material overlaps '{}' / '{}'; make space before updating",
                        a.name, b.name
                    ))
                }
                Err(error) => return Err(format!("Cannot verify updated box clearance: {error}")),
            }
        }
    }
    Ok(())
}

fn check_cancel(cancel: &sparkline_box_design::CancellationToken) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err("Box publication cancelled".into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::box_host::prepare_box_geometry;
    use sparkline_box_design::{BoxHostAdapter, CancellationToken, GenerateRequest};

    fn definition() -> BoxDefinition {
        serde_json::from_value(serde_json::json!({
            "width":80.123456789,"depth":60.0,"height":35.0,"thickness":3.0,
            "compartments":false,"columns":1,"rows":1,"divider_height":25.0,
            "finger_width":6.0,"finger_space":6.0,"joint_clearance":0.0,
            "lid_style":"flat","lid_handle":"none"
        }))
        .unwrap()
    }
    fn prepare(definition: &BoxDefinition) -> PreparedBoxGeometry {
        try_prepare(definition).unwrap()
    }
    fn try_prepare(definition: &BoxDefinition) -> Result<PreparedBoxGeometry, String> {
        let cancel = CancellationToken::new();
        let publication = BoxHostAdapter::default()
            .prepare(
                &GenerateRequest {
                    schema: 1,
                    operation_id: "family203".into(),
                    document_id: "fixture".into(),
                    document_revision: 1,
                    generation: 1,
                    definition: definition.clone(),
                },
                &cancel,
            )
            .map_err(|e| e.to_string())?;
        prepare_box_geometry(publication, &cancel)
    }
    fn create() -> Document {
        let source = Document::default();
        let definition = definition();
        propose(
            &source,
            &prepare(&definition),
            &BoxPublicationOptions::default(),
            &definition,
            false,
            None,
            &CancellationToken::new(),
        )
        .unwrap()
        .proposal
        .document
    }
    fn update(
        source: &Document,
        definition: &BoxDefinition,
    ) -> Result<BoxDocumentProposal, String> {
        propose(
            source,
            &prepare(definition),
            &BoxPublicationOptions::default(),
            definition,
            false,
            Some(&source.box_families[0].id),
            &CancellationToken::new(),
        )
    }
    #[test]
    fn copy_refresh_is_explicit_and_combined_publication_is_atomic() {
        let mut source = create();
        let original = source.box_families[0]
            .members
            .iter()
            .find(|m| m.key.ends_with("/cut"))
            .unwrap()
            .object_id;
        let copy = crate::document::box_copies::tests::copy_part(&mut source, original);
        let page = source
            .add_page(
                source.active_job,
                "Copy sheet",
                [400.0, 400.0],
                [1000.0, 1000.0],
            )
            .unwrap();
        source
            .objects
            .iter_mut()
            .find(|o| o.id == copy)
            .unwrap()
            .location = page.into();
        let mut definition = definition();
        definition.width -= 1.0;
        let prepared = prepare(&definition);
        let result = crate::box_copy_host::propose(
            &source,
            &prepared,
            &BoxPublicationOptions::default(),
            &definition,
            false,
            Some(&source.box_families[0].id),
            false,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(
            result
                .proposal
                .document
                .objects
                .iter()
                .find(|o| o.id == copy),
            source.objects.iter().find(|o| o.id == copy)
        );
        assert_eq!(result.proposal.document.box_copies, source.box_copies);
        let refreshed = crate::box_copy_host::propose(
            &source,
            &prepared,
            &BoxPublicationOptions::default(),
            &definition,
            false,
            Some(&source.box_families[0].id),
            true,
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(
            refreshed
                .proposal
                .document
                .objects
                .iter()
                .find(|o| o.id == copy)
                .unwrap()
                .placement,
            source
                .objects
                .iter()
                .find(|o| o.id == copy)
                .unwrap()
                .placement
        );
        assert_eq!(
            refreshed
                .proposal
                .document
                .objects
                .iter()
                .find(|o| o.id == copy)
                .unwrap()
                .origin,
            source.objects.iter().find(|o| o.id == copy).unwrap().origin
        );
        let mut edited = source.clone();
        edited
            .objects
            .iter_mut()
            .find(|o| o.id == copy)
            .unwrap()
            .geometry = crate::document::Geometry::Ellipse;
        let before = edited.clone();
        assert!(crate::box_copy_host::propose(
            &edited,
            &prepared,
            &BoxPublicationOptions::default(),
            &definition,
            false,
            Some(&source.box_families[0].id),
            true,
            &CancellationToken::new()
        )
        .is_err());
        assert_eq!(edited, before);
    }

    #[test]
    fn retained_variant_families_reopen_update_and_roundtrip_with_exact_history() {
        use sparkline_box_design::{InsetOpening, LidHandle, LidStyle};
        let cancel = CancellationToken::new();
        let mut count = 0;
        let mut identical_drift = Vec::new();
        for style in [
            LidStyle::None,
            LidStyle::Flat,
            LidStyle::OverTheTop,
            LidStyle::OnTop,
            LidStyle::FlatBrim,
            LidStyle::FlatFang,
            LidStyle::Inset,
        ] {
            let handles: &[LidHandle] = if matches!(style, LidStyle::None | LidStyle::Inset) {
                &[LidHandle::None]
            } else {
                &[
                    LidHandle::None,
                    LidHandle::LongRounded,
                    LidHandle::LongTrapezoid,
                    LidHandle::LongDoubleRounded,
                    LidHandle::Knob,
                ]
            };
            for &handle in handles {
                let mut d = definition();
                d.width = 180.123456789;
                d.depth = 120.0;
                d.height = 60.0;
                d.compartments = true;
                d.columns = 3;
                d.rows = 2;
                d.divider_height = 57.0;
                d.lid_style = style;
                d.lid_handle = handle;
                if style == LidStyle::Inset {
                    d.inset_openings = vec![
                        InsetOpening::Center,
                        InsetOpening::Top,
                        InsetOpening::Bottom,
                        InsetOpening::Left,
                        InsetOpening::Right,
                    ];
                }
                let source = propose(
                    &Document::default(),
                    &prepare(&d),
                    &BoxPublicationOptions::default(),
                    &d,
                    false,
                    None,
                    &cancel,
                )
                .unwrap_or_else(|e| panic!("Create {style:?}/{handle:?}: {e}"))
                .proposal
                .document;
                source.validate().unwrap();
                let member = source.box_families[0].members[0].object_id;
                assert_eq!(
                    selected_family(&source, &[member])
                        .unwrap()
                        .unwrap()
                        .definition,
                    d
                );
                let identical = update(&source, &d)
                    .unwrap_or_else(|e| panic!("Identical {style:?}/{handle:?}: {e}"))
                    .proposal
                    .document;
                if identical.objects != source.objects {
                    let changed_ids: Vec<_> = identical
                        .objects
                        .iter()
                        .zip(&source.objects)
                        .filter(|(a, b)| a != b)
                        .map(|(a, _)| a.id)
                        .collect();
                    identical_drift.push(format!("{style:?}/{handle:?}: {changed_ids:?}"));
                }
                assert_eq!(
                    identical, source,
                    "No-op must preserve the complete document"
                );
                assert_eq!(identical.groups, source.groups);
                assert_eq!(identical.box_families, source.box_families);
                d.width -= 0.25;
                let changed = update(&source, &d)
                    .unwrap_or_else(|e| panic!("Update {style:?}/{handle:?}: {e}"))
                    .proposal
                    .document;
                changed.validate().unwrap();
                for old in &source.box_families[0].members {
                    let before = source
                        .objects
                        .iter()
                        .find(|o| o.id == old.object_id)
                        .unwrap();
                    let after = changed
                        .objects
                        .iter()
                        .find(|o| o.id == old.object_id)
                        .unwrap();
                    assert_eq!(after.location, before.location);
                    assert_eq!(after.placement, before.placement);
                    assert_eq!(after.layer_id, before.layer_id);
                }
                assert_eq!(changed.box_families[0].definition, d);
                let mut doc = changed.clone();
                let mut history = crate::document::History::default();
                history.record(source.clone(), &doc);
                history.undo(&mut doc);
                assert_eq!(doc, source);
                history.redo(&mut doc);
                assert_eq!(doc, changed);
                let bytes = serde_json::to_vec(&doc).unwrap();
                let reopened: Document = serde_json::from_slice(&bytes).unwrap();
                reopened.validate().unwrap();
                assert_eq!(reopened, doc);
                assert_eq!(
                    selected_family(&reopened, &[member])
                        .unwrap()
                        .unwrap()
                        .definition,
                    d
                );
                count += 1;
            }
        }
        assert_eq!(count, 27);
        eprintln!("BOX_FAMILY_MATRIX_213 variants={count} no_op_drift_variants={} details={identical_drift:?}", identical_drift.len());
        assert!(
            identical_drift.is_empty(),
            "Identical regeneration must not change artwork: {identical_drift:?}"
        );
    }

    #[test]
    fn all_retained_variants_refresh_every_cut_copy_atomically() {
        use sparkline_box_design::{InsetOpening, LidHandle, LidStyle};
        let cancel = CancellationToken::new();
        let mut count = 0;
        for style in [
            LidStyle::None,
            LidStyle::Flat,
            LidStyle::OverTheTop,
            LidStyle::OnTop,
            LidStyle::FlatBrim,
            LidStyle::FlatFang,
            LidStyle::Inset,
        ] {
            let handles: &[LidHandle] = if matches!(style, LidStyle::None | LidStyle::Inset) {
                &[LidHandle::None]
            } else {
                &[
                    LidHandle::None,
                    LidHandle::LongRounded,
                    LidHandle::LongTrapezoid,
                    LidHandle::LongDoubleRounded,
                    LidHandle::Knob,
                ]
            };
            for &handle in handles {
                let mut d = definition();
                d.width = 180.123456789;
                d.depth = 120.0;
                d.height = 60.0;
                d.compartments = true;
                d.columns = 3;
                d.rows = 2;
                d.divider_height = 57.0;
                d.lid_style = style;
                d.lid_handle = handle;
                if style == LidStyle::Inset {
                    d.inset_openings = vec![
                        InsetOpening::Center,
                        InsetOpening::Top,
                        InsetOpening::Bottom,
                        InsetOpening::Left,
                        InsetOpening::Right,
                    ];
                }
                let mut source = propose(
                    &Document::default(),
                    &prepare(&d),
                    &BoxPublicationOptions::default(),
                    &d,
                    false,
                    None,
                    &cancel,
                )
                .unwrap_or_else(|e| panic!("Create {style:?}/{handle:?}: {e}"))
                .proposal
                .document;
                let originals: Vec<_> = source.box_families[0]
                    .members
                    .iter()
                    .filter(|member| member.key.ends_with("/cut"))
                    .map(|member| member.object_id)
                    .collect();
                assert!(!originals.is_empty());
                let mut copies = Vec::new();
                for original in originals {
                    let copy = crate::document::box_copies::tests::copy_part(&mut source, original);
                    let page = source
                        .add_page(
                            source.active_job,
                            "Qualified copy",
                            [400., 400.],
                            [1000., 1000.],
                        )
                        .unwrap();
                    let object = source.objects.iter_mut().find(|o| o.id == copy).unwrap();
                    object.location = page.into();
                    object.origin = [100., 100.];
                    object.placement = Default::default();
                    copies.push(object.clone());
                }
                source.validate().unwrap();
                let refreshed_noop = crate::box_copy_host::propose(
                    &source,
                    &prepare(&d),
                    &BoxPublicationOptions::default(),
                    &d,
                    false,
                    Some(&source.box_families[0].id),
                    true,
                    &cancel,
                )
                .unwrap_or_else(|e| panic!("No-op copy refresh {style:?}/{handle:?}: {e}"));
                assert_eq!(
                    refreshed_noop.proposal.document, source,
                    "Copy no-op must be exact"
                );
                d.width -= 0.25;
                let prepared = prepare(&d);
                let untouched = crate::box_copy_host::propose(
                    &source,
                    &prepared,
                    &BoxPublicationOptions::default(),
                    &d,
                    false,
                    Some(&source.box_families[0].id),
                    false,
                    &cancel,
                )
                .unwrap()
                .proposal
                .document;
                for copy in &copies {
                    assert_eq!(
                        untouched.objects.iter().find(|o| o.id == copy.id),
                        Some(copy)
                    );
                }
                let updated = crate::box_copy_host::propose(
                    &source,
                    &prepared,
                    &BoxPublicationOptions::default(),
                    &d,
                    false,
                    Some(&source.box_families[0].id),
                    true,
                    &cancel,
                )
                .unwrap_or_else(|e| panic!("Changed copy refresh {style:?}/{handle:?}: {e}"))
                .proposal
                .document;
                updated.validate().unwrap();
                assert_eq!(source.box_copies.len(), updated.box_copies.len());
                for copy in &copies {
                    let after = updated.objects.iter().find(|o| o.id == copy.id).unwrap();
                    assert_eq!(after.location, copy.location);
                    assert_eq!(after.placement, copy.placement);
                    assert_eq!(after.layer_id, copy.layer_id);
                    let lineage = updated
                        .box_copies
                        .iter()
                        .find(|c| c.member.object_id == copy.id)
                        .unwrap();
                    assert!(
                        crate::document::box_copies::unchanged(after, &lineage.member).unwrap()
                    );
                }
                let mut actual = updated.clone();
                let mut history = crate::document::History::default();
                history.record(source.clone(), &actual);
                history.undo(&mut actual);
                assert_eq!(actual, source);
                history.redo(&mut actual);
                assert_eq!(actual, updated);
                let reopened: Document =
                    serde_json::from_slice(&serde_json::to_vec(&actual).unwrap()).unwrap();
                reopened.validate().unwrap();
                assert_eq!(reopened, actual);
                eprintln!(
                    "COPY_MATRIX_217 {style:?}/{handle:?} cut_copies={}",
                    copies.len()
                );
                count += 1;
            }
        }
        assert_eq!(count, 27);
    }

    #[test]
    fn retained_variants_refresh_rotated_marked_groups_without_losing_rigidity() {
        verify_rotated_marked_variants(false);
    }

    #[test]
    fn small_references_refresh_every_rotated_marked_variant() {
        verify_rotated_marked_variants(true);
    }

    fn verify_rotated_marked_variants(small_references: bool) {
        use sparkline_box_design::{InsetOpening, LidHandle, LidStyle};
        let cancel = CancellationToken::new();
        let mut count = 0;
        for style in [
            LidStyle::None,
            LidStyle::Flat,
            LidStyle::OverTheTop,
            LidStyle::OnTop,
            LidStyle::FlatBrim,
            LidStyle::FlatFang,
            LidStyle::Inset,
        ] {
            let handles: &[LidHandle] = if matches!(style, LidStyle::None | LidStyle::Inset) {
                &[LidHandle::None]
            } else {
                &[
                    LidHandle::None,
                    LidHandle::LongRounded,
                    LidHandle::LongTrapezoid,
                    LidHandle::LongDoubleRounded,
                    LidHandle::Knob,
                ]
            };
            for &handle in handles {
                let mut d = definition();
                d.width = 180.123456789;
                d.depth = 120.0;
                d.height = 60.0;
                d.compartments = true;
                d.columns = 3;
                d.rows = 2;
                d.divider_height = 57.0;
                d.assembly_references = true;
                if small_references {
                    d.reference_height = 0.5;
                    d.reference_margin = 0.1;
                }
                d.lid_style = style;
                d.lid_handle = handle;
                if style == LidStyle::Inset {
                    d.inset_openings = vec![
                        InsetOpening::Center,
                        InsetOpening::Top,
                        InsetOpening::Bottom,
                        InsetOpening::Left,
                        InsetOpening::Right,
                    ];
                }
                let prepared = match try_prepare(&d) {
                    Ok(prepared) => prepared,
                    Err(error) => {
                        assert!(
                            !small_references
                                && matches!(style, LidStyle::FlatBrim | LidStyle::FlatFang)
                                && error.contains("no safe assembly-reference area"),
                            "Unexpected reference failure {style:?}/{handle:?}: {error}"
                        );
                        eprintln!("RIGID_COPY_REFUSAL_218 {style:?}/{handle:?}: {error}");
                        count += 1;
                        continue;
                    }
                };
                let mut source = propose(
                    &Document::default(),
                    &prepared,
                    &BoxPublicationOptions::default(),
                    &d,
                    false,
                    None,
                    &cancel,
                )
                .unwrap_or_else(|e| panic!("Create {style:?}/{handle:?}: {e}"))
                .proposal
                .document;
                use crate::document::box_copies::{record_copies, BoxLineageSnapshot};
                use std::collections::{HashMap, HashSet};
                let groups = source.groups.clone();
                assert!(!groups.is_empty());
                let mut copy_objects = Vec::new();
                let mut copy_groups = Vec::new();
                for (index, group) in groups.iter().enumerate() {
                    let ids: HashSet<_> = group.member_ids.iter().copied().collect();
                    let lineage = BoxLineageSnapshot::capture(&source, &ids);
                    let original_objects: Vec<_> = source
                        .objects
                        .iter()
                        .filter(|o| ids.contains(&o.id))
                        .cloned()
                        .collect();
                    let bounds = original_objects
                        .iter()
                        .map(|o| o.bounds())
                        .reduce(|a, b| a.union(b))
                        .unwrap();
                    let angle = if index % 2 == 0 {
                        std::f64::consts::FRAC_PI_2
                    } else {
                        std::f64::consts::FRAC_PI_6
                    };
                    let rotation = crate::placement::AffinePlacement::identity()
                        .rotate_about_world(angle, bounds.center())
                        .unwrap();
                    let rotated = rotation.map_bounds(bounds);
                    let transform = rotation
                        .translate_world([100. - rotated.x0, 100. - rotated.y0])
                        .unwrap();
                    let page = source
                        .add_page(
                            source.active_job,
                            "Rotated marked panel",
                            [400., 400.],
                            [1000., 1000.],
                        )
                        .unwrap();
                    let mut mapping = HashMap::new();
                    for mut object in original_objects {
                        let old_id = object.id;
                        object.id = source.next_id;
                        source.next_id += 1;
                        object.location = page.into();
                        object.placement = object.placement.then(transform).unwrap();
                        mapping.insert(old_id, object.id);
                        copy_objects.push(object.clone());
                        source.objects.push(object);
                    }
                    record_copies(
                        &mut source,
                        &lineage,
                        &mapping,
                        false,
                        Some(crate::document::box_copies::tests::policy()),
                        false,
                        false,
                    )
                    .unwrap();
                    let copied_ids: Vec<_> =
                        group.member_ids.iter().map(|id| mapping[id]).collect();
                    source
                        .create_group(page, "Rigid marked copy", &copied_ids)
                        .unwrap();
                    copy_groups.push(source.groups.last().unwrap().clone());
                }
                source.validate().unwrap();
                assert!(copy_objects
                    .iter()
                    .any(|o| o.nesting_role == crate::document::ArtworkNestingRole::Follower));
                let unchanged = source.clone();
                d.width -= 0.25;
                let updated = crate::box_copy_host::propose(
                    &source,
                    &prepare(&d),
                    &BoxPublicationOptions::default(),
                    &d,
                    false,
                    Some(&source.box_families[0].id),
                    true,
                    &cancel,
                )
                .unwrap_or_else(|e| panic!("Rotated marked refresh {style:?}/{handle:?}: {e}"))
                .proposal
                .document;
                assert_eq!(source, unchanged, "proposal cannot mutate source");
                updated.validate().unwrap();
                for group in &copy_groups {
                    assert_eq!(
                        updated.groups.iter().find(|g| g.id == group.id),
                        Some(group)
                    );
                }
                for before in &copy_objects {
                    let after = updated.objects.iter().find(|o| o.id == before.id).unwrap();
                    assert_eq!(after.placement, before.placement);
                    assert_eq!(after.location, before.location);
                    assert_eq!(after.layer_id, before.layer_id);
                    assert_eq!(after.nesting_role, before.nesting_role);
                    let lineage = updated
                        .box_copies
                        .iter()
                        .find(|c| c.member.object_id == after.id)
                        .unwrap();
                    assert!(
                        crate::document::box_copies::unchanged(after, &lineage.member).unwrap()
                    );
                    let original = updated.box_families[0]
                        .members
                        .iter()
                        .find(|m| m.key == lineage.member.key)
                        .unwrap();
                    let original = updated
                        .objects
                        .iter()
                        .find(|o| o.id == original.object_id)
                        .unwrap();
                    assert_eq!(after.geometry, original.geometry);
                }
                let mut actual = updated.clone();
                let mut history = crate::document::History::default();
                history.record(source.clone(), &actual);
                history.undo(&mut actual);
                assert_eq!(actual, source);
                history.redo(&mut actual);
                assert_eq!(actual, updated);
                let reopened: Document =
                    serde_json::from_slice(&serde_json::to_vec(&actual).unwrap()).unwrap();
                reopened.validate().unwrap();
                assert_eq!(reopened, actual);
                eprintln!(
                    "RIGID_COPY_MATRIX_218 {style:?}/{handle:?} groups={} objects={}",
                    copy_groups.len(),
                    copy_objects.len()
                );
                count += 1;
            }
        }
        assert_eq!(count, 27);
    }

    #[test]
    fn family_creation_records_every_member_independent_of_selection_and_groups() {
        let source = Document::default();
        let d = definition();
        let made = propose(
            &source,
            &prepare(&d),
            &BoxPublicationOptions {
                select_results: false,
                group_panels: false,
            },
            &d,
            false,
            None,
            &CancellationToken::new(),
        )
        .unwrap()
        .proposal;
        assert!(made.selection.is_empty());
        assert!(made.document.groups.is_empty());
        assert_eq!(
            made.document.box_families[0].members.len(),
            made.document.objects.len()
        );
        assert_eq!(made.document.box_families[0].definition, d);
    }
    #[test]
    fn identical_regeneration_preserves_original_artwork_group_ids_and_page_poses() {
        let source = create();
        let result = update(&source, &definition()).unwrap().proposal.document;
        assert_eq!(result.objects, source.objects);
        assert_eq!(result.groups, source.groups);
        assert_eq!(result.pages, source.pages);
        assert_eq!(result.box_families, source.box_families);
    }
    #[test]
    fn dimensional_update_preserves_ids_assignments_styles_and_placement() {
        let mut source = create();
        let object = &mut source.objects[0];
        object.name = "Renamed panel".into();
        object.visible = false;
        object.processing_assigned = false;
        object.placement = object.placement.translate_world([0.25, 0.5]).unwrap();
        let mut d = definition();
        d.width -= 1.0;
        let next = update(&source, &d).unwrap().proposal.document;
        for member in source.box_families[0]
            .members
            .iter()
            .filter(|m| m.key.ends_with("/cut"))
        {
            assert_eq!(
                source
                    .objects
                    .iter()
                    .find(|o| o.id == member.object_id)
                    .unwrap()
                    .origin,
                next.objects
                    .iter()
                    .find(|o| o.id == member.object_id)
                    .unwrap()
                    .origin,
                "Generator packing must not move an existing cut panel"
            );
        }
        let before = &source.objects[0];
        let after = next.objects.iter().find(|o| o.id == before.id).unwrap();
        assert_eq!(after.name, before.name);
        assert_eq!(after.location, before.location);
        assert_eq!(after.placement, before.placement);
        assert_eq!(after.layer_id, before.layer_id);
        assert_eq!(after.processing_assigned, before.processing_assigned);
        assert_eq!(after.visible, before.visible);
        assert_ne!(after.size, before.size);
    }
    #[test]
    fn missing_or_source_edited_members_refuse_without_mutating_the_document() {
        let original = create();
        let missing = crate::commands::propose(
            &original,
            &[original.objects[0].id],
            crate::commands::ArtworkCommand::Delete,
        )
        .unwrap()
        .document;
        missing.validate().unwrap();
        let before = missing.clone();
        assert!(update(&missing, &definition()).is_err());
        assert_eq!(missing, before);
        let mut changed = create();
        changed.objects[0].geometry = crate::document::Geometry::Rectangle;
        let before = changed.clone();
        assert!(update(&changed, &definition()).is_err());
        assert_eq!(changed, before);
    }
    #[test]
    fn one_member_reopens_the_family_but_mixed_artwork_selection_refuses() {
        let mut source = create();
        let first = source.objects[0].id;
        assert_eq!(
            selected_family(&source, &[first])
                .unwrap()
                .unwrap()
                .definition,
            definition()
        );
        let unrelated = source.add(
            "other",
            crate::document::Geometry::Rectangle,
            [200., 150.],
            [10., 10.],
        );
        assert!(selected_family(&source, &[first, unrelated]).is_err());
        assert!(selected_family(&source, &[unrelated]).unwrap().is_none());
    }
    #[test]
    fn schema24_refuses_family_publication_and_roundtrip_retains_f64_source() {
        let mut old = Document::default();
        old.version = 24;
        assert!(propose(
            &old,
            &prepare(&definition()),
            &BoxPublicationOptions::default(),
            &definition(),
            false,
            None,
            &CancellationToken::new()
        )
        .err()
        .unwrap()
        .contains("Save As"));
        let source = create();
        let bytes = serde_json::to_vec(&source).unwrap();
        let loaded: Document = serde_json::from_slice(&bytes).unwrap();
        loaded.validate().unwrap();
        assert_eq!(loaded, source);
        assert_eq!(loaded.box_families[0].definition.width, 80.123456789);
    }
    #[test]
    fn cancelled_update_never_publishes() {
        let source = create();
        let token = CancellationToken::new();
        token.cancel();
        let result = propose(
            &source,
            &prepare(&definition()),
            &BoxPublicationOptions::default(),
            &definition(),
            false,
            Some(&source.box_families[0].id),
            &token,
        );
        assert!(result.err().unwrap().contains("cancelled"));
    }
    #[test]
    fn dimensional_growth_refuses_overlap_with_nearby_material() {
        let mut source = create();
        let first = source.objects[0].clone();
        source
            .set_active_page(first.location.page_id().unwrap())
            .unwrap();
        source.add(
            "obstacle",
            crate::document::Geometry::Rectangle,
            [first.origin[0] + first.size[0] + 0.5, first.origin[1] + 5.0],
            [5.0, 5.0],
        );
        let mut d = definition();
        d.width += 3.0;
        assert!(update(&source, &d).err().unwrap().contains("overlap"));
    }
    #[test]
    fn unknown_family_version_and_duplicate_member_ids_are_rejected() {
        let mut source = create();
        source.box_families[0].version = 2;
        assert!(source.validate().is_err());
        source.box_families[0].version = 1;
        source.box_families[0].members[1].object_id = source.box_families[0].members[0].object_id;
        assert!(source.validate().is_err());
    }
    #[test]
    fn topology_change_reconciles_removed_panels_and_group_members_atomically() {
        let source = create();
        let mut d = definition();
        d.lid_style = sparkline_box_design::LidStyle::None;
        let next = update(&source, &d).unwrap().proposal.document;
        next.validate().unwrap();
        assert!(next.objects.len() < source.objects.len());
        let wanted: BTreeSet<_> = next.box_families[0]
            .members
            .iter()
            .map(|m| m.object_id)
            .collect();
        assert!(next
            .groups
            .iter()
            .all(|g| g.member_ids.iter().all(|id| wanted.contains(id))));
    }
    #[test]
    fn identical_update_at_document_capacity_does_not_need_temporary_artwork_slots() {
        let mut source = create();
        source.set_active_page(0).unwrap();
        while source.objects.len() < crate::document::MAX_DOCUMENT_OBJECTS {
            source.add(
                "unrelated",
                crate::document::Geometry::Rectangle,
                [1., 1.],
                [1., 1.],
            );
        }
        let next = update(&source, &definition()).unwrap().proposal.document;
        assert_eq!(next.objects, source.objects);
        assert_eq!(next.box_families, source.box_families);
    }
}
