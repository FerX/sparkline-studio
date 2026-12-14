//! Typed application batches shared by chat and future scripting clients.
//! Preparation is atomic: only the caller may publish the final document.
mod box_read;
#[cfg(test)]
mod box_tests;
mod calibration_read;
pub mod compact_read;
pub use crate::commands::boxes::{prepare as prepare_box, Request as BoxPreparationRequest};
pub use crate::commands::nesting::{
    prepare as prepare_nesting, prepare_with_stop as prepare_nesting_with_stop, NestingDestination,
    NestingObjective, NestingProgress, NestingSettings, PreparedNesting, RotationChoice,
    SearchDuration,
};
pub mod capabilities;
#[cfg(test)]
pub(crate) mod completion_tests;
#[cfg(test)]
mod content_tests;
#[cfg(test)]
mod copies_tests;
#[cfg(test)]
mod drawing_tests;
mod effect_read;
#[cfg(test)]
mod effect_tests;
#[cfg(test)]
mod image_tests;
#[cfg(test)]
pub(crate) mod layer_state_tests;
pub mod material_read;
#[cfg(test)]
pub(crate) mod material_tests;
mod nesting_read;
#[cfg(test)]
mod nesting_tests;
mod node_read;
#[cfg(test)]
mod node_tests;
#[cfg(test)]
mod path_tests;
mod processing_read;
#[cfg(test)]
mod processing_tests;
pub mod query;
pub mod read;
pub mod schema;
mod series_read;
#[cfg(test)]
mod series_tests;
#[cfg(test)]
mod text_path_tests;
#[cfg(test)]
mod text_tests;
mod workspace_read;

use super::direct::{self, DirectAction, DirectError, WorkspaceCommand};
use crate::document::{Document, LayerMode};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

pub const MAX_APPLICATION_STEPS: usize = 32;
pub(super) const MAX_SCRIPT_STEPS: usize = 1024;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum EntityRef {
    Id(u64),
    Created { created: String },
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum EntityKind {
    Job,
    Page,
    Layer,
    Artwork,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolDimension {
    Width,
    Height,
    LongestSide,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ShapeKind {
    Rectangle,
    Ellipse,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ApplicationStep {
    GenerateCalibration {
        request: crate::commands::calibration::Request,
    },
    ImportSvg {
        name: String,
        source: String,
        page: EntityRef,
        layer: EntityRef,
        origin_mm: [f64; 2],
        tolerance_mm: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fit_bounds_mm: Option<crate::commands::svg::FitBounds>,
    },
    CreateSeries {
        source_ids: Vec<u64>,
        #[serde(default)]
        inputs: Vec<crate::variable_text::data_input::ColumnInput>,
        dataset: crate::variable_text::Dataset,
        bindings: Vec<crate::variable_text::VariableBinding>,
        layout: crate::variable_text::SeriesLayout,
        generate: bool,
    },
    RefreshSeriesSources {
        series_id: String,
        generate: bool,
        relayout: bool,
        decisions: Vec<crate::commands::series::ItemDecision>,
    },
    ImportSeriesAttachment {
        series_id: String,
        attachment_id: String,
        mappings: Vec<crate::variable_text::import_data::FieldMapping>,
        quantity_column: Option<usize>,
        generate: bool,
        relayout: bool,
        decisions: Vec<crate::commands::series::ItemDecision>,
    },
    ImportSeriesData {
        series_id: String,
        text: String,
        delimiter: char,
        mappings: Vec<crate::variable_text::import_data::FieldMapping>,
        quantity_column: Option<usize>,
        generate: bool,
        relayout: bool,
        decisions: Vec<crate::commands::series::ItemDecision>,
    },
    EditSeriesData {
        series_id: String,
        inputs: Vec<crate::variable_text::data_input::ColumnInput>,
        generate: bool,
        relayout: bool,
        decisions: Vec<crate::commands::series::ItemDecision>,
    },
    UpdateSeries {
        series_id: String,
        dataset: crate::variable_text::Dataset,
        bindings: Vec<crate::variable_text::VariableBinding>,
        layout: crate::variable_text::SeriesLayout,
        generate: bool,
        relayout: bool,
        decisions: Vec<crate::commands::series::ItemDecision>,
    },
    DetachSeries {
        series_id: String,
    },
    CreateCopies {
        name: String,
        sources: Vec<EntityRef>,
        spec: crate::commands::copies::CopySpec,
        guide: Option<EntityRef>,
        world_offset_mm: [f64; 2],
        bind_as: String,
    },
    UpdateCopies {
        object: EntityRef,
        spec: crate::commands::copies::CopySpec,
        guide: Option<EntityRef>,
    },
    UnlinkCopies {
        objects: Vec<EntityRef>,
    },
    ExplodeCopies {
        object: EntityRef,
    },
    CreateImage {
        name: String,
        page: EntityRef,
        layer: EntityRef,
        asset: crate::commands::image::ImageAssetRef,
        origin_mm: [f64; 2],
        size_mm: [f64; 2],
        spec: crate::commands::image::ImageSpec,
        bind_as: String,
    },
    ImportImageAttachment {
        attachment_id: String,
        name: String,
        page: EntityRef,
        layer: EntityRef,
        origin_mm: [f64; 2],
        size_mm: [f64; 2],
        bind_as: String,
    },
    BooleanArtwork {
        base: EntityRef,
        others: Vec<EntityRef>,
        operation: crate::commands::modifier::BooleanKind,
        keep_original: bool,
        select_result: bool,
    },
    OffsetArtwork {
        objects: Vec<EntityRef>,
        spec: crate::commands::modifier::OffsetSpec,
    },
    TraceImage {
        object: EntityRef,
        layer: EntityRef,
        settings: crate::image_tools::SmoothTraceSettings,
    },
    TraceImageCenterline {
        object: EntityRef,
        layer: Option<EntityRef>,
        settings: crate::image_tools::CenterlineSettings,
        keep_isolated_marks: bool,
    },
    TraceImageColors {
        object: EntityRef,
        settings: crate::image_tools::ColorRegionSettings,
        layer_mappings: Vec<Option<EntityRef>>,
    },
    UpdateImage {
        object: EntityRef,
        spec: crate::commands::image::ImageSpec,
    },
    AttachTextToPath {
        object: EntityRef,
        guide: EntityRef,
        path_spec: crate::commands::text_path::TextPathSpec,
    },
    UpdateTextOnPath {
        object: EntityRef,
        text: crate::commands::text::TextSpec,
        path_spec: crate::commands::text_path::TextPathSpec,
    },
    DetachTextFromPath {
        object: EntityRef,
    },
    CreateText {
        name: String,
        page: EntityRef,
        layer: EntityRef,
        origin_mm: [f64; 2],
        spec: crate::commands::text::TextSpec,
        bind_as: String,
    },
    UpdateText {
        object: EntityRef,
        spec: crate::commands::text::TextSpec,
    },
    CreateDrawing {
        name: String,
        page: EntityRef,
        layer: EntityRef,
        source: crate::drawing::DrawingSource,
        bind_as: String,
    },
    FileOperation {
        request: super::file_operations::Request,
    },
    Preferences {
        request: super::preferences::Request,
    },
    Processing {
        request: crate::commands::preparation::Request,
    },
    EditMaterial {
        layer: EntityRef,
        layer_sha256: String,
        catalog_sha256: String,
        family: crate::material_contract::ProcessingFamily,
        edit: crate::commands::materials::Edit,
    },
    EditProcessing {
        layer: EntityRef,
        layer_sha256: String,
        edit: crate::commands::processing::Edit,
    },
    NestArtwork {
        objects: Vec<EntityRef>,
        settings: NestingSettings,
    },
    GenerateBox {
        definition_json: String,
        family_id: Option<String>,
        family_version: Option<String>,
        group_panels: bool,
        create_reference_sheet: bool,
        refresh_copies: bool,
    },
    UpdateEffects {
        object: EntityRef,
        effect_version: String,
        spec: crate::commands::effects::UpdateSpec,
    },
    EditPath {
        object: EntityRef,
        node_version: String,
        convert_to_contours: bool,
        clear_manual_bridges: bool,
        tolerance_mm: f64,
        edit: crate::commands::path_editing::Edit,
    },
    EditNodes {
        object: EntityRef,
        node_version: String,
        convert_to_contours: bool,
        edit: crate::commands::node_editing::Edit,
    },
    UpdateDrawing {
        object: EntityRef,
        source: crate::drawing::DrawingSource,
    },
    CreateCode {
        name: String,
        page: EntityRef,
        layer: EntityRef,
        origin_mm: [f64; 2],
        spec: crate::generators::StoredCode,
        bind_as: String,
    },
    UpdateCode {
        object: EntityRef,
        spec: crate::generators::StoredCode,
    },
    CreateShape {
        shape: ShapeKind,
        name: String,
        page: EntityRef,
        layer: EntityRef,
        origin_mm: [f64; 2],
        size_mm: [f64; 2],
        bind_as: String,
    },
    TranslateArtwork {
        objects: Vec<EntityRef>,
        delta_mm: [f64; 2],
    },
    SelectArtwork {
        objects: Vec<EntityRef>,
    },
    InsertSymbol {
        symbol_id: String,
        content_sha256: String,
        dimension: SymbolDimension,
        size_mm: f64,
        page: EntityRef,
        layer: EntityRef,
        center_mm: [f64; 2],
        rotation_degrees: f64,
        bind_as: String,
    },
    Artwork {
        actions: Vec<DirectAction>,
    },
    Workspace {
        command: WorkspaceCommand,
    },
    CreateJob {
        name: String,
        bind_as: String,
        first_page_name: String,
        first_page_size_mm: [f64; 2],
        first_page_bind_as: String,
    },
    CreatePage {
        job: EntityRef,
        name: String,
        size_mm: [f64; 2],
        origin_mm: [f64; 2],
        bind_as: String,
    },
    ActivatePage {
        page: EntityRef,
    },
    ActivateLayer {
        layer: EntityRef,
    },
    UpdateLayer {
        layer: EntityRef,
        enabled: Option<bool>,
        visible: Option<bool>,
    },
    CreateLayer {
        job: EntityRef,
        name: String,
        color: [u8; 3],
        mode: LayerMode,
        speed_mm_min: f64,
        power_percent: f64,
        enabled: bool,
        bind_as: String,
    },
    RenameLayer {
        layer: EntityRef,
        name: String,
    },
    ReorderLayer {
        layer: EntityRef,
        direction: i8,
    },
    RemoveUnusedLayer {
        layer: EntityRef,
    },
    AssignLayer {
        object_ids: Vec<u64>,
        layer: EntityRef,
    },
}

impl ApplicationStep {
    pub fn allows_artwork_removal(&self) -> bool {
        match self {
            Self::GenerateBox {
                family_id: Some(_), ..
            }
            | Self::ExplodeCopies { .. }
            | Self::UpdateSeries { generate: true, .. }
            | Self::ImportSeriesAttachment { generate: true, .. }
            | Self::ImportSeriesData { generate: true, .. }
            | Self::EditSeriesData { generate: true, .. }
            | Self::RefreshSeriesSources { generate: true, .. } => true,
            Self::EditPath {
                edit: crate::commands::path_editing::Edit::Join { .. },
                ..
            } => true,
            Self::GenerateCalibration { request } => request.replace_group.is_some(),
            Self::Artwork { actions } => actions
                .iter()
                .any(|a| matches!(a, DirectAction::Delete { .. })),
            Self::Workspace { command } => matches!(
                command,
                WorkspaceCommand::DeleteJob { .. }
                    | WorkspaceCommand::DeletePage {
                        delete_artwork: true,
                        ..
                    }
            ),
            _ => false,
        }
    }

    pub fn requires_review(&self) -> bool {
        match self {
            Self::Processing {
                request: crate::commands::preparation::Request::Export { .. },
            }
            | Self::GenerateBox { .. }
            | Self::GenerateCalibration { .. }
            | Self::NestArtwork { .. }
            | Self::EditProcessing { .. }
            | Self::EditMaterial { .. } => true,
            Self::EditPath {
                convert_to_contours,
                clear_manual_bridges,
                edit,
                ..
            } => {
                *clear_manual_bridges
                    || *convert_to_contours
                    || matches!(
                        edit,
                        crate::commands::path_editing::Edit::Join { .. }
                            | crate::commands::path_editing::Edit::Split { .. }
                            | crate::commands::path_editing::Edit::Trim { .. }
                            | crate::commands::path_editing::Edit::TrimExtend { .. }
                    )
            }
            Self::EditNodes {
                convert_to_contours,
                edit,
                ..
            } => {
                *convert_to_contours
                    || matches!(edit, crate::commands::node_editing::Edit::Delete { .. })
            }
            Self::Workspace { command } => matches!(
                command,
                WorkspaceCommand::DeleteJob { .. } | WorkspaceCommand::DeletePage { .. }
            ),
            Self::Artwork { actions } => actions
                .iter()
                .any(|a| matches!(a, DirectAction::Delete { .. })),
            Self::ImportSeriesAttachment { .. }
            | Self::ImportSeriesData { .. }
            | Self::RemoveUnusedLayer { .. }
            | Self::UpdateSeries { generate: true, .. }
            | Self::EditSeriesData { generate: true, .. }
            | Self::RefreshSeriesSources { generate: true, .. } => true,
            _ => false,
        }
    }
}

fn command_error(message: impl Into<String>) -> DirectError {
    DirectError::Command(message.into())
}

fn name(value: &str) -> Result<(), DirectError> {
    if value.trim().is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        Err(command_error(
            "Name must contain 1..=256 bytes without control characters",
        ))
    } else {
        Ok(())
    }
}

struct Bindings(HashMap<String, (EntityKind, u64)>);
impl Bindings {
    fn resolve(&self, reference: &EntityRef, kind: EntityKind) -> Result<u64, DirectError> {
        match reference {
            EntityRef::Id(id) => Ok(*id),
            EntityRef::Created { created } => match self.0.get(created) {
                Some((actual, id)) if *actual == kind => Ok(*id),
                _ => Err(command_error(
                    "Created reference is missing, forward or has the wrong entity kind",
                )),
            },
        }
    }
    fn bind(&mut self, key: &str, kind: EntityKind, id: u64) -> Result<(), DirectError> {
        if key.is_empty()
            || key.len() > 64
            || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(command_error(
                "Creation binding must be a 1..=64 byte ASCII identifier",
            ));
        }
        if self.0.contains_key(key) {
            return Err(command_error("Creation binding is already defined"));
        }
        self.0.insert(key.into(), (kind, id));
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApplicationNotice {
    pub code: String,
    pub message: String,
}

impl From<&crate::box_host::BoxPublicationNotice> for ApplicationNotice {
    fn from(notice: &crate::box_host::BoxPublicationNotice) -> Self {
        use crate::box_host::BoxPublicationNotice;
        match notice {
            BoxPublicationNotice::Engine(diagnostic) => Self {
                code: diagnostic.code.clone(),
                message: format!(
                    "{} [{}]",
                    diagnostic.message,
                    diagnostic.panel_id.as_deref().unwrap_or("document")
                ),
            },
            BoxPublicationNotice::AssemblyReferencesRelocated { count } => Self {
                code: "box.assembly_references_relocated".into(),
                message: format!("Assembly references relocated: {count}"),
            },
            BoxPublicationNotice::CutTopologyNormalized { max_error_mm } => Self {
                code: "box.cut_topology_normalized".into(),
                message: format!("Maximum cut normalization error: {max_error_mm} mm"),
            },
        }
    }
}

#[derive(Debug, PartialEq)]
pub struct ApplicationProposal {
    pub document: Document,
    pub selection: Option<Vec<u64>>,
    pub notices: Vec<ApplicationNotice>,
}

pub fn prepare(
    source: &Document,
    steps: &[ApplicationStep],
    cancel: &AtomicBool,
    catalog: Option<&crate::symbols::SymbolCatalog>,
) -> Result<ApplicationProposal, DirectError> {
    prepare_with_fonts(source, steps, cancel, catalog, None)
}

pub fn prepare_with_fonts(
    source: &Document,
    steps: &[ApplicationStep],
    cancel: &AtomicBool,
    catalog: Option<&crate::symbols::SymbolCatalog>,
    fonts: Option<&crate::font_catalog::FontCatalog>,
) -> Result<ApplicationProposal, DirectError> {
    prepare_with_resources(source, steps, cancel, catalog, fonts, &[])
}

/// Admission remains live even when an idempotent session has cached a proposal.
pub fn validate_attachment_references(
    steps: &[ApplicationStep],
    attachments: &[crate::assistant::dataset_attachment::DatasetAttachment],
) -> Result<(), DirectError> {
    for step in steps {
        if let ApplicationStep::ImportSeriesAttachment { attachment_id, .. } = step {
            if attachments
                .iter()
                .filter(|item| item.id() == attachment_id)
                .count()
                != 1
            {
                return Err(command_error(
                    "Unknown, duplicate or revoked dataset attachment",
                ));
            }
        }
    }
    Ok(())
}

pub fn validate_material_references(
    steps: &[ApplicationStep],
    materials: Option<&crate::materials::MaterialLibraries>,
) -> Result<(), DirectError> {
    for step in steps {
        if let ApplicationStep::EditMaterial { catalog_sha256, .. } = step {
            crate::commands::materials::require_catalog(materials, catalog_sha256)
                .map_err(command_error)?;
        }
    }
    Ok(())
}

pub fn prepare_with_resources(
    source: &Document,
    steps: &[ApplicationStep],
    cancel: &AtomicBool,
    catalog: Option<&crate::symbols::SymbolCatalog>,
    fonts: Option<&crate::font_catalog::FontCatalog>,
    attachments: &[crate::assistant::dataset_attachment::DatasetAttachment],
) -> Result<ApplicationProposal, DirectError> {
    prepare_with_runtime(source, steps, cancel, catalog, fonts, attachments, None)
}

#[derive(Clone, Copy)]
pub struct NestingHooks<'a> {
    pub stop: Option<&'a AtomicBool>,
    pub progress: Option<&'a (dyn Fn(NestingProgress) + Send + Sync)>,
}

pub struct ApplicationRuntime<'a> {
    pub images: &'a [crate::assistant::image_attachment::ImageAttachment],
    pub materials: Option<&'a crate::materials::MaterialLibraries>,
    pub document_id: &'a str,
    pub revision: u64,
    pub generation: u64,
    pub nesting: Option<NestingHooks<'a>>,
}

pub fn prepare_with_runtime(
    source: &Document,
    steps: &[ApplicationStep],
    cancel: &AtomicBool,
    catalog: Option<&crate::symbols::SymbolCatalog>,
    fonts: Option<&crate::font_catalog::FontCatalog>,
    attachments: &[crate::assistant::dataset_attachment::DatasetAttachment],
    runtime: Option<&ApplicationRuntime<'_>>,
) -> Result<ApplicationProposal, DirectError> {
    prepare_scoped(
        source,
        steps,
        cancel,
        PreparationResources {
            catalog,
            fonts,
            attachments,
            runtime,
        },
        false,
    )
}

/// Private interpreter output only; ordinary provider replies retain their admission.
pub(super) fn prepare_script(
    source: &Document,
    steps: &[ApplicationStep],
    cancel: &AtomicBool,
    catalog: Option<&crate::symbols::SymbolCatalog>,
) -> Result<ApplicationProposal, DirectError> {
    prepare_scoped(
        source,
        steps,
        cancel,
        PreparationResources {
            catalog,
            fonts: None,
            attachments: &[],
            runtime: None,
        },
        true,
    )
}

struct PreparationResources<'a, 'runtime> {
    catalog: Option<&'a crate::symbols::SymbolCatalog>,
    fonts: Option<&'a crate::font_catalog::FontCatalog>,
    attachments: &'a [crate::assistant::dataset_attachment::DatasetAttachment],
    runtime: Option<&'a ApplicationRuntime<'runtime>>,
}

fn prepare_scoped(
    source: &Document,
    steps: &[ApplicationStep],
    cancel: &AtomicBool,
    resources: PreparationResources<'_, '_>,
    script: bool,
) -> Result<ApplicationProposal, DirectError> {
    let PreparationResources {
        catalog,
        fonts,
        attachments,
        runtime,
    } = resources;
    let max_steps = if script {
        MAX_SCRIPT_STEPS
    } else {
        MAX_APPLICATION_STEPS
    };
    let max_actions = if script {
        MAX_SCRIPT_STEPS
    } else {
        super::MAX_ACTIONS
    };
    validate_attachment_references(steps, attachments)?;
    validate_material_references(steps, runtime.and_then(|runtime| runtime.materials))?;
    if steps.is_empty() || steps.len() > max_steps {
        return Err(command_error(format!(
            "Application batch requires 1..={max_steps} steps"
        )));
    }
    let action_count: usize = steps
        .iter()
        .map(|step| match step {
            ApplicationStep::Artwork { actions } => actions.len(),
            ApplicationStep::CreateCode { .. }
            | ApplicationStep::AttachTextToPath { .. }
            | ApplicationStep::UpdateTextOnPath { .. }
            | ApplicationStep::DetachTextFromPath { .. }
            | ApplicationStep::CreateSeries { .. }
            | ApplicationStep::UpdateSeries { .. }
            | ApplicationStep::ImportSeriesAttachment { .. }
            | ApplicationStep::ImportSeriesData { .. }
            | ApplicationStep::EditSeriesData { .. }
            | ApplicationStep::RefreshSeriesSources { .. }
            | ApplicationStep::DetachSeries { .. }
            | ApplicationStep::CreateCopies { .. }
            | ApplicationStep::UpdateCopies { .. }
            | ApplicationStep::UnlinkCopies { .. }
            | ApplicationStep::ExplodeCopies { .. }
            | ApplicationStep::ImportImageAttachment { .. }
            | ApplicationStep::BooleanArtwork { .. }
            | ApplicationStep::OffsetArtwork { .. }
            | ApplicationStep::TraceImage { .. }
            | ApplicationStep::TraceImageCenterline { .. }
            | ApplicationStep::TraceImageColors { .. }
            | ApplicationStep::CreateImage { .. }
            | ApplicationStep::UpdateImage { .. }
            | ApplicationStep::CreateText { .. }
            | ApplicationStep::UpdateText { .. }
            | ApplicationStep::CreateDrawing { .. }
            | ApplicationStep::NestArtwork { .. }
            | ApplicationStep::GenerateBox { .. }
            | ApplicationStep::GenerateCalibration { .. }
            | ApplicationStep::UpdateEffects { .. }
            | ApplicationStep::EditPath { .. }
            | ApplicationStep::EditNodes { .. }
            | ApplicationStep::UpdateDrawing { .. }
            | ApplicationStep::UpdateCode { .. }
            | ApplicationStep::ImportSvg { .. }
            | ApplicationStep::CreateShape { .. }
            | ApplicationStep::TranslateArtwork { .. }
            | ApplicationStep::AssignLayer { .. } => 1,
            _ => 0,
        })
        .sum();
    if action_count > max_actions {
        return Err(command_error(
            "Application batch exceeds the total artwork action budget",
        ));
    }
    let mut draft = source.clone();
    let mut bindings = Bindings(HashMap::new());
    let mut selection = None;
    let mut notices = Vec::new();
    for step in steps {
        if cancel.load(Ordering::Acquire) {
            return Err(DirectError::Cancelled);
        }
        match step {
            ApplicationStep::ImportSvg{name:label,source,page,layer,origin_mm,tolerance_mm,fit_bounds_mm}=>{
                name(label)?;
                let target=crate::commands::svg::Destination{name:label,page:bindings.resolve(page,EntityKind::Page)?,layer:bindings.resolve(layer,EntityKind::Layer)?,origin_mm:*origin_mm};
                let prepared = match fit_bounds_mm {
                    Some(fit) => crate::commands::svg::prepare_fitted(&draft, source, &target, *tolerance_mm, fit, cancel),
                    None => crate::commands::svg::prepare(&draft, source, &target, *tolerance_mm, cancel),
                }.map_err(command_error)?;
                selection=Some(prepared.selection);draft=prepared.document;
                notices.push(ApplicationNotice{code:"svg.f64_import".into(),message:format!("SVG curve conversion tolerance: {tolerance_mm} mm.")});
            }
            ApplicationStep::CreateSeries {
                source_ids,
                inputs,
                dataset,
                bindings: fields,
                layout,
                generate,
            } => {
                let dataset = if inputs.is_empty() {
                    std::borrow::Cow::Borrowed(dataset)
                } else {
                    std::borrow::Cow::Owned(
                        crate::variable_text::data_input::apply(dataset.clone(), inputs, cancel)
                            .map_err(command_error)?,
                    )
                };
                draft = crate::commands::series::create(
                    &draft,
                    crate::commands::series::Create {
                        sources: source_ids,
                        data: &dataset,
                        bindings: fields,
                        layout: *layout,
                        generate: *generate,
                    },
                    cancel,
                )
                .map_err(command_error)?;
                if *generate {
                    selection = Some(Vec::new());
                }
            }
            ApplicationStep::RefreshSeriesSources {
                series_id,
                generate,
                relayout,
                decisions,
            } => {
                let choices: HashMap<_, _> = decisions
                    .iter()
                    .map(|choice| (choice.item_key.clone(), choice.decision))
                    .collect();
                if choices.len() != decisions.len() {
                    return Err(command_error("Duplicate series conflict decision"));
                }
                draft = crate::commands::series::refresh_sources(
                    &draft,
                    crate::commands::series::Refresh {
                        id: series_id,
                        generate: *generate,
                        relayout: *relayout,
                        decisions: &choices,
                    },
                    cancel,
                )
                .map_err(command_error)?;
                if *generate {
                    selection = Some(Vec::new());
                }
            }
            ApplicationStep::ImportSeriesAttachment {
                series_id,
                attachment_id,
                mappings,
                quantity_column,
                generate,
                relayout,
                decisions,
            } => {
                let mut matching = attachments.iter().filter(|item| item.id() == attachment_id);
                let attachment = matching
                    .next()
                    .ok_or_else(|| command_error("Unknown or revoked dataset attachment"))?;
                if matching.next().is_some() {
                    return Err(command_error("Duplicate attachment identity"));
                }
                let choices: HashMap<_, _> = decisions
                    .iter()
                    .map(|choice| (choice.item_key.clone(), choice.decision))
                    .collect();
                if choices.len() != decisions.len() {
                    return Err(command_error("Duplicate series conflict decision"));
                }
                draft = crate::commands::series::import_snapshot(
                    &draft,
                    crate::commands::series::ImportSnapshot {
                        id: series_id,
                        snapshot: attachment.dataset(),
                        mappings,
                        quantity_column: *quantity_column,
                        generate: *generate,
                        relayout: *relayout,
                        decisions: &choices,
                    },
                    cancel,
                )
                .map_err(command_error)?;
                if *generate {
                    selection = Some(Vec::new());
                }
            }
            ApplicationStep::ImportSeriesData {
                series_id,
                text,
                delimiter,
                mappings,
                quantity_column,
                generate,
                relayout,
                decisions,
            } => {
                let choices: HashMap<_, _> = decisions
                    .iter()
                    .map(|choice| (choice.item_key.clone(), choice.decision))
                    .collect();
                if choices.len() != decisions.len() {
                    return Err(command_error("Duplicate series conflict decision"));
                }
                draft = crate::commands::series::import_data(
                    &draft,
                    crate::commands::series::ImportData {
                        id: series_id,
                        text,
                        delimiter: *delimiter,
                        mappings,
                        quantity_column: *quantity_column,
                        generate: *generate,
                        relayout: *relayout,
                        decisions: &choices,
                    },
                    cancel,
                )
                .map_err(command_error)?;
                if *generate {
                    selection = Some(Vec::new());
                }
            }
            ApplicationStep::EditSeriesData {
                series_id,
                inputs,
                generate,
                relayout,
                decisions,
            } => {
                let choices: HashMap<_, _> = decisions
                    .iter()
                    .map(|choice| (choice.item_key.clone(), choice.decision))
                    .collect();
                if choices.len() != decisions.len() {
                    return Err(command_error("Duplicate series conflict decision"));
                }
                draft = crate::commands::series::edit_data(
                    &draft,
                    crate::commands::series::EditData {
                        id: series_id,
                        inputs,
                        generate: *generate,
                        relayout: *relayout,
                        decisions: &choices,
                    },
                    cancel,
                )
                .map_err(command_error)?;
                if *generate {
                    selection = Some(Vec::new());
                }
            }
            ApplicationStep::UpdateSeries {
                series_id,
                dataset,
                bindings: fields,
                layout,
                generate,
                relayout,
                decisions,
            } => {
                let choices: HashMap<_, _> = decisions
                    .iter()
                    .map(|choice| (choice.item_key.clone(), choice.decision))
                    .collect();
                if choices.len() != decisions.len() {
                    return Err(command_error("Duplicate series conflict decision"));
                }
                draft = crate::commands::series::update(
                    &draft,
                    crate::commands::series::Update {
                        id: series_id,
                        data: dataset,
                        bindings: fields,
                        layout: *layout,
                        generate: *generate,
                        relayout: *relayout,
                        decisions: &choices,
                    },
                    cancel,
                )
                .map_err(command_error)?;
                if *generate {
                    selection = Some(Vec::new());
                }
            }
            ApplicationStep::DetachSeries { series_id } => {
                draft = crate::commands::series::detach(&draft, series_id, cancel)
                    .map_err(command_error)?;
            }
            ApplicationStep::CreateCopies {
                name: title,
                sources,
                spec,
                guide,
                world_offset_mm,
                bind_as,
            } => {
                name(title)?;
                let sources = sources
                    .iter()
                    .map(|r| bindings.resolve(r, EntityKind::Artwork))
                    .collect::<Result<Vec<_>, _>>()?;
                let guide = guide
                    .as_ref()
                    .map(|r| bindings.resolve(r, EntityKind::Artwork))
                    .transpose()?;
                let target = crate::commands::copies::CopyDestination {
                    name: title.clone(),
                    offset_mm: *world_offset_mm,
                };
                let proposal =
                    crate::commands::copies::create(&draft, &sources, spec, guide, &target, cancel)
                        .map_err(command_error)?;
                let id = proposal.selection[0];
                draft = proposal.document;
                bindings.bind(bind_as, EntityKind::Artwork, id)?;
            }
            ApplicationStep::UpdateCopies {
                object,
                spec,
                guide,
            } => {
                let id = bindings.resolve(object, EntityKind::Artwork)?;
                let guide = guide
                    .as_ref()
                    .map(|r| bindings.resolve(r, EntityKind::Artwork))
                    .transpose()?;
                draft = crate::commands::copies::update(&draft, id, spec, guide, cancel)
                    .map_err(command_error)?
                    .document;
            }
            ApplicationStep::UnlinkCopies { objects } => {
                let ids = objects
                    .iter()
                    .map(|r| bindings.resolve(r, EntityKind::Artwork))
                    .collect::<Result<Vec<_>, _>>()?;
                draft =
                    crate::commands::copies::unlink(&draft, &ids, cancel).map_err(command_error)?;
            }
            ApplicationStep::ExplodeCopies { object } => {
                let id = bindings.resolve(object, EntityKind::Artwork)?;
                let proposal =
                    crate::commands::copies::explode(&draft, id, cancel).map_err(command_error)?;
                selection = Some(
                    proposal
                        .selection
                        .into_iter()
                        .filter(|id| {
                            proposal.document.objects.iter().any(|object| {
                                object.id == *id
                                    && object.location.is_page(proposal.document.active_page)
                            })
                        })
                        .collect(),
                );
                draft = proposal.document;
            }
            ApplicationStep::CreateImage {
                name: title,
                page,
                layer,
                asset,
                origin_mm,
                size_mm,
                spec,
                bind_as,
            } => {
                name(title)?;
                let target = crate::commands::image::ImageDestination {
                    name: title.clone(),
                    location: bindings.resolve(page, EntityKind::Page)?.into(),
                    layer_id: bindings.resolve(layer, EntityKind::Layer)?,
                    origin_mm: *origin_mm,
                    size_mm: *size_mm,
                };
                let prepared =
                    crate::commands::image::propose_create(&draft, asset, spec, &target, cancel)
                        .map_err(command_error)?;
                let id = prepared.selection[0];
                draft = prepared.document;
                bindings.bind(bind_as, EntityKind::Artwork, id)?;
            }
            ApplicationStep::ImportImageAttachment { attachment_id, name: title, page, layer, origin_mm, size_mm, bind_as } => {
                name(title)?;
                let image = runtime.and_then(|r|r.images.iter().find(|i|i.id()==attachment_id)).ok_or_else(||command_error("Admitted image attachment is unavailable"))?;
                let target = crate::commands::image::ImageDestination { name:title.clone(), location:bindings.resolve(page, EntityKind::Page)?.into(),layer_id:bindings.resolve(layer, EntityKind::Layer)?,origin_mm:*origin_mm,size_mm:*size_mm };
                let source=image.source(*size_mm,cancel).map_err(command_error)?;
                let spec=crate::commands::image::ImageSpec {crop:None,flip_horizontal:false,flip_vertical:false,quarter_turn:crate::image_tools::QuarterTurn::None,tone:Default::default()};
                let mut proposal=crate::commands::image::propose_from_source(&draft,source,&spec,&target,cancel).map_err(command_error)?;
                let id=proposal.selection[0];
                let object=proposal.document.objects.iter_mut().find(|o|o.id==id).ok_or_else(||command_error("Imported image identity missing"))?;
                object.processing_assigned=false;
                object.imported_source=Some(crate::document::ImportedSource {format:crate::document::ImportedFormat::Raster,source_sha256:image.file_digest(),element_id:None,group_ids:vec![]});
                proposal.document.validate().map_err(command_error)?;
                draft=proposal.document;
                bindings.bind(bind_as,EntityKind::Artwork,id)?;
            }
            ApplicationStep::TraceImage { object, layer, settings } => {
                let id=bindings.resolve(object,EntityKind::Artwork)?;
                let layer=bindings.resolve(layer,EntityKind::Layer)?;
                let proposal=crate::commands::image_trace::propose(&draft,id,layer,settings,cancel).map_err(command_error)?;
                notices.push(ApplicationNotice {code:"images.native_trace".into(),message:format!("Native outline trace created {} editable paths; source image retained unchanged",proposal.selection.len())});
                draft=proposal.document;
            }
            ApplicationStep::BooleanArtwork {base,others,operation,keep_original,select_result} => {
                let base=bindings.resolve(base,EntityKind::Artwork)?;
                let others=others.iter().map(|reference|bindings.resolve(reference,EntityKind::Artwork))
                    .collect::<Result<Vec<_>,_>>()?;
                let prepared=crate::commands::modifier::boolean(&draft,base,&others,*operation,
                    *keep_original,*select_result,cancel).map_err(command_error)?;
                notices.push(ApplicationNotice {code:"geometry.native_boolean".into(),message:format!(
                    "Native {:?}: {} created outputs; maximum operation error {} mm; {} diagnostics. keep_original:false hides source records, never deletes them.",
                    operation,prepared.created_count,prepared.max_error_mm,prepared.diagnostics.len())});
                for diagnostic in prepared.diagnostics {
                    notices.push(ApplicationNotice {code:format!("geometry.{}",diagnostic.code),message:diagnostic.message});
                }
                selection=Some(prepared.proposal.selection);draft=prepared.proposal.document;
            }
            ApplicationStep::OffsetArtwork {objects,spec} => {
                let ids=objects.iter().map(|reference|bindings.resolve(reference,EntityKind::Artwork))
                    .collect::<Result<Vec<_>,_>>()?;
                let prepared=crate::commands::modifier::offset(&draft,&ids,spec,cancel).map_err(command_error)?;
                notices.push(ApplicationNotice {code:"geometry.native_offset".into(),message:format!(
                    "Native offset: {} created outputs; maximum operation error {} mm; {} diagnostics; original records retained with requested visibility.",
                    prepared.created_count,prepared.max_error_mm,prepared.diagnostics.len())});
                for diagnostic in prepared.diagnostics {
                    notices.push(ApplicationNotice {code:format!("geometry.{}",diagnostic.code),message:diagnostic.message});
                }
                selection=Some(prepared.proposal.selection);draft=prepared.proposal.document;
            }
            ApplicationStep::TraceImageCenterline { object, layer, settings, keep_isolated_marks } => {
                let id=bindings.resolve(object,EntityKind::Artwork)?;
                let layer=layer.as_ref().map(|layer|bindings.resolve(layer,EntityKind::Layer)).transpose()?;
                let proposal=crate::commands::image_trace::propose_centerline(&draft,id,layer,settings,*keep_isolated_marks,cancel).map_err(command_error)?;
                notices.push(ApplicationNotice {code:"images.native_centerline".into(),message:format!("Native centerline created {} outputs including preserved isolated reference marks; original image retained unchanged",proposal.selection.len())});
                selection=Some(proposal.selection.clone());
                draft=proposal.document;
            }
            ApplicationStep::TraceImageColors { object, settings, layer_mappings } => {
                let id=bindings.resolve(object,EntityKind::Artwork)?;
                let mappings=layer_mappings.iter().map(|layer|layer.as_ref().map(|layer|bindings.resolve(layer,EntityKind::Layer)).transpose()).collect::<Result<Vec<_>,_>>()?;
                let proposal=crate::commands::image_trace::propose_colors(&draft,id,settings,&mappings,cancel).map_err(command_error)?;
                notices.push(ApplicationNotice {code:"images.native_colors".into(),message:format!("Native color tracing created {} editable outputs with native fill/line policies; original image retained unchanged",proposal.selection.len())});
                selection=Some(proposal.selection.clone());
                draft=proposal.document;
            }
            ApplicationStep::UpdateImage { object, spec } => {
                let id = bindings.resolve(object, EntityKind::Artwork)?;
                draft = crate::commands::image::propose_update(&draft, id, spec, cancel)
                    .map_err(command_error)?;
            }
            ApplicationStep::AttachTextToPath {
                object,
                guide,
                path_spec,
            } => {
                let id = bindings.resolve(object, EntityKind::Artwork)?;
                let guide = bindings.resolve(guide, EntityKind::Artwork)?;
                let source =
                    crate::commands::text_path::attach_source(&draft, id, guide, path_spec, cancel)
                        .map_err(command_error)?;
                let layout =
                    crate::commands::text_path::layout(&source, cancel).map_err(command_error)?;
                draft = crate::commands::text_path::propose_generated(
                    &draft,
                    id,
                    crate::document::ContentSource::TextOnPath(Box::new(source)),
                    layout.path,
                    cancel,
                )
                .map_err(command_error)?;
            }
            ApplicationStep::UpdateTextOnPath {
                object,
                text,
                path_spec,
            } => {
                let id = bindings.resolve(object, EntityKind::Artwork)?;
                let object = draft
                    .objects
                    .iter()
                    .find(|o| o.id == id)
                    .ok_or_else(|| command_error("Text artwork no longer exists"))?;
                let Some(crate::document::ContentSource::TextOnPath(previous)) =
                    &object.content_source
                else {
                    return Err(command_error(
                        "Path-text update requires editable TextOnPath artwork",
                    ));
                };
                let mut source = previous.as_ref().clone();
                source.text = crate::commands::text::resolve_source(
                    &draft,
                    text,
                    Some(&previous.text),
                    cancel,
                    fonts,
                )
                .map_err(command_error)?;
                path_spec.apply(&mut source);
                let layout =
                    crate::commands::text_path::layout(&source, cancel).map_err(command_error)?;
                draft = crate::commands::text_path::propose_generated(
                    &draft,
                    id,
                    crate::document::ContentSource::TextOnPath(Box::new(source)),
                    layout.path,
                    cancel,
                )
                .map_err(command_error)?;
            }
            ApplicationStep::DetachTextFromPath { object } => {
                let id = bindings.resolve(object, EntityKind::Artwork)?;
                let object = draft
                    .objects
                    .iter()
                    .find(|o| o.id == id)
                    .ok_or_else(|| command_error("Text artwork no longer exists"))?;
                let (source, anchor) =
                    crate::commands::text_path::detached_source(object).map_err(command_error)?;
                let layout =
                    crate::commands::text::layout(&source, cancel).map_err(command_error)?;
                let path = crate::commands::text::place_layout(&layout, anchor);
                draft = crate::commands::text_path::propose_generated(
                    &draft,
                    id,
                    crate::document::ContentSource::Text(source),
                    path,
                    cancel,
                )
                .map_err(command_error)?;
            }
            ApplicationStep::CreateText {
                name: title,
                page,
                layer,
                origin_mm,
                spec,
                bind_as,
            } => {
                name(title)?;
                let target = crate::commands::text::TextTarget::Create {
                    name: title.clone(),
                    location: bindings.resolve(page, EntityKind::Page)?.into(),
                    layer_id: bindings.resolve(layer, EntityKind::Layer)?,
                    origin_mm: *origin_mm,
                };
                let source =
                    crate::commands::text::resolve_source(&draft, spec, None, cancel, fonts)
                        .map_err(command_error)?;
                let layout =
                    crate::commands::text::layout(&source, cancel).map_err(command_error)?;
                let path = crate::commands::text::place_layout(&layout, *origin_mm);
                let prepared =
                    crate::commands::text::propose_generated(&draft, source, path, &target, cancel)
                        .map_err(command_error)?;
                let id = prepared.selection[0];
                draft = prepared.document;
                bindings.bind(bind_as, EntityKind::Artwork, id)?;
            }
            ApplicationStep::UpdateText { object, spec } => {
                let id = bindings.resolve(object, EntityKind::Artwork)?;
                let object = draft
                    .objects
                    .iter()
                    .find(|o| o.id == id)
                    .ok_or_else(|| command_error("Text artwork no longer exists"))?;
                let Some(crate::document::ContentSource::Text(previous)) = &object.content_source
                else {
                    return Err(command_error("Text update requires editable Text artwork"));
                };
                let origin = object.origin;
                let source = crate::commands::text::resolve_source(
                    &draft,
                    spec,
                    Some(previous),
                    cancel,
                    fonts,
                )
                .map_err(command_error)?;
                let layout =
                    crate::commands::text::layout(&source, cancel).map_err(command_error)?;
                let path = crate::commands::text::place_layout(&layout, origin);
                draft = crate::commands::text::propose_generated(
                    &draft,
                    source,
                    path,
                    &crate::commands::text::TextTarget::Update { object_id: id },
                    cancel,
                )
                .map_err(command_error)?
                .document;
            }
            ApplicationStep::CreateDrawing {
                name: title,
                page,
                layer,
                source: drawing,
                bind_as,
            } => {
                name(title)?;
                let target = crate::commands::drawing::DrawingTarget::Create {
                    name: title.clone(),
                    location: bindings.resolve(page, EntityKind::Page)?.into(),
                    layer_id: bindings.resolve(layer, EntityKind::Layer)?,
                };
                let generated = crate::drawing::evaluate_source(drawing, cancel)
                    .map_err(|e| command_error(e.to_string()))?;
                let proposal = crate::commands::drawing::propose_generated(
                    &draft,
                    drawing.kind,
                    &generated,
                    &target,
                    crate::commands::drawing::SourceFrame::BeforePlacement,
                    cancel,
                )
                .map_err(command_error)?;
                let id = proposal.selection[0];
                draft = proposal.document;
                bindings.bind(bind_as, EntityKind::Artwork, id)?;
            }
            ApplicationStep::FileOperation {..}=>return Err(command_error("File operations require the native file host and cannot run in a document/Python transaction")),
            ApplicationStep::Preferences {..}=>return Err(command_error("Preferences require a standalone native host workflow; they cannot mutate a document or run inside Python")),
            ApplicationStep::Processing {..}=>return Err(command_error("Processing workflow requests must be standalone and dispatched through the native host artifact handler, not document preparation")),
            ApplicationStep::EditMaterial {
                layer,
                layer_sha256,
                catalog_sha256,
                family,
                edit,
            } => {
                let id = bindings.resolve(layer, EntityKind::Layer)?;
                let materials = runtime
                    .and_then(|runtime| runtime.materials)
                    .ok_or_else(|| {
                        command_error("Native material catalog snapshot is unavailable")
                    })?;
                let proposal = crate::commands::materials::prepare(
                    &draft,
                    id,
                    layer_sha256,
                    materials,
                    catalog_sha256,
                    *family,
                    edit,
                    cancel,
                )
                .map_err(command_error)?;
                notices.push(ApplicationNotice {code:"materials.family_changed".into(),message:format!("Material {:?} family updated on layer {} using the captured native catalog. The other family and artwork are preserved. Processing settings only; prepare and inspect a machining plan separately.",family,id)});
                draft = proposal.document;
            }
            ApplicationStep::EditProcessing {
                layer,
                layer_sha256,
                edit,
            } => {
                let id = bindings.resolve(layer, EntityKind::Layer)?;
                let prepared =
                    crate::commands::processing::prepare(&draft, id, layer_sha256, edit, cancel)
                        .map_err(command_error)?;
                let resulting = prepared
                    .proposal
                    .document
                    .layer(id)
                    .ok_or_else(|| command_error("Processing layer disappeared"))?;
                let created = prepared
                    .created_stage_id
                    .map(|id| format!(" New stage ID: {id}."))
                    .unwrap_or_default();
                notices.push(ApplicationNotice { code: "processing.settings_changed".into(), message: format!("Layer {} (Job {}): {} stages, {} global repetitions.{} Processing settings updated; no machining plan was calculated. Read the resulting program before further edits.", id, resulting.job_id, resulting.program.stages().len(), resulting.program.global_passes(), created) });
                draft = prepared.proposal.document;
            }
            ApplicationStep::NestArtwork { objects, settings } => {
                let runtime = runtime
                    .ok_or_else(|| command_error("Nesting requires a host runtime snapshot"))?;
                let ids = objects
                    .iter()
                    .map(|object| bindings.resolve(object, EntityKind::Artwork))
                    .collect::<Result<Vec<_>, _>>()?;
                if ids.is_empty()
                    || ids.len() > crate::document::MAX_DOCUMENT_OBJECTS
                    || ids.iter().collect::<std::collections::HashSet<_>>().len() != ids.len()
                {
                    return Err(command_error(
                        "Nesting requires explicit unique existing artwork references",
                    ));
                }
                let hooks = runtime.nesting.as_ref();
                let prepared = prepare_nesting_with_stop(
                    &draft,
                    runtime.revision,
                    &ids,
                    settings,
                    cancel,
                    hooks.and_then(|hooks| hooks.stop),
                    hooks.and_then(|hooks| hooks.progress),
                )
                .map_err(command_error)?;
                let outcome = prepared
                    .portfolio
                    .proposals
                    .first()
                    .ok_or_else(|| command_error("Native nesting result is missing"))?;
                notices.push(ApplicationNotice {code:"nesting.verified_result".into(),message:format!("Verified nesting: {} of {} units placed on {} Pages; geometry tolerance {} mm. Shared-cut length {} mm is an estimate, not a finalized machining plan.",outcome.objective.placed_count,outcome.objective.total_count,outcome.objective.pages_used,settings.tolerance_mm,outcome.objective.shared_cut_mm)});
                if prepared.portfolio.timed_out {
                    notices.push(ApplicationNotice {code:"nesting.time_budget".into(),message:"Search time budget reached; retaining the verified proposal for review, without claiming optimality.".into()});
                }
                if prepared.portfolio.stopped {
                    notices.push(ApplicationNotice {code:"nesting.stopped".into(),message:"Search stopped; retaining the best already verified proposal for review.".into()});
                }
                if !outcome.unplaced.is_empty() {
                    notices.push(ApplicationNotice {
                        code: "nesting.unplaced".into(),
                        message: format!(
                            "Unplaced instances remain unprocessed: {}",
                            serde_json::to_string(&outcome.unplaced).map_err(|_| command_error(
                                "Could not encode complete unplaced disclosure"
                            ))?
                        ),
                    });
                }
                if !prepared.automatically_included_ids.is_empty() {
                    notices.push(ApplicationNotice {
                        code: "nesting.dependencies".into(),
                        message: format!(
                            "Native rigid/dependency units also include artwork IDs: {}",
                            serde_json::to_string(&prepared.automatically_included_ids).map_err(
                                |_| command_error("Could not encode nesting dependencies")
                            )?
                        ),
                    });
                }
                draft = prepared.proposal.document;
                selection = Some(
                    prepared
                        .proposal
                        .selection
                        .into_iter()
                        .filter(|id| {
                            draft.objects.iter().any(|object| {
                                object.id == *id && object.location.is_page(draft.active_page)
                            })
                        })
                        .collect(),
                );
            }
            ApplicationStep::GenerateBox {
                definition_json,
                family_id,
                family_version,
                group_panels,
                create_reference_sheet,
                refresh_copies,
            } => {
                let runtime = runtime.ok_or_else(|| {
                    command_error("Box generation requires a host runtime snapshot")
                })?;
                let definition = crate::commands::boxes::parse_definition_json(definition_json)
                    .map_err(command_error)?;
                let result = prepare_box(
                    &draft,
                    BoxPreparationRequest {
                        document_id: runtime.document_id,
                        document_revision: runtime.revision,
                        generation: runtime.generation,
                        definition: &definition,
                        family_id: family_id.as_deref(),
                        family_version: family_version.as_deref(),
                        group_panels: *group_panels,
                        create_reference_sheet: *create_reference_sheet,
                        refresh_copies: *refresh_copies,
                    },
                    cancel,
                )
                .map_err(command_error)?;
                notices.extend(result.notices.iter().map(ApplicationNotice::from));
                draft = result.proposal.document;
                selection = Some(
                    result
                        .proposal
                        .selection
                        .into_iter()
                        .filter(|id| {
                            draft.objects.iter().any(|object| {
                                object.id == *id && object.location.is_page(draft.active_page)
                            })
                        })
                        .collect(),
                );
            }
            ApplicationStep::UpdateEffects {
                object,
                effect_version,
                spec,
            } => {
                let id = bindings.resolve(object, EntityKind::Artwork)?;
                let proposal =
                    crate::commands::effects::update(&draft, id, effect_version, spec, cancel)
                        .map_err(command_error)?;
                draft = proposal.document;
                selection = Some(proposal.selection);
            }
            ApplicationStep::GenerateCalibration { request } => {
                let proposal=crate::commands::calibration::prepare(&draft,request,cancel).map_err(command_error)?;
                draft=proposal.document;selection=Some(proposal.selection);
            }
            ApplicationStep::EditPath {
                object,
                node_version,
                convert_to_contours,
                clear_manual_bridges,
                tolerance_mm,
                edit,
            } => {
                let id = bindings.resolve(object, EntityKind::Artwork)?;
                let proposal = crate::commands::path_editing::edit(
                    &draft,
                    id,
                    node_version,
                    crate::commands::path_editing::AdoptionOptions {
                        convert_to_contours: *convert_to_contours,
                        clear_manual_bridges: *clear_manual_bridges,
                    },
                    edit,
                    *tolerance_mm,
                    cancel,
                )
                .map_err(command_error)?;
                draft = proposal.document;
                selection = Some(proposal.selection);
            }
            ApplicationStep::EditNodes {
                object,
                node_version,
                convert_to_contours,
                edit,
            } => {
                let id = bindings.resolve(object, EntityKind::Artwork)?;
                // Validate identity before preparing any geometry changes.
                let ids = direct::valid_selection(&draft, &[id])?;
                let proposal = crate::commands::node_editing::edit(
                    &draft,
                    id,
                    node_version,
                    *convert_to_contours,
                    edit,
                    cancel,
                )
                .map_err(command_error)?;
                draft = proposal.document;
                selection = Some(ids);
            }
            ApplicationStep::UpdateDrawing {
                object,
                source: drawing,
            } => {
                let id = bindings.resolve(object, EntityKind::Artwork)?;
                let target = crate::commands::drawing::DrawingTarget::Update { object_id: id };
                let generated = crate::drawing::evaluate_source(drawing, cancel)
                    .map_err(|e| command_error(e.to_string()))?;
                draft = crate::commands::drawing::propose_generated(
                    &draft,
                    drawing.kind,
                    &generated,
                    &target,
                    crate::commands::drawing::SourceFrame::BeforePlacement,
                    cancel,
                )
                .map_err(command_error)?
                .document;
            }
            ApplicationStep::CreateCode {
                name: title,
                page,
                layer,
                origin_mm,
                spec,
                bind_as,
            } => {
                name(title)?;
                let result = crate::generators::generate(spec, cancel)
                    .map_err(|e| command_error(e.to_string()))?;
                let target = crate::commands::code::CodeTarget {
                    object_id: None,
                    name: title.clone(),
                    location: bindings.resolve(page, EntityKind::Page)?.into(),
                    layer_id: bindings.resolve(layer, EntityKind::Layer)?,
                    origin_mm: *origin_mm,
                    placement: crate::placement::AffinePlacement::identity(),
                };
                let proposal = crate::commands::code::propose_generated(
                    &draft, spec, &result, &target, cancel,
                )
                .map_err(command_error)?;
                let id = proposal.selection[0];
                draft = proposal.document;
                bindings.bind(bind_as, EntityKind::Artwork, id)?;
            }
            ApplicationStep::UpdateCode { object, spec } => {
                let id = bindings.resolve(object, EntityKind::Artwork)?;
                let object = draft
                    .objects
                    .iter()
                    .find(|o| o.id == id)
                    .ok_or_else(|| command_error("Code artwork no longer exists"))?;
                if !matches!(
                    object.content_source,
                    Some(crate::document::ContentSource::Code(_))
                ) {
                    return Err(command_error(
                        "Code update requires existing editable Code artwork",
                    ));
                }
                let target = crate::commands::code::CodeTarget {
                    object_id: Some(id),
                    name: object.name.clone(),
                    location: object.location,
                    layer_id: object.layer_id,
                    origin_mm: object.origin,
                    placement: object.placement,
                };
                let result = crate::generators::generate(spec, cancel)
                    .map_err(|e| command_error(e.to_string()))?;
                draft = crate::commands::code::propose_generated(
                    &draft, spec, &result, &target, cancel,
                )
                .map_err(command_error)?
                .document;
            }
            ApplicationStep::CreateShape {
                shape,
                name: title,
                page,
                layer,
                origin_mm,
                size_mm,
                bind_as,
            } => {
                name(title)?;
                let page_id = bindings.resolve(page, EntityKind::Page)?;
                let layer_id = bindings.resolve(layer, EntityKind::Layer)?;
                let action = match shape {
                    ShapeKind::Rectangle => DirectAction::CreateRectangle {
                        name: title.clone(),
                        location: page_id.into(),
                        layer_id,
                        origin_mm: *origin_mm,
                        size_mm: *size_mm,
                    },
                    ShapeKind::Ellipse => DirectAction::CreateEllipse {
                        name: title.clone(),
                        location: page_id.into(),
                        layer_id,
                        origin_mm: *origin_mm,
                        size_mm: *size_mm,
                    },
                };
                let before: std::collections::HashSet<_> =
                    draft.objects.iter().map(|o| o.id).collect();
                draft = direct::prepare_artwork(&draft, &[action], cancel)?;
                let id = draft
                    .objects
                    .iter()
                    .find(|o| !before.contains(&o.id))
                    .ok_or_else(|| command_error("Shape creation returned no identity"))?
                    .id;
                bindings.bind(bind_as, EntityKind::Artwork, id)?;
            }
            ApplicationStep::TranslateArtwork { objects, delta_mm } => {
                let object_ids = objects
                    .iter()
                    .map(|r| bindings.resolve(r, EntityKind::Artwork))
                    .collect::<Result<Vec<_>, _>>()?;
                draft = direct::prepare_artwork(
                    &draft,
                    &[DirectAction::Translate {
                        object_ids,
                        delta_mm: *delta_mm,
                    }],
                    cancel,
                )?;
            }
            ApplicationStep::SelectArtwork { objects } => {
                let ids = objects
                    .iter()
                    .map(|r| bindings.resolve(r, EntityKind::Artwork))
                    .collect::<Result<Vec<_>, _>>()?;
                selection = Some(direct::valid_selection(&draft, &ids)?);
            }

            ApplicationStep::InsertSymbol {
                symbol_id,
                content_sha256,
                dimension,
                size_mm,
                page,
                layer,
                center_mm,
                rotation_degrees,
                bind_as,
            } => {
                let catalog = catalog
                    .ok_or_else(|| command_error("Symbol catalog is unavailable in this client"))?;
                let entry = catalog.get(symbol_id).ok_or_else(|| {
                    command_error("Symbol is not installed; search the available catalog first")
                })?;
                if entry.stored.content_sha256 != *content_sha256 {
                    return Err(command_error(
                        "Symbol changed since search; search the catalog again",
                    ));
                }
                if !size_mm.is_finite() || !(0.1..=10000.).contains(size_mm) {
                    return Err(command_error(
                        "Symbol size must be between 0.1 and 10000 mm",
                    ));
                }
                let normalized = catalog
                    .place(symbol_id, 1., cancel)
                    .map_err(command_error)?;
                let baseline = match dimension {
                    SymbolDimension::Width => normalized.footprint_mm[0],
                    SymbolDimension::Height => normalized.footprint_mm[1],
                    SymbolDimension::LongestSide => 1.,
                };
                if baseline <= 1e-9 {
                    return Err(command_error("Requested symbol dimension has zero extent"));
                }
                let proposal = catalog
                    .place(symbol_id, *size_mm / baseline, cancel)
                    .map_err(command_error)?;
                let page_id = bindings.resolve(page, EntityKind::Page)?;
                let layer_id = bindings.resolve(layer, EntityKind::Layer)?;
                let insertion = crate::commands::symbols::propose(
                    &draft,
                    &proposal,
                    page_id,
                    layer_id,
                    *center_mm,
                    *rotation_degrees,
                    cancel,
                )
                .map_err(command_error)?;
                let id = insertion.selection[0];
                draft = insertion.document;
                bindings.bind(bind_as, EntityKind::Artwork, id)?;
            }
            ApplicationStep::Artwork { actions } => {
                draft = direct::prepare_artwork(&draft, actions, cancel)?;
            }
            ApplicationStep::Workspace { command } => {
                draft = direct::prepare_workspace(&draft, command, cancel)?;
            }
            ApplicationStep::CreateJob {
                name: title,
                bind_as,
                first_page_name,
                first_page_size_mm,
                first_page_bind_as,
            } => {
                name(title)?;
                let before: std::collections::HashSet<_> =
                    draft.jobs.iter().map(|j| j.id).collect();
                draft = direct::prepare_workspace(
                    &draft,
                    &WorkspaceCommand::NewJob {
                        name: title.clone(),
                    },
                    cancel,
                )?;
                let id = draft
                    .jobs
                    .iter()
                    .find(|j| !before.contains(&j.id))
                    .ok_or_else(|| command_error("Job creation returned no identity"))?
                    .id;
                bindings.bind(bind_as, EntityKind::Job, id)?;
                name(first_page_name)?;
                let page_id = draft
                    .pages
                    .iter()
                    .find(|p| p.job_id == id)
                    .ok_or_else(|| command_error("New Job has no initial Page"))?
                    .id;
                draft = direct::prepare_workspace(
                    &draft,
                    &WorkspaceCommand::SetPageSize {
                        page_id,
                        size_mm: *first_page_size_mm,
                    },
                    cancel,
                )?;
                draft = direct::prepare_workspace(
                    &draft,
                    &WorkspaceCommand::RenamePage {
                        page_id,
                        name: first_page_name.clone(),
                    },
                    cancel,
                )?;
                bindings.bind(first_page_bind_as, EntityKind::Page, page_id)?;
            }
            ApplicationStep::CreatePage {
                job,
                name: title,
                size_mm,
                origin_mm,
                bind_as,
            } => {
                name(title)?;
                let job_id = bindings.resolve(job, EntityKind::Job)?;
                let before: std::collections::HashSet<_> =
                    draft.pages.iter().map(|p| p.id).collect();
                draft = direct::prepare_workspace(
                    &draft,
                    &WorkspaceCommand::AddPage {
                        job_id,
                        name: title.clone(),
                        size_mm: *size_mm,
                        origin_mm: *origin_mm,
                    },
                    cancel,
                )?;
                let id = draft
                    .pages
                    .iter()
                    .find(|p| !before.contains(&p.id))
                    .ok_or_else(|| command_error("Page creation returned no identity"))?
                    .id;
                bindings.bind(bind_as, EntityKind::Page, id)?;
            }
            ApplicationStep::ActivatePage { page } => {
                let page_id = bindings.resolve(page, EntityKind::Page)?;
                draft = direct::prepare_workspace(
                    &draft,
                    &WorkspaceCommand::SetActivePage { page_id },
                    cancel,
                )?;
            }
            ApplicationStep::ActivateLayer { layer } => {
                let id = bindings.resolve(layer, EntityKind::Layer)?;
                draft.set_active_layer(id).map_err(command_error)?;
            }
            ApplicationStep::UpdateLayer { layer, enabled, visible } => {
                let id = bindings.resolve(layer, EntityKind::Layer)?;
                if let Some(enabled) = enabled {
                    draft.set_layer_processing_enabled(id, *enabled).map_err(command_error)?;
                }
                if let Some(visible) = visible {
                    draft.set_layer_visibility(id, *visible).map_err(command_error)?;
                }
                if enabled.is_none() && visible.is_none() {
                    // Validate even a no-op reference; never acknowledge a missing/wrong-Job layer.
                    if !draft.layers.iter().any(|l| l.id == id && l.job_id == draft.active_job) {
                        return Err(command_error("The layer does not belong to the active Job"));
                    }
                }
            }
            ApplicationStep::CreateLayer {
                job,
                name: title,
                color,
                mode,
                speed_mm_min,
                power_percent,
                enabled,
                bind_as,
            } => {
                name(title)?;
                let job_id = bindings.resolve(job, EntityKind::Job)?;
                let id = draft
                    .add_layer_for_job(job_id, title, *color, *mode, *speed_mm_min, *power_percent)
                    .map_err(command_error)?;
                draft
                    .layers
                    .iter_mut()
                    .find(|l| l.id == id)
                    .unwrap()
                    .enabled = *enabled;
                bindings.bind(bind_as, EntityKind::Layer, id)?;
            }
            ApplicationStep::RenameLayer { layer, name: title } => {
                name(title)?;
                let id = bindings.resolve(layer, EntityKind::Layer)?;
                let layer = draft
                    .layers
                    .iter_mut()
                    .find(|l| l.id == id)
                    .ok_or_else(|| command_error("Layer does not exist"))?;
                layer.name = title.clone();
            }
            ApplicationStep::ReorderLayer { layer, direction } => {
                let id = bindings.resolve(layer, EntityKind::Layer)?;
                draft.reorder_layer(id, *direction).map_err(command_error)?;
            }
            ApplicationStep::RemoveUnusedLayer { layer } => {
                let id = bindings.resolve(layer, EntityKind::Layer)?;
                draft.remove_layer(id).map_err(command_error)?;
            }
            ApplicationStep::AssignLayer { object_ids, layer } => {
                let id = bindings.resolve(layer, EntityKind::Layer)?;
                draft = direct::prepare_artwork(
                    &draft,
                    &[DirectAction::AssignLayer {
                        object_ids: object_ids.clone(),
                        layer_id: id,
                    }],
                    cancel,
                )?;
            }
        }
        draft.validate().map_err(command_error)?;
    }
    if !draft.linked_artwork.is_empty() && draft != *source {
        draft = crate::commands::copies::fresh(&draft, cancel).map_err(command_error)?;
    }
    if cancel.load(Ordering::Acquire) {
        return Err(DirectError::Cancelled);
    }
    if let Some(ids) = &selection {
        direct::valid_selection(&draft, ids)?;
        if ids.iter().any(|id| {
            draft
                .objects
                .iter()
                .any(|o| o.id == *id && !o.location.is_page(draft.active_page))
        }) {
            return Err(command_error(
                "Selection targets must belong to the active Page; activate their Page explicitly",
            ));
        }
    }
    Ok(ApplicationProposal {
        document: draft,
        selection,
        notices,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn created(key: &str) -> EntityRef {
        EntityRef::Created {
            created: key.into(),
        }
    }
    fn job() -> ApplicationStep {
        ApplicationStep::CreateJob {
            name: "Signs".into(),
            bind_as: "signs".into(),
            first_page_name: "Back".into(),
            first_page_size_mm: [300., 200.],
            first_page_bind_as: "back".into(),
        }
    }

    #[test]
    fn dependent_workspace_and_layer_batch_preserves_original_and_resolves_host_ids() {
        let original = Document::default();
        let snapshot = original.clone();
        let result = prepare(
            &original,
            &[
                job(),
                ApplicationStep::CreatePage {
                    job: created("signs"),
                    name: "Front".into(),
                    size_mm: [300., 200.],
                    origin_mm: [400., 0.],
                    bind_as: "front".into(),
                },
                ApplicationStep::ActivatePage {
                    page: created("front"),
                },
                ApplicationStep::CreateLayer {
                    job: created("signs"),
                    name: "Outline".into(),
                    color: [1, 2, 3],
                    mode: LayerMode::Line,
                    speed_mm_min: 1000.,
                    power_percent: 10.,
                    enabled: false,
                    bind_as: "outline".into(),
                },
                ApplicationStep::RenameLayer {
                    layer: created("outline"),
                    name: "Cut outline".into(),
                },
            ],
            &AtomicBool::new(false),
            None,
        )
        .unwrap()
        .document;
        assert_eq!(original, snapshot);
        assert_eq!(result.jobs.len(), original.jobs.len() + 1);
        let page = result.active_page_record().unwrap();
        assert_eq!(page.name, "Front");
        assert_eq!(page.size, [300., 200.]);
        assert_eq!(
            result
                .jobs
                .iter()
                .find(|j| j.id == page.job_id)
                .unwrap()
                .name,
            "Signs"
        );
        let layer = result
            .layers
            .iter()
            .find(|l| l.name == "Cut outline")
            .unwrap();
        assert_eq!(layer.job_id, page.job_id);
        assert!(!layer.enabled);
    }

    #[test]
    fn invalid_dependency_late_failure_and_cancellation_never_mutate_source() {
        let source = Document::default();
        let before = source.clone();
        for steps in [
            vec![job(), job()],
            vec![
                job(),
                ApplicationStep::ActivatePage {
                    page: created("signs"),
                },
            ],
            vec![
                ApplicationStep::ActivatePage {
                    page: created("future"),
                },
                job(),
            ],
            vec![
                job(),
                ApplicationStep::CreatePage {
                    job: created("signs"),
                    name: "bad".into(),
                    size_mm: [-1., 200.],
                    origin_mm: [0., 0.],
                    bind_as: "bad".into(),
                },
            ],
        ] {
            assert!(prepare(&source, &steps, &AtomicBool::new(false), None).is_err());
            assert_eq!(source, before);
        }
        assert_eq!(
            prepare(&source, &[job()], &AtomicBool::new(true), None),
            Err(DirectError::Cancelled)
        );
    }

    #[test]
    fn workspace_deletion_requires_review_even_when_empty() {
        assert!(ApplicationStep::Workspace {
            command: WorkspaceCommand::DeletePage {
                page_id: 0,
                delete_artwork: false
            }
        }
        .requires_review());
        assert!(ApplicationStep::Workspace {
            command: WorkspaceCommand::DeleteJob { job_id: 0 }
        }
        .requires_review());
        assert!(!job().requires_review());
        let detach = ApplicationStep::Workspace {
            command: WorkspaceCommand::DeletePage {
                page_id: 0,
                delete_artwork: false,
            },
        };
        assert!(!detach.allows_artwork_removal());
        assert!(!ApplicationStep::RemoveUnusedLayer {
            layer: EntityRef::Id(1)
        }
        .allows_artwork_removal());
        assert!(ApplicationStep::Workspace {
            command: WorkspaceCommand::DeletePage {
                page_id: 0,
                delete_artwork: true
            }
        }
        .allows_artwork_removal());
    }

    #[test]
    fn symbol_height_uses_actual_footprint_and_retains_embedded_provenance() {
        let catalog = crate::symbols::SymbolCatalog::builtins();
        let original = Document::default();
        let entry = catalog.get("sparkline:tag").unwrap();
        let step = ApplicationStep::InsertSymbol {
            symbol_id: entry.stored.id.clone(),
            content_sha256: entry.stored.content_sha256.clone(),
            dimension: SymbolDimension::Height,
            size_mm: 30.,
            page: EntityRef::Id(original.active_page),
            layer: EntityRef::Id(original.active_layer_id()),
            center_mm: [80., 80.],
            rotation_degrees: 0.,
            bind_as: "tag".into(),
        };
        let after = prepare(
            &original,
            &[
                step.clone(),
                ApplicationStep::SelectArtwork {
                    objects: vec![created("tag")],
                },
            ],
            &AtomicBool::new(false),
            Some(&catalog),
        )
        .unwrap();
        assert_eq!(
            after.selection,
            Some(vec![after.document.objects.last().unwrap().id])
        );
        let after = after.document;
        let symbol = after.objects.last().unwrap();
        assert!((symbol.bounds().height() - 30.).abs() < 1e-9);
        assert!((symbol.bounds().center().x - 80.).abs() < 1e-9);
        assert_eq!(
            symbol.content_source,
            Some(crate::document::ContentSource::Symbol(Box::new(
                entry.stored.clone()
            )))
        );
        let mut stale = step.clone();
        if let ApplicationStep::InsertSymbol { content_sha256, .. } = &mut stale {
            *content_sha256 = "0".repeat(64);
        }
        assert!(prepare(&original, &[stale], &AtomicBool::new(false), Some(&catalog)).is_err());
        assert!(prepare(&original, &[step], &AtomicBool::new(false), None).is_err());
        assert!(original.objects.is_empty());
    }

    #[test]
    fn mixed_creation_references_keep_real_owners_and_move_the_created_identity() {
        let original = Document::default();
        let steps = vec![
            job(),
            ApplicationStep::CreateLayer {
                job: created("signs"),
                name: "Outline".into(),
                color: [1, 2, 3],
                mode: LayerMode::Line,
                speed_mm_min: 1000.,
                power_percent: 10.,
                enabled: false,
                bind_as: "outline".into(),
            },
            ApplicationStep::CreateShape {
                shape: ShapeKind::Rectangle,
                name: "Panel".into(),
                page: created("back"),
                layer: created("outline"),
                origin_mm: [10., 20.],
                size_mm: [30., 40.],
                bind_as: "panel".into(),
            },
            ApplicationStep::TranslateArtwork {
                objects: vec![created("panel")],
                delta_mm: [4., 0.],
            },
            ApplicationStep::ActivatePage {
                page: created("back"),
            },
            ApplicationStep::SelectArtwork {
                objects: vec![created("panel")],
            },
        ];
        let result = prepare(&original, &steps, &AtomicBool::new(false), None).unwrap();
        let object = &result.document.objects[0];
        assert!((object.bounds().x0 - 14.).abs() < 1e-9);
        assert!((object.bounds().y0 - 20.).abs() < 1e-9);
        assert_eq!(result.selection, Some(vec![object.id]));
        assert!(object.location.is_page(result.document.active_page));
        assert_eq!(
            result.document.layer(object.layer_id).unwrap().name,
            "Outline"
        );
        let mut invalid = steps;
        invalid.push(ApplicationStep::TranslateArtwork {
            objects: vec![created("missing")],
            delta_mm: [1., 0.],
        });
        assert!(prepare(&original, &invalid, &AtomicBool::new(false), None).is_err());
        assert!(original.objects.is_empty());
    }

    #[test]
    fn native_layer_order_helper_keeps_other_job_slots_untouched() {
        let mut document = Document::default();
        let first = document.layers[0].id;
        document.add_job("Other").unwrap();
        let foreign = document.layers[1].id;
        let last = document
            .add_layer_for_job(0, "L2", [1, 2, 3], LayerMode::Line, 1000., 10.)
            .unwrap();
        document.reorder_layer(last, -1).unwrap();
        assert_eq!(
            document.layers.iter().map(|l| l.id).collect::<Vec<_>>(),
            vec![last, foreign, first]
        );
        let before = document.clone();
        assert!(document.reorder_layer(last, -1).is_err());
        assert_eq!(document, before);
        document.validate().unwrap();
    }
}

#[cfg(test)]
mod notice_tests {
    use super::ApplicationNotice;
    use crate::box_host::BoxPublicationNotice;
    #[test]
    fn native_box_notices_preserve_engine_identity_counts_and_subpicometre_error() {
        let error = 1.234_567_89e-12;
        let notice = ApplicationNotice::from(&BoxPublicationNotice::CutTopologyNormalized {
            max_error_mm: error,
        });
        let value = notice
            .message
            .strip_prefix("Maximum cut normalization error: ")
            .unwrap()
            .strip_suffix(" mm")
            .unwrap()
            .parse::<f64>()
            .unwrap();
        assert_eq!(value, error);
        let reference =
            ApplicationNotice::from(&BoxPublicationNotice::AssemblyReferencesRelocated {
                count: 123,
            });
        assert!(reference.message.contains("123"));
        let engine = ApplicationNotice::from(&BoxPublicationNotice::Engine(
            sparkline_box_design::Diagnostic {
                code: "native.warning".into(),
                message: "Keep the original material".into(),
                panel_id: Some("panel/α".into()),
            },
        ));
        assert_eq!(engine.code, "native.warning");
        assert!(engine.message.contains("panel/α"));
        assert!(engine.message.contains("Keep the original material"));
    }
}

/// Content-free source projection for receipts/retry context, never command replay.
pub fn context_steps(steps: &[ApplicationStep]) -> Result<serde_json::Value, String> {
    use sha2::{Digest, Sha256};
    let mut value = serde_json::to_value(steps).map_err(|e| e.to_string())?;
    for item in value
        .as_array_mut()
        .ok_or("Invalid operations projection")?
    {
        if item["kind"] == "import_svg" {
            if let Some(source) = item.as_object_mut().and_then(|o| o.remove("source")) {
                let text = source.as_str().ok_or("Invalid SVG source")?;
                item["source_sha256"] =
                    serde_json::json!(format!("{:x}", Sha256::digest(text.as_bytes())));
                item["source_bytes"] = serde_json::json!(text.len());
            }
        }
    }
    Ok(value)
}

#[cfg(test)]
mod snap_calibration_tests {
    use super::*;
    #[test]
    fn snap_workspace_write_uses_exact_current_read_and_preserves_other_document_data() {
        let document = Document::default();
        let cancel = AtomicBool::new(false);
        let response = read::capture(
            &document,
            &super::super::chat::SceneRead {
                family: super::super::chat::ReadFamily::Workspace,
                query: "snapping".into(),
                target: None,
                offset: 0,
                limit: 100,
            },
            &crate::symbols::SymbolCatalog::builtins(),
            &cancel,
        )
        .unwrap();
        let mut settings = response["settings"].clone();
        settings["enabled"] = true.into();
        settings["grid"] = true.into();
        settings["grid_step_mm"] = 2.0.into();
        let action = ApplicationStep::Workspace {
            command: WorkspaceCommand::SetSnapping {
                settings_sha256: response["settings_sha256"].as_str().unwrap().into(),
                settings_json: settings.to_string(),
            },
        };
        let result = prepare(&document, std::slice::from_ref(&action), &cancel, None).unwrap();
        assert!(result.document.snapping.enabled && result.document.snapping.grid);
        assert_eq!(result.document.snapping.grid_step_mm, 2.);
        let mut expected = document.clone();
        expected.snapping = result.document.snapping.clone();
        assert_eq!(expected, result.document);
        assert!(prepare(&result.document, &[action], &cancel, None).is_err());
    }
}
