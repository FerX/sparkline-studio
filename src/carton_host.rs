//! Host boundary for folding cartons from the box-design engine.
//!
//! The engine returns one flat blank with cut and fold lines. This module is
//! the only place that turns it into document artwork: a new Page in the
//! active Job, the outline on the cut layer and the folds on their own layer.
//! It always works on a clone and returns one proposal for the ordinary
//! undoable transaction.

use crate::{
    box_host::{fits_usable_area, usable_page_area, CUT_PALETTE_KEY, PAGE_MARGIN_MM},
    commands::Proposal,
    document::{ArtworkLocation, ArtworkNestingRole, Document, Geometry, LayerId, Op},
    palette::PaletteKey,
};
use kurbo::{Arc, BezPath, PathEl, Vec2};
use sparkline_box_design::carton::{
    arc_parameters, Board, CartonPath, CartonPiece, CartonProposal, PathSegment,
};
use sparkline_box_design::Point;

/// Folds are published on this palette layer, apart from the cut.
pub(crate) const FOLD_PALETTE_KEY: PaletteKey = PaletteKey::Green;
/// Chord error of the cubic Béziers that carry the engine's circular arcs.
const ARC_TOLERANCE_MM: f64 = 0.000_01;
/// Share of the layer's default power given to a new scored fold layer.
const SCORE_POWER_SHARE: f64 = 0.3;

/// How a newly created fold layer is prepared. An existing fold layer keeps
/// the operator's settings.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum FoldProcessing {
    /// A continuous line at reduced power that must not cut through.
    Score,
    /// Through cuts separated by uncut bridges.
    Perforation { cut_mm: f64, skip_mm: f64 },
}

impl FoldProcessing {
    /// The usual choice for the board: score paperboard, perforate corrugated.
    pub(crate) fn recommended(board: Board) -> Self {
        match board {
            Board::Paperboard => Self::Score,
            Board::Corrugated => Self::Perforation {
                cut_mm: 5.0,
                skip_mm: 3.0,
            },
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CartonPublicationOptions {
    pub fold: FoldProcessing,
    pub select_results: bool,
    /// Localized once when the operator confirms the displayed proposal.
    pub page_names: Vec<String>,
    pub cut_label: String,
    pub fold_label: String,
}

pub(crate) struct CartonPublication {
    pub proposal: Proposal,
    pub page_count: usize,
    pub has_folds: bool,
    /// The blank was turned a quarter turn to fit the Page.
    pub rotated: bool,
    /// The fold layer did not exist and was prepared from the options.
    pub fold_layer_created: bool,
}

/// Whether a blank fits the usable Page area: `Some(false)` as generated,
/// `Some(true)` after a quarter turn, `None` when it fits neither way.
pub(crate) fn blank_fit(blank_size: [f64; 2], page_size: [f64; 2]) -> Option<bool> {
    let area = usable_page_area(page_size);
    if fits_usable_area(blank_size, area) {
        Some(false)
    } else if fits_usable_area([blank_size[1], blank_size[0]], area) {
        Some(true)
    } else {
        None
    }
}

/// Maps engine coordinates of one blank onto its place on the Page.
#[derive(Clone, Copy)]
struct Placement {
    rotated: bool,
    blank_height: f64,
}

impl Placement {
    fn point(self, point: Point) -> kurbo::Point {
        if self.rotated {
            // A quarter turn that keeps the blank in the positive quadrant.
            kurbo::Point::new(self.blank_height - point.y, point.x)
        } else {
            kurbo::Point::new(point.x, point.y)
        }
    }
}

fn outline_bez_path(path: &CartonPath, placement: Placement) -> Result<BezPath, String> {
    let mut bez = BezPath::new();
    bez.move_to(placement.point(path.start));
    let mut current = path.start;
    for segment in &path.segments {
        match *segment {
            PathSegment::Line { to } => bez.line_to(placement.point(to)),
            PathSegment::Arc { to, center } => {
                let (from, end, middle) = (
                    placement.point(current),
                    placement.point(to),
                    placement.point(center),
                );
                let as_engine = |point: kurbo::Point| Point {
                    x: point.x,
                    y: point.y,
                };
                let (radius, start, sweep) =
                    arc_parameters(as_engine(from), as_engine(end), as_engine(middle));
                if !radius.is_finite() || radius <= 0.0 {
                    return Err("Generated carton arc has no radius".into());
                }
                let arc = Arc::new(middle, Vec2::new(radius, radius), start, sweep, 0.0);
                for element in arc.append_iter(ARC_TOLERANCE_MM) {
                    bez.push(element);
                }
                // The arc ends exactly where the engine says, not where the
                // Bézier approximation rounds to.
                if let Some(PathEl::CurveTo(_, _, last)) = bez.elements_mut().last_mut() {
                    *last = end;
                }
            }
        }
        current = segment.to();
    }
    if path.closed {
        bez.close_path();
    }
    Ok(bez)
}

pub(crate) struct PlacedGeometry {
    geometry: Geometry,
    origin: [f64; 2],
    size: [f64; 2],
}

/// Store paths as a document Path normalized to their own bounds.
pub(crate) fn normalized(
    paths: &[BezPath],
    offset: [f64; 2],
    what: &str,
) -> Result<PlacedGeometry, String> {
    let mut bounds: Option<kurbo::Rect> = None;
    for path in paths {
        for element in path.elements() {
            let mut include = |point: kurbo::Point| {
                let rect = kurbo::Rect::from_points(point, point);
                bounds = Some(bounds.map_or(rect, |known| known.union(rect)));
            };
            match *element {
                PathEl::MoveTo(point) | PathEl::LineTo(point) => include(point),
                PathEl::QuadTo(a, point) => {
                    include(a);
                    include(point);
                }
                PathEl::CurveTo(a, b, point) => {
                    include(a);
                    include(b);
                    include(point);
                }
                PathEl::ClosePath => {}
            }
        }
    }
    let bounds = bounds.ok_or_else(|| format!("Generated carton has no {what}"))?;
    let size = [bounds.width(), bounds.height()];
    if !(size[0] > 1e-9 && size[1] > 1e-9 && size[0].is_finite() && size[1].is_finite()) {
        return Err(format!("Generated carton {what} have degenerate bounds"));
    }
    let normalize = |point: kurbo::Point| {
        [
            (point.x - bounds.x0) / size[0],
            (point.y - bounds.y0) / size[1],
        ]
    };
    let mut ops = Vec::new();
    for path in paths {
        for element in path.elements() {
            ops.push(match *element {
                PathEl::MoveTo(point) => Op::M(normalize(point)),
                PathEl::LineTo(point) => Op::L(normalize(point)),
                PathEl::QuadTo(a, point) => Op::Q(normalize(a), normalize(point)),
                PathEl::CurveTo(a, b, point) => Op::C(normalize(a), normalize(b), normalize(point)),
                PathEl::ClosePath => Op::Z,
            });
        }
    }
    Ok(PlacedGeometry {
        geometry: Geometry::Path { ops },
        origin: [bounds.x0 + offset[0], bounds.y0 + offset[1]],
        size,
    })
}

/// The fold layer of the active Job, created and prepared when missing.
fn fold_layer(document: &mut Document, fold: FoldProcessing) -> Result<(LayerId, bool), String> {
    let existed = document
        .active_job_layers()
        .any(|layer| layer.palette_key == Some(FOLD_PALETTE_KEY));
    let id = document.resolve_palette_layer(FOLD_PALETTE_KEY)?;
    if existed {
        return Ok((id, false));
    }
    let layer = document
        .layers
        .iter_mut()
        .find(|layer| layer.id == id)
        .ok_or("The new fold layer disappeared")?;
    let mut stage = layer
        .program
        .stages()
        .first()
        .cloned()
        .ok_or("The new fold layer has no processing stage")?;
    match fold {
        FoldProcessing::Score => {
            stage.recipe.power_percent = (stage.recipe.power_percent * SCORE_POWER_SHARE).max(1.0);
        }
        FoldProcessing::Perforation { cut_mm, skip_mm } => {
            stage.recipe.cut.perforation.enabled = true;
            stage.recipe.cut.perforation.cut_mm = cut_mm;
            stage.recipe.cut.perforation.skip_mm = skip_mm;
        }
    }
    layer.program = layer.program.replace_stage(stage.id, stage)?;
    Ok((id, true))
}

pub(crate) fn place_on_layer(
    document: &mut Document,
    name: &str,
    placed: PlacedGeometry,
    layer: LayerId,
    key: PaletteKey,
    location: ArtworkLocation,
    role: ArtworkNestingRole,
) -> Result<u64, String> {
    let id = document.add(name, placed.geometry, placed.origin, placed.size);
    let object = document
        .objects
        .iter_mut()
        .find(|object| object.id == id)
        .ok_or("Generated carton artwork disappeared before publication")?;
    object.layer_id = layer;
    object.color = key.display_rgb();
    object.location = location;
    object.nesting_role = role;
    Ok(id)
}

/// Publish every blank of a carton on a new Page of the active Job. Fails,
/// leaving the source untouched, when a blank does not fit the Page template.
pub(crate) fn propose_publication(
    source: &Document,
    carton: &CartonProposal,
    options: &CartonPublicationOptions,
) -> Result<CartonPublication, String> {
    source.validate()?;
    if carton.pieces.is_empty() {
        return Err("The carton has no generated blank".into());
    }
    let page = source.active_page_record()?;
    let page_size = page.size;
    let mut draft = source.clone();
    let job_id = draft.active_job;
    let mut selection = Vec::new();
    let mut rotated_any = false;
    let mut first_page = None;
    let mut fold_layer_created = false;
    let mut has_folds = false;
    let mut page_names: std::collections::HashSet<_> = source
        .pages
        .iter()
        .filter(|page| page.job_id == job_id)
        .map(|page| page.name.clone())
        .collect();
    for (index, piece) in carton.pieces.iter().enumerate() {
        let blank_size = [
            piece.bounds.max_x - piece.bounds.min_x,
            piece.bounds.max_y - piece.bounds.min_y,
        ];
        let rotated = blank_fit(blank_size, page_size).ok_or_else(|| {
            format!(
                "The carton blank ({:.2} × {:.2} mm) does not fit the active Page",
                blank_size[0], blank_size[1]
            )
        })?;
        rotated_any |= rotated;
        let origin = crate::workspace_canvas::suggest_page_origin(&draft, job_id);
        let base = options
            .page_names
            .get(index)
            .ok_or("Missing carton page name")?;
        let mut name = base.clone();
        let mut suffix = 2;
        while !page_names.insert(name.clone()) {
            name = format!("{base} ({suffix})");
            suffix += 1;
        }
        let page_id = draft.add_page(job_id, &name, page_size, origin)?;
        first_page.get_or_insert(page_id);
        let placement = Placement {
            rotated,
            blank_height: blank_size[1],
        };
        let offset = [PAGE_MARGIN_MM, PAGE_MARGIN_MM];
        let cut_layer = draft.resolve_palette_layer(CUT_PALETTE_KEY)?;

        let mut cut_paths = vec![outline_bez_path(&piece.outline, placement)?];
        for cut in &piece.cuts {
            cut_paths.push(outline_bez_path(cut, placement)?);
        }
        let location = ArtworkLocation::Page(page_id);
        let mut members = vec![place_on_layer(
            &mut draft,
            &format!("{name} · {}", options.cut_label),
            normalized(&cut_paths, offset, "cut lines")?,
            cut_layer,
            CUT_PALETTE_KEY,
            location,
            ArtworkNestingRole::Material,
        )?];
        if !piece.folds.is_empty() || !piece.curved_folds.is_empty() {
            has_folds = true;
            let (fold_layer_id, created) = fold_layer(&mut draft, options.fold)?;
            fold_layer_created |= created;
            members.push(place_on_layer(
                &mut draft,
                &format!("{name} · {}", options.fold_label),
                normalized(&fold_paths(piece, placement)?, offset, "fold lines")?,
                fold_layer_id,
                FOLD_PALETTE_KEY,
                location,
                ArtworkNestingRole::Follower,
            )?);
        }
        if members.len() > 1 {
            draft.create_group(page_id, &name, &members)?;
        }
        selection.extend(members);
    }
    if let Some(page_id) = first_page {
        draft.set_active_page(page_id)?;
    }
    draft.validate()?;
    Ok(CartonPublication {
        proposal: Proposal {
            document: draft,
            selection: if options.select_results {
                selection
            } else {
                Vec::new()
            },
        },
        rotated: rotated_any,
        page_count: carton.pieces.len(),
        has_folds,
        fold_layer_created,
    })
}

fn fold_paths(piece: &CartonPiece, placement: Placement) -> Result<Vec<BezPath>, String> {
    let mut paths: Vec<_> = piece
        .folds
        .iter()
        .map(|fold| {
            let mut path = BezPath::new();
            path.move_to(placement.point(fold.start));
            path.line_to(placement.point(fold.end));
            path
        })
        .collect();
    for crease in &piece.curved_folds {
        if crease.closed {
            return Err("A curved crease cannot be closed".into());
        }
        paths.push(outline_bez_path(crease, placement)?);
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sparkline_box_design::carton::{generate_carton, CartonDefinition, CartonModel};
    use sparkline_box_design::CancellationToken;

    fn carton(model: CartonModel, size: [f64; 3], thickness: f64) -> CartonProposal {
        generate_carton(
            &CartonDefinition {
                model,
                board: if thickness >= 1.5 {
                    Board::Corrugated
                } else {
                    Board::Paperboard
                },
                length: size[0],
                width: size[1],
                height: size[2],
                thickness,
                glue_flap: None,
                tuck: None,
                corner_radius: None,
                slot_width: None,
                external: false,
                lock_notches: false,
                thumb_notch: None,
                hang_hole: None,
                window: None,
                cells: None,
            },
            &CancellationToken::new(),
        )
        .unwrap()
    }

    fn document(page_size: [f64; 2]) -> Document {
        let mut document = Document::default();
        let page = document.active_page;
        document
            .pages
            .iter_mut()
            .find(|candidate| candidate.id == page)
            .unwrap()
            .size = page_size;
        document.validate().unwrap();
        document
    }

    fn options(fold: FoldProcessing) -> CartonPublicationOptions {
        CartonPublicationOptions {
            fold,
            select_results: true,
            page_names: vec!["Sample".into(), "Lid".into()],
            cut_label: "Cut".into(),
            fold_label: "Folds".into(),
        }
    }

    #[test]
    fn divider_templates_have_unique_names_no_fold_layer_and_no_forced_selection() {
        let source = document([600., 400.]);
        let parts = carton(CartonModel::CrossDividers, [120., 80., 30.], 0.5);
        let mut labels = options(FoldProcessing::Score);
        labels.page_names = vec!["Length".into(), "Width".into()];
        labels.select_results = false;
        let mut doc = source.clone();
        for suffix in ["", " (2)", " (3)"] {
            let result = propose_publication(&doc, &parts, &labels).unwrap();
            assert!(!result.fold_layer_created && !result.has_folds);
            assert_eq!(result.page_count, 2);
            assert!(result.proposal.selection.is_empty());
            doc = result.proposal.document;
            assert_eq!(
                doc.active_page_record().unwrap().name,
                format!("Length{suffix}")
            );
            assert_eq!(doc.pages.last().unwrap().name, format!("Width{suffix}"));
            assert_eq!(
                doc.objects.last().unwrap().name,
                format!("Width{suffix} · Cut")
            );
            assert!(!doc
                .layers
                .iter()
                .any(|layer| layer.palette_key == Some(FOLD_PALETTE_KEY)));
            assert_eq!(doc.groups, source.groups);
        }
        assert_eq!(doc.objects.len(), source.objects.len() + 6);
        assert_eq!(doc.pages.len(), source.pages.len() + 6);
        labels.page_names.pop();
        assert!(propose_publication(&source, &parts, &labels).is_err());
    }

    #[test]
    fn publication_adds_one_page_with_cut_and_fold_on_separate_layers() {
        let source = document([600.0, 400.0]);
        let before = source.clone();
        let carton = carton(CartonModel::StraightTuck, [100.0, 60.0, 150.0], 0.5);
        let published =
            propose_publication(&source, &carton, &options(FoldProcessing::Score)).unwrap();
        assert_eq!(source, before, "the source document is never touched");
        let document = &published.proposal.document;
        document.validate().unwrap();
        assert!(!published.rotated);
        assert!(published.fold_layer_created);
        assert_eq!(document.pages.len(), before.pages.len() + 1);
        assert_eq!(document.active_page, document.pages.last().unwrap().id);
        assert_eq!(published.proposal.selection.len(), 2);

        let layer_key = |id: u64| {
            let object = document.objects.iter().find(|o| o.id == id).unwrap();
            assert_eq!(object.location, ArtworkLocation::Page(document.active_page));
            (
                document.layer(object.layer_id).unwrap().palette_key,
                object.nesting_role,
                object.origin,
                object.size,
            )
        };
        let (cut_key, cut_role, cut_origin, cut_size) = layer_key(published.proposal.selection[0]);
        let (fold_key, fold_role, ..) = layer_key(published.proposal.selection[1]);
        assert_eq!(cut_key, Some(CUT_PALETTE_KEY));
        assert_eq!(fold_key, Some(FOLD_PALETTE_KEY));
        assert_eq!(cut_role, ArtworkNestingRole::Material);
        assert_eq!(fold_role, ArtworkNestingRole::Follower);
        // The cut keeps the blank's exact size, one margin inside the Page.
        let bounds = &carton.pieces[0].bounds;
        assert_eq!(cut_origin, [PAGE_MARGIN_MM, PAGE_MARGIN_MM]);
        assert!((cut_size[0] - bounds.max_x).abs() < 1e-9);
        assert!((cut_size[1] - bounds.max_y).abs() < 1e-9);
        assert_eq!(document.groups.len(), before.groups.len() + 1);
    }

    #[test]
    fn a_base_and_its_lid_are_published_on_two_pages_with_their_own_cut_and_folds() {
        let source = document([600.0, 400.0]);
        let before = source.clone();
        let carton = carton(CartonModel::TrayWithLid, [120.0, 80.0, 30.0], 0.5);
        assert_eq!(carton.pieces.len(), 2);
        let published =
            propose_publication(&source, &carton, &options(FoldProcessing::Score)).unwrap();
        assert_eq!(source, before);
        let document = &published.proposal.document;
        document.validate().unwrap();
        assert_eq!(document.pages.len(), before.pages.len() + 2);
        // One cut and one fold object per blank, each pair on its own Page.
        assert_eq!(published.proposal.selection.len(), 4);
        let object = |index: usize| {
            let id = published.proposal.selection[index];
            document.objects.iter().find(|o| o.id == id).unwrap()
        };
        for blank in 0..2 {
            let (cut, fold) = (object(2 * blank), object(2 * blank + 1));
            assert_eq!(cut.location, fold.location);
            let bounds = &carton.pieces[blank].bounds;
            assert!((cut.size[0] - bounds.max_x).abs() < 1e-9);
            assert!((cut.size[1] - bounds.max_y).abs() < 1e-9);
            assert_eq!(
                document.layer(cut.layer_id).unwrap().palette_key,
                Some(CUT_PALETTE_KEY)
            );
            assert_eq!(
                document.layer(fold.layer_id).unwrap().palette_key,
                Some(FOLD_PALETTE_KEY)
            );
        }
        assert_ne!(object(0).location, object(2).location);
    }

    #[test]
    fn prototype_samples_keep_their_open_folds_and_closed_cuts_when_reopened() {
        use std::sync::atomic::AtomicBool;
        let cancel = AtomicBool::new(false);
        let temp = tempfile::tempdir().unwrap();
        // An optional new directory keeps the verified samples for manual review.
        let keep = std::env::var_os("SPARKLINE_CARTON_SAMPLES").map(std::path::PathBuf::from);
        if let Some(dir) = &keep {
            std::fs::create_dir(dir).unwrap();
        }
        let out = keep.as_deref().unwrap_or_else(|| temp.path());
        let mut book = document([300., 200.]);
        let original = book.active_page;
        for (name, title) in [
            ("mailer-0427", "01 · Scatola postale 0427"),
            ("lock-tray", "02 · Vassoio senza colla"),
            ("snap-lock-0215", "03 · Fondo a incastro 0215"),
            ("tuck-notches", "04 · Tacche di blocco"),
            ("pillow", "05 · Cuscino"),
        ] {
            let json = std::fs::read(format!(
                "extensions/box-design/box_design/examples/cartons/{name}.json"
            ))
            .unwrap();
            let definition: CartonDefinition = serde_json::from_slice(&json).unwrap();
            let generated = generate_carton(&definition, &CancellationToken::new()).unwrap();
            let piece = &generated.pieces[0];
            let labels = CartonPublicationOptions {
                page_names: vec![title.into()],
                cut_label: "Taglio".into(),
                fold_label: "Pieghe".into(),
                ..options(FoldProcessing::Score)
            };
            book = propose_publication(&book, &generated, &labels)
                .unwrap()
                .proposal
                .document;
            for (rotated, size) in [(false, [300., 200.]), (true, [200., 300.])] {
                let source = document(size);
                let publication = propose_publication(&source, &generated, &labels).unwrap();
                let doc = &publication.proposal.document;
                if rotated && piece.bounds.max_x > 190. {
                    assert!(publication.rotated);
                }
                for (i, id) in publication.proposal.selection.iter().enumerate() {
                    let obj = doc.objects.iter().find(|obj| obj.id == *id).unwrap();
                    let Geometry::Path { ops } = &obj.geometry else {
                        panic!("expected paths")
                    };
                    let moves = ops.iter().filter(|op| matches!(op, Op::M(_))).count();
                    let closes = ops.iter().filter(|op| matches!(op, Op::Z)).count();
                    if i == 0 {
                        assert_eq!(closes, 1 + piece.cuts.len());
                        assert_eq!(moves, closes);
                        assert_eq!(obj.nesting_role, ArtworkNestingRole::Material);
                    } else {
                        assert_eq!(closes, 0);
                        assert_eq!(moves, piece.folds.len() + piece.curved_folds.len());
                        assert_eq!(obj.nesting_role, ArtworkNestingRole::Follower);
                        if name == "pillow" {
                            assert!(ops.iter().filter(|op| matches!(op, Op::C(..))).count() >= 4);
                        }
                    }
                }
                assert_eq!(publication.proposal.selection.len(), 2);
                if !rotated {
                    let dest = out.join(format!("{name}.spark"));
                    let saved = crate::project_storage::save(doc, &dest, None, &cancel).unwrap();
                    let loaded = crate::project_storage::load(&dest, &cancel).unwrap();
                    assert_eq!(loaded.document, saved.document);
                    assert_eq!(loaded.document.objects.len(), source.objects.len() + 2);
                    assert_eq!(loaded.document.pages.len(), source.pages.len() + 1);
                }
            }
        }
        book.delete_page(original).unwrap();
        book.set_active_page(book.pages[0].id).unwrap();
        let file = out.join("SparkLine-Cartoni.spark");
        let saved = crate::project_storage::save(&book, &file, None, &cancel).unwrap();
        let loaded = crate::project_storage::load(&file, &cancel)
            .unwrap()
            .document;
        assert_eq!(loaded, saved.document);
        assert_eq!(loaded.pages.len(), 5);
        assert_eq!(loaded.objects.len(), 10);
        assert!(loaded.active_page_record().unwrap().name.contains("0427"));
        for page in &loaded.pages {
            assert_eq!(
                loaded
                    .objects
                    .iter()
                    .filter(|o| o.location.is_page(page.id))
                    .count(),
                2
            );
        }
    }

    #[test]
    fn rounded_tuck_corners_are_published_as_curves_ending_on_the_engine_points() {
        let source = document([600.0, 400.0]);
        let carton = carton(CartonModel::ReverseTuck, [100.0, 60.0, 150.0], 0.5);
        let published =
            propose_publication(&source, &carton, &options(FoldProcessing::Score)).unwrap();
        let document = &published.proposal.document;
        let cut = document
            .objects
            .iter()
            .find(|o| o.id == published.proposal.selection[0])
            .unwrap();
        let Geometry::Path { ops } = &cut.geometry else {
            panic!("the cut is a path");
        };
        assert_eq!(ops.iter().filter(|op| matches!(op, Op::Z)).count(), 1);
        let curve_ends: Vec<[f64; 2]> = ops
            .iter()
            .filter_map(|op| match op {
                Op::C(_, _, end) => Some([end[0] * cut.size[0], end[1] * cut.size[1]]),
                _ => None,
            })
            .collect();
        assert!(curve_ends.len() >= 4, "four rounded corners");
        let arc_ends: Vec<Point> = carton.pieces[0]
            .outline
            .segments
            .iter()
            .filter_map(|segment| match segment {
                PathSegment::Arc { to, .. } => Some(*to),
                PathSegment::Line { .. } => None,
            })
            .collect();
        for end in arc_ends {
            assert!(curve_ends
                .iter()
                .any(|curve| (curve[0] - end.x).abs() < 1e-9 && (curve[1] - end.y).abs() < 1e-9));
        }
    }

    #[test]
    fn a_blank_that_only_fits_turned_is_published_turned() {
        let carton = carton(CartonModel::StraightTuck, [100.0, 60.0, 150.0], 0.5);
        let bounds = &carton.pieces[0].bounds;
        // Wider than the Page but not taller than its width.
        let page = [bounds.max_y + 20.0, bounds.max_x + 20.0];
        assert_eq!(blank_fit([bounds.max_x, bounds.max_y], page), Some(true));
        let published =
            propose_publication(&document(page), &carton, &options(FoldProcessing::Score)).unwrap();
        assert!(published.rotated);
        let document = &published.proposal.document;
        let cut = document
            .objects
            .iter()
            .find(|o| o.id == published.proposal.selection[0])
            .unwrap();
        assert!((cut.size[0] - bounds.max_y).abs() < 1e-9);
        assert!((cut.size[1] - bounds.max_x).abs() < 1e-9);
        let fold = document
            .objects
            .iter()
            .find(|o| o.id == published.proposal.selection[1])
            .unwrap();
        // Folds stay inside the turned blank.
        assert!(fold.origin[0] >= cut.origin[0] - 1e-9);
        assert!(fold.origin[1] >= cut.origin[1] - 1e-9);
        assert!(fold.origin[0] + fold.size[0] <= cut.origin[0] + cut.size[0] + 1e-9);
        assert!(fold.origin[1] + fold.size[1] <= cut.origin[1] + cut.size[1] + 1e-9);
    }

    #[test]
    fn a_blank_larger_than_the_page_is_refused_without_changes() {
        let source = document([200.0, 200.0]);
        let carton = carton(CartonModel::Slotted0201, [300.0, 200.0, 150.0], 3.0);
        let bounds = &carton.pieces[0].bounds;
        assert_eq!(
            blank_fit([bounds.max_x, bounds.max_y], [200.0, 200.0]),
            None
        );
        let error = propose_publication(
            &source,
            &carton,
            &options(FoldProcessing::recommended(Board::Corrugated)),
        )
        .err()
        .unwrap();
        assert!(error.contains("does not fit"), "{error}");
    }

    #[test]
    fn a_new_fold_layer_is_prepared_and_an_existing_one_is_left_alone() {
        let source = document([1400.0, 900.0]);
        let carton = carton(CartonModel::Slotted0201, [300.0, 200.0, 150.0], 3.0);
        let fold = FoldProcessing::Perforation {
            cut_mm: 5.0,
            skip_mm: 3.0,
        };
        let first = propose_publication(&source, &carton, &options(fold)).unwrap();
        assert!(first.fold_layer_created);
        let fold_recipe = |document: &Document| {
            document
                .active_job_layers()
                .find(|layer| layer.palette_key == Some(FOLD_PALETTE_KEY))
                .unwrap()
                .program
                .primary()
                .clone()
        };
        let cut_recipe = first
            .proposal
            .document
            .active_job_layers()
            .find(|layer| layer.palette_key == Some(CUT_PALETTE_KEY))
            .unwrap()
            .program
            .primary()
            .clone();
        let prepared = fold_recipe(&first.proposal.document);
        assert!(prepared.cut.perforation.enabled);
        assert_eq!(prepared.cut.perforation.cut_mm, 5.0);
        assert_eq!(prepared.cut.perforation.skip_mm, 3.0);
        assert!(
            !cut_recipe.cut.perforation.enabled,
            "the cut stays continuous"
        );

        // A second carton scored instead: the existing fold layer is not rewritten.
        let second = propose_publication(
            &first.proposal.document,
            &carton,
            &options(FoldProcessing::Score),
        )
        .unwrap();
        assert!(!second.fold_layer_created);
        assert_eq!(fold_recipe(&second.proposal.document), prepared);

        let scored =
            propose_publication(&source, &carton, &options(FoldProcessing::Score)).unwrap();
        let scored_recipe = fold_recipe(&scored.proposal.document);
        assert!(!scored_recipe.cut.perforation.enabled);
        assert!(scored_recipe.power_percent < cut_recipe.power_percent);
    }
}
