use crate::{
    cancel::CancellationToken,
    coupon::{self, CouponRequest},
    error::BoxError,
    generator,
    migration::migrate_legacy_json,
    types::{BoxProposal, Contour, GenerateRequest, SemanticMark},
};
use serde::{Deserialize, Serialize};

/// Host-facing pure adapter. The host owns worker scheduling, freshness checks,
/// document transactions, layer assignment and file publication.
pub trait BoxDesignService: Send + Sync {
    fn generate(
        &self,
        request: &GenerateRequest,
        cancel: &CancellationToken,
    ) -> Result<BoxProposal, BoxError>;
}

#[derive(Default)]
pub struct RustBoxDesignService;
impl BoxDesignService for RustBoxDesignService {
    fn generate(
        &self,
        request: &GenerateRequest,
        cancel: &CancellationToken,
    ) -> Result<BoxProposal, BoxError> {
        generator::generate(request, cancel)
    }
}

#[derive(Clone, Debug)]
pub struct PublicationGuard<'a> {
    pub document_id: &'a str,
    pub document_revision: u64,
    pub generation: u64,
}
impl PublicationGuard<'_> {
    pub fn accepts(&self, p: &BoxProposal) -> bool {
        self.document_id == p.document_id
            && self.document_revision == p.document_revision
            && self.generation == p.generation
    }
}

/// Host-neutral atomic publication payload. Every item retains its owning panel so
/// assembly references cannot be detached by a document or nesting adapter.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PreparedPublication {
    pub proposal: BoxProposal,
    pub items: Vec<PublicationItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PublicationItem {
    pub id: String,
    pub panel_id: String,
    pub source_id: String,
    pub role: ProcessingRole,
    pub geometry: PublicationGeometry,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProcessingRole {
    Cut,
    Marking,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PublicationGeometry {
    Contour { contour: Contour },
    Mark { mark: SemanticMark },
}

#[derive(Default)]
pub struct BoxHostAdapter {
    service: RustBoxDesignService,
}

impl BoxHostAdapter {
    pub fn prepare_current_json(
        &self,
        payload: &str,
        cancel: &CancellationToken,
    ) -> Result<PreparedPublication, BoxError> {
        let request: GenerateRequest = serde_json::from_str(payload)
            .map_err(|error| BoxError::input("request", error.to_string()))?;
        self.prepare(&request, cancel)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_legacy_json(
        &self,
        payload: &str,
        operation_id: &str,
        document_id: &str,
        document_revision: u64,
        generation: u64,
        cancel: &CancellationToken,
    ) -> Result<PreparedPublication, BoxError> {
        let request = migrate_legacy_json(
            payload,
            operation_id,
            document_id,
            document_revision,
            generation,
        )?;
        self.prepare(&request, cancel)
    }

    pub fn prepare(
        &self,
        request: &GenerateRequest,
        cancel: &CancellationToken,
    ) -> Result<PreparedPublication, BoxError> {
        let proposal = self.service.generate(request, cancel)?;
        Ok(prepare_proposal(proposal))
    }

    pub fn prepare_coupon(
        &self,
        request: &CouponRequest,
        cancel: &CancellationToken,
    ) -> Result<PreparedPublication, BoxError> {
        Ok(prepare_proposal(coupon::generate(request, cancel)?))
    }
}

fn prepare_proposal(proposal: BoxProposal) -> PreparedPublication {
    let mut items = Vec::new();
    for panel in &proposal.panels {
        items.push(PublicationItem {
            id: format!("{}/outer", panel.id),
            panel_id: panel.id.clone(),
            source_id: panel.source_id.clone(),
            role: ProcessingRole::Cut,
            geometry: PublicationGeometry::Contour {
                contour: panel.outer.clone(),
            },
        });
        for (index, contour) in panel.holes.iter().enumerate() {
            items.push(PublicationItem {
                id: format!("{}/hole/{index}", panel.id),
                panel_id: panel.id.clone(),
                source_id: panel.source_id.clone(),
                role: ProcessingRole::Cut,
                geometry: PublicationGeometry::Contour {
                    contour: contour.clone(),
                },
            });
        }
        for (index, mark) in panel.marks.iter().enumerate() {
            items.push(PublicationItem {
                id: format!("{}/mark/{index}", panel.id),
                panel_id: panel.id.clone(),
                source_id: panel.source_id.clone(),
                role: ProcessingRole::Marking,
                geometry: PublicationGeometry::Mark { mark: mark.clone() },
            });
        }
    }
    PreparedPublication { proposal, items }
}
