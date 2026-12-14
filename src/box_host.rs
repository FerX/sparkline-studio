//! Host boundary for the independently versioned box-design engine.
//!
//! Generation stays pure and cancellable in `sparkline_box_design`.  This module
//! is the only place that translates a reviewed publication into SparkLine's
//! document model.  The translation always works on a clone and returns one
//! proposal, so the application can adopt it through its ordinary undoable
//! transaction.

use crate::{
    box_marking::{
        place_assembly_reference, MarkPlacementSpec, PreparedMarkingKind, PreparedPanelMarking,
    },
    box_material_mesh::PreparedMaterialMesh,
    commands::Proposal,
    document::{ArtworkLocation, ArtworkNestingRole, Document, Geometry, LayerId, Op, PageId},
    geometry_services::{boolean_closed, BooleanOperation, PlanarOptions},
    palette::PaletteKey,
};
use kurbo::{BezPath, Circle, PathEl, Shape};
use sparkline_box_design::{
    Bounds, CancellationToken, Contour, Diagnostic, Panel, Point, PreparedPublication,
    ProcessingRole, PublicationGeometry, SemanticMark,
};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const CUT_PALETTE_KEY: PaletteKey = PaletteKey::Blue;
const MARKING_PALETTE_KEY: PaletteKey = PaletteKey::Gray;
const PANEL_GAP_MM: f64 = 5.0;
pub(crate) const PAGE_MARGIN_MM: f64 = 5.0;
const FOLLOWER_ROLE_SCHEMA: u32 = 23;
const BOX_BOOLEAN_OPTIONS: PlanarOptions = PlanarOptions {
    flatten_tolerance_mm: 0.000_1,
    grid_mm: 0.000_001,
};

#[derive(Clone, Debug)]
pub struct BoxPublicationOptions {
    pub select_results: bool,
    pub group_panels: bool,
}

impl Default for BoxPublicationOptions {
    fn default() -> Self {
        Self {
            select_results: true,
            group_panels: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PanelPlacement {
    pub panel_id: String,
    pub page_index: usize,
    pub offset_mm: [f64; 2],
    pub bounds: Bounds,
}

pub struct BoxDocumentProposal {
    pub proposal: Proposal,
    pub notices: Vec<BoxPublicationNotice>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BoxPublicationNotice {
    Engine(Diagnostic),
    AssemblyReferencesRelocated { count: usize },
    CutTopologyNormalized { max_error_mm: f64 },
}

#[derive(Clone)]
struct NormalizedPanelCut {
    geometry: Geometry,
    size: [f64; 2],
    max_error_mm: f64,
    display_subpaths: Vec<Vec<[f64; 2]>>,
}

#[derive(Clone)]
pub(crate) struct PreparedBoxGeometry {
    pub publication: PreparedPublication,
    panel_cuts: BTreeMap<String, NormalizedPanelCut>,
    material_meshes: BTreeMap<String, PreparedMaterialMesh>,
    panel_markings: BTreeMap<String, Vec<PreparedPanelMarking>>,
    pub(crate) reference_sheets: Vec<crate::document::ReferenceSheet>,
}

impl PreparedBoxGeometry {
    pub(crate) fn material_mesh(&self, panel_id: &str) -> Option<&PreparedMaterialMesh> {
        self.material_meshes.get(panel_id)
    }

    pub(crate) fn display_subpaths(&self, panel_id: &str) -> Option<&[Vec<[f64; 2]>]> {
        self.panel_cuts
            .get(panel_id)
            .map(|cut| cut.display_subpaths.as_slice())
    }

    pub(crate) fn panel_markings(&self, panel_id: &str) -> Option<&[PreparedPanelMarking]> {
        self.panel_markings.get(panel_id).map(Vec::as_slice)
    }

    pub(crate) fn panel_references<'a>(
        &'a self,
        panel_id: &'a str,
    ) -> impl Iterator<Item = &'a PreparedPanelMarking> + 'a {
        self.panel_markings
            .get(panel_id)
            .into_iter()
            .flatten()
            .filter(|mark| mark.kind == PreparedMarkingKind::AssemblyReference)
    }
}

/// Normalize every panel once on the generation worker. The result is immutable
/// and is reused by both 2D review and final publication.
pub(crate) fn prepare_box_geometry(
    publication: PreparedPublication,
    cancel: &CancellationToken,
) -> Result<PreparedBoxGeometry, String> {
    validate_publication(&publication)?;
    let mut panel_cuts = BTreeMap::new();
    let mut material_meshes = BTreeMap::new();
    for panel in &publication.proposal.panels {
        if cancel.is_cancelled() {
            return Err("Box generation cancelled".into());
        }
        let cut = normalize_panel_cut(panel)?;
        let mesh = PreparedMaterialMesh::build(&cut.display_subpaths, cancel)
            .map_err(|error| format!("{}: {error}", panel.id))?;
        material_meshes.insert(panel.id.clone(), mesh);
        if panel_cuts.insert(panel.id.clone(), cut).is_some() {
            return Err(format!(
                "Duplicate generated panel identifier '{}'",
                panel.id
            ));
        }
    }
    let mut panel_markings = BTreeMap::<String, Vec<PreparedPanelMarking>>::new();
    let mut numeric_reference_index = 0usize;
    for item in &publication.items {
        if cancel.is_cancelled() {
            return Err("Box generation cancelled".into());
        }
        if item.role == ProcessingRole::Marking {
            let PublicationGeometry::Mark { mark } = &item.geometry else {
                return Err("Marking item must contain semantic marking geometry".into());
            };
            let panel = publication
                .proposal
                .panels
                .iter()
                .find(|panel| panel.id == item.panel_id)
                .ok_or_else(|| format!("Marking '{}' has no owning panel", item.id))?;
            if repeats_the_cut(mark) {
                continue;
            }
            let mut reviewed_mark = mark.clone();
            if let SemanticMark::AssemblyReference { text, .. } = &mut reviewed_mark {
                if is_numeric_piece_code(text) {
                    numeric_reference_index += 1;
                    let prefix = if panel.role == sparkline_box_design::PanelRole::BackingStrip {
                        'B'
                    } else {
                        'P'
                    };
                    *text = format!("{prefix}{numeric_reference_index:02}");
                }
            }
            let (geometry, origin, size) = mark_geometry(&reviewed_mark, [0.0, 0.0])?;
            let prepared = match &reviewed_mark {
                SemanticMark::AssemblyReference {
                    height,
                    origin: requested,
                    text,
                    ..
                } if is_numeric_piece_code(text) => {
                    let requested_origin = [requested.x, requested.y];
                    let margin = (requested.x - panel.bounds.min_x)
                        .min(requested.y - panel.bounds.min_y)
                        .max(0.0);
                    let cut = panel_cuts.get(&panel.id).ok_or_else(|| {
                        format!("Panel '{}' has no normalized material", panel.id)
                    })?;
                    place_assembly_reference(
                        item.id.clone(),
                        geometry,
                        requested_origin,
                        size,
                        cut.display_subpaths.as_slice(),
                        MarkPlacementSpec {
                            margin_mm: margin,
                            material_error_mm: 0.05 + cut.max_error_mm,
                            reference_height_mm: *height,
                        },
                        cancel,
                    )?
                }
                _ => PreparedPanelMarking {
                    item_id: item.id.clone(),
                    geometry,
                    origin,
                    size,
                    relocated: false,
                    kind: if matches!(reviewed_mark, SemanticMark::AssemblyReference { .. }) {
                        PreparedMarkingKind::AssemblyReference
                    } else {
                        PreparedMarkingKind::Auxiliary
                    },
                },
            };
            panel_markings
                .entry(item.panel_id.clone())
                .or_default()
                .push(prepared);
        }
    }
    Ok(PreparedBoxGeometry {
        publication,
        panel_cuts,
        material_meshes,
        panel_markings,
        reference_sheets: Vec::new(),
    })
}

/// Convert a reviewed engine result to a single atomic document proposal.
///
/// Generated pieces are placed on dedicated Pages in the active Job. Publication
/// fails instead of clipping when even one panel exceeds the Page template.
#[cfg(test)]
pub fn propose_publication(
    source: &Document,
    publication: &PreparedPublication,
    options: &BoxPublicationOptions,
) -> Result<BoxDocumentProposal, String> {
    let prepared = prepare_box_geometry(publication.clone(), &CancellationToken::new())?;
    propose_prepared_publication(source, &prepared, options)
}

pub(crate) fn propose_prepared_publication(
    source: &Document,
    prepared: &PreparedBoxGeometry,
    options: &BoxPublicationOptions,
) -> Result<BoxDocumentProposal, String> {
    let publication = &prepared.publication;
    source.validate()?;
    validate_publication(publication)?;
    if source.version < FOLLOWER_ROLE_SCHEMA
        && publication
            .items
            .iter()
            .any(|item| item.role == ProcessingRole::Marking)
    {
        return Err(
            "Box assembly marks require project schema 23; use explicit Save As before generating"
                .into(),
        );
    }
    let mut draft = source.clone();
    let page = source.active_page_record()?;
    let placements = layout_panels(publication, page.size)?;
    let page_count = placements
        .iter()
        .map(|placement| placement.page_index)
        .max()
        .map_or(0, |index| index + 1);
    let job_id = draft.active_job;
    let mut page_ids = Vec::with_capacity(page_count);
    for page_index in 0..page_count {
        let origin = crate::workspace_canvas::suggest_page_origin(&draft, job_id);
        page_ids.push(draft.add_page(
            job_id,
            &format!("Box Pieces {}", page_index + 1),
            page.size,
            origin,
        )?);
    }
    let first_page = page_ids
        .first()
        .copied()
        .ok_or("The box has no generated panels")?;
    draft.set_active_page(first_page)?;
    let offsets = placements
        .iter()
        .map(|placement| {
            (
                placement.panel_id.as_str(),
                (placement.offset_mm, page_ids[placement.page_index]),
            )
        })
        .collect::<BTreeMap<_, _>>();
    let cut_layer = layer_for_role(&mut draft, ProcessingRole::Cut)?;
    let marking_layer = layer_for_role(&mut draft, ProcessingRole::Marking)?;
    let mut selection = Vec::new();
    let mut members = BTreeMap::<(&str, PageId), Vec<u64>>::new();
    let mut max_normalization_error_mm = 0.0_f64;
    let mut notices = publication
        .proposal
        .warnings
        .iter()
        .cloned()
        .map(BoxPublicationNotice::Engine)
        .collect::<Vec<_>>();
    let relocated_references = prepared
        .panel_markings
        .values()
        .flatten()
        .filter(|mark| mark.relocated)
        .count();
    if relocated_references > 0 {
        notices.push(BoxPublicationNotice::AssemblyReferencesRelocated {
            count: relocated_references,
        });
    }

    for panel in &publication.proposal.panels {
        let (offset, page_id) = offsets
            .get(panel.id.as_str())
            .copied()
            .ok_or_else(|| format!("Panel layout is missing {}", panel.id))?;
        let cut = prepared
            .panel_cuts
            .get(&panel.id)
            .ok_or_else(|| format!("Panel '{}' has no normalized cut geometry", panel.id))?;
        max_normalization_error_mm = max_normalization_error_mm.max(cut.max_error_mm);
        let geometry = cut.geometry.clone();
        let origin = [
            panel.bounds.min_x + offset[0],
            panel.bounds.min_y + offset[1],
        ];
        let size = cut.size;
        let id = draft.add(&format!("{}/cut", panel.id), geometry, origin, size);
        let object = draft
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .ok_or("Generated artwork disappeared before publication")?;
        object.layer_id = cut_layer;
        object.color = CUT_PALETTE_KEY.display_rgb();
        object.location = ArtworkLocation::Page(page_id);
        members
            .entry((panel.id.as_str(), page_id))
            .or_default()
            .push(id);
        selection.push(id);
    }

    for item in publication
        .items
        .iter()
        .filter(|item| item.role == ProcessingRole::Marking)
    {
        let (offset, page_id) = offsets
            .get(item.panel_id.as_str())
            .copied()
            .ok_or_else(|| format!("Panel layout is missing {}", item.panel_id))?;
        let PublicationGeometry::Mark { mark } = &item.geometry else {
            return Err(format!("Marking item '{}' has cut geometry", item.id));
        };
        if repeats_the_cut(mark) {
            continue;
        }
        let marking = prepared
            .panel_markings(&item.panel_id)
            .and_then(|marks| marks.iter().find(|mark| mark.item_id == item.id))
            .ok_or_else(|| format!("Marking '{}' has no reviewed geometry", item.id))?;
        let geometry = marking.geometry.clone();
        let origin = [marking.origin[0] + offset[0], marking.origin[1] + offset[1]];
        let size = marking.size;
        let id = draft.add(&item.id, geometry, origin, size);
        let object = draft
            .objects
            .iter_mut()
            .find(|object| object.id == id)
            .ok_or("Generated marking disappeared before publication")?;
        object.layer_id = marking_layer;
        object.color = MARKING_PALETTE_KEY.display_rgb();
        object.location = ArtworkLocation::Page(page_id);
        object.nesting_role = ArtworkNestingRole::Follower;
        members
            .entry((item.panel_id.as_str(), page_id))
            .or_default()
            .push(id);
        selection.push(id);
    }

    let reference_panels = publication
        .items
        .iter()
        .filter_map(|item| match &item.geometry {
            PublicationGeometry::Mark {
                mark: SemanticMark::AssemblyReference { .. },
            } => Some(item.panel_id.as_str()),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    if options.group_panels || !reference_panels.is_empty() {
        for ((panel_id, page_id), ids) in members {
            if !options.group_panels && !reference_panels.contains(panel_id) {
                continue;
            }
            if !ids.is_empty() {
                draft.create_group(page_id, panel_id, &ids)?;
            }
        }
    }
    if max_normalization_error_mm > 0.0 {
        notices.push(BoxPublicationNotice::CutTopologyNormalized {
            max_error_mm: max_normalization_error_mm,
        });
    }
    if !prepared.reference_sheets.is_empty() {
        if draft.version < 24 {
            return Err("Assembly references require schema24; use explicit Save As first".into());
        }
        // Reference snapshots are not artwork, Pages, layers or machining data.
        // Reserve a whole owner namespace so repeat generation cannot reuse IDs.
        let base = &prepared.publication.proposal.operation_id;
        let mut suffix = 1u64;
        let owner = loop {
            let candidate = format!("{base}/{suffix}");
            if !draft
                .reference_sheets
                .iter()
                .any(|sheet| sheet.owner_id == candidate)
            {
                break candidate;
            }
            suffix = suffix
                .checked_add(1)
                .ok_or("Assembly reference identity exhausted")?;
        };
        for (index, original) in prepared.reference_sheets.iter().enumerate() {
            let mut sheet = original.clone();
            sheet.owner_id = owner.clone();
            sheet.id = format!("{owner}/reference/{index}");
            draft.reference_sheets.push(sheet);
        }
    }
    draft.validate()?;
    Ok(BoxDocumentProposal {
        proposal: Proposal {
            document: draft,
            selection: if options.select_results {
                selection
            } else {
                Vec::new()
            },
        },
        notices,
    })
}

fn is_numeric_piece_code(text: &str) -> bool {
    let mut chars = text.chars();
    matches!(chars.next(), Some('P' | 'B'))
        && chars.clone().next().is_some()
        && chars.all(|c| c.is_ascii_digit())
}

fn layer_for_role(document: &mut Document, role: ProcessingRole) -> Result<LayerId, String> {
    let key = match role {
        ProcessingRole::Cut => CUT_PALETTE_KEY,
        ProcessingRole::Marking => MARKING_PALETTE_KEY,
    };
    let existed = document
        .active_job_layers()
        .any(|layer| layer.palette_key == Some(key));
    let id = document.resolve_palette_layer(key)?;
    if matches!(role, ProcessingRole::Marking) && !existed {
        if let Some(layer) = document.layers.iter_mut().find(|layer| layer.id == id) {
            // References are useful for assembly and nesting but should not be
            // sent to the machine until the operator explicitly enables them.
            layer.enabled = false;
        }
    }
    Ok(id)
}

/// Reject internally inconsistent adapter payloads before cloning or publishing
/// any artwork. Panel identifiers and source identifiers are the ownership
/// boundary used to keep holes and marks attached to their generated panel.
fn validate_publication(publication: &PreparedPublication) -> Result<(), String> {
    let mut panel_ids = BTreeSet::new();
    let mut expected = BTreeMap::new();
    for panel in &publication.proposal.panels {
        if !panel_ids.insert(panel.id.as_str()) {
            return Err(format!(
                "Duplicate generated panel identifier '{}'",
                panel.id
            ));
        }
        let mut insert = |id: String, role, geometry| -> Result<(), String> {
            if expected
                .insert(
                    id.clone(),
                    (panel.id.as_str(), panel.source_id.as_str(), role, geometry),
                )
                .is_some()
            {
                return Err(format!("Duplicate generated item identifier '{id}'"));
            }
            Ok(())
        };
        insert(
            format!("{}/outer", panel.id),
            ProcessingRole::Cut,
            PublicationGeometry::Contour {
                contour: panel.outer.clone(),
            },
        )?;
        for (index, contour) in panel.holes.iter().enumerate() {
            insert(
                format!("{}/hole/{index}", panel.id),
                ProcessingRole::Cut,
                PublicationGeometry::Contour {
                    contour: contour.clone(),
                },
            )?;
        }
        for (index, mark) in panel.marks.iter().enumerate() {
            insert(
                format!("{}/mark/{index}", panel.id),
                ProcessingRole::Marking,
                PublicationGeometry::Mark { mark: mark.clone() },
            )?;
        }
    }
    if expected.len() != publication.items.len() {
        return Err("Generated panel/item inventory is incomplete or contains extra items".into());
    }
    let mut seen = BTreeSet::new();
    for item in &publication.items {
        if !seen.insert(item.id.as_str()) {
            return Err(format!(
                "Duplicate publication item identifier '{}'",
                item.id
            ));
        }
        let Some((panel_id, source_id, role, geometry)) = expected.get(&item.id) else {
            return Err(format!(
                "Publication item '{}' is not owned by a generated panel",
                item.id
            ));
        };
        if item.panel_id != *panel_id
            || item.source_id != *source_id
            || item.role != *role
            || &item.geometry != geometry
        {
            return Err(format!(
                "Publication item '{}' does not match its generated panel",
                item.id
            ));
        }
    }
    Ok(())
}

/// Page space available to one generated piece: the Page minus its margins.
pub(crate) fn usable_page_area(page_size: [f64; 2]) -> [f64; 2] {
    page_size.map(|side| side - 2.0 * PAGE_MARGIN_MM)
}

/// Whether publication can place a piece of this size, which it never rotates.
pub(crate) fn fits_usable_area(size: [f64; 2], area: [f64; 2]) -> bool {
    size[0] <= area[0] + 1e-9 && size[1] <= area[1] + 1e-9
}

fn layout_panels(
    publication: &PreparedPublication,
    page_size: [f64; 2],
) -> Result<Vec<PanelPlacement>, String> {
    let [available_width, available_height] = usable_page_area(page_size);
    if available_width <= 0.0 || available_height <= 0.0 {
        return Err("The active Page is too small for box pieces".into());
    }
    let mut x = PAGE_MARGIN_MM;
    let mut y = PAGE_MARGIN_MM;
    let mut row_height: f64 = 0.0;
    let mut page_index = 0usize;
    let mut placements = Vec::with_capacity(publication.proposal.panels.len());
    for panel in &publication.proposal.panels {
        let width = panel.bounds.max_x - panel.bounds.min_x;
        let height = panel.bounds.max_y - panel.bounds.min_y;
        if !fits_usable_area([width, height], [available_width, available_height]) {
            return Err(format!(
                "Panel '{}' ({width:.2} × {height:.2} mm) does not fit the active Page",
                panel.id
            ));
        }
        if x > PAGE_MARGIN_MM && x + width > page_size[0] - PAGE_MARGIN_MM + 1e-9 {
            x = PAGE_MARGIN_MM;
            y += row_height + PANEL_GAP_MM;
            row_height = 0.0;
        }
        if y + height > page_size[1] - PAGE_MARGIN_MM + 1e-9 {
            page_index = page_index
                .checked_add(1)
                .ok_or("Generated Page count overflow")?;
            x = PAGE_MARGIN_MM;
            y = PAGE_MARGIN_MM;
            row_height = 0.0;
        }
        placements.push(PanelPlacement {
            panel_id: panel.id.clone(),
            page_index,
            offset_mm: [x - panel.bounds.min_x, y - panel.bounds.min_y],
            bounds: panel.bounds.clone(),
        });
        x += width + PANEL_GAP_MM;
        row_height = row_height.max(height);
    }
    Ok(placements)
}

fn normalize_panel_cut(panel: &Panel) -> Result<NormalizedPanelCut, String> {
    let bounds = &panel.bounds;
    let size = [bounds.max_x - bounds.min_x, bounds.max_y - bounds.min_y];
    if size[0] <= 1e-9 || size[1] <= 1e-9 {
        return Err(format!("Panel '{}' has degenerate bounds", panel.id));
    }
    let paths = panel_cut_paths(panel)?;
    let mut ops = Vec::new();
    for path in &paths.paths {
        for element in path.elements() {
            let normalize = |point: kurbo::Point| {
                [
                    (point.x - bounds.min_x) / size[0],
                    (point.y - bounds.min_y) / size[1],
                ]
            };
            ops.push(match *element {
                PathEl::MoveTo(point) => Op::M(normalize(point)),
                PathEl::LineTo(point) => Op::L(normalize(point)),
                PathEl::QuadTo(control, point) => Op::Q(normalize(control), normalize(point)),
                PathEl::CurveTo(a, b, point) => Op::C(normalize(a), normalize(b), normalize(point)),
                PathEl::ClosePath => Op::Z,
            });
        }
    }
    let display_subpaths = flatten_display_subpaths(&paths.paths);
    Ok(NormalizedPanelCut {
        geometry: Geometry::Path { ops },
        size,
        max_error_mm: paths.max_error_mm,
        display_subpaths,
    })
}

struct PanelCutPaths {
    paths: Vec<BezPath>,
    max_error_mm: f64,
}

/// Resolve subtractive contours into material-region paths. Boundary-touching
/// finger/slot cuts are Boolean subtraction, not holes, so this normalization is
/// required before the strict nesting region admission can consume the panel.
fn panel_cut_paths(panel: &Panel) -> Result<PanelCutPaths, String> {
    let outer = contour_bez_path(&panel.outer)?;
    if panel.holes.is_empty() {
        return Ok(PanelCutPaths {
            paths: vec![outer],
            max_error_mm: 0.0,
        });
    }
    let clips = panel
        .holes
        .iter()
        .map(contour_bez_path)
        .collect::<Result<Vec<_>, _>>()?;
    let proposal = boolean_closed(
        &[outer],
        &clips,
        BooleanOperation::Difference,
        BOX_BOOLEAN_OPTIONS,
    )
    .map_err(|error| format!("Panel '{}' cut normalization failed: {error}", panel.id))?;
    if proposal.paths.len() != 1 {
        return Err(format!(
            "Panel '{}' cut normalization produced disconnected material",
            panel.id
        ));
    }
    let tolerance = proposal.max_error_mm + 1e-9;
    let expected = &panel.bounds;
    let actual = proposal.bounds;
    if (actual.x0 - expected.min_x).abs() > tolerance
        || (actual.y0 - expected.min_y).abs() > tolerance
        || (actual.x1 - expected.max_x).abs() > tolerance
        || (actual.y1 - expected.max_y).abs() > tolerance
    {
        return Err(format!(
            "Panel '{}' cut normalization changed its nominal outer dimensions",
            panel.id
        ));
    }
    Ok(PanelCutPaths {
        paths: proposal.paths,
        max_error_mm: proposal.max_error_mm,
    })
}

fn flatten_display_subpaths(paths: &[BezPath]) -> Vec<Vec<[f64; 2]>> {
    let mut result = Vec::new();
    for path in paths {
        let mut current = Vec::new();
        let mut first = None;
        kurbo::flatten(
            path.elements().iter().copied(),
            0.05,
            |element| match element {
                PathEl::MoveTo(point) => {
                    if current.len() > 1 {
                        result.push(std::mem::take(&mut current));
                    }
                    let point = [point.x, point.y];
                    first = Some(point);
                    current.push(point);
                }
                PathEl::LineTo(point) => current.push([point.x, point.y]),
                PathEl::ClosePath => {
                    if let Some(first) = first {
                        current.push(first);
                    }
                    if current.len() > 1 {
                        result.push(std::mem::take(&mut current));
                    }
                    first = None;
                }
                PathEl::QuadTo(..) | PathEl::CurveTo(..) => {
                    unreachable!("kurbo flatten emits lines")
                }
            },
        );
        if current.len() > 1 {
            result.push(current);
        }
    }
    result
}

pub(crate) fn contour_bez_path(contour: &Contour) -> Result<BezPath, String> {
    match contour {
        Contour::Polygon { points, closed } => {
            let Some(first) = points.first() else {
                return Err("Generated polygon is empty".into());
            };
            if !closed || points.len() < 3 {
                return Err(
                    "Generated cut polygon must be closed with at least three points".into(),
                );
            }
            let mut path = BezPath::new();
            path.move_to((first.x, first.y));
            for point in &points[1..] {
                path.line_to((point.x, point.y));
            }
            path.close_path();
            Ok(path)
        }
        Contour::Circle { center, radius } => {
            if !radius.is_finite() || *radius <= 0.0 {
                return Err("Generated circle has a non-positive radius".into());
            }
            Ok(Circle::new((center.x, center.y), *radius)
                .to_path(BOX_BOOLEAN_OPTIONS.flatten_tolerance_mm / 4.0))
        }
        Contour::Capsule { start, end, radius } => capsule_bez_path(*start, *end, *radius),
    }
}

fn capsule_bez_path(start: Point, end: Point, radius: f64) -> Result<BezPath, String> {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let length = dx.hypot(dy);
    if !radius.is_finite() || radius <= 0.0 || length <= 1e-9 {
        return Err("Generated capsule is degenerate".into());
    }
    let u = kurbo::Vec2::new(dx / length, dy / length);
    let n = kurbo::Vec2::new(-u.y, u.x);
    let start = kurbo::Point::new(start.x, start.y);
    let end = kurbo::Point::new(end.x, end.y);
    let k = 0.552_284_749_830_793_6;
    let mut path = BezPath::new();
    path.move_to(start + n * radius);
    path.line_to(end + n * radius);
    path.curve_to(
        end + (n + u * k) * radius,
        end + (u + n * k) * radius,
        end + u * radius,
    );
    path.curve_to(
        end + (u - n * k) * radius,
        end + (-n + u * k) * radius,
        end - n * radius,
    );
    path.line_to(start - n * radius);
    path.curve_to(
        start + (-n - u * k) * radius,
        start + (-u - n * k) * radius,
        start - u * radius,
    );
    path.curve_to(
        start + (-u + n * k) * radius,
        start + (n - u * k) * radius,
        start + n * radius,
    );
    path.close_path();
    Ok(path)
}

/// Slot marks name an opening that the panel cut already contains, and seam
/// marks name the joined edge of a split panel, which is part of its outline.
/// They stay in the proposal for splitting and assembly; drawing them would
/// repeat the cut as a marking pass over the same path.
fn repeats_the_cut(mark: &SemanticMark) -> bool {
    matches!(
        mark,
        SemanticMark::DividerSlot { .. }
            | SemanticMark::HandleSlot { .. }
            | SemanticMark::Seam { .. }
    )
}

fn mark_geometry(
    mark: &SemanticMark,
    offset: [f64; 2],
) -> Result<(Geometry, [f64; 2], [f64; 2]), String> {
    match mark {
        SemanticMark::AssemblyReference {
            text,
            height,
            origin,
            ..
        } => {
            use crate::text::{BundledSingleLineFont, SingleLineOptions, TextOptions};
            if !origin.x.is_finite() || !origin.y.is_finite() {
                return Err("Assembly reference has non-finite coordinates".into());
            }
            static FONT: std::sync::OnceLock<Result<crate::text::SingleLineFont, String>> =
                std::sync::OnceLock::new();
            let font = FONT
                .get_or_init(|| {
                    BundledSingleLineFont::Sans
                        .parse()
                        .map_err(|error| error.to_string())
                })
                .as_ref()
                .map_err(Clone::clone)?;
            let layout = crate::text::layout_single_line(
                font,
                text,
                SingleLineOptions {
                    text: TextOptions {
                        height_mm: *height,
                        line_height_mm: height * 1.2,
                        ..TextOptions::default()
                    },
                    ..SingleLineOptions::default()
                },
            )
            .map_err(|error| error.to_string())?;
            let bounds = layout.path.bounding_box();
            let size = [bounds.width().max(1e-9), bounds.height().max(1e-9)];
            let normalize = |point: kurbo::Point| {
                [
                    (point.x - bounds.x0) / size[0],
                    (point.y - bounds.y0) / size[1],
                ]
            };
            let ops = layout
                .path
                .elements()
                .iter()
                .map(|element| match *element {
                    PathEl::MoveTo(p) => Op::M(normalize(p)),
                    PathEl::LineTo(p) => Op::L(normalize(p)),
                    PathEl::QuadTo(a, p) => Op::Q(normalize(a), normalize(p)),
                    PathEl::CurveTo(a, b, p) => Op::C(normalize(a), normalize(b), normalize(p)),
                    PathEl::ClosePath => Op::Z,
                })
                .collect();
            Ok((
                Geometry::Path { ops },
                [origin.x + offset[0], origin.y + offset[1]],
                size,
            ))
        }
        SemanticMark::DividerSlot { .. }
        | SemanticMark::HandleSlot { .. }
        | SemanticMark::Seam { .. } => {
            Err("Slot and seam marks repeat the panel cut and have no marking geometry".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparkline_box_design::{
        BoxDefinition, BoxHostAdapter, CancellationToken, GenerateRequest, HandleAxis, LidHandle,
        LidStyle,
    };
    use sparkline_nesting::{CancellationToken as NestingCancellationToken, NestService};

    fn definition(assembly_references: bool) -> BoxDefinition {
        BoxDefinition {
            width: 80.0,
            depth: 60.0,
            height: 35.0,
            front_height: None,
            floor_rise: None,
            thickness: 3.0,
            compartments: true,
            columns: 2,
            rows: 2,
            divider_height: 25.0,
            removed: vec![],
            wall_layout: None,
            wall_links: None,
            finger_width: Some(6.0),
            finger_space: Some(6.0),
            joint_clearance: 0.05,
            lid_style: LidStyle::Flat,
            lid_handle: LidHandle::None,
            lid_clearance: 0.1,
            lid_play: 0.3,
            lid_height: 12.0,
            brim_height: 3.0,
            handle_height: 24.0,
            fitted_handles: false,
            handle_width: 0.0,
            handle_axis: HandleAxis::Horizontal,
            handle_clearance: 0.0,
            fang_size: 0.0,
            inset_openings: vec![],
            inset_slot_placement: Default::default(),
            inset_hole_diameter: 20.0,
            inset_slot_length: 30.0,
            inset_slot_width: 10.0,
            inset_slot_inset: 15.0,
            assembly_references,
            reference_height: 3.0,
            reference_margin: 2.0,
            split: None,
        }
    }

    fn prepared(assembly_references: bool) -> PreparedPublication {
        BoxHostAdapter::default()
            .prepare(
                &GenerateRequest {
                    schema: sparkline_box_design::SCHEMA_V1,
                    operation_id: "test-box".into(),
                    document_id: "test-session".into(),
                    document_revision: 3,
                    generation: 7,
                    definition: definition(assembly_references),
                },
                &CancellationToken::new(),
            )
            .unwrap()
    }

    fn sheet_text() -> crate::box_reference_sheet::SheetText {
        crate::box_reference_sheet::SheetText {
            title: "Assembly".into(),
            subtitle: "Reference".into(),
            notes: ["First".into(), "Second".into(), "Third".into()],
            components: "Components".into(),
            component_hint: "Reference only".into(),
            overview_hint: "See component sheets".into(),
        }
    }

    #[test]
    fn assembly_sheets_are_atomic_persistent_and_excluded_from_plan_bytes() {
        verify_sheet_plan_boundary(definition(true));
    }

    #[test]
    fn all_lid_styles_keep_reference_sheets_outside_machine_plan() {
        for style in [
            LidStyle::None,
            LidStyle::Flat,
            LidStyle::OverTheTop,
            LidStyle::OnTop,
            LidStyle::FlatBrim,
            LidStyle::FlatFang,
            LidStyle::Inset,
        ] {
            let mut def = definition(true);
            def.lid_style = style;
            def.reference_height = 0.5;
            def.reference_margin = 0.1;
            verify_sheet_plan_boundary(def);
        }
    }

    fn verify_sheet_plan_boundary(def: BoxDefinition) {
        use std::sync::atomic::AtomicBool;
        let source = Document::default();
        let cancel = CancellationToken::new();
        let publication = BoxHostAdapter::default()
            .prepare(
                &GenerateRequest {
                    schema: sparkline_box_design::SCHEMA_V1,
                    operation_id: "sheet-matrix223".into(),
                    document_id: "fixture".into(),
                    document_revision: 0,
                    generation: 1,
                    definition: def.clone(),
                },
                &cancel,
            )
            .unwrap();
        let mut cached = prepare_box_geometry(publication, &cancel).unwrap();
        let cuts_only =
            propose_prepared_publication(&source, &cached, &BoxPublicationOptions::default())
                .unwrap()
                .proposal
                .document;
        cached.reference_sheets =
            crate::box_reference_sheet::prepare(&cached, &def, &sheet_text(), &cancel).unwrap();
        let panels = cached.publication.proposal.panels.len();
        let sheet_count = if panels <= 12 {
            1
        } else {
            1 + panels.div_ceil(12)
        };
        assert_eq!(cached.reference_sheets.len(), sheet_count);
        let complete =
            propose_prepared_publication(&source, &cached, &BoxPublicationOptions::default())
                .unwrap()
                .proposal
                .document;
        assert_eq!(complete.objects, cuts_only.objects);
        assert_eq!(complete.pages, cuts_only.pages);
        assert_eq!(complete.layers, cuts_only.layers);
        let first =
            crate::processing::prepare(&cuts_only, &AtomicBool::new(false), |_, _| {}).unwrap();
        let second =
            crate::processing::prepare(&complete, &AtomicBool::new(false), |_, _| {}).unwrap();
        assert!(first.count > 0);
        assert_eq!(first.data, second.data);
        assert_eq!(first.id, second.id);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("assembly.spark");
        crate::project_storage::save(&complete, &path, None, &AtomicBool::new(false)).unwrap();
        let loaded = crate::project_storage::load(&path, &AtomicBool::new(false)).unwrap();
        assert_eq!(loaded.document, complete);
        assert!(source.reference_sheets.is_empty());
        assert!(source.objects.is_empty());
        let again =
            propose_prepared_publication(&complete, &cached, &BoxPublicationOptions::default())
                .unwrap()
                .proposal
                .document;
        assert_eq!(again.reference_sheets.len(), sheet_count * 2);
        assert_ne!(
            again.reference_sheets[0].id,
            again.reference_sheets[sheet_count].id
        );
        assert_eq!(
            &again.reference_sheets[..sheet_count],
            &complete.reference_sheets[..]
        );
        eprintln!(
            "SHEET_MATRIX_223 {:?} panels={panels} sheets={sheet_count} plan_records={}",
            def.lid_style, first.count
        );
    }

    #[test]
    fn assembly_component_sheets_paginate_without_shrinking_the_entire_family() {
        let mut def = definition(true);
        def.columns = 8;
        def.rows = 6;
        def.width = 400.0;
        def.depth = 300.0;
        let cancel = CancellationToken::new();
        let publication = BoxHostAdapter::default()
            .prepare(
                &GenerateRequest {
                    schema: sparkline_box_design::SCHEMA_V1,
                    operation_id: "many-parts".into(),
                    document_id: "test".into(),
                    document_revision: 0,
                    generation: 1,
                    definition: def.clone(),
                },
                &cancel,
            )
            .unwrap();
        let cached = prepare_box_geometry(publication, &cancel).unwrap();
        let count = cached.publication.proposal.panels.len();
        assert!(count > 12);
        let sheets =
            crate::box_reference_sheet::prepare(&cached, &def, &sheet_text(), &cancel).unwrap();
        assert_eq!(sheets.len(), 1 + count.div_ceil(12));
        let labels: Vec<_> = sheets
            .iter()
            .skip(1)
            .flat_map(|sheet| &sheet.labels)
            .map(|label| label.text.as_str())
            .collect();
        for index in 1..=count {
            assert_eq!(
                labels
                    .iter()
                    .filter(|label| label.starts_with(&format!("P{index:02} ·")))
                    .count(),
                1
            );
        }
        let mut doc = Document::default();
        doc.reference_sheets = sheets;
        doc.validate().unwrap();
    }

    #[test]
    fn assembly_sheet_cancel_and_unqualified_frame_publish_nothing() {
        let mut cached = prepare_box_geometry(prepared(true), &CancellationToken::new()).unwrap();
        let cancel = CancellationToken::new();
        cancel.cancel();
        assert!(crate::box_reference_sheet::prepare(
            &cached,
            &definition(true),
            &sheet_text(),
            &cancel
        )
        .is_err());
        cached.publication.proposal.panels[0].assembly_frame = None;
        assert!(crate::box_reference_sheet::prepare(
            &cached,
            &definition(true),
            &sheet_text(),
            &CancellationToken::new()
        )
        .is_err());
        assert!(cached.reference_sheets.is_empty());
    }

    #[test]
    fn publication_is_atomic_grouped_and_persistent() {
        let source = Document::default();
        let original = source.clone();
        let prepared = prepared(false);
        let panel_count = prepared.proposal.panels.len();
        let published =
            propose_publication(&source, &prepared, &BoxPublicationOptions::default()).unwrap();

        assert_eq!(source, original, "proposal mutated its source document");
        assert_eq!(published.proposal.document.groups.len(), panel_count);
        let cut = published
            .proposal
            .document
            .layers
            .iter()
            .find(|layer| layer.palette_key == Some(CUT_PALETTE_KEY))
            .unwrap();
        let marking = published
            .proposal
            .document
            .layers
            .iter()
            .find(|layer| layer.palette_key == Some(MARKING_PALETTE_KEY))
            .unwrap();
        assert!(cut.enabled);
        assert!(!marking.enabled);
        for object in &published.proposal.document.objects {
            if object.layer_id == marking.id {
                assert_eq!(object.nesting_role, ArtworkNestingRole::Follower);
            } else if object.layer_id == cut.id {
                assert_eq!(object.nesting_role, ArtworkNestingRole::Material);
            }
            let page_id = match object.location {
                ArtworkLocation::Page(page_id) => page_id,
                ArtworkLocation::Unplaced { .. } => panic!("box artwork must be page-local"),
            };
            let page = published
                .proposal
                .document
                .pages
                .iter()
                .find(|page| page.id == page_id)
                .unwrap();
            let bounds = object.bounds();
            assert!(bounds.x0 >= -1e-8 && bounds.y0 >= -1e-8);
            assert!(bounds.x1 <= page.size[0] + 1e-8);
            assert!(bounds.y1 <= page.size[1] + 1e-8);
        }
        published.proposal.document.validate().unwrap();
        let json = serde_json::to_string(&published.proposal.document).unwrap();
        let restored: Document = serde_json::from_str(&json).unwrap();
        restored.validate().unwrap();
        assert_eq!(restored, published.proposal.document);
        assert!(restored
            .objects
            .iter()
            .filter(|object| object.layer_id == marking.id)
            .all(|object| object.nesting_role == ArtworkNestingRole::Follower));
    }

    /// The Design view shows the plan from above with the front at the
    /// bottom; the published floor must look the same on its Page, not
    /// mirrored. A divider 15 mm behind the front wall, in the left
    /// compartment only, makes any mirror visible.
    #[test]
    fn published_floor_keeps_the_design_orientation() {
        let mut definition = definition(false);
        definition.wall_layout = Some(sparkline_box_design::WallLayout {
            xs: vec![0.5],
            ys: vec![0.25],
            vertical: vec![vec![true, true, true], vec![true, true, true]],
            horizontal: vec![vec![true, true], vec![true, false], vec![true, true]],
        });
        let prepared = BoxHostAdapter::default()
            .prepare(
                &GenerateRequest {
                    schema: sparkline_box_design::SCHEMA_V1,
                    operation_id: "orientation".into(),
                    document_id: "test-session".into(),
                    document_revision: 1,
                    generation: 1,
                    definition,
                },
                &CancellationToken::new(),
            )
            .unwrap();
        let floor = &prepared.proposal.panels[0];
        assert_eq!(floor.id, "floor");
        let slot = floor
            .marks
            .iter()
            .position(|mark| {
                matches!(
                    mark,
                    SemanticMark::DividerSlot {
                        axis: sparkline_box_design::Axis::Y,
                        ..
                    }
                )
            })
            .unwrap();
        let published = propose_publication(
            &Document::default(),
            &prepared,
            &BoxPublicationOptions::default(),
        )
        .unwrap();
        let object = |name: &str| {
            published
                .proposal
                .document
                .objects
                .iter()
                .find(|object| object.name == name)
                .unwrap_or_else(|| panic!("no published {name}"))
                .bounds()
        };
        let cut = object("floor/cut");
        let SemanticMark::DividerSlot { bounds: slot, .. } = &floor.marks[slot] else {
            unreachable!()
        };
        // The cut is published at the panel's own coordinates plus one offset.
        let dx = cut.x0 - floor.bounds.min_x;
        let dy = cut.y0 - floor.bounds.min_y;
        // 15 mm divider axis plus the 3 mm front wall, from the bottom edge.
        let from_bottom = cut.y1 - ((slot.min_y + slot.max_y) / 2.0 + dy);
        assert!((from_bottom - 18.0).abs() < 1e-6, "{from_bottom} mm");
        // Left compartment only: the slot stays left of the middle divider.
        assert!(slot.max_x + dx < cut.x0 + 3.0 + 40.0);
    }

    /// A tilted floor has turned openings in the side walls and half-laps
    /// that open on a sloping edge: the host must still resolve every panel
    /// into one piece of material and publish it.
    #[test]
    fn a_box_with_a_tilted_floor_is_prepared_and_published_741() {
        for (rise, references) in [(30.0, false), (12.5, true)] {
            let mut definition = definition(references);
            definition.lid_style = sparkline_box_design::LidStyle::None;
            definition.compartments = true;
            definition.columns = 3;
            definition.rows = 2;
            definition.floor_rise = Some(rise);
            let prepared = BoxHostAdapter::default()
                .prepare(
                    &GenerateRequest {
                        schema: sparkline_box_design::SCHEMA_V1,
                        operation_id: "tilt".into(),
                        document_id: "test-session".into(),
                        document_revision: 1,
                        generation: 1,
                        definition,
                    },
                    &CancellationToken::new(),
                )
                .unwrap_or_else(|error| panic!("rise {rise}: {error}"));
            let published = propose_publication(
                &Document::default(),
                &prepared,
                &BoxPublicationOptions::default(),
            )
            .unwrap_or_else(|error| panic!("rise {rise}: {error}"));
            let cuts = published
                .proposal
                .document
                .objects
                .iter()
                .filter(|object| object.name.ends_with("/cut"))
                .count();
            assert_eq!(cuts, prepared.proposal.panels.len());
        }
    }

    /// Every slot is already an opening of its panel cut. Publishing its
    /// semantic mark too drew a second rectangle on the marking layer.
    #[test]
    fn slot_openings_are_cut_once_and_not_drawn_as_markings_727() {
        let prepared = prepared(false);
        let slots: Vec<_> = prepared
            .items
            .iter()
            .filter(|item| {
                matches!(
                    &item.geometry,
                    PublicationGeometry::Mark { mark } if repeats_the_cut(mark)
                )
            })
            .map(|item| item.id.clone())
            .collect();
        assert!(!slots.is_empty(), "the fixture must contain divider slots");
        assert!(prepared.proposal.statistics.hole_count >= slots.len());
        let published = propose_publication(
            &Document::default(),
            &prepared,
            &BoxPublicationOptions::default(),
        )
        .unwrap();
        let document = &published.proposal.document;
        for slot in &slots {
            assert!(
                document.objects.iter().all(|object| object.name != *slot),
                "{slot} was drawn over its own opening"
            );
        }
        assert_eq!(
            document.objects.len(),
            prepared.proposal.panels.len(),
            "one cut object per panel and nothing else"
        );
    }

    /// A split panel carries its joined edge in the outline. The seam mark
    /// used to add the same edge again as a line on the marking layer.
    #[test]
    fn split_seams_are_cut_once_and_not_drawn_as_markings_727() {
        use sparkline_box_design::{SeamMethod, SplitPolicy};
        let mut definition = definition(false);
        definition.split = Some(SplitPolicy {
            usable_width: 60.0,
            usable_height: 60.0,
            rotate: false,
            method: SeamMethod::Backing,
            pitch: 12.0,
            depth: 3.0,
            backing_width: None,
            panel_overrides: Default::default(),
            panel_methods: Default::default(),
        });
        let prepared = BoxHostAdapter::default()
            .prepare(
                &GenerateRequest {
                    schema: sparkline_box_design::SCHEMA_V1,
                    operation_id: "seams".into(),
                    document_id: "test-session".into(),
                    document_revision: 1,
                    generation: 1,
                    definition,
                },
                &CancellationToken::new(),
            )
            .unwrap();
        let seams = prepared
            .items
            .iter()
            .filter(|item| {
                matches!(
                    &item.geometry,
                    PublicationGeometry::Mark {
                        mark: SemanticMark::Seam { .. }
                    }
                )
            })
            .count();
        assert!(seams > 0, "the fixture must split at least one panel");
        let published = propose_publication(
            &Document::default(),
            &prepared,
            &BoxPublicationOptions::default(),
        )
        .unwrap();
        assert_eq!(
            published.proposal.document.objects.len(),
            prepared.proposal.panels.len(),
            "one cut object per piece and nothing else"
        );
    }

    #[test]
    fn published_pages_do_not_overlap_or_relocate_existing_pages() {
        let mut source = Document::default();
        source.pages[0].origin = [73.0, -42.0];
        let existing = source.pages.clone();
        let published =
            propose_publication(&source, &prepared(false), &BoxPublicationOptions::default())
                .unwrap();
        let pages = &published.proposal.document.pages;
        for page in &existing {
            assert_eq!(
                pages.iter().find(|candidate| candidate.id == page.id),
                Some(page)
            );
        }
        for (index, page) in pages.iter().enumerate() {
            for other in pages.iter().skip(index + 1) {
                if page.job_id == other.job_id {
                    assert!(
                        page.origin[0] + page.size[0] <= other.origin[0]
                            || other.origin[0] + other.size[0] <= page.origin[0]
                            || page.origin[1] + page.size[1] <= other.origin[1]
                            || other.origin[1] + other.size[1] <= page.origin[1],
                        "published workspace pages overlap"
                    );
                }
            }
        }
    }

    #[test]
    fn prepared_geometry_caches_every_panel_for_review_and_publication() {
        let source = Document::default();
        let publication = prepared(false);
        let panel_ids = publication
            .proposal
            .panels
            .iter()
            .map(|panel| panel.id.clone())
            .collect::<Vec<_>>();
        let cached = prepare_box_geometry(publication, &CancellationToken::new()).unwrap();

        assert_eq!(cached.panel_cuts.len(), panel_ids.len());
        assert_eq!(cached.material_meshes.len(), panel_ids.len());
        for panel_id in panel_ids {
            assert!(cached
                .material_mesh(&panel_id)
                .unwrap()
                .triangles()
                .next()
                .is_some());
            let subpaths = cached
                .display_subpaths(&panel_id)
                .expect("every generated panel must have cached display geometry");
            assert!(
                subpaths.iter().any(|subpath| subpath.len() > 2),
                "panel '{panel_id}' has no drawable cached contour"
            );
        }

        let published =
            propose_prepared_publication(&source, &cached, &BoxPublicationOptions::default())
                .unwrap();
        published.proposal.document.validate().unwrap();
    }

    #[test]
    fn reference_accessor_excludes_auxiliary_semantic_marks() {
        let cached = prepare_box_geometry(prepared(true), &CancellationToken::new()).unwrap();
        let mut reference_count = 0usize;
        let mut auxiliary_count = 0usize;
        for panel in &cached.publication.proposal.panels {
            reference_count += cached.panel_references(&panel.id).count();
            auxiliary_count += cached
                .panel_markings(&panel.id)
                .into_iter()
                .flatten()
                .filter(|mark| mark.kind == PreparedMarkingKind::Auxiliary)
                .count();
        }
        assert!(reference_count > 0);
        // Slots are openings of the cut, not auxiliary markings.
        assert_eq!(auxiliary_count, 0);
        assert!(cached.publication.proposal.panels.iter().all(|panel| cached
            .panel_references(&panel.id)
            .all(|mark| mark.kind == PreparedMarkingKind::AssemblyReference)));
    }

    #[test]
    fn host_notices_retain_engine_diagnostics_as_structured_data() {
        let source = Document::default();
        let mut publication = prepared(false);
        publication.proposal.warnings.push(Diagnostic {
            code: "box-test".into(),
            message: "structured diagnostic".into(),
            panel_id: Some(publication.proposal.panels[0].id.clone()),
        });
        let result =
            propose_publication(&source, &publication, &BoxPublicationOptions::default()).unwrap();
        assert!(result.notices.iter().any(|notice| matches!(
            notice,
            BoxPublicationNotice::Engine(Diagnostic { code, panel_id: Some(_), .. }) if code == "box-test"
        )));
    }

    #[test]
    fn panel_normalization_failure_is_reported_before_review() {
        let mut publication = prepared(false);
        let panel = publication.proposal.panels.first_mut().unwrap();
        let invalid_outer = Contour::Polygon {
            points: vec![
                Point { x: 0.0, y: 0.0 },
                Point { x: 10.0, y: 0.0 },
                Point { x: 10.0, y: 10.0 },
            ],
            closed: false,
        };
        panel.outer = invalid_outer.clone();
        let outer_id = format!("{}/outer", panel.id);
        let item = publication
            .items
            .iter_mut()
            .find(|item| item.id == outer_id)
            .unwrap();
        item.geometry = PublicationGeometry::Contour {
            contour: invalid_outer,
        };

        let result = prepare_box_geometry(publication, &CancellationToken::new());
        let error = result.err().expect("an open cut contour must fail closed");
        assert!(error.contains("must be closed"), "{error}");
    }

    #[test]
    fn cancelled_normalization_never_returns_a_partial_cache() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let result = prepare_box_geometry(prepared(false), &cancel);
        let error = result.err().expect("cancelled preparation must fail");
        assert!(error.to_ascii_lowercase().contains("cancel"), "{error}");
    }

    #[test]
    fn assembly_text_is_prepared_once_and_published_as_grouped_followers() {
        let source = Document::default();
        let original = source.clone();
        let prepared = prepare_box_geometry(prepared(true), &CancellationToken::new()).unwrap();
        assert!(prepared
            .panel_markings
            .values()
            .any(|marks| !marks.is_empty()));
        let result =
            propose_prepared_publication(&source, &prepared, &BoxPublicationOptions::default())
                .unwrap();
        let followers: Vec<_> = result
            .proposal
            .document
            .objects
            .iter()
            .filter(|object| object.nesting_role == ArtworkNestingRole::Follower)
            .collect();
        assert!(
            followers.len()
                >= prepared
                    .panel_markings
                    .values()
                    .map(Vec::len)
                    .sum::<usize>()
        );
        for object in followers {
            assert!(matches!(object.geometry, Geometry::Path { .. }));
            assert!(result
                .proposal
                .document
                .groups
                .iter()
                .any(|group| group.member_ids.contains(&object.id)));
        }
        assert_eq!(source, original);
    }

    #[test]
    fn published_reference_keeps_validated_cut_local_origin() {
        let source = Document::default();
        let prepared = prepare_box_geometry(prepared(true), &CancellationToken::new()).unwrap();
        let (panel_id, marking) = prepared
            .panel_markings
            .iter()
            .find_map(|(panel_id, marks)| marks.first().map(|mark| (panel_id, mark)))
            .unwrap();
        let placement = layout_panels(&prepared.publication, source.pages[0].size)
            .unwrap()
            .into_iter()
            .find(|placement| placement.panel_id == *panel_id)
            .unwrap();
        let result =
            propose_prepared_publication(&source, &prepared, &BoxPublicationOptions::default())
                .unwrap();
        let object = result
            .proposal
            .document
            .objects
            .iter()
            .find(|object| object.name == marking.item_id)
            .unwrap();
        assert_eq!(
            object.origin,
            [
                marking.origin[0] + placement.offset_mm[0],
                marking.origin[1] + placement.offset_mm[1],
            ]
        );
    }

    #[test]
    fn missing_assembly_glyph_refuses_whole_preparation() {
        let mut publication = prepared(true);
        let panel = publication
            .proposal
            .panels
            .iter_mut()
            .find(|panel| {
                panel
                    .marks
                    .iter()
                    .any(|mark| matches!(mark, SemanticMark::AssemblyReference { .. }))
            })
            .unwrap();
        let mark = panel
            .marks
            .iter_mut()
            .find(|mark| matches!(mark, SemanticMark::AssemblyReference { .. }))
            .unwrap();
        if let SemanticMark::AssemblyReference { text, .. } = mark {
            *text = "\u{10ffff}".into();
        }
        let replacement = mark.clone();
        for item in &mut publication.items {
            if item.panel_id == panel.id
                && matches!(
                    &item.geometry,
                    PublicationGeometry::Mark {
                        mark: SemanticMark::AssemblyReference { .. }
                    }
                )
            {
                item.geometry = PublicationGeometry::Mark {
                    mark: replacement.clone(),
                };
            }
        }
        assert!(prepare_box_geometry(publication, &CancellationToken::new()).is_err());
    }

    #[test]
    fn labeled_coupon_publishes_all_pairs_in_one_proposal() {
        verify_coupon_roles(sparkline_box_design::SeamMethod::Finger, 3.0);
    }

    #[test]
    fn coupon_methods_and_materials_preserve_roles_history_and_reopen() {
        use sparkline_box_design::SeamMethod;
        for method in [
            SeamMethod::Finger,
            SeamMethod::Dovetail,
            SeamMethod::Backing,
        ] {
            for thickness in [2.0, 3.0, 4.0] {
                verify_coupon_roles(method, thickness);
            }
        }
    }

    fn verify_coupon_roles(method: sparkline_box_design::SeamMethod, thickness: f64) {
        use sparkline_box_design::coupon::{CouponRequest, JointCouponDefinition};
        let source = Document::default();
        let original = source.clone();
        let request = CouponRequest {
            operation_id: "coupon-host".into(),
            document_id: "doc".into(),
            document_revision: 0,
            generation: 1,
            definition: JointCouponDefinition {
                method,
                thickness,
                pitch: 4.0 * thickness,
                depth: thickness * 0.5,
                clearance_from: 0.,
                clearance_to: 0.1,
                clearance_step: 0.05,
            },
        };
        let result = BoxHostAdapter::default().prepare_coupon(&request, &CancellationToken::new());
        if method == sparkline_box_design::SeamMethod::Backing {
            let error = match result {
                Err(error) => error.to_string(),
                Ok(_) => panic!("backing is not a fit-coupon method"),
            };
            assert!(error.contains("choose dovetail or finger joint"), "{error}");
            assert_eq!(source, original);
            eprintln!("COUPON_REFUSAL_223 Backing thickness={thickness}");
            return;
        }
        let publication = result.unwrap();
        let prepared = prepare_box_geometry(publication, &CancellationToken::new()).unwrap();
        assert_eq!(
            prepared
                .publication
                .proposal
                .panels
                .iter()
                .map(|panel| prepared.panel_references(&panel.id).count())
                .sum::<usize>(),
            6,
            "non-numeric coupon labels remain semantic references"
        );
        assert_eq!(
            prepared
                .panel_markings
                .values()
                .map(Vec::len)
                .sum::<usize>(),
            6
        );
        let result =
            propose_prepared_publication(&source, &prepared, &BoxPublicationOptions::default())
                .unwrap();
        assert_eq!(
            result.proposal.document.objects.len() - source.objects.len(),
            12
        );
        assert_eq!(
            result.proposal.document.groups.len() - source.groups.len(),
            6
        );
        assert_eq!(source, original);
        let published = result.proposal.document;
        published.validate().unwrap();
        let followers: Vec<_> = published
            .objects
            .iter()
            .filter(|object| object.nesting_role == ArtworkNestingRole::Follower)
            .collect();
        assert_eq!(followers.len(), 6);
        for mark in followers {
            assert!(
                !published
                    .layers
                    .iter()
                    .find(|layer| layer.id == mark.layer_id)
                    .unwrap()
                    .enabled
            );
        }
        for group in &published.groups {
            assert_eq!(group.member_ids.len(), 2);
            assert_eq!(
                group
                    .member_ids
                    .iter()
                    .filter(|id| published.objects.iter().any(|o| {
                        o.id == **id && o.nesting_role == ArtworkNestingRole::Follower
                    }))
                    .count(),
                1
            );
        }
        assert!(published.reference_sheets.is_empty());
        let mut actual = published.clone();
        let mut history = crate::document::History::default();
        history.record(source.clone(), &actual);
        history.undo(&mut actual);
        assert_eq!(actual, source);
        history.redo(&mut actual);
        assert_eq!(actual, published);
        let reopened: Document =
            serde_json::from_slice(&serde_json::to_vec(&actual).unwrap()).unwrap();
        reopened.validate().unwrap();
        assert_eq!(reopened, actual);
        eprintln!(
            "COUPON_MATRIX_223 {method:?} thickness={thickness} groups={} objects={}",
            published.groups.len(),
            published.objects.len()
        );
    }

    #[test]
    fn malformed_panel_ownership_rolls_back_before_adoption() {
        let source = Document::default();
        let original = source.clone();
        let mut prepared = prepared(false);
        prepared.items[0].panel_id = "missing-panel".into();
        assert!(
            propose_publication(&source, &prepared, &BoxPublicationOptions::default()).is_err()
        );
        assert_eq!(source, original);
    }

    #[test]
    fn a_panel_larger_than_the_page_is_rejected_without_clipping() {
        let mut source = Document::default();
        source.set_page_size([40.0, 40.0]).unwrap();
        let original = source.clone();
        let error =
            propose_publication(&source, &prepared(false), &BoxPublicationOptions::default())
                .err()
                .unwrap();
        assert!(error.contains("does not fit"), "{error}");
        assert_eq!(source, original);
    }

    #[test]
    fn legacy_project_refuses_follower_marks_before_any_publication() {
        let mut source = Document::default();
        source.version = FOLLOWER_ROLE_SCHEMA - 1;
        let original = source.clone();
        let error =
            propose_publication(&source, &prepared(false), &BoxPublicationOptions::default())
                .err()
                .expect("legacy source must require explicit Save As");
        assert!(error.contains("Save As"), "{error}");
        assert_eq!(source, original);
    }

    #[test]
    fn default_box_publication_has_a_complete_verified_pagespread_baseline() {
        let mut definition = definition(false);
        definition.width = 180.0;
        definition.depth = 120.0;
        definition.height = 60.0;
        definition.columns = 3;
        definition.rows = 2;
        definition.divider_height = 45.0;
        definition.joint_clearance = 0.0;
        let prepared = BoxHostAdapter::default()
            .prepare(
                &GenerateRequest {
                    schema: sparkline_box_design::SCHEMA_V1,
                    operation_id: "default-box-nesting-regression".into(),
                    document_id: "default-box-session".into(),
                    document_revision: 11,
                    generation: 1,
                    definition,
                },
                &CancellationToken::new(),
            )
            .unwrap();
        let mut source = Document::default();
        source.set_page_size([400.0, 400.0]).unwrap();
        let published =
            propose_publication(&source, &prepared, &BoxPublicationOptions::default()).unwrap();
        let capture = crate::nesting_host::capture_document(
            &published.proposal.document,
            12,
            &published.proposal.selection,
            0.05,
        )
        .unwrap();
        let mut request = capture
            .request(&crate::nesting_host::NestingSettings::default())
            .unwrap();
        request.work_budget.max_strategies = 1;
        let outcome = NestService
            .solve(&request, &NestingCancellationToken::default(), None)
            .unwrap();
        assert!(
            outcome.complete,
            "default box nesting incomplete: pieces={}, placements={}, unplaced={:?}, objective={:?}, candidates={}",
            capture.pieces.len(),
            outcome.placements.len(),
            outcome.unplaced,
            outcome.objective,
            outcome.candidates_tested
        );
        assert!(outcome.verification.verified);
        assert_eq!(outcome.placements.len(), capture.pieces.len());
    }
}
