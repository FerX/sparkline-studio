//! Atomic adoption of native source-curve path proposals.
use crate::path_editing::PathEditProposal;

pub(crate) fn adopt_paths(
    doc: &mut crate::document::Document,
    proposal: &PathEditProposal,
) -> Result<(), String> {
    let unique: std::collections::HashSet<_> = proposal.source_ids.iter().copied().collect();
    if unique.len() != proposal.source_ids.len()
        || proposal
            .source_ids
            .iter()
            .any(|id| !doc.objects.iter().any(|object| object.id == *id))
    {
        return Err("Path sources are missing or duplicated".into());
    }
    let source_policies = proposal
        .source_ids
        .iter()
        .map(|id| {
            doc.objects
                .iter()
                .find(|object| object.id == *id)
                .expect("sources checked")
                .processing_policy
        })
        .collect::<Vec<_>>();
    let policy = if source_policies.len() == 1 {
        source_policies[0]
    } else {
        crate::document::ArtworkProcessingPolicy::combine_for_geometry(source_policies)
            .map_err(str::to_owned)?
    };
    adopt_paths_with_policies(doc, proposal, &vec![policy; proposal.replacements.len()])
}

/// Caller supplies policies from independently validated per-output contributor sets.
pub(crate) fn adopt_paths_with_policies(
    doc: &mut crate::document::Document,
    proposal: &PathEditProposal,
    policies: &[crate::document::ArtworkProcessingPolicy],
) -> Result<(), String> {
    let unique: std::collections::HashSet<_> = proposal.source_ids.iter().copied().collect();
    if unique.len() != proposal.source_ids.len()
        || proposal
            .source_ids
            .iter()
            .any(|id| !doc.objects.iter().any(|object| object.id == *id))
        || policies.len() != proposal.replacements.len()
    {
        return Err("Path sources or output policies are incomplete".into());
    }
    let mut draft = doc.clone();
    adopt_paths_draft(&mut draft, proposal, policies)?;
    draft.validate()?;
    *doc = draft;
    Ok(())
}

fn adopt_paths_draft(
    doc: &mut crate::document::Document,
    proposal: &PathEditProposal,
    policies: &[crate::document::ArtworkProcessingPolicy],
) -> Result<(), String> {
    let first_id = *proposal
        .source_ids
        .first()
        .ok_or("Path proposal has no source object")?;
    let template = doc
        .objects
        .iter()
        .find(|object| object.id == first_id)
        .cloned()
        .ok_or("Path source no longer exists")?;
    use crate::document::ArtworkNestingRole;
    let role_sources = doc
        .objects
        .iter()
        .filter(|o| proposal.source_ids.contains(&o.id));
    if role_sources.clone().any(|o| {
        matches!(
            o.nesting_role,
            ArtworkNestingRole::NoGo | ArtworkNestingRole::CutoutPart
        )
    }) && role_sources
        .into_iter()
        .any(|o| o.nesting_role != template.nesting_role)
    {
        return Err("Path sources must share the same no-go or usable cut-out role".into());
    }
    let removed = proposal
        .source_ids
        .iter()
        .copied()
        .skip(1)
        .collect::<std::collections::HashSet<_>>();
    doc.objects.retain(|object| !removed.contains(&object.id));
    for group in &mut doc.groups {
        group.member_ids.retain(|id| !removed.contains(id));
    }
    let first = doc
        .objects
        .iter_mut()
        .find(|object| object.id == first_id)
        .ok_or("Path source no longer exists")?;
    crate::commands::replace_path(
        first,
        proposal
            .replacements
            .first()
            .cloned()
            .ok_or("Path proposal is empty")?,
    )?;
    first.processing_policy = policies[0];
    first.content_source = None;
    first.manual_bridge_anchors.clear();
    let mut created_ids = vec![first_id];
    for (index, path) in proposal.replacements.iter().skip(1).cloned().enumerate() {
        let mut object = template.clone();
        object.id = doc.next_id;
        doc.next_id = doc
            .next_id
            .checked_add(1)
            .ok_or("Object identity space exhausted")?;
        object.name = format!("{} {}", template.name, index + 2);
        object.processing_policy = policies[index + 1];
        object.content_source = None;
        object.manual_bridge_anchors.clear();
        crate::commands::replace_path(&mut object, path)?;
        created_ids.push(object.id);
        doc.objects.push(object);
    }
    for group in &mut doc.groups {
        if let Some(index) = group.member_ids.iter().position(|id| *id == first_id) {
            group
                .member_ids
                .splice(index..=index, created_ids.iter().copied());
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRef {
    pub object_id: u64,
    pub node_version: String,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Edit {
    Join {
        others: Vec<SourceRef>,
    },
    SetManualBridges {
        anchors_mm: Vec<[f64; 2]>,
    },
    RoundCorners {
        radius_mm: f64,
    },
    RoundCorner {
        target: super::path_corners::Target,
        radius_mm: f64,
    },
    Trim {
        cutters: Vec<SourceRef>,
        picked_mm: [f64; 2],
    },
    TrimExtend {
        boundary: SourceRef,
        endpoint: crate::path_editing::Endpoint,
    },
    Split {
        subpath: usize,
        segment: usize,
        t: f64,
    },
    Stretch {
        bounds_mm: [f64; 4],
        delta_mm: [f64; 2],
    },
}

#[derive(Clone, Copy, Debug, Default)]
pub struct AdoptionOptions {
    pub convert_to_contours: bool,
    pub clear_manual_bridges: bool,
}

pub fn edit(
    source: &crate::document::Document,
    object_id: u64,
    expected_version: &str,
    options: AdoptionOptions,
    edit: &Edit,
    tolerance_mm: f64,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<super::Proposal, String> {
    use crate::path_editing::{PathEditRequest, PathSource, SegmentLocation};
    let checkpoint = || {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            Err("Path edit cancelled".to_string())
        } else {
            Ok(())
        }
    };
    let snapshot = super::node_editing::snapshot(source, object_id, cancel)?;
    if snapshot.version != expected_version {
        return Err("Path source changed; read fresh nodes before editing".into());
    }
    if snapshot.requires_unlink {
        return Err("Unlink generated artwork explicitly before editing paths".into());
    }
    let metadata_only = matches!(edit, Edit::SetManualBridges { .. });
    if !metadata_only && snapshot.requires_conversion && !options.convert_to_contours {
        return Err("Explicit conversion to contours is required".into());
    }
    if !metadata_only && snapshot.manual_bridge_count > 0 && !options.clear_manual_bridges {
        return Err(
            "Explicit consent to clear manual bridges is required for path replacement".into(),
        );
    }
    let object = source
        .objects
        .iter()
        .find(|object| object.id == object_id)
        .ok_or("Path source no longer exists")?;
    let path = PathSource {
        object_id,
        path: object.path(),
    };
    if let Edit::SetManualBridges { anchors_mm } = edit {
        if anchors_mm.len() > 100 || !anchors_mm.iter().flatten().all(|value| value.is_finite()) {
            return Err("Manual bridges require at most100 finite owner-frame anchors".into());
        }
        let mut proposal = crate::path_editing::manual_bridges(
            &path,
            &[],
            crate::path_editing::BridgeEdit::Clear,
            tolerance_mm,
        )?;
        for anchor in anchors_mm {
            checkpoint()?;
            proposal = crate::path_editing::manual_bridges(
                &path,
                &proposal.bridge_anchors,
                crate::path_editing::BridgeEdit::Add(kurbo::Point::new(anchor[0], anchor[1])),
                tolerance_mm,
            )?;
        }
        let mut draft = source.clone();
        adopt_bridge_anchors(&mut draft, &proposal)?;
        checkpoint()?;
        return Ok(super::Proposal {
            document: draft,
            selection: vec![object_id],
        });
    }
    let reference_source = |reference: &SourceRef| -> Result<PathSource, String> {
        if reference.object_id == object_id {
            return Err("Path reference must differ from the edited target".into());
        }
        let reference_snapshot =
            super::node_editing::snapshot(source, reference.object_id, cancel)?;
        if reference_snapshot.version != reference.node_version {
            return Err(
                "Path reference changed; read fresh nodes for every cutter/boundary".into(),
            );
        }
        let reference_object = source
            .objects
            .iter()
            .find(|candidate| candidate.id == reference.object_id)
            .ok_or("Path reference no longer exists")?;
        if reference_object.location != object.location {
            return Err("Path references must share the target owner frame".into());
        }
        Ok(PathSource {
            object_id: reference.object_id,
            path: reference_object.path(),
        })
    };
    if matches!(edit, Edit::RoundCorners { .. } | Edit::RoundCorner { .. }) {
        let paths = vec![path.path];
        let replacements = if let Edit::RoundCorner { target, radius_mm } = edit {
            vec![super::path_corners::propose(
                &paths[0],
                target,
                *radius_mm,
                tolerance_mm,
                cancel,
            )?]
        } else {
            let Edit::RoundCorners { radius_mm } = edit else {
                unreachable!()
            };
            let selected = crate::corner_rounding::candidates(&paths, tolerance_mm, cancel)
                .map_err(|e| e.to_string())?
                .iter()
                .filter(|corner| corner.support == crate::corner_rounding::CornerSupport::Supported)
                .map(|corner| corner.id)
                .collect();
            let rounded = crate::corner_rounding::propose(
                &paths,
                &selected,
                *radius_mm,
                tolerance_mm,
                cancel,
            )
            .map_err(|e| e.to_string())?;
            rounded.paths
        };
        checkpoint()?;
        let mut draft = source.clone();
        adopt_paths(
            &mut draft,
            &crate::path_editing::PathEditProposal {
                source_ids: vec![object_id],
                replacements,
                removed: vec![],
                bridge_anchors: vec![],
                tolerance_mm,
                diagnostics: vec![],
            },
        )?;
        checkpoint()?;
        return Ok(super::Proposal {
            document: draft,
            selection: vec![object_id],
        });
    }
    let request = match edit {
        Edit::Join { others } => {
            if others.is_empty() || others.len() > 999 {
                return Err("Join requires between2and1000 unique vector sources".into());
            }
            let mut ids = std::collections::HashSet::from([object_id]);
            let mut sources = vec![path];
            for reference in others {
                checkpoint()?;
                if !ids.insert(reference.object_id) {
                    return Err("Join sources must be unique".into());
                }
                let other = super::node_editing::snapshot(source, reference.object_id, cancel)?;
                if other.requires_unlink {
                    return Err("Unlink every generated Join source explicitly".into());
                }
                if other.requires_conversion && !options.convert_to_contours {
                    return Err("Explicit conversion is required for every Join source".into());
                }
                if other.manual_bridge_count > 0 && !options.clear_manual_bridges {
                    return Err("Explicit bridge clearing is required for every Join source".into());
                }
                sources.push(reference_source(reference)?);
            }
            PathEditRequest::Join {
                sources,
                tolerance_mm,
            }
        }
        Edit::SetManualBridges { .. } => unreachable!("Bridge metadata adopted above"),
        Edit::RoundCorners { .. } | Edit::RoundCorner { .. } => {
            unreachable!("Rounded paths are adopted above")
        }
        Edit::Trim { cutters, picked_mm } => {
            if cutters.is_empty() || cutters.len() > 100 {
                return Err("Trim requires between 1 and 100 cutter objects".into());
            }
            let mut ids = std::collections::HashSet::new();
            let cutters = cutters
                .iter()
                .map(|reference| {
                    if !ids.insert(reference.object_id) {
                        return Err("Trim cutters must be unique".into());
                    }
                    reference_source(reference)
                })
                .collect::<Result<Vec<_>, String>>()?;
            PathEditRequest::Trim {
                target: path,
                cutters,
                picked: kurbo::Point::new(picked_mm[0], picked_mm[1]),
                tolerance_mm,
            }
        }
        Edit::TrimExtend { boundary, endpoint } => PathEditRequest::TrimExtend {
            target: path,
            boundary: reference_source(boundary)?,
            endpoint: *endpoint,
            tolerance_mm,
        },
        Edit::Split {
            subpath,
            segment,
            t,
        } => PathEditRequest::Split {
            source: path,
            location: SegmentLocation {
                subpath: *subpath,
                segment: *segment,
                t: *t,
            },
            tolerance_mm,
        },
        Edit::Stretch {
            bounds_mm,
            delta_mm,
        } => {
            if !bounds_mm
                .iter()
                .chain(delta_mm.iter())
                .all(|value| value.is_finite())
                || bounds_mm[0] >= bounds_mm[2]
                || bounds_mm[1] >= bounds_mm[3]
            {
                return Err(
                    "Stretch requires finite ordered nonempty bounds and displacement".into(),
                );
            }
            PathEditRequest::Stretch {
                source: path,
                selection: kurbo::Rect::new(bounds_mm[0], bounds_mm[1], bounds_mm[2], bounds_mm[3]),
                delta: kurbo::Vec2::new(delta_mm[0], delta_mm[1]),
                tolerance_mm,
            }
        }
    };
    checkpoint()?;
    let proposal = crate::path_editing::evaluate(&request, cancel)?;
    checkpoint()?;
    let mut draft = source.clone();
    adopt_paths(&mut draft, &proposal)?;
    checkpoint()?;
    let old_ids = source
        .objects
        .iter()
        .map(|object| object.id)
        .collect::<std::collections::HashSet<_>>();
    let selection = draft
        .objects
        .iter()
        .filter(|object| object.id == object_id || !old_ids.contains(&object.id))
        .map(|object| object.id)
        .collect();
    Ok(super::Proposal {
        document: draft,
        selection,
    })
}

/// Native bridge proposals change metadata only, retaining editable geometry/source.
pub(crate) fn adopt_bridge_anchors(
    document: &mut crate::document::Document,
    proposal: &PathEditProposal,
) -> Result<(), String> {
    if proposal.source_ids.len() != 1 || proposal.bridge_anchors.len() > 100 {
        return Err("Bridge proposal requires one source and at most100anchors".into());
    }
    let mut draft = document.clone();
    let object = draft
        .objects
        .iter_mut()
        .find(|o| o.id == proposal.source_ids[0])
        .ok_or("Bridge source no longer exists")?;
    let inverse = object.placement.inverse().map_err(|e| e.to_string())?;
    object.manual_bridge_anchors = proposal
        .bridge_anchors
        .iter()
        .map(|point| {
            let local = inverse.map_point(*point);
            [local.x, local.y]
        })
        .collect();
    draft.validate()?;
    *document = draft;
    Ok(())
}
