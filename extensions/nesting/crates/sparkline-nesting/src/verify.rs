use crate::dto::*;
use crate::geom::{bounds, material_polygon, transform_region, EPS, OVERLAP_AREA_EPS};
use geo::{Area, BooleanOps, Distance, Euclidean};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum VerificationError {
    #[error("invalid request: {0}")]
    Input(String),
    #[error("identity mismatch: {0}")]
    Identity(String),
    #[error("forbidden transform: {0}")]
    Transform(String),
    #[error("containment failed: {0}")]
    Containment(String),
    #[error("collision or spacing failed: {0}")]
    Collision(String),
    #[error("completion policy failed: {0}")]
    Completion(String),
}

pub fn verify_outcome(
    request: &NestRequest,
    outcome: &NestOutcome,
) -> Result<VerificationReceipt, VerificationError> {
    crate::service::validate_request(request)
        .map_err(|e| VerificationError::Input(e.to_string()))?;
    for region in request
        .pieces
        .iter()
        .flat_map(|piece| piece.footprint())
        .chain(
            request
                .sheets
                .iter()
                .flat_map(|sheet| sheet.obstacles.iter()),
        )
    {
        crate::analytic::verify_conservative_proxy(region)
            .map_err(|e| VerificationError::Input(e.to_string()))?;
    }
    verify_outcome_prevalidated(request, outcome)
}

/// Runs the independent placement checks after the service has already performed
/// checkpoint-aware input and analytic-certificate verification.
pub(crate) fn verify_outcome_prevalidated(
    request: &NestRequest,
    outcome: &NestOutcome,
) -> Result<VerificationReceipt, VerificationError> {
    if outcome.operation_id != request.operation_id
        || outcome.document_id != request.document_id
        || outcome.document_revision != request.document_revision
    {
        return Err(VerificationError::Identity(
            "request ownership/revision changed".into(),
        ));
    }
    let bytes =
        serde_json::to_vec(request).map_err(|e| VerificationError::Identity(e.to_string()))?;
    if outcome.request_sha256 != format!("{:x}", Sha256::digest(bytes)) {
        return Err(VerificationError::Identity(
            "request fingerprint changed".into(),
        ));
    }
    let pieces: HashMap<_, _> = request
        .pieces
        .iter()
        .map(|p| (p.piece_id.as_str(), p))
        .collect();
    let mut sheets = HashMap::new();
    for sheet in &request.sheets {
        for i in 0..sheet.quantity.min(request.options.max_pages) {
            sheets.insert(
                format!("{}#{}", sheet.sheet_id, i + 1),
                (
                    sheet,
                    sheet
                        .obstacles
                        .iter()
                        .cloned()
                        .map(|region| {
                            let b = bounds(std::slice::from_ref(&region));
                            (region, b)
                        })
                        .collect::<Vec<_>>(),
                ),
            );
        }
    }
    let expected: HashSet<_> = request
        .pieces
        .iter()
        .flat_map(|p| (0..p.quantity).map(move |i| format!("{}#{}", p.piece_id, i + 1)))
        .collect();
    let mut seen = HashSet::new();
    let mut checked = 0;
    let mut min_clearance: Option<f64> = None;
    let mut used_sheets = HashSet::new();
    let mut allocated_sheet_area_mm2 = 0.0;
    let mut material_area = 0.0;
    let mut envelope: HashMap<String, [f64; 4]> = HashMap::new();
    for placement in &outcome.placements {
        if !seen.insert(placement.instance_id.clone()) || !expected.contains(&placement.instance_id)
        {
            return Err(VerificationError::Identity(format!(
                "duplicate/unknown {}",
                placement.instance_id
            )));
        }
        let piece = pieces
            .get(placement.piece_id.as_str())
            .ok_or_else(|| VerificationError::Identity(placement.piece_id.clone()))?;
        if piece.member_ids != placement.member_ids {
            return Err(VerificationError::Identity(format!(
                "{} members changed",
                placement.instance_id
            )));
        }
        if !piece
            .allowed_rotations_deg
            .iter()
            .any(|a| angle_eq(*a, placement.transform.rotation_deg))
        {
            return Err(VerificationError::Transform(format!(
                "{} uses rotation {}",
                placement.instance_id, placement.transform.rotation_deg
            )));
        }
        if !placement.transform.translation_mm.x.is_finite()
            || !placement.transform.translation_mm.y.is_finite()
        {
            return Err(VerificationError::Transform(format!(
                "{} has non-finite translation",
                placement.instance_id
            )));
        }
        let (sheet, occupied) = sheets
            .get_mut(&placement.sheet_instance_id)
            .ok_or_else(|| {
                VerificationError::Identity(format!(
                    "unknown sheet instance {}",
                    placement.sheet_instance_id
                ))
            })?;
        if sheet.sheet_id != placement.sheet_id {
            return Err(VerificationError::Identity(format!(
                "{} sheet identity mismatch",
                placement.instance_id
            )));
        }
        let pivot = piece.pivot_mm.unwrap_or(Point { x: 0.0, y: 0.0 });
        // Containment and spacing cover material and clearance alike.
        let transformed: Vec<_> = piece
            .footprint()
            .map(|r| transform_region(r, pivot, placement.transform))
            .collect();
        if used_sheets.insert(placement.sheet_instance_id.clone()) {
            allocated_sheet_area_mm2 += sheet.size_mm[0] * sheet.size_mm[1];
        }
        material_area += piece
            .regions
            .iter()
            .map(crate::geom::region_area)
            .sum::<f64>();
        let b = bounds(&transformed);
        envelope
            .entry(placement.sheet_instance_id.clone())
            .and_modify(|v| {
                v[0] = v[0].min(b[0]);
                v[1] = v[1].min(b[1]);
                v[2] = v[2].max(b[2]);
                v[3] = v[3].max(b[3]);
            })
            .or_insert(b);
        let m = request.options.edge_margin_mm;
        if b[0] < m - EPS
            || b[1] < m - EPS
            || b[2] > sheet.size_mm[0] - m + EPS
            || b[3] > sheet.size_mm[1] - m + EPS
        {
            return Err(VerificationError::Containment(
                placement.instance_id.clone(),
            ));
        }
        for candidate in &transformed {
            let a = bounds(std::slice::from_ref(candidate));
            let cp = material_polygon(candidate, request.options.allow_parts_in_holes);
            for (other, b) in occupied.iter() {
                checked += 1;
                let dx = (a[0] - b[2]).max(b[0] - a[2]).max(0.0);
                let dy = (a[1] - b[3]).max(b[1] - a[3]).max(0.0);
                let separation = dx.hypot(dy);
                if separation > 0.0
                    && separation + EPS >= request.options.spacing_mm
                    && min_clearance.is_some_and(|known| separation >= known)
                {
                    continue;
                }
                let op = material_polygon(other, request.options.allow_parts_in_holes);
                let overlap = if separation == 0.0 {
                    cp.intersection(&op).unsigned_area()
                } else {
                    0.0
                };
                if overlap > OVERLAP_AREA_EPS {
                    return Err(VerificationError::Collision(format!(
                        "{} overlaps by {} mm2",
                        placement.instance_id, overlap
                    )));
                }
                let distance = Euclidean::distance(&cp, &op);
                min_clearance = Some(min_clearance.map_or(distance, |v| v.min(distance)));
                if distance + EPS < request.options.spacing_mm {
                    return Err(VerificationError::Collision(format!(
                        "{} clearance {} < {}",
                        placement.instance_id, distance, request.options.spacing_mm
                    )));
                }
            }
        }
        occupied.extend(transformed.into_iter().map(|region| {
            let b = bounds(std::slice::from_ref(&region));
            (region, b)
        }));
    }
    for item in &outcome.unplaced {
        if !seen.insert(item.instance_id.clone()) || !expected.contains(&item.instance_id) {
            return Err(VerificationError::Identity(format!(
                "duplicate/unknown unplaced {}",
                item.instance_id
            )));
        }
    }
    if seen != expected {
        return Err(VerificationError::Completion(
            "each expanded instance must occur exactly once".into(),
        ));
    }
    if outcome.complete != outcome.unplaced.is_empty() {
        return Err(VerificationError::Completion(
            "complete flag disagrees with unplaced list".into(),
        ));
    }
    if request.options.incomplete_policy == IncompletePolicy::RejectPartial
        && !outcome.unplaced.is_empty()
        && !outcome.placements.is_empty()
    {
        return Err(VerificationError::Completion(
            "partial output returned for reject_partial".into(),
        ));
    }
    let shared = if request.options.prefer_common_lines {
        crate::contacts::outcome_length(request, &outcome.placements, &|| Ok(()))
            .map_err(|error| VerificationError::Completion(error.to_string()))?
    } else {
        0.0
    };
    if !outcome.objective.shared_cut_mm.is_finite()
        || (outcome.objective.shared_cut_mm - shared).abs() > 1e-7
        || outcome.objective.placed_count != outcome.placements.len()
        || outcome.objective.total_count != expected.len()
        || outcome.objective.pages_used != used_sheets.len() as u32
        || (outcome.objective.material_area_mm2 - material_area).abs() > 1e-7
        || (outcome.objective.required_stock_area_mm2
            - envelope
                .values()
                .map(|b| {
                    let margin = request.options.edge_margin_mm * 2.0;
                    (b[2] - b[0] + margin) * (b[3] - b[1] + margin)
                })
                .sum::<f64>())
        .abs()
            > 1e-7
        || (outcome.objective.allocated_sheet_area_mm2 - allocated_sheet_area_mm2).abs() > 1e-7
        || (outcome.objective.used_envelope_area_mm2
            - envelope
                .values()
                .map(|b| (b[2] - b[0]) * (b[3] - b[1]))
                .sum::<f64>())
        .abs()
            > 1e-7
    {
        return Err(VerificationError::Completion(
            "objective counts disagree with result".into(),
        ));
    }
    Ok(VerificationReceipt {
        verifier_id: "sparkline-geo-f64/0.1.0".into(),
        verified: true,
        minimum_clearance_mm: min_clearance,
        checked_pairs: checked,
    })
}

fn angle_eq(a: f64, b: f64) -> bool {
    ((a - b + 180.0).rem_euclid(360.0) - 180.0).abs() < 1e-8
}
