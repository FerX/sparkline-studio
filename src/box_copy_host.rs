//! Explicit, atomic refresh of unchanged copied Box parts on their current sheets.
use crate::{
    box_host::{BoxDocumentProposal, BoxPublicationOptions, PreparedBoxGeometry},
    document::{box_copies, ArtworkNestingRole, BoxCopyClearance, Document, Object},
};
use sparkline_box_design::{BoxDefinition, CancellationToken};
use std::collections::{BTreeMap, BTreeSet};

#[allow(clippy::too_many_arguments)]
pub(crate) fn propose(
    source: &Document,
    prepared: &PreparedBoxGeometry,
    options: &BoxPublicationOptions,
    definition: &BoxDefinition,
    create_sheet: bool,
    family_id: Option<&str>,
    refresh: bool,
    cancel: &CancellationToken,
) -> Result<BoxDocumentProposal, String> {
    let mut result = crate::box_family_host::propose(
        source,
        prepared,
        options,
        definition,
        create_sheet,
        family_id,
        cancel,
    )?;
    if refresh {
        let family_id = family_id.ok_or("Open the original box before refreshing its copies")?;
        refresh_copies(source, &mut result.proposal.document, family_id, cancel)?;
        result.proposal.document.validate()?;
    }
    Ok(result)
}

fn checkpoint(cancel: &CancellationToken) -> Result<(), String> {
    if cancel.is_cancelled() {
        Err("Box copy refresh cancelled".into())
    } else {
        Ok(())
    }
}

pub(crate) fn refresh_copies(
    source: &Document,
    target: &mut Document,
    family_id: &str,
    cancel: &CancellationToken,
) -> Result<(), String> {
    checkpoint(cancel)?;
    let family = target
        .box_families
        .iter()
        .find(|f| f.id == family_id)
        .cloned()
        .ok_or("Original box no longer exists")?;
    let topology = box_copies::topology_digest(&family);
    let members: BTreeMap<_, _> = family.members.iter().map(|m| (m.key.as_str(), m)).collect();
    let records: Vec<_> = source
        .box_copies
        .iter()
        .filter(|c| c.family_id == family_id)
        .cloned()
        .collect();
    if records.is_empty() {
        return Err("No recorded copies belong to this original box".into());
    }
    let ids: BTreeSet<_> = records.iter().map(|c| c.member.object_id).collect();
    if source
        .linked_artwork
        .iter()
        .any(|link| link.endpoint_ids().iter().any(|id| ids.contains(id)))
        || source.groups.iter().any(|g| {
            g.member_ids.iter().any(|id| ids.contains(id))
                && (g.source.is_some() || g.member_ids.iter().any(|id| !ids.contains(id)))
        })
    {
        return Err("Other artwork depends on a box copy; detach it before refreshing".into());
    }
    let mut policies = BTreeMap::new();
    for record in records {
        checkpoint(cancel)?;
        if record.topology_sha256 != topology {
            return Err("Box part topology changed; create new nested copies".into());
        }
        let policy = record
            .clearance
            .clone()
            .ok_or("Run nesting on these copies to record their clearance before refreshing")?;
        let old = source
            .objects
            .iter()
            .find(|o| o.id == record.member.object_id)
            .ok_or("A recorded box copy is missing; no copies were updated")?;
        if !box_copies::unchanged(old, &record.member)? {
            return Err(format!(
                "'{}' was modified; keep the edit or create new copies",
                old.name
            ));
        }
        let member = members
            .get(record.member.key.as_str())
            .ok_or("A copied part no longer exists in the original box")?;
        let generated = target
            .objects
            .iter()
            .find(|o| o.id == member.object_id)
            .ok_or("Updated original part is missing")?;
        let mut replacement = old.clone();
        replacement.geometry = generated.geometry.clone();
        replacement.node_coupling = generated.node_coupling.clone();
        let old_origin = record
            .member
            .nominal_origin_mm
            .ok_or("This copy has no source-position baseline; create new copies")?;
        let new_origin = member
            .nominal_origin_mm
            .ok_or("Updated box source-position baseline is missing")?;
        let scale = [
            old.size[0] / record.member.nominal_size_mm[0],
            old.size[1] / record.member.nominal_size_mm[1],
        ];
        replacement.origin = [
            old.origin[0] + (new_origin[0] - old_origin[0]) * scale[0],
            old.origin[1] + (new_origin[1] - old_origin[1]) * scale[1],
        ];
        replacement.size = [
            member.nominal_size_mm[0] * scale[0],
            member.nominal_size_mm[1] * scale[1],
        ];
        let object = target
            .objects
            .iter_mut()
            .find(|o| o.id == old.id)
            .ok_or("A copied part disappeared during proposal construction")?;
        *object = replacement;
        let copy = target
            .box_copies
            .iter_mut()
            .find(|c| c.member.object_id == old.id)
            .ok_or("Copy lineage disappeared during proposal construction")?;
        copy.member.geometry_sha256 = member.geometry_sha256.clone();
        copy.member.nominal_size_mm = member.nominal_size_mm;
        copy.member.nominal_origin_mm = member.nominal_origin_mm;
        policies.insert(old.id, policy);
    }
    verify_placement(target, &policies, cancel)
}

fn verify_placement(
    document: &Document,
    policies: &BTreeMap<u64, BoxCopyClearance>,
    cancel: &CancellationToken,
) -> Result<(), String> {
    // Cache exact/conservative certified regions once per affected Page. The
    // independent nesting verifier remains the narrow-phase authority.
    let affected_pages: BTreeSet<_> = document
        .objects
        .iter()
        .filter(|o| policies.contains_key(&o.id))
        .filter_map(|o| o.location.page_id())
        .collect();
    let mut material = BTreeMap::new();
    let mut vertex_count = 0usize;
    for object in &document.objects {
        checkpoint(cancel)?;
        if object.nesting_role != ArtworkNestingRole::Material
            || !object
                .location
                .page_id()
                .is_some_and(|p| affected_pages.contains(&p))
        {
            continue;
        }
        let regions = crate::nesting_host::box_refresh_regions(object)?;
        vertex_count = vertex_count
            .checked_add(
                regions
                    .iter()
                    .map(|r| r.outer.len() + r.holes.iter().map(Vec::len).sum::<usize>())
                    .sum::<usize>(),
            )
            .ok_or("Box copy footprint budget overflow")?;
        if vertex_count > 2_000_000 {
            return Err("Box copy footprint budget exceeded; refresh fewer copies".into());
        }
        material.insert(object.id, regions);
    }
    let mut by_page = BTreeMap::<u64, Vec<(u64, kurbo::Rect)>>::new();
    for object in document
        .objects
        .iter()
        .filter(|o| material.contains_key(&o.id))
    {
        if let Some(page) = object.location.page_id() {
            by_page
                .entry(page)
                .or_default()
                .push((object.id, object.bounds()));
        }
    }
    for entries in by_page.values_mut() {
        entries.sort_by(|a, b| a.1.x0.total_cmp(&b.1.x0));
    }
    let mut pairs = 0usize;
    for (&id, policy) in policies {
        checkpoint(cancel)?;
        let object = document
            .objects
            .iter()
            .find(|o| o.id == id)
            .ok_or("Copy is missing")?;
        let page = object
            .location
            .page_id()
            .and_then(|id| document.pages.iter().find(|p| p.id == id))
            .ok_or("Place copied parts on a Page before refreshing")?;
        let bounds = object.bounds();
        let margin = policy.margin_mm;
        if bounds.x0 < margin - 1e-8
            || bounds.y0 < margin - 1e-8
            || bounds.x1 > page.size[0] - margin + 1e-8
            || bounds.y1 > page.size[1] - margin + 1e-8
        {
            return Err(format!(
                "'{}' exceeds its Page margin; review nesting first",
                object.name
            ));
        }
        if object.nesting_role != ArtworkNestingRole::Material {
            continue;
        }
        let regions = material
            .get(&id)
            .ok_or("Refreshed material footprint is missing")?;
        if regions.is_empty() {
            return Err("A copied material part has no closed footprint".into());
        }
        let mut obstacles = Vec::new();
        let expanded = bounds.inflate(policy.spacing_mm + 0.002, policy.spacing_mm + 0.002);
        for &(other_id, other_bounds) in by_page.get(&page.id).into_iter().flatten() {
            checkpoint(cancel)?;
            if other_bounds.x0 > expanded.x1 {
                break;
            }
            if other_id == id || expanded.intersect(other_bounds).area() <= 0.0 {
                continue;
            }
            pairs += 1;
            if pairs > 100_000 {
                return Err("Box copy clearance review exceeds the pair budget".into());
            }
            obstacles.extend(material[&other_id].clone());
        }
        verify_fixed(object, regions.clone(), obstacles, page.size, policy)?;
    }
    checkpoint(cancel)
}

fn verify_fixed(
    object: &Object,
    regions: Vec<sparkline_nesting::Region>,
    obstacles: Vec<sparkline_nesting::Region>,
    size: [f64; 2],
    policy: &BoxCopyClearance,
) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use sparkline_nesting::*;
    let points: Vec<_> = regions.iter().flat_map(|r| &r.outer).collect();
    let x0 = points.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
    let y0 = points.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
    let x1 = points.iter().map(|p| p.x).fold(f64::NEG_INFINITY, f64::max);
    let y1 = points.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max);
    let area = |ring: &[Point]| {
        ring.iter()
            .zip(ring.iter().cycle().skip(1))
            .take(ring.len())
            .map(|(a, b)| a.x * b.y - b.x * a.y)
            .sum::<f64>()
            .abs()
            * 0.5
    };
    let material_area_mm2 = regions
        .iter()
        .map(|r| area(&r.outer) - r.holes.iter().map(|r| area(r)).sum::<f64>())
        .sum();
    let request = NestRequest {
        schema_version: SCHEMA_VERSION,
        operation_id: "box-refresh".into(),
        document_id: "immutable-box-proposal".into(),
        document_revision: 0,
        job_id: "box-refresh".into(),
        pieces: vec![Piece {
            clearance: Vec::new(),
            piece_id: "copy".into(),
            member_ids: vec![object.id.to_string()],
            group_id: None,
            regions,
            quantity: 1,
            pivot_mm: None,
            allowed_rotations_deg: vec![0.0],
        }],
        sheets: vec![Sheet {
            sheet_id: "page".into(),
            size_mm: size,
            quantity: 1,
            obstacles,
        }],
        options: NestOptions {
            prefer_common_lines: false,
            spacing_mm: policy.spacing_mm,
            edge_margin_mm: policy.margin_mm,
            allow_parts_in_holes: policy.parts_in_holes,
            ..NestOptions::default()
        },
        work_budget: WorkBudget::default(),
    };
    let outcome = NestOutcome {
        schema_version: SCHEMA_VERSION,
        operation_id: request.operation_id.clone(),
        document_id: request.document_id.clone(),
        document_revision: 0,
        request_sha256: format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&request).map_err(|e| e.to_string())?)
        ),
        solver_id: "fixed-box-copy-refresh".into(),
        complete: true,
        placements: vec![Placement {
            instance_id: "copy#1".into(),
            piece_id: "copy".into(),
            member_ids: vec![object.id.to_string()],
            sheet_instance_id: "page#1".into(),
            sheet_id: "page".into(),
            transform: RigidTransform {
                rotation_deg: 0.0,
                translation_mm: Point { x: 0.0, y: 0.0 },
            },
        }],
        unplaced: vec![],
        objective: Objective {
            shared_cut_mm: 0.0,
            pages_used: 1,
            placed_count: 1,
            total_count: 1,
            material_area_mm2,
            required_stock_area_mm2: (x1 - x0 + 2.0 * policy.margin_mm)
                * (y1 - y0 + 2.0 * policy.margin_mm),
            allocated_sheet_area_mm2: size[0] * size[1],
            used_envelope_area_mm2: (x1 - x0) * (y1 - y0),
        },
        candidates_tested: 0,
        verification: VerificationReceipt {
            verifier_id: String::new(),
            verified: false,
            minimum_clearance_mm: None,
            checked_pairs: 0,
        },
    };
    verify_outcome(&request, &outcome)
        .map(|_| ())
        .map_err(|error| {
            format!(
                "'{}': {error}; review nesting before refreshing",
                object.name
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::{
        box_copies::tests::{copy_part, fixture},
        BoxFamilyMember, Geometry, History, Op,
    };

    fn changed(source: &Document) -> Document {
        let mut d = source.clone();
        let id = d.box_families[0].members[0].object_id;
        let object = d.objects.iter_mut().find(|o| o.id == id).unwrap();
        object.size[0] = 32.123456789;
        object.geometry = Geometry::Path {
            ops: vec![
                Op::M([0.0, 0.0]),
                Op::L([1.0, 0.0]),
                Op::L([1.0, 1.0]),
                Op::L([0.0, 1.0]),
                Op::Z,
            ],
        };
        let member = BoxFamilyMember::capture(object).unwrap();
        d.box_families[0].members[0] = member;
        d
    }
    #[test]
    fn refresh_preserves_exact_pose_identity_style_assignments_scale_and_history() {
        let mut source = fixture();
        let id = source.objects[0].id;
        let copy = copy_part(&mut source, id);
        let object = source.objects.iter_mut().find(|o| o.id == copy).unwrap();
        object.size[0] *= 1.2;
        object.placement = object
            .placement
            .rotate_about_world(0.12, kurbo::Point::new(120.0, 120.0))
            .unwrap();
        object.color = [12, 34, 56];
        object.name = "Custom copy".into();
        object.processing_assigned = false;
        let before = object.clone();
        let mut next = changed(&source);
        refresh_copies(
            &source,
            &mut next,
            "fixture-family",
            &CancellationToken::new(),
        )
        .unwrap();
        let after = next.objects.iter().find(|o| o.id == copy).unwrap();
        assert_eq!(after.placement, before.placement);
        assert_eq!(after.location, before.location);
        assert_eq!(after.color, before.color);
        assert_eq!(after.layer_id, before.layer_id);
        assert_eq!(after.name, before.name);
        assert_eq!(after.processing_assigned, before.processing_assigned);
        assert!((after.size[0] - 32.123456789 * 1.2).abs() < 1e-12);
        assert_eq!(next.box_copies[0].member.nominal_size_mm[0], 32.123456789);
        next.validate().unwrap();
        let mut history = History::default();
        history.record(source.clone(), &next);
        let expected = next.clone();
        history.undo(&mut next);
        assert_eq!(next, source);
        history.redo(&mut next);
        assert_eq!(next, expected);
        let path =
            std::env::temp_dir().join(format!("sparkline-box204-{}.spark", std::process::id()));
        let saved = next.save_as_current(&path).unwrap();
        let loaded = Document::load(&path).unwrap();
        assert_eq!(saved, loaded);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn modified_missing_topology_and_unrecorded_clearance_refuse_without_touching_source() {
        let mut source = fixture();
        let id = source.objects[0].id;
        let copy = copy_part(&mut source, id);
        let unchanged = source.clone();
        let mut edited = source.clone();
        edited
            .objects
            .iter_mut()
            .find(|o| o.id == copy)
            .unwrap()
            .geometry = Geometry::Ellipse;
        assert!(refresh_copies(
            &edited,
            &mut changed(&edited),
            "fixture-family",
            &CancellationToken::new()
        )
        .unwrap_err()
        .contains("modified"));
        let mut missing = source.clone();
        missing.objects.retain(|o| o.id != copy);
        assert!(refresh_copies(
            &missing,
            &mut changed(&missing),
            "fixture-family",
            &CancellationToken::new()
        )
        .unwrap_err()
        .contains("missing"));
        let mut next = changed(&source);
        next.box_families[0].members.pop();
        assert!(refresh_copies(
            &source,
            &mut next,
            "fixture-family",
            &CancellationToken::new()
        )
        .unwrap_err()
        .contains("topology"));
        let mut no_policy = source.clone();
        no_policy.box_copies[0].clearance = None;
        assert!(refresh_copies(
            &no_policy,
            &mut changed(&no_policy),
            "fixture-family",
            &CancellationToken::new()
        )
        .unwrap_err()
        .contains("Run nesting"));
        assert_eq!(source, unchanged);
    }
    #[test]
    fn growth_outside_page_or_into_material_or_required_spacing_refuses() {
        let mut source = fixture();
        let id = source.objects[0].id;
        let copy = copy_part(&mut source, id);
        let mut overflow = changed(&source);
        let original = overflow.box_families[0].members[0].object_id;
        overflow
            .objects
            .iter_mut()
            .find(|o| o.id == original)
            .unwrap()
            .size[0] = 400.0;
        overflow.box_families[0].members[0].nominal_size_mm[0] = 400.0;
        assert!(refresh_copies(
            &source,
            &mut overflow,
            "fixture-family",
            &CancellationToken::new()
        )
        .unwrap_err()
        .contains("Page margin"));
        source.add(
            "Obstacle",
            Geometry::Rectangle,
            [141.0, 110.0],
            [10.0, 20.0],
        );
        assert!(refresh_copies(
            &source,
            &mut changed(&source),
            "fixture-family",
            &CancellationToken::new()
        )
        .is_err());
        let obstacle = source.objects.last_mut().unwrap();
        obstacle.origin = [143.0, 110.0];
        assert!(refresh_copies(
            &source,
            &mut changed(&source),
            "fixture-family",
            &CancellationToken::new()
        )
        .unwrap_err()
        .contains("spacing"));
        assert_eq!(
            source.objects.iter().find(|o| o.id == copy).unwrap().size,
            [30.0, 20.0]
        );
    }
    #[test]
    fn source_mark_origin_changes_follow_copied_panel_without_moving_its_pose() {
        let mut source = fixture();
        let id = source.objects[0].id;
        let copy = copy_part(&mut source, id);
        let old = source
            .objects
            .iter()
            .find(|o| o.id == copy)
            .unwrap()
            .clone();
        let mut next = changed(&source);
        let original = next.objects.iter_mut().find(|o| o.id == id).unwrap();
        original.origin[0] += 2.0;
        next.box_families[0].members[0].nominal_origin_mm = Some([2.0, 0.0]);
        refresh_copies(
            &source,
            &mut next,
            "fixture-family",
            &CancellationToken::new(),
        )
        .unwrap();
        let result = next.objects.iter().find(|o| o.id == copy).unwrap();
        assert_eq!(result.origin[0], old.origin[0] + 2.0);
        assert_eq!(result.placement, old.placement);
    }
    #[test]
    fn material_in_hole_uses_the_recorded_policy_and_cancel_refuses() {
        let mut source = fixture();
        let id = source.objects[0].id;
        let copy = copy_part(&mut source, id);
        source.add(
            "Ring obstacle",
            Geometry::Path {
                ops: vec![
                    Op::M([0.0, 0.0]),
                    Op::L([1.0, 0.0]),
                    Op::L([1.0, 1.0]),
                    Op::L([0.0, 1.0]),
                    Op::Z,
                    Op::M([0.1, 0.1]),
                    Op::L([0.1, 0.9]),
                    Op::L([0.9, 0.9]),
                    Op::L([0.9, 0.1]),
                    Op::Z,
                ],
            },
            [90.0, 90.0],
            [80.0, 70.0],
        );
        assert!(refresh_copies(
            &source,
            &mut changed(&source),
            "fixture-family",
            &CancellationToken::new()
        )
        .is_err());
        source.box_copies[0]
            .clearance
            .as_mut()
            .unwrap()
            .parts_in_holes = true;
        refresh_copies(
            &source,
            &mut changed(&source),
            "fixture-family",
            &CancellationToken::new(),
        )
        .unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(
            refresh_copies(&source, &mut changed(&source), "fixture-family", &cancel)
                .unwrap_err()
                .contains("cancelled")
        );
        assert!(crate::box_family_host::selected_family(&source, &[copy])
            .unwrap_err()
            .contains("original"));
    }
}
