//! Pure source-relative contour Fill proposals.
//!
//! Level zero retains the exact source paths. Every derived level is offset from
//! that immutable source at an absolute distance, so flattening and fixed-grid
//! error never accumulate from one contour level to the next.

use crate::fill::FillError;
use crate::geometry_services::{self, GeometryError, LineJoin, PlanarOptions};
use kurbo::{BezPath, PathEl, Rect, Shape};
use std::sync::atomic::{AtomicBool, Ordering};

const MIN_SPACING_MM: f64 = 0.001;
const HARD_MAX_LEVELS: usize = 100_000;
const HARD_MAX_CONTOURS: usize = 1_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContourFillOptions {
    pub spacing_mm: f64,
    pub join: LineJoin,
    pub planar: PlanarOptions,
    /// Maximum number of emitted levels, including the exact source level.
    pub max_levels: usize,
    /// Maximum number of closed subpaths across every emitted level.
    pub max_contours: usize,
}

impl Default for ContourFillOptions {
    fn default() -> Self {
        Self {
            spacing_mm: 1.0,
            join: LineJoin::Round,
            planar: PlanarOptions::default(),
            max_levels: 10_000,
            max_contours: 100_000,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContourFillLevel {
    /// Index of the source path owning the region's outer contour.
    pub source_path: usize,
    pub index: usize,
    pub inset_mm: f64,
    pub paths: Vec<BezPath>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ContourFillProposal {
    pub levels: Vec<ContourFillLevel>,
    pub bounds: Rect,
    pub contour_count: usize,
    /// Maximum error of any derived level. The exact source level adds no error.
    pub max_error_mm: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ContourFillError {
    InvalidSpacing,
    InvalidBudget,
    Cancelled,
    LevelBudgetExceeded,
    ContourBudgetExceeded,
    NonShrinkingResult { level: usize },
    Topology(FillError),
    Geometry(GeometryError),
}

impl core::fmt::Display for ContourFillError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::InvalidSpacing => write!(
                formatter,
                "contour Fill spacing must be finite and at least {MIN_SPACING_MM:.3} mm"
            ),
            Self::InvalidBudget => write!(formatter, "contour Fill work budget is invalid"),
            Self::Cancelled => write!(formatter, "contour Fill was cancelled"),
            Self::LevelBudgetExceeded => write!(
                formatter,
                "contour Fill exceeds the complete level budget; increase spacing"
            ),
            Self::ContourBudgetExceeded => write!(
                formatter,
                "contour Fill exceeds the complete contour budget; increase spacing"
            ),
            Self::NonShrinkingResult { level } => write!(
                formatter,
                "contour Fill stopped shrinking at level {level}; change spacing or geometry"
            ),
            Self::Topology(error) => write!(formatter, "contour Fill topology: {error}"),
            Self::Geometry(error) => write!(formatter, "contour Fill geometry: {error}"),
        }
    }
}

impl std::error::Error for ContourFillError {}

impl From<GeometryError> for ContourFillError {
    fn from(error: GeometryError) -> Self {
        Self::Geometry(error)
    }
}

impl From<FillError> for ContourFillError {
    fn from(error: FillError) -> Self {
        match error {
            FillError::Cancelled => Self::Cancelled,
            other => Self::Topology(other),
        }
    }
}

/// Build a complete, atomic contour Fill proposal.
///
/// The layer's nested contours alternate material, holes and islands. Contact
/// and crossing remain errors. Only derived levels use the oriented compound.
pub fn generate(
    sources: &[BezPath],
    options: ContourFillOptions,
    cancel: &AtomicBool,
) -> Result<ContourFillProposal, ContourFillError> {
    validate_options(options)?;
    checkpoint(cancel)?;
    if sources.is_empty() {
        return Err(GeometryError::EmptyPath.into());
    }
    for source in sources {
        geometry_services::validate_path(source)?;
        validate_closed(source)?;
    }

    let regions =
        crate::fill::concentric_material(sources, options.planar.flatten_tolerance_mm, cancel)?;
    let mut result = ContourFillProposal {
        levels: Vec::new(),
        bounds: union_bounds(sources).ok_or(GeometryError::EmptyPath)?,
        contour_count: 0,
        max_error_mm: 0.,
    };
    for region in regions {
        checkpoint(cancel)?;
        let remaining = ContourFillOptions {
            max_levels: options.max_levels - result.levels.len(),
            max_contours: options.max_contours - result.contour_count,
            ..options
        };
        if remaining.max_levels == 0 {
            return Err(ContourFillError::LevelBudgetExceeded);
        }
        let proposal = generate_region(region, remaining, cancel)?;
        result.levels.extend(proposal.levels);
        result.contour_count += proposal.contour_count;
        result.max_error_mm = result.max_error_mm.max(proposal.max_error_mm);
    }
    Ok(result)
}

fn generate_region(
    region: crate::fill::ConcentricRegion,
    options: ContourFillOptions,
    cancel: &AtomicBool,
) -> Result<ContourFillProposal, ContourFillError> {
    let source_paths = region.sources;
    let material = region.material;
    let source_contours = contour_count(&source_paths);
    if source_contours > options.max_contours {
        return Err(ContourFillError::ContourBudgetExceeded);
    }
    let source_bounds = union_bounds(&source_paths).ok_or(GeometryError::EmptyPath)?;
    let source_area = material.area().abs();
    let area_epsilon = (options.planar.grid_mm * options.planar.grid_mm)
        .max(options.planar.flatten_tolerance_mm * options.planar.flatten_tolerance_mm);
    if !source_area.is_finite() || source_area <= area_epsilon {
        return Err(GeometryError::DegenerateContour { contour: 0 }.into());
    }

    let mut levels = vec![ContourFillLevel {
        source_path: region.owner,
        index: 0,
        inset_mm: 0.0,
        paths: source_paths,
    }];
    let mut total_contours = source_contours;
    let mut previous_area = source_area;
    let max_error_mm = options.planar.flatten_tolerance_mm
        + options.planar.grid_mm * core::f64::consts::SQRT_2 / 2.0;

    // No point in a bounded region can remain after an inset larger than its
    // source bounding-box diagonal. The extra level covers the fixed grid.
    let diagonal = source_bounds.width().hypot(source_bounds.height());
    let geometric_limit = (diagonal / options.spacing_mm).ceil() as usize + 2;
    let attempt_limit = options.max_levels.min(geometric_limit.max(1));

    for index in 1..=attempt_limit {
        checkpoint(cancel)?;
        let distance = options.spacing_mm * index as f64;
        if !distance.is_finite() {
            return Err(ContourFillError::InvalidSpacing);
        }
        let level = match geometry_services::offset_closed(
            std::slice::from_ref(&material),
            -distance,
            options.join,
            options.planar,
        ) {
            Ok(level) => level,
            Err(GeometryError::EmptyResult) => {
                return finish(levels, source_bounds, total_contours, max_error_mm, cancel)
            }
            Err(error) => return Err(error.into()),
        };
        checkpoint(cancel)?;
        let area = material_area(&level.paths);
        if !area.is_finite() || area <= area_epsilon {
            return finish(levels, source_bounds, total_contours, max_error_mm, cancel);
        }
        if area >= previous_area - area_epsilon {
            return Err(ContourFillError::NonShrinkingResult { level: index });
        }
        if index == options.max_levels {
            return Err(ContourFillError::LevelBudgetExceeded);
        }
        let added = contour_count(&level.paths);
        total_contours = total_contours
            .checked_add(added)
            .ok_or(ContourFillError::ContourBudgetExceeded)?;
        if total_contours > options.max_contours {
            return Err(ContourFillError::ContourBudgetExceeded);
        }
        levels.push(ContourFillLevel {
            source_path: region.owner,
            index,
            inset_mm: distance,
            paths: level.paths,
        });
        previous_area = area;
    }

    checkpoint(cancel)?;
    Err(ContourFillError::LevelBudgetExceeded)
}

fn finish(
    levels: Vec<ContourFillLevel>,
    bounds: Rect,
    contour_count: usize,
    derived_error_mm: f64,
    cancel: &AtomicBool,
) -> Result<ContourFillProposal, ContourFillError> {
    checkpoint(cancel)?;
    let max_error_mm = if levels.len() > 1 {
        derived_error_mm
    } else {
        0.0
    };
    Ok(ContourFillProposal {
        levels,
        bounds,
        contour_count,
        max_error_mm,
    })
}

fn validate_options(options: ContourFillOptions) -> Result<(), ContourFillError> {
    if !options.spacing_mm.is_finite()
        || options.spacing_mm < MIN_SPACING_MM
        || options.spacing_mm < options.planar.grid_mm
    {
        return Err(ContourFillError::InvalidSpacing);
    }
    if options.max_levels == 0
        || options.max_levels > HARD_MAX_LEVELS
        || options.max_contours == 0
        || options.max_contours > HARD_MAX_CONTOURS
    {
        return Err(ContourFillError::InvalidBudget);
    }
    // Reuse the geometry service's exact validation and error vocabulary before
    // allocating any proposal output.
    if !options.planar.flatten_tolerance_mm.is_finite()
        || options.planar.flatten_tolerance_mm <= 0.0
    {
        return Err(GeometryError::InvalidTolerance.into());
    }
    if !options.planar.grid_mm.is_finite()
        || options.planar.grid_mm <= 0.0
        || !(1.0 / options.planar.grid_mm).is_finite()
    {
        return Err(GeometryError::InvalidGrid.into());
    }
    Ok(())
}

fn validate_closed(path: &BezPath) -> Result<(), ContourFillError> {
    let mut open = false;
    for (index, element) in path.elements().iter().enumerate() {
        match element {
            PathEl::MoveTo(_) => {
                if open {
                    return Err(GeometryError::OpenContour { element: index }.into());
                }
                open = true;
            }
            PathEl::ClosePath => open = false,
            PathEl::LineTo(_) | PathEl::QuadTo(..) | PathEl::CurveTo(..) => {}
        }
    }
    if open {
        return Err(GeometryError::OpenContour {
            element: path.elements().len().saturating_sub(1),
        }
        .into());
    }
    Ok(())
}

fn contour_count(paths: &[BezPath]) -> usize {
    paths
        .iter()
        .map(|path| {
            path.elements()
                .iter()
                .filter(|element| matches!(element, PathEl::ClosePath))
                .count()
        })
        .sum()
}

fn material_area(paths: &[BezPath]) -> f64 {
    paths.iter().map(|path| path.area().abs()).sum()
}

fn union_bounds(paths: &[BezPath]) -> Option<Rect> {
    let mut paths = paths.iter();
    let mut bounds = paths.next()?.bounding_box();
    for path in paths {
        bounds = bounds.union(path.bounding_box());
    }
    Some(bounds)
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), ContourFillError> {
    if cancel.load(Ordering::Relaxed) {
        Err(ContourFillError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Point;

    fn rectangle(x0: f64, y0: f64, x1: f64, y1: f64, clockwise: bool) -> BezPath {
        let mut path = BezPath::new();
        let points = if clockwise {
            [(x0, y0), (x0, y1), (x1, y1), (x1, y0)]
        } else {
            [(x0, y0), (x1, y0), (x1, y1), (x0, y1)]
        };
        path.move_to(points[0]);
        for point in &points[1..] {
            path.line_to(*point);
        }
        path.close_path();
        path
    }

    fn options(spacing_mm: f64) -> ContourFillOptions {
        ContourFillOptions {
            spacing_mm,
            join: LineJoin::Miter,
            ..ContourFillOptions::default()
        }
    }

    #[test]
    fn independent_regions_keep_holes_and_share_work_budgets() {
        let cancel = AtomicBool::new(false);
        let mut compound = rectangle(0., 0., 4., 4., false);
        compound.extend(rectangle(20., 0., 24., 4., true));
        let paths = [compound];
        let mut limits = options(1.);
        limits.max_levels = 4;
        limits.max_contours = 4;
        let result = generate(&paths, limits, &cancel).unwrap();
        assert_eq!(
            result
                .levels
                .iter()
                .map(|l| (l.index, l.source_path))
                .collect::<Vec<_>>(),
            [(0, 0), (1, 0), (0, 0), (1, 0)]
        );
        assert_eq!(result.levels[0].paths[0], rectangle(0., 0., 4., 4., false));
        assert_eq!(result.levels[2].paths[0], rectangle(20., 0., 24., 4., true));
        assert_eq!(
            generate(
                &paths,
                ContourFillOptions {
                    max_levels: 3,
                    ..limits
                },
                &cancel
            ),
            Err(ContourFillError::LevelBudgetExceeded)
        );
        assert_eq!(
            generate(
                &paths,
                ContourFillOptions {
                    max_contours: 3,
                    ..limits
                },
                &cancel
            ),
            Err(ContourFillError::ContourBudgetExceeded)
        );
        let hole = rectangle(3., 3., 7., 7., false);
        let frame = rectangle(0., 0., 10., 10., false);
        let other = rectangle(20., 0., 24., 4., false);
        let result = generate(
            &[hole.clone(), other.clone(), frame.clone()],
            options(1.),
            &cancel,
        )
        .unwrap();
        assert_eq!(result.levels[0].source_path, 1);
        assert_eq!(result.levels[0].paths, [other]);
        assert_eq!(result.levels[2].source_path, 2);
        assert_eq!(result.levels[2].paths, [hole, frame]);
        assert_eq!(contour_count(&result.levels[3].paths), 2);
    }

    #[test]
    fn rectangle_starts_with_exact_source_and_uses_absolute_insets() {
        let source = rectangle(0.0, 0.0, 10.0, 6.0, false);
        let original = source.clone();
        let proposal = generate(
            core::slice::from_ref(&source),
            options(1.0),
            &AtomicBool::new(false),
        )
        .unwrap();

        assert_eq!(source, original);
        assert_eq!(proposal.levels[0].paths, vec![original]);
        assert_eq!(proposal.levels[1].inset_mm, 1.0);
        assert_eq!(proposal.levels[2].inset_mm, 2.0);
        let first = proposal.levels[1].paths[0].bounding_box();
        let second = proposal.levels[2].paths[0].bounding_box();
        assert!((first.x0 - 1.0).abs() <= 0.002 && (first.x1 - 9.0).abs() <= 0.002);
        assert!((second.x0 - 2.0).abs() <= 0.002 && (second.x1 - 8.0).abs() <= 0.002);
        assert_eq!(proposal.levels.len(), 3);
    }

    #[test]
    fn donut_shrinks_material_and_expands_its_hole() {
        let outer = rectangle(0.0, 0.0, 20.0, 20.0, false);
        let hole = rectangle(7.0, 7.0, 13.0, 13.0, true);
        let mut donut = outer.clone();
        donut.extend(hole.elements().iter().copied());
        assert!(donut.area().abs() > 300.0);

        let proposal = generate(&[donut], options(1.0), &AtomicBool::new(false)).unwrap();
        let first = &proposal.levels[1].paths[0];
        assert!(first.area().abs() < proposal.levels[0].paths[0].area().abs());
        assert_eq!(contour_count(core::slice::from_ref(first)), 2);
        let mut moves = first.elements().iter().filter_map(|element| match element {
            PathEl::MoveTo(point) => Some(*point),
            _ => None,
        });
        let outer_start = moves.next().unwrap();
        let hole_start = moves.next().unwrap();
        assert!(outer_start.x >= 0.999 || outer_start.y >= 0.999);
        assert!(hole_start.x <= 6.001 || hole_start.y <= 6.001);
    }

    #[test]
    fn concave_inset_can_split_into_complete_components() {
        let mut source = BezPath::new();
        source.move_to((0.0, 0.0));
        for point in [
            (5.0, 0.0),
            (5.0, 2.0),
            (7.0, 2.0),
            (7.0, 0.0),
            (12.0, 0.0),
            (12.0, 6.0),
            (7.0, 6.0),
            (7.0, 4.0),
            (5.0, 4.0),
            (5.0, 6.0),
            (0.0, 6.0),
        ] {
            source.line_to(point);
        }
        source.close_path();
        let proposal = generate(&[source], options(1.1), &AtomicBool::new(false)).unwrap();
        assert!(proposal.levels.iter().any(|level| level.paths.len() == 2));
    }

    #[test]
    fn collapse_is_normal_but_level_and_contour_budgets_are_atomic_errors() {
        let source = rectangle(0.0, 0.0, 4.0, 4.0, false);
        let proposal = generate(
            core::slice::from_ref(&source),
            options(1.0),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(proposal.levels.len(), 2);

        let immediate = rectangle(0.0, 0.0, 1.0, 1.0, false);
        let immediate = generate(&[immediate], options(1.0), &AtomicBool::new(false)).unwrap();
        assert_eq!(immediate.levels.len(), 1);
        assert_eq!(immediate.max_error_mm, 0.0);

        let mut level_limited = options(1.0);
        level_limited.max_levels = 1;
        assert_eq!(
            generate(
                std::slice::from_ref(&source),
                level_limited,
                &AtomicBool::new(false)
            ),
            Err(ContourFillError::LevelBudgetExceeded)
        );
        let mut contour_limited = options(1.0);
        contour_limited.max_contours = 1;
        assert_eq!(
            generate(&[source], contour_limited, &AtomicBool::new(false)),
            Err(ContourFillError::ContourBudgetExceeded)
        );
    }

    #[test]
    fn curved_source_is_immutable_and_error_does_not_accumulate() {
        let mut source = BezPath::new();
        source.move_to((0.0, 5.0));
        source.curve_to((0.0, 2.0), (2.0, 0.0), (5.0, 0.0));
        source.curve_to((8.0, 0.0), (10.0, 2.0), (10.0, 5.0));
        source.curve_to((10.0, 8.0), (8.0, 10.0), (5.0, 10.0));
        source.curve_to((2.0, 10.0), (0.0, 8.0), (0.0, 5.0));
        source.close_path();
        let original = source.clone();
        let settings = options(1.0);
        let proposal = generate(
            std::slice::from_ref(&source),
            settings,
            &AtomicBool::new(false),
        )
        .unwrap();
        let expected = settings.planar.flatten_tolerance_mm
            + settings.planar.grid_mm * core::f64::consts::SQRT_2 / 2.0;
        assert_eq!(source, original);
        assert!(matches!(
            proposal.levels[0].paths[0].elements()[1],
            PathEl::CurveTo(..)
        ));
        assert!((proposal.max_error_mm - expected).abs() <= f64::EPSILON);
        assert!(proposal.levels.len() > 2);
    }

    #[test]
    fn cancellation_and_invalid_inputs_publish_nothing() {
        let source = rectangle(0.0, 0.0, 10.0, 10.0, false);
        assert_eq!(
            generate(
                std::slice::from_ref(&source),
                options(1.0),
                &AtomicBool::new(true)
            ),
            Err(ContourFillError::Cancelled)
        );
        let mut open = BezPath::new();
        open.move_to(Point::new(0.0, 0.0));
        open.line_to(Point::new(1.0, 0.0));
        assert!(matches!(
            generate(&[open], options(1.0), &AtomicBool::new(false)),
            Err(ContourFillError::Geometry(
                GeometryError::OpenContour { .. }
            ))
        ));
        let mut bad_spacing = options(0.0005);
        bad_spacing.planar.grid_mm = 0.0001;
        assert_eq!(
            generate(&[source], bad_spacing, &AtomicBool::new(false)),
            Err(ContourFillError::InvalidSpacing)
        );
    }
}

#[cfg(test)]
mod nesting_tests {
    use super::*;
    #[test]
    fn separated_holes_and_islands_match_a_compound_in_either_direction() {
        let rect = |a: f64, b: f64| Rect::new(a, a, b, b).to_path(0.001);
        let counter = rect(6., 34.);
        let outer = rect(0., 40.);
        let island = rect(13., 27.);
        let mut compound = outer.clone();
        compound.extend(counter.reverse_subpaths().elements().iter().copied());
        compound.extend(island.elements().iter().copied());
        let cancel = AtomicBool::new(false);
        let expected = generate(&[compound], Default::default(), &cancel).unwrap();
        for inner in [counter.clone(), counter.reverse_subpaths()] {
            let paths = [outer.clone(), inner, island.clone()];
            let result = generate(&paths, Default::default(), &cancel).unwrap();
            assert_eq!(result.levels[0].paths, paths);
            assert_eq!(result.levels[1..], expected.levels[1..]);
            let level = &result.levels[1].paths;
            let inside = |x| {
                level
                    .iter()
                    .any(|p| p.winding(kurbo::Point::new(x, 20.)) != 0)
            };
            assert!(inside(3.) && !inside(10.) && inside(20.));
        }
    }
}
