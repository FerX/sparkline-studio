//! Pure direct-command authority for the internal chat.
//!
//! This module prepares immutable document outcomes. It never publishes a draft,
//! records history, changes UI state, or touches machine transport. The application
//! owner must recheck revision, its own epoch and cancellation immediately before adoption.

use super::{ObjectKind, MAX_ACTIONS, MAX_POLYLINE_POINTS, MAX_TARGETS};
use crate::commands::{self, Alignment, ArtworkCommand, Axis};
use crate::document::{ArtworkLocation, Document, Geometry, JobId, LayerId, Op, PageId};
use crate::geometry::{PrimitiveFrame, PrimitiveKind};
use crate::job_layers::LayerTransferPolicy;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};

pub const DIRECT_PROTOCOL_VERSION: u32 = 2;
pub const MAX_DIRECT_REQUESTS: usize = 64;
pub const MAX_SCENE_PAGE_OBJECTS: usize = 100;
const MAX_IDENTIFIER_BYTES: usize = 128;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectAxis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectAlignment {
    Start,
    Center,
    End,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DirectArrangementReference {
    Selection,
    Page { page_id: u64 },
    Object { object_id: u64 },
}
impl DirectArrangementReference {
    fn command(&self) -> commands::ArrangementReference {
        match self {
            Self::Selection => commands::ArrangementReference::Selection,
            Self::Page { page_id } => commands::ArrangementReference::Page(*page_id),
            Self::Object { object_id } => commands::ArrangementReference::Object(*object_id),
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DirectAction {
    Duplicate {
        object_ids: Vec<u64>,
        offset_mm: [f64; 2],
    },
    Translate {
        object_ids: Vec<u64>,
        delta_mm: [f64; 2],
    },
    Rotate {
        object_ids: Vec<u64>,
        degrees: f64,
    },
    RotateAbout {
        object_ids: Vec<u64>,
        degrees: f64,
        pivot_mm: [f64; 2],
    },
    ScaleAbout {
        object_ids: Vec<u64>,
        factors: [f64; 2],
        pivot_mm: [f64; 2],
    },
    Shear {
        object_ids: Vec<u64>,
        axis: DirectAxis,
        factor: f64,
        opposite_mm: f64,
    },
    Mirror {
        object_ids: Vec<u64>,
        axis: DirectAxis,
    },
    ConvertToPath {
        object_ids: Vec<u64>,
    },
    ConvertPolylineToSmoothCurve {
        object_ids: Vec<u64>,
    },
    UnassignProcessing {
        object_ids: Vec<u64>,
    },
    Align {
        object_ids: Vec<u64>,
        axis: DirectAxis,
        alignment: DirectAlignment,
    },
    AlignTo {
        object_ids: Vec<u64>,
        axis: Option<DirectAxis>,
        alignment: DirectAlignment,
        reference: DirectArrangementReference,
        as_block: bool,
    },
    DistributeGaps {
        object_ids: Vec<u64>,
        axis: DirectAxis,
        gap_mm: Option<f64>,
    },
    AlignCenters {
        object_ids: Vec<u64>,
    },
    Group {
        object_ids: Vec<u64>,
    },
    Ungroup {
        object_ids: Vec<u64>,
    },
    Distribute {
        object_ids: Vec<u64>,
        axis: DirectAxis,
    },
    MatchSize {
        object_ids: Vec<u64>,
        axis: DirectAxis,
    },
    Delete {
        object_ids: Vec<u64>,
    },
    AssignLayer {
        object_ids: Vec<u64>,
        layer_id: LayerId,
    },
    CreateRectangle {
        name: String,
        location: ArtworkLocation,
        layer_id: LayerId,
        origin_mm: [f64; 2],
        size_mm: [f64; 2],
    },
    CreateEllipse {
        name: String,
        location: ArtworkLocation,
        layer_id: LayerId,
        origin_mm: [f64; 2],
        size_mm: [f64; 2],
    },
    CreatePolyline {
        name: String,
        location: ArtworkLocation,
        layer_id: LayerId,
        points_mm: Vec<[f64; 2]>,
        closed: bool,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum WorkspaceCommand {
    SetOptimization {
        job_id: JobId,
        settings_sha256: String,
        settings_json: String,
    },
    SetSnapping {
        settings_sha256: String,
        settings_json: String,
    },
    NewJob {
        name: String,
    },
    AddPage {
        job_id: JobId,
        name: String,
        size_mm: [f64; 2],
        origin_mm: [f64; 2],
    },
    SetActivePage {
        page_id: PageId,
    },
    RenameJob {
        job_id: JobId,
        name: String,
    },
    CopyJob {
        job_id: JobId,
        name: String,
    },
    DeleteJob {
        job_id: JobId,
    },
    ReorderJob {
        job_id: JobId,
        direction: i8,
    },
    RenamePage {
        page_id: PageId,
        name: String,
    },
    CopyPage {
        page_id: PageId,
        target_job_id: JobId,
        name: String,
    },
    DeletePage {
        page_id: PageId,
        delete_artwork: bool,
    },
    ReorderPage {
        page_id: PageId,
        direction: i8,
    },
    SetPageSize {
        page_id: PageId,
        size_mm: [f64; 2],
    },
    ArrangeWorkspace,
    MoveObjectsToPage {
        object_ids: Vec<u64>,
        page_id: PageId,
        preserve_workspace: bool,
    },
    DetachObjects {
        object_ids: Vec<u64>,
    },
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DirectCommand {
    ApplicationTransaction {
        steps: Vec<super::application::ApplicationStep>,
    },
    ArtworkTransaction {
        actions: Vec<DirectAction>,
    },
    SetSelection {
        object_ids: Vec<u64>,
    },
    Undo,
    Redo,
    Workspace(WorkspaceCommand),
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectRequest {
    pub protocol_version: u32,
    pub document_id: String,
    pub request_id: String,
    pub expected_revision: u64,
    pub command: DirectCommand,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PreparedDirect {
    Document {
        request_id: String,
        source_revision: u64,
        document: Box<Document>,
        selection: Option<Vec<u64>>,
        notices: Vec<super::application::ApplicationNotice>,
    },
    Selection {
        request_id: String,
        source_revision: u64,
        object_ids: Vec<u64>,
    },
    Undo {
        request_id: String,
        source_revision: u64,
    },
    Redo {
        request_id: String,
        source_revision: u64,
    },
    /// Idempotent replay of a request which already reached a terminal state.
    Terminal(DirectStatus),
}

impl PreparedDirect {
    pub fn notices(&self) -> &[super::application::ApplicationNotice] {
        match self {
            Self::Document { notices, .. } => notices,
            _ => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectOutcome {
    Applied,
    Cancelled,
    Failed,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectState {
    Prepared,
    Applied,
    Cancelled,
    Failed,
    Stale,
}

impl DirectState {
    fn terminal(self) -> bool {
        self != Self::Prepared
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectStatus {
    pub document_id: String,
    pub request_id: String,
    pub source_revision: u64,
    pub resulting_revision: Option<u64>,
    pub state: DirectState,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DirectError {
    InvalidEnvelope(&'static str),
    WrongDocument,
    StaleRevision,
    RequestLimit,
    RequestNotFound,
    RequestConflict,
    Busy,
    Cancelled,
    Command(String),
}

impl fmt::Display for DirectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidEnvelope(v) => f.write_str(v),
            Self::Command(v) => f.write_str(v),
            Self::WrongDocument => f.write_str("Direct command document does not match"),
            Self::StaleRevision => f.write_str("Direct command document revision is stale"),
            Self::RequestLimit => f.write_str("Direct command request limit reached"),
            Self::RequestNotFound => f.write_str("Direct command request was not found"),
            Self::RequestConflict => {
                f.write_str("Request ID was already used for different content")
            }
            Self::Busy => f.write_str("Another direct command is waiting for adoption"),
            Self::Cancelled => f.write_str("Direct command was cancelled"),
        }
    }
}
impl std::error::Error for DirectError {}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectDocumentSummary {
    pub document_id: String,
    pub revision: u64,
    pub name: String,
    pub active_job_id: JobId,
    pub active_page_id: PageId,
    pub jobs: Vec<DirectJobSummary>,
    pub pages: Vec<DirectPageSummary>,
    pub layers: Vec<DirectLayerSummary>,
    pub selection: Vec<u64>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectJobSummary {
    pub id: JobId,
    pub name: String,
    pub active_layer_id: LayerId,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectPageSummary {
    pub id: PageId,
    pub job_id: JobId,
    pub name: String,
    pub size_mm: [f64; 2],
    pub origin_workspace_mm: [f64; 2],
    pub visible: bool,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectLayerSummary {
    pub id: LayerId,
    pub job_id: JobId,
    pub name: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectSceneCursor {
    pub protocol_version: u32,
    pub document_id: String,
    pub revision: u64,
    pub offset: usize,
    pub limit: usize,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectObjectSummary {
    pub id: u64,
    pub name: String,
    pub kind: ObjectKind,
    pub location: ArtworkLocation,
    pub job_id: JobId,
    pub layer_id: LayerId,
    pub visible: bool,
    pub local_bounds_mm: [f64; 4],
    pub workspace_bounds_mm: [f64; 4],
}
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectScenePage {
    pub document_id: String,
    pub revision: u64,
    pub objects: Vec<DirectObjectSummary>,
    pub next_offset: Option<usize>,
}

#[derive(Clone, Debug)]
struct RequestRecord {
    request: DirectRequest,
    prepared: Option<PreparedDirect>,
    status: DirectStatus,
}

pub struct DirectSession {
    document_id: String,
    revision: u64,
    selection: Vec<u64>,
    overview: DirectDocumentSummary,
    requests: BTreeMap<String, RequestRecord>,
    request_order: VecDeque<String>,
}

impl DirectSession {
    pub fn new(
        document_id: String,
        document: &Document,
        revision: u64,
        selection: &[u64],
    ) -> Result<Self, DirectError> {
        validate_identifier(&document_id)?;
        document.validate().map_err(DirectError::Command)?;
        let selection = valid_selection(document, selection)?;
        let overview = capture_overview(&document_id, document, revision, &selection);
        Ok(Self {
            document_id,
            revision,
            selection,
            overview,
            requests: BTreeMap::new(),
            request_order: VecDeque::new(),
        })
    }
    pub fn overview(
        &self,
        document: &Document,
        current_revision: u64,
    ) -> Result<DirectDocumentSummary, DirectError> {
        self.check_live(current_revision)?;
        let _ = document;
        Ok(self.overview.clone())
    }
    pub fn scene(
        &self,
        document: &Document,
        current_revision: u64,
        cursor: &DirectSceneCursor,
    ) -> Result<DirectScenePage, DirectError> {
        self.check_live(current_revision)?;
        validate_cursor(&self.document_id, self.revision, cursor)?;
        if !(1..=MAX_SCENE_PAGE_OBJECTS).contains(&cursor.limit)
            || cursor.offset > document.objects.len()
        {
            return Err(DirectError::InvalidEnvelope(
                "Scene cursor is outside supported limits",
            ));
        }
        let end = cursor
            .offset
            .checked_add(cursor.limit)
            .ok_or(DirectError::InvalidEnvelope("Scene cursor overflowed"))?
            .min(document.objects.len());
        let objects = document.objects[cursor.offset..end]
            .iter()
            .map(|o| {
                let local = o.bounds();
                let origin = document
                    .location_origin(o.location)
                    .ok_or_else(|| DirectError::Command("Artwork owner does not exist".into()))?;
                Ok(DirectObjectSummary {
                    id: o.id,
                    name: bounded(&o.name, 256),
                    kind: object_kind(&o.geometry),
                    location: o.location,
                    job_id: document.location_job(o.location).ok_or_else(|| {
                        DirectError::Command("Artwork owner does not exist".into())
                    })?,
                    layer_id: o.layer_id,
                    visible: o.visible,
                    local_bounds_mm: [local.x0, local.y0, local.x1, local.y1],
                    workspace_bounds_mm: [
                        local.x0 + origin[0],
                        local.y0 + origin[1],
                        local.x1 + origin[0],
                        local.y1 + origin[1],
                    ],
                })
            })
            .collect::<Result<Vec<_>, DirectError>>()?;
        Ok(DirectScenePage {
            document_id: self.document_id.clone(),
            revision: self.revision,
            objects,
            next_offset: (end < document.objects.len()).then_some(end),
        })
    }
    #[cfg(test)]
    pub fn prepare(
        &mut self,
        document: &Document,
        current_revision: u64,
        request: DirectRequest,
        cancel: &AtomicBool,
    ) -> Result<PreparedDirect, DirectError> {
        self.prepare_with_catalog(document, current_revision, request, cancel, None)
    }

    #[cfg(test)]
    pub fn prepare_with_catalog(
        &mut self,
        document: &Document,
        current_revision: u64,
        request: DirectRequest,
        cancel: &AtomicBool,
        catalog: Option<&crate::symbols::SymbolCatalog>,
    ) -> Result<PreparedDirect, DirectError> {
        self.prepare_with_fonts(document, current_revision, request, cancel, catalog, None)
    }

    #[cfg(test)]
    pub fn prepare_with_fonts(
        &mut self,
        document: &Document,
        current_revision: u64,
        request: DirectRequest,
        cancel: &AtomicBool,
        catalog: Option<&crate::symbols::SymbolCatalog>,
        fonts: Option<&crate::font_catalog::FontCatalog>,
    ) -> Result<PreparedDirect, DirectError> {
        self.prepare_with_resources(
            document,
            current_revision,
            request,
            cancel,
            catalog,
            fonts,
            &[],
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_with_resources(
        &mut self,
        document: &Document,
        current_revision: u64,
        request: DirectRequest,
        cancel: &AtomicBool,
        catalog: Option<&crate::symbols::SymbolCatalog>,
        fonts: Option<&crate::font_catalog::FontCatalog>,
        attachments: &[crate::assistant::dataset_attachment::DatasetAttachment],
    ) -> Result<PreparedDirect, DirectError> {
        self.prepare_with_hooks(
            document,
            current_revision,
            request,
            cancel,
            catalog,
            fonts,
            attachments,
            None,
            None,
            &[],
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn prepare_with_hooks(
        &mut self,
        document: &Document,
        current_revision: u64,
        request: DirectRequest,
        cancel: &AtomicBool,
        catalog: Option<&crate::symbols::SymbolCatalog>,
        fonts: Option<&crate::font_catalog::FontCatalog>,
        attachments: &[crate::assistant::dataset_attachment::DatasetAttachment],
        nesting: Option<super::application::NestingHooks<'_>>,
        materials: Option<&crate::materials::MaterialLibraries>,
        images: &[super::image_attachment::ImageAttachment],
    ) -> Result<PreparedDirect, DirectError> {
        validate_request_identity(&self.document_id, &request)?;
        if let DirectCommand::ApplicationTransaction { steps } = &request.command {
            super::application::validate_attachment_references(steps, attachments)?;
            super::application::validate_material_references(steps, materials)?;
            for step in steps {
                if let super::application::ApplicationStep::ImportImageAttachment {
                    attachment_id,
                    ..
                } = step
                {
                    if !images.iter().any(|image| image.id() == attachment_id) {
                        return Err(DirectError::Command(
                            "Admitted image attachment is unavailable".into(),
                        ));
                    }
                }
            }
        }
        if let Some(record) = self.requests.get(&request.request_id) {
            if record.request != request {
                return Err(DirectError::RequestConflict);
            }
            return Ok(record
                .prepared
                .clone()
                .unwrap_or_else(|| PreparedDirect::Terminal(record.status.clone())));
        }
        self.check_live(current_revision)?;
        if request.expected_revision != self.revision {
            return Err(DirectError::StaleRevision);
        }
        self.ensure_request_capacity()?;
        if self
            .requests
            .values()
            .any(|record| record.prepared.is_some())
        {
            return Err(DirectError::Busy);
        }
        let status = DirectStatus {
            document_id: self.document_id.clone(),
            request_id: request.request_id.clone(),
            source_revision: current_revision,
            resulting_revision: None,
            state: DirectState::Prepared,
        };
        self.requests.insert(
            request.request_id.clone(),
            RequestRecord {
                request: request.clone(),
                prepared: None,
                status,
            },
        );
        self.request_order.push_back(request.request_id.clone());
        if cancel.load(Ordering::Acquire) {
            self.mark_terminal(&request.request_id, DirectState::Cancelled);
            return Err(DirectError::Cancelled);
        }
        let prepared = match prepare_command(
            document,
            current_revision,
            &request,
            cancel,
            catalog,
            fonts,
            attachments,
            nesting,
            materials,
            images,
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                let state = if error == DirectError::Cancelled {
                    DirectState::Cancelled
                } else {
                    DirectState::Failed
                };
                self.mark_terminal(&request.request_id, state);
                return Err(error);
            }
        };
        if cancel.load(Ordering::Acquire) {
            self.mark_terminal(&request.request_id, DirectState::Cancelled);
            return Err(DirectError::Cancelled);
        }
        self.requests
            .get_mut(&request.request_id)
            .expect("request was registered before preparation")
            .prepared = Some(prepared.clone());
        Ok(prepared)
    }
    #[cfg(test)]
    pub fn status(&self, request_id: &str) -> Result<DirectStatus, DirectError> {
        self.requests
            .get(request_id)
            .map(|r| r.status.clone())
            .ok_or(DirectError::RequestNotFound)
    }
    pub fn finish(
        &mut self,
        request_id: &str,
        outcome: DirectOutcome,
        resulting_revision: u64,
    ) -> Result<DirectStatus, DirectError> {
        let record = self
            .requests
            .get_mut(request_id)
            .ok_or(DirectError::RequestNotFound)?;
        if record.status.state.terminal() {
            return Ok(record.status.clone());
        }
        record.status.state = match outcome {
            DirectOutcome::Applied => DirectState::Applied,
            DirectOutcome::Cancelled => DirectState::Cancelled,
            DirectOutcome::Failed => DirectState::Failed,
        };
        record.status.resulting_revision =
            (outcome == DirectOutcome::Applied).then_some(resulting_revision);
        record.prepared = None;
        Ok(record.status.clone())
    }
    pub fn refresh(
        &mut self,
        document: &Document,
        revision: u64,
        selection: &[u64],
    ) -> Result<(), DirectError> {
        self.selection = valid_selection(document, selection)?;
        if revision != self.revision {
            document.validate().map_err(DirectError::Command)?;
            for record in self.requests.values_mut() {
                if !record.status.state.terminal() {
                    record.status.state = DirectState::Stale;
                    record.prepared = None;
                }
            }
        }
        self.revision = revision;
        self.overview = capture_overview(&self.document_id, document, revision, &self.selection);
        Ok(())
    }
    fn check_live(&self, revision: u64) -> Result<(), DirectError> {
        if revision != self.revision {
            Err(DirectError::StaleRevision)
        } else {
            Ok(())
        }
    }
    fn mark_terminal(&mut self, request_id: &str, state: DirectState) {
        let record = self
            .requests
            .get_mut(request_id)
            .expect("registered direct request exists");
        record.status.state = state;
        record.prepared = None;
    }
    fn ensure_request_capacity(&mut self) -> Result<(), DirectError> {
        while self.requests.len() >= MAX_DIRECT_REQUESTS {
            let removable = self.request_order.iter().position(|request_id| {
                self.requests
                    .get(request_id)
                    .is_some_and(|record| record.status.state.terminal())
            });
            let Some(index) = removable else {
                return Err(DirectError::RequestLimit);
            };
            let request_id = self
                .request_order
                .remove(index)
                .expect("bounded request index exists");
            self.requests.remove(&request_id);
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_command(
    document: &Document,
    revision: u64,
    request: &DirectRequest,
    cancel: &AtomicBool,
    catalog: Option<&crate::symbols::SymbolCatalog>,
    fonts: Option<&crate::font_catalog::FontCatalog>,
    attachments: &[crate::assistant::dataset_attachment::DatasetAttachment],
    nesting: Option<super::application::NestingHooks<'_>>,
    materials: Option<&crate::materials::MaterialLibraries>,
    images: &[super::image_attachment::ImageAttachment],
) -> Result<PreparedDirect, DirectError> {
    let request_id = request.request_id.clone();
    match &request.command {
        DirectCommand::ApplicationTransaction { steps } => {
            let proposal = super::application::prepare_with_runtime(
                document,
                steps,
                cancel,
                catalog,
                fonts,
                attachments,
                Some(&super::application::ApplicationRuntime {
                    images,
                    materials,
                    document_id: &request.document_id,
                    revision,
                    generation: 0,
                    nesting,
                }),
            )?;
            Ok(PreparedDirect::Document {
                request_id,
                source_revision: revision,
                document: Box::new(proposal.document),
                selection: proposal.selection,
                notices: proposal.notices,
            })
        }
        DirectCommand::ArtworkTransaction { actions } => Ok(PreparedDirect::Document {
            request_id,
            source_revision: revision,
            document: Box::new(prepare_artwork(document, actions, cancel)?),
            selection: None,
            notices: Vec::new(),
        }),
        DirectCommand::Workspace(command) => Ok(PreparedDirect::Document {
            request_id,
            source_revision: revision,
            document: Box::new(prepare_workspace(document, command, cancel)?),
            selection: None,
            notices: Vec::new(),
        }),
        DirectCommand::SetSelection { object_ids } => Ok(PreparedDirect::Selection {
            request_id,
            source_revision: revision,
            object_ids: valid_selection(document, object_ids)?,
        }),
        DirectCommand::Undo => Ok(PreparedDirect::Undo {
            request_id,
            source_revision: revision,
        }),
        DirectCommand::Redo => Ok(PreparedDirect::Redo {
            request_id,
            source_revision: revision,
        }),
    }
}

pub(super) fn prepare_artwork(
    source: &Document,
    actions: &[DirectAction],
    cancel: &AtomicBool,
) -> Result<Document, DirectError> {
    if actions.is_empty() || actions.len() > MAX_ACTIONS {
        return Err(DirectError::InvalidEnvelope(
            "Artwork transaction action count is outside supported limits",
        ));
    }
    let mut draft = source.clone();
    for action in actions {
        check_cancel(cancel)?;
        apply_action(&mut draft, action, cancel)?;
    }
    check_cancel(cancel)?;
    draft.validate().map_err(DirectError::Command)?;
    Ok(draft)
}

fn apply_action(
    draft: &mut Document,
    action: &DirectAction,
    cancel: &AtomicBool,
) -> Result<(), DirectError> {
    let proposal = match action {
        DirectAction::Duplicate {
            object_ids,
            offset_mm,
        } => (object_ids, ArtworkCommand::Duplicate { offset: *offset_mm }),
        DirectAction::Translate {
            object_ids,
            delta_mm,
        } => (object_ids, ArtworkCommand::Translate { delta: *delta_mm }),
        DirectAction::Rotate {
            object_ids,
            degrees,
        } => (object_ids, ArtworkCommand::Rotate { degrees: *degrees }),
        DirectAction::RotateAbout {
            object_ids,
            degrees,
            pivot_mm,
        } => (
            object_ids,
            ArtworkCommand::RotateAbout {
                degrees: *degrees,
                pivot: *pivot_mm,
            },
        ),
        DirectAction::ScaleAbout {
            object_ids,
            factors,
            pivot_mm,
        } => (
            object_ids,
            ArtworkCommand::ScaleAbout {
                factors: *factors,
                pivot: *pivot_mm,
            },
        ),
        DirectAction::Shear {
            object_ids,
            axis,
            factor,
            opposite_mm,
        } => (
            object_ids,
            ArtworkCommand::Shear {
                axis: axis.command(),
                factor: *factor,
                opposite: *opposite_mm,
            },
        ),
        DirectAction::Mirror { object_ids, axis } => (
            object_ids,
            ArtworkCommand::Mirror {
                axis: axis.command(),
            },
        ),
        DirectAction::ConvertToPath { object_ids } => (object_ids, ArtworkCommand::ConvertToPath),
        DirectAction::ConvertPolylineToSmoothCurve { object_ids } => {
            (object_ids, ArtworkCommand::ConvertPolylineToSmoothCurve)
        }
        DirectAction::UnassignProcessing { object_ids } => {
            validate_targets(draft, object_ids)?;
            draft
                .unassign_processing(object_ids)
                .map_err(DirectError::Command)?;
            return Ok(());
        }
        DirectAction::Align {
            object_ids,
            axis,
            alignment,
        } => (
            object_ids,
            ArtworkCommand::Align {
                axis: axis.command(),
                alignment: alignment.command(),
            },
        ),
        DirectAction::AlignTo {
            object_ids,
            axis,
            alignment,
            reference,
            as_block,
        } => (
            object_ids,
            ArtworkCommand::AlignTo {
                axis: axis.map(DirectAxis::command),
                alignment: alignment.command(),
                reference: reference.command(),
                as_block: *as_block,
            },
        ),
        DirectAction::DistributeGaps {
            object_ids,
            axis,
            gap_mm,
        } => (
            object_ids,
            ArtworkCommand::DistributeGaps {
                axis: axis.command(),
                gap_mm: *gap_mm,
                // The chat schema promises one queue; rows stay a panel choice.
                single_line: true,
            },
        ),
        DirectAction::AlignCenters { object_ids } => (object_ids, ArtworkCommand::AlignCenters),
        DirectAction::Group { object_ids } => (object_ids, ArtworkCommand::Group),
        DirectAction::Ungroup { object_ids } => (object_ids, ArtworkCommand::Ungroup),
        DirectAction::Distribute { object_ids, axis } => (
            object_ids,
            ArtworkCommand::Distribute {
                axis: axis.command(),
            },
        ),
        DirectAction::MatchSize { object_ids, axis } => (
            object_ids,
            ArtworkCommand::MatchSize {
                axis: axis.command(),
            },
        ),
        DirectAction::Delete { object_ids } => (object_ids, ArtworkCommand::Delete),
        DirectAction::AssignLayer {
            object_ids,
            layer_id,
        } => {
            validate_targets(draft, object_ids)?;
            draft
                .assign_layer(object_ids, *layer_id)
                .map_err(DirectError::Command)?;
            return Ok(());
        }
        DirectAction::CreateRectangle {
            name,
            location,
            layer_id,
            origin_mm,
            size_mm,
        } => {
            create_primitive(
                draft,
                name,
                *location,
                *layer_id,
                PrimitiveFrame::axis_aligned(PrimitiveKind::Rectangle, *origin_mm, *size_mm),
            )?;
            return Ok(());
        }
        DirectAction::CreateEllipse {
            name,
            location,
            layer_id,
            origin_mm,
            size_mm,
        } => {
            create_primitive(
                draft,
                name,
                *location,
                *layer_id,
                PrimitiveFrame::axis_aligned(PrimitiveKind::Ellipse, *origin_mm, *size_mm),
            )?;
            return Ok(());
        }
        DirectAction::CreatePolyline {
            name,
            location,
            layer_id,
            points_mm,
            closed,
        } => {
            create_polyline(draft, name, *location, *layer_id, points_mm, *closed)?;
            return Ok(());
        }
    };
    validate_targets(draft, proposal.0)?;
    let prepared = commands::propose_cancellable(draft, proposal.0, proposal.1, cancel);
    check_cancel(cancel)?;
    *draft = prepared.map_err(DirectError::Command)?.document;
    Ok(())
}

impl DirectAxis {
    fn command(self) -> Axis {
        match self {
            Self::Horizontal => Axis::Horizontal,
            Self::Vertical => Axis::Vertical,
        }
    }
}
impl DirectAlignment {
    fn command(self) -> Alignment {
        match self {
            Self::Start => Alignment::Start,
            Self::Center => Alignment::Center,
            Self::End => Alignment::End,
        }
    }
}

fn create_primitive(
    draft: &mut Document,
    name: &str,
    location: ArtworkLocation,
    layer: LayerId,
    frame: PrimitiveFrame,
) -> Result<(), DirectError> {
    validate_name(name)?;
    commands::drawing::insert_primitive(draft, name, location, layer, frame)
        .map(|_| ())
        .map_err(DirectError::Command)
}

fn insert_polyline_geometry(
    d: &mut Document,
    name: &str,
    location: ArtworkLocation,
    layer: LayerId,
    geometry: Geometry,
    origin: [f64; 2],
    size: [f64; 2],
) -> Result<(), DirectError> {
    finite_pair(origin)?;
    finite_pair(size)?;
    if size[0] <= 0. || size[1] <= 0. {
        return Err(DirectError::Command(
            "Shape dimensions must be positive".into(),
        ));
    }
    validate_location_layer(d, location, layer)?;
    let id = d.add(name, geometry, origin, size);
    let object = d
        .objects
        .iter_mut()
        .find(|o| o.id == id)
        .expect("new object exists");
    object.location = location;
    object.layer_id = layer;
    Ok(())
}
fn create_polyline(
    d: &mut Document,
    name: &str,
    location: ArtworkLocation,
    layer: LayerId,
    points: &[[f64; 2]],
    closed: bool,
) -> Result<(), DirectError> {
    validate_name(name)?;
    if !(2..=MAX_POLYLINE_POINTS).contains(&points.len()) {
        return Err(DirectError::InvalidEnvelope(
            "Polyline point count is outside supported limits",
        ));
    }
    for p in points {
        finite_pair(*p)?
    }
    if points.windows(2).any(|p| p[0] == p[1]) {
        return Err(DirectError::Command(
            "Consecutive polyline points must differ".into(),
        ));
    }
    let min = [
        points.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min),
        points.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min),
    ];
    let max = [
        points
            .iter()
            .map(|p| p[0])
            .fold(f64::NEG_INFINITY, f64::max),
        points
            .iter()
            .map(|p| p[1])
            .fold(f64::NEG_INFINITY, f64::max),
    ];
    let span = [max[0] - min[0], max[1] - min[1]];
    if span[0] <= 0. && span[1] <= 0. {
        return Err(DirectError::Command(
            "Polyline must contain a non-zero-length segment".into(),
        ));
    }
    // Objects require a positive carrier extent on both axes. A 1 mm carrier
    // on a collapsed axis keeps the normalized coordinate exactly zero, so a
    // horizontal or vertical source remains exact rather than being widened.
    let size = [
        if span[0] > 0. { span[0] } else { 1.0 },
        if span[1] > 0. { span[1] } else { 1.0 },
    ];
    let norm = |p: [f64; 2]| [(p[0] - min[0]) / size[0], (p[1] - min[1]) / size[1]];
    let mut ops = Vec::with_capacity(points.len() + usize::from(closed));
    ops.push(Op::M(norm(points[0])));
    ops.extend(points[1..].iter().map(|p| Op::L(norm(*p))));
    if closed {
        ops.push(Op::Z)
    }
    insert_polyline_geometry(d, name, location, layer, Geometry::Path { ops }, min, size)
}
pub(super) fn prepare_workspace(
    source: &Document,
    command: &WorkspaceCommand,
    cancel: &AtomicBool,
) -> Result<Document, DirectError> {
    check_cancel(cancel)?;
    match command {
        WorkspaceCommand::NewJob { name }
        | WorkspaceCommand::RenameJob { name, .. }
        | WorkspaceCommand::CopyJob { name, .. }
        | WorkspaceCommand::AddPage { name, .. }
        | WorkspaceCommand::RenamePage { name, .. }
        | WorkspaceCommand::CopyPage { name, .. } => validate_name(name)?,
        _ => {}
    }
    let mut d = source.clone();
    match command {
        WorkspaceCommand::SetOptimization {
            job_id,
            settings_sha256,
            settings_json,
        } => {
            let settings = crate::commands::optimization::decode_complete(settings_json)
                .map_err(DirectError::Command)?;
            d = crate::commands::optimization::prepare(
                source,
                *job_id,
                settings_sha256,
                settings,
                cancel,
            )
            .map_err(DirectError::Command)?;
        }
        WorkspaceCommand::SetSnapping {
            settings_sha256,
            settings_json,
        } => {
            check_cancel(cancel)?;
            let settings = crate::commands::snapping::decode_complete(settings_json)
                .map_err(DirectError::Command)?;
            d = crate::commands::snapping::replace(source, settings_sha256, settings)
                .map_err(DirectError::Command)?;
        }
        WorkspaceCommand::NewJob { name } => {
            let page_size = d.page_size();
            let origin = crate::workspace_canvas::suggest_job_origin(&d, page_size);
            let job_id = d.add_job(name).map_err(DirectError::Command)?;
            let page = d
                .pages
                .iter_mut()
                .find(|page| page.job_id == job_id)
                .ok_or_else(|| DirectError::Command("New Job has no Page".into()))?;
            page.size = page_size;
            crate::workspace_canvas::move_job_row_origin(&mut d, job_id, origin)
                .map_err(DirectError::Command)?;
        }
        WorkspaceCommand::AddPage {
            job_id,
            name,
            size_mm,
            origin_mm,
        } => {
            d.add_page(*job_id, name, *size_mm, *origin_mm)
                .map_err(DirectError::Command)?;
        }
        WorkspaceCommand::SetActivePage { page_id } => {
            d.set_active_page(*page_id).map_err(DirectError::Command)?
        }
        WorkspaceCommand::RenameJob { job_id, name } => {
            d.rename_job(*job_id, name).map_err(DirectError::Command)?
        }
        WorkspaceCommand::CopyJob { job_id, name } => {
            let row_size = d
                .pages
                .iter()
                .filter(|page| page.job_id == *job_id)
                .fold([0.0_f64, 0.0_f64], |size, page| {
                    [size[0].max(page.size[0]), size[1].max(page.size[1])]
                });
            let origin = crate::workspace_canvas::suggest_job_origin(&d, row_size);
            let copied = d.copy_job(*job_id, name).map_err(DirectError::Command)?;
            crate::workspace_canvas::move_job_row_origin(&mut d, copied, origin)
                .map_err(DirectError::Command)?;
        }
        WorkspaceCommand::DeleteJob { job_id } => {
            d.delete_job(*job_id).map_err(DirectError::Command)?
        }
        WorkspaceCommand::ReorderJob { job_id, direction } => d
            .reorder_job(*job_id, *direction)
            .map_err(DirectError::Command)?,
        WorkspaceCommand::RenamePage { page_id, name } => d
            .rename_page(*page_id, name)
            .map_err(DirectError::Command)?,
        WorkspaceCommand::CopyPage {
            page_id,
            target_job_id,
            name,
        } => {
            let origin = crate::workspace_canvas::suggest_page_origin(&d, *target_job_id);
            let copied = d
                .copy_page(
                    *page_id,
                    *target_job_id,
                    name,
                    LayerTransferPolicy::PreserveRecipes,
                )
                .map_err(DirectError::Command)?;
            d.pages
                .iter_mut()
                .find(|page| page.id == copied)
                .ok_or_else(|| DirectError::Command("Copied Page does not exist".into()))?
                .origin = origin;
        }
        WorkspaceCommand::DeletePage {
            page_id,
            delete_artwork,
        } => {
            if *delete_artwork {
                d.delete_page_and_artwork(*page_id)
                    .map_err(DirectError::Command)?
            } else {
                d.delete_page(*page_id).map_err(DirectError::Command)?
            }
        }
        WorkspaceCommand::ReorderPage { page_id, direction } => d
            .reorder_page(*page_id, *direction)
            .map_err(DirectError::Command)?,
        WorkspaceCommand::SetPageSize { page_id, size_mm } => d
            .resize_page(*page_id, *size_mm, None)
            .map_err(DirectError::Command)?,
        WorkspaceCommand::ArrangeWorkspace => {
            for (id, origin) in
                crate::workspace_canvas::arranged_origins(&d).map_err(DirectError::Command)?
            {
                d.pages
                    .iter_mut()
                    .find(|p| p.id == id)
                    .ok_or_else(|| {
                        DirectError::Command("Page disappeared while arranging workspace".into())
                    })?
                    .origin = origin;
            }
        }
        WorkspaceCommand::MoveObjectsToPage {
            object_ids,
            page_id,
            preserve_workspace,
        } => d
            .move_objects_to_page(
                object_ids,
                *page_id,
                if *preserve_workspace {
                    crate::document::MoveCoordinates::PreserveWorkspace
                } else {
                    crate::document::MoveCoordinates::PreservePageLocal
                },
                LayerTransferPolicy::PreserveRecipes,
            )
            .map_err(DirectError::Command)?,
        WorkspaceCommand::DetachObjects { object_ids } => d
            .move_objects_to_unplaced(object_ids)
            .map_err(DirectError::Command)?,
    };
    check_cancel(cancel)?;
    d.validate().map_err(DirectError::Command)?;
    check_cancel(cancel)?;
    Ok(d)
}

fn validate_request_identity(document_id: &str, r: &DirectRequest) -> Result<(), DirectError> {
    if r.protocol_version != DIRECT_PROTOCOL_VERSION {
        return Err(DirectError::InvalidEnvelope(
            "Unsupported direct command protocol version",
        ));
    }
    validate_identifier(&r.request_id)?;
    if r.document_id != document_id {
        return Err(DirectError::WrongDocument);
    }
    Ok(())
}
fn validate_cursor(
    document_id: &str,
    revision: u64,
    c: &DirectSceneCursor,
) -> Result<(), DirectError> {
    if c.protocol_version != DIRECT_PROTOCOL_VERSION {
        return Err(DirectError::InvalidEnvelope(
            "Unsupported direct command protocol version",
        ));
    }
    if c.document_id != document_id {
        return Err(DirectError::WrongDocument);
    }
    if c.revision != revision {
        return Err(DirectError::StaleRevision);
    }
    Ok(())
}
fn capture_overview(
    document_id: &str,
    document: &Document,
    revision: u64,
    selection: &[u64],
) -> DirectDocumentSummary {
    DirectDocumentSummary {
        document_id: document_id.to_owned(),
        revision,
        name: bounded(&document.name, 256),
        active_job_id: document.active_job,
        active_page_id: document.active_page,
        jobs: document
            .jobs
            .iter()
            .map(|job| DirectJobSummary {
                id: job.id,
                name: bounded(&job.name, 128),
                active_layer_id: job.active_layer,
            })
            .collect(),
        pages: document
            .pages
            .iter()
            .map(|page| DirectPageSummary {
                id: page.id,
                job_id: page.job_id,
                name: bounded(&page.name, 128),
                size_mm: page.size,
                origin_workspace_mm: page.origin,
                visible: page.visible,
            })
            .collect(),
        layers: document
            .layers
            .iter()
            .map(|layer| DirectLayerSummary {
                id: layer.id,
                job_id: layer.job_id,
                name: bounded(&layer.name, 128),
                enabled: layer.enabled,
            })
            .collect(),
        selection: selection.to_vec(),
    }
}
fn check_cancel(cancel: &AtomicBool) -> Result<(), DirectError> {
    if cancel.load(Ordering::Acquire) {
        Err(DirectError::Cancelled)
    } else {
        Ok(())
    }
}
fn validate_identifier(value: &str) -> Result<(), DirectError> {
    if value.is_empty()
        || value.len() > MAX_IDENTIFIER_BYTES
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        Err(DirectError::InvalidEnvelope(
            "Direct command identifier is invalid",
        ))
    } else {
        Ok(())
    }
}
pub(super) fn valid_selection(d: &Document, ids: &[u64]) -> Result<Vec<u64>, DirectError> {
    if ids.len() > MAX_TARGETS {
        return Err(DirectError::InvalidEnvelope(
            "Selection exceeds supported limits",
        ));
    }
    let set = ids.iter().copied().collect::<HashSet<_>>();
    if set.len() != ids.len() || ids.iter().any(|id| !d.objects.iter().any(|o| o.id == *id)) {
        return Err(DirectError::Command(
            "Selection contains duplicate or missing artwork".into(),
        ));
    }
    Ok(ids.to_vec())
}
fn validate_targets(d: &Document, ids: &[u64]) -> Result<(), DirectError> {
    if ids.is_empty() || ids.len() > MAX_TARGETS {
        return Err(DirectError::InvalidEnvelope(
            "Artwork target count is outside supported limits",
        ));
    }
    valid_selection(d, ids).map(|_| ())
}
fn validate_location_layer(
    d: &Document,
    location: ArtworkLocation,
    layer: LayerId,
) -> Result<(), DirectError> {
    let job = d
        .location_job(location)
        .ok_or_else(|| DirectError::Command("Artwork owner does not exist".into()))?;
    if !d.layers.iter().any(|l| l.id == layer && l.job_id == job) {
        return Err(DirectError::Command(
            "Layer does not belong to the artwork Job".into(),
        ));
    }
    Ok(())
}
fn validate_name(name: &str) -> Result<(), DirectError> {
    if name.trim().is_empty() || name.len() > 256 {
        Err(DirectError::InvalidEnvelope("Artwork name is invalid"))
    } else {
        Ok(())
    }
}
fn finite_pair(v: [f64; 2]) -> Result<(), DirectError> {
    if v.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(DirectError::Command(
            "Coordinate contains a non-finite value".into(),
        ))
    }
}
fn object_kind(g: &Geometry) -> ObjectKind {
    match g {
        Geometry::Rectangle => ObjectKind::Rectangle,
        Geometry::Ellipse => ObjectKind::Ellipse,
        Geometry::Curve { .. } | Geometry::Path { .. } => ObjectKind::Path,
        Geometry::Image { .. } => ObjectKind::Image,
    }
}
fn bounded(v: &str, max: usize) -> String {
    if v.len() <= max {
        return v.into();
    }
    let boundary = v
        .char_indices()
        .map(|(i, _)| i)
        .take_while(|i| *i <= max)
        .last()
        .unwrap_or(0);
    v[..boundary].into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(revision: u64, request_id: &str, command: DirectCommand) -> DirectRequest {
        DirectRequest {
            protocol_version: DIRECT_PROTOCOL_VERSION,
            document_id: "document-1".into(),
            request_id: request_id.into(),
            expected_revision: revision,
            command,
        }
    }

    #[test]
    fn explicit_page_alignment_and_edge_gaps_reuse_native_arrangement_semantics() {
        let mut source = Document::default();
        let ids = vec![
            source.add("A", Geometry::Rectangle, [5., 10.], [10., 20.]),
            source.add("B", Geometry::Rectangle, [35., 10.], [20., 20.]),
            source.add("C", Geometry::Rectangle, [80., 10.], [30., 20.]),
        ];
        let before = source.clone();
        let after = prepare_artwork(
            &source,
            &[
                DirectAction::DistributeGaps {
                    object_ids: ids.clone(),
                    axis: DirectAxis::Horizontal,
                    gap_mm: Some(5.),
                },
                DirectAction::AlignTo {
                    object_ids: ids,
                    axis: Some(DirectAxis::Horizontal),
                    alignment: DirectAlignment::Center,
                    reference: DirectArrangementReference::Page {
                        page_id: source.active_page,
                    },
                    as_block: true,
                },
            ],
            &AtomicBool::new(false),
        )
        .unwrap();
        let bounds: Vec<_> = after.objects.iter().map(|o| o.bounds()).collect();
        assert!((bounds[1].x0 - bounds[0].x1 - 5.).abs() < 1e-9);
        assert!((bounds[2].x0 - bounds[1].x1 - 5.).abs() < 1e-9);
        assert!(((bounds[0].x0 + bounds[2].x1) / 2. - source.page_size()[0] / 2.).abs() < 1e-9);
        assert_eq!(source, before);
    }

    #[test]
    fn scene_reads_every_owner_and_preserves_local_and_workspace_frames() {
        let mut document = Document::default();
        document.pages[0].origin = [100.0, -25.0];
        let first = document.add("First", Geometry::Rectangle, [10.0, 20.0], [30.0, 40.0]);
        let second_page = document
            .add_page(document.active_job, "Second", [200.0, 100.0], [500.0, 60.0])
            .unwrap();
        document.set_active_page(second_page).unwrap();
        let second = document.add("Second", Geometry::Ellipse, [5.0, 6.0], [7.0, 8.0]);
        let session = DirectSession::new("document-1".into(), &document, 3, &[]).unwrap();
        let page = session
            .scene(
                &document,
                3,
                &DirectSceneCursor {
                    protocol_version: DIRECT_PROTOCOL_VERSION,
                    document_id: "document-1".into(),
                    revision: 3,
                    offset: 0,
                    limit: 100,
                },
            )
            .unwrap();
        assert_eq!(
            page.objects
                .iter()
                .map(|object| object.id)
                .collect::<Vec<_>>(),
            vec![first, second]
        );
        assert_eq!(page.objects[0].location, ArtworkLocation::Page(0));
        assert_eq!(
            page.objects[0].workspace_bounds_mm,
            [110.0, -5.0, 140.0, 35.0]
        );
        assert_eq!(page.objects[1].location, ArtworkLocation::Page(second_page));
    }

    #[test]
    fn direct_create_uses_explicit_owner_and_layer_without_switching_active_page() {
        let mut document = Document::default();
        let first_page = document.active_page;
        let second_page = document
            .add_page(document.active_job, "Second", [200.0, 100.0], [500.0, 60.0])
            .unwrap();
        let layer = document.active_layer_id();
        let mut session = DirectSession::new("document-1".into(), &document, 5, &[]).unwrap();
        let prepared = session
            .prepare(
                &document,
                5,
                request(
                    5,
                    "create-1",
                    DirectCommand::ArtworkTransaction {
                        actions: vec![DirectAction::CreateRectangle {
                            name: "Remote rectangle".into(),
                            location: ArtworkLocation::Page(second_page),
                            layer_id: layer,
                            origin_mm: [1.0, 2.0],
                            size_mm: [3.0, 4.0],
                        }],
                    },
                ),
                &AtomicBool::new(false),
            )
            .unwrap();
        let PreparedDirect::Document {
            document: draft, ..
        } = prepared
        else {
            panic!()
        };
        assert_eq!(draft.active_page, first_page);
        assert_eq!(
            draft.objects.last().unwrap().location,
            ArtworkLocation::Page(second_page)
        );
    }

    #[test]
    fn direct_create_preserves_horizontal_and_vertical_polyline_coordinates() {
        for (request_id, points) in [
            ("horizontal", vec![[2.0, 7.0], [12.0, 7.0]]),
            ("vertical", vec![[-3.0, 4.0], [-3.0, 19.0]]),
        ] {
            let document = Document::default();
            let layer = document.active_layer_id();
            let mut session = DirectSession::new("document-1".into(), &document, 1, &[]).unwrap();
            let prepared = session
                .prepare(
                    &document,
                    1,
                    request(
                        1,
                        request_id,
                        DirectCommand::ArtworkTransaction {
                            actions: vec![DirectAction::CreatePolyline {
                                name: request_id.into(),
                                location: ArtworkLocation::Page(document.active_page),
                                layer_id: layer,
                                points_mm: points.clone(),
                                closed: false,
                            }],
                        },
                    ),
                    &AtomicBool::new(false),
                )
                .unwrap();
            let PreparedDirect::Document {
                document: draft, ..
            } = prepared
            else {
                panic!()
            };
            let object = draft.objects.last().unwrap();
            let path = object.geometry.path(object.origin, object.size);
            let actual = path
                .elements()
                .iter()
                .filter_map(|element| match element {
                    kurbo::PathEl::MoveTo(point) | kurbo::PathEl::LineTo(point) => {
                        Some([point.x, point.y])
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(actual, points);
        }
    }

    #[test]
    fn request_ids_are_idempotent_conflict_safe_and_staled_on_refresh() {
        let mut document = Document::default();
        let id = document.add("Box", Geometry::Rectangle, [0.0, 0.0], [10.0, 10.0]);
        let mut session = DirectSession::new("document-1".into(), &document, 9, &[id]).unwrap();
        let command = DirectCommand::ArtworkTransaction {
            actions: vec![DirectAction::Translate {
                object_ids: vec![id],
                delta_mm: [2.0, 0.0],
            }],
        };
        let first = session
            .prepare(
                &document,
                9,
                request(9, "move-1", command.clone()),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(
            session
                .prepare(
                    &document,
                    9,
                    request(9, "move-1", command),
                    &AtomicBool::new(false)
                )
                .unwrap(),
            first
        );
        assert_eq!(
            session.prepare(
                &document,
                9,
                request(9, "move-1", DirectCommand::Undo),
                &AtomicBool::new(false)
            ),
            Err(DirectError::RequestConflict)
        );
        session.refresh(&document, 10, &[id]).unwrap();
        assert_eq!(session.status("move-1").unwrap().state, DirectState::Stale);
    }

    #[test]
    fn cancellation_never_returns_a_partial_document() {
        let document = Document::default();
        let mut session = DirectSession::new("document-1".into(), &document, 1, &[]).unwrap();
        let cancel = AtomicBool::new(true);
        assert_eq!(
            session.prepare(
                &document,
                1,
                request(1, "cancel-1", DirectCommand::Undo),
                &cancel
            ),
            Err(DirectError::Cancelled)
        );
        assert_eq!(
            session.status("cancel-1").unwrap().state,
            DirectState::Cancelled
        );
    }

    #[test]
    fn terminal_replay_precedes_current_revision_admission() {
        let document = Document::default();
        let mut session = DirectSession::new("document-1".into(), &document, 1, &[]).unwrap();
        let request = request(1, "undo-1", DirectCommand::Undo);
        session
            .prepare(&document, 1, request.clone(), &AtomicBool::new(false))
            .unwrap();
        session.finish("undo-1", DirectOutcome::Applied, 2).unwrap();
        session.refresh(&document, 2, &[]).unwrap();
        let replay = session
            .prepare(&document, 2, request, &AtomicBool::new(false))
            .unwrap();
        let PreparedDirect::Terminal(status) = replay else {
            panic!("terminal replay must not prepare a second mutation")
        };
        assert_eq!(status.state, DirectState::Applied);
        assert_eq!(status.resulting_revision, Some(2));
    }

    #[test]
    fn workspace_copies_get_fresh_ids_and_non_overlapping_origins_without_rewriting_local_artwork()
    {
        let mut document = Document::default();
        let object = document.add("Local", Geometry::Rectangle, [12.0, 34.0], [20.0, 10.0]);
        let original_page = document.active_page;
        let original_origin = document.pages[0].origin;
        let original_local_bounds = document.objects[0].bounds();
        let mut session = DirectSession::new("document-1".into(), &document, 1, &[]).unwrap();
        let prepared = session
            .prepare(
                &document,
                1,
                request(
                    1,
                    "copy-page-1",
                    DirectCommand::Workspace(WorkspaceCommand::CopyPage {
                        page_id: original_page,
                        target_job_id: document.active_job,
                        name: "Page copy".into(),
                    }),
                ),
                &AtomicBool::new(false),
            )
            .unwrap();
        let PreparedDirect::Document {
            document: draft, ..
        } = prepared
        else {
            panic!()
        };
        let copied_page = draft
            .pages
            .iter()
            .find(|page| page.id != original_page)
            .unwrap();
        assert_ne!(copied_page.origin, original_origin);
        let copied_object = draft
            .objects
            .iter()
            .find(|candidate| candidate.id != object)
            .unwrap();
        assert_eq!(
            copied_object.location,
            ArtworkLocation::Page(copied_page.id)
        );
        assert_eq!(copied_object.bounds(), original_local_bounds);
        assert_ne!(copied_object.id, object);
    }
}

#[cfg(test)]
mod native_completion_cancel_tests {
    use super::*;
    #[test]
    fn native_smooth_action_forwards_cancellation_inside_one_command() {
        let fixture = crate::assistant::application::completion_tests::fixture();
        let mut draft = fixture.document.clone();
        let before = draft.clone();
        assert!(matches!(
            apply_action(
                &mut draft,
                &DirectAction::ConvertPolylineToSmoothCurve {
                    object_ids: vec![fixture.polyline]
                },
                &AtomicBool::new(true)
            ),
            Err(DirectError::Cancelled)
        ));
        assert_eq!(draft, before);
    }
}
