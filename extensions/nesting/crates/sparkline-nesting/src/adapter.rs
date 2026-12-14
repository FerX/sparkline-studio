//! Host-facing capture adapter. It deliberately has no dependency on the app.
use crate::dto::*;
use crate::service::NestError;

#[derive(Clone, Debug)]
pub struct CapturedNestSnapshot {
    pub operation_id: String,
    pub document_id: String,
    pub document_revision: u64,
    pub job_id: String,
    pub pieces: Vec<Piece>,
    pub sheets: Vec<Sheet>,
}

impl CapturedNestSnapshot {
    pub fn into_request(
        self,
        options: NestOptions,
        work_budget: WorkBudget,
    ) -> Result<NestRequest, NestError> {
        if self.operation_id.is_empty() || self.document_id.is_empty() || self.job_id.is_empty() {
            return Err(NestError::InvalidInput(
                "capture requires stable operation, document and job IDs".into(),
            ));
        }
        Ok(NestRequest {
            schema_version: SCHEMA_VERSION,
            operation_id: self.operation_id,
            document_id: self.document_id,
            document_revision: self.document_revision,
            job_id: self.job_id,
            pieces: self.pieces,
            sheets: self.sheets,
            options,
            work_budget,
        })
    }
}

pub fn outcome_is_fresh(outcome: &NestOutcome, document_id: &str, revision: u64) -> bool {
    outcome.document_id == document_id && outcome.document_revision == revision
}

#[derive(Clone, Debug, PartialEq)]
pub struct HostPlacementCommand {
    pub instance_id: String,
    pub source_piece_id: String,
    pub source_member_ids: Vec<String>,
    pub target_sheet_instance_id: String,
    pub transform: RigidTransform,
}

/// Performs admission only. The host still owns its clone/page/undo transaction.
pub fn prepare_apply(
    outcome: &NestOutcome,
    document_id: &str,
    revision: u64,
    available_member_ids: &std::collections::HashSet<String>,
) -> Result<Vec<HostPlacementCommand>, NestError> {
    if !outcome.verification.verified {
        return Err(NestError::Verification(
            "proposal lacks an independent verification receipt".into(),
        ));
    }
    if !outcome_is_fresh(outcome, document_id, revision) {
        return Err(NestError::InvalidInput(
            "document revision changed; calculate nesting again".into(),
        ));
    }
    if !outcome.complete {
        return Err(NestError::InvalidInput(
            "partial proposal requires an explicit host policy before Apply".into(),
        ));
    }
    let mut commands = Vec::with_capacity(outcome.placements.len());
    for placement in &outcome.placements {
        if placement
            .member_ids
            .iter()
            .any(|id| !available_member_ids.contains(id))
        {
            return Err(NestError::InvalidInput(format!(
                "{} source membership is stale",
                placement.instance_id
            )));
        }
        commands.push(HostPlacementCommand {
            instance_id: placement.instance_id.clone(),
            source_piece_id: placement.piece_id.clone(),
            source_member_ids: placement.member_ids.clone(),
            target_sheet_instance_id: placement.sheet_instance_id.clone(),
            transform: placement.transform,
        });
    }
    Ok(commands)
}
