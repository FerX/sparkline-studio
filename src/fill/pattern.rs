//! Square, page-aligned vector tiles. Only the clipped strokes reach Fill packing.
use super::*;
mod svg;
pub use svg::SvgTile;

pub type Stroke = Vec<[f64; 2]>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Motif {
    #[default]
    Diamonds,
    Chevron,
    Bricks,
    Hexagons,
    Waves,
    Scales,
    Stars,
    Crosses,
    Weave,
    Leaves,
    Triangles,
    Steps,
}

impl Motif {
    pub const ALL: [Self; 12] = [
        Self::Diamonds,
        Self::Chevron,
        Self::Bricks,
        Self::Hexagons,
        Self::Waves,
        Self::Scales,
        Self::Stars,
        Self::Crosses,
        Self::Weave,
        Self::Leaves,
        Self::Triangles,
        Self::Steps,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Diamonds => "motif.diamonds",
            Self::Chevron => "motif.chevron",
            Self::Bricks => "motif.bricks",
            Self::Hexagons => "motif.hexagons",
            Self::Waves => "motif.waves",
            Self::Scales => "motif.scales",
            Self::Stars => "motif.stars",
            Self::Crosses => "motif.crosses",
            Self::Weave => "motif.weave",
            Self::Leaves => "motif.leaves",
            Self::Triangles => "motif.triangles",
            Self::Steps => "motif.steps",
        }
    }

    /// The swatches and the planner share the same normalized source.
    pub fn strokes(self) -> Vec<Stroke> {
        let path = |points: &[(i32, i32)]| {
            points
                .iter()
                .map(|&(x, y)| [x as f64 / 20., y as f64 / 20.])
                .collect::<Stroke>()
        };
        match self {
            Self::Diamonds => vec![path(&[(0, 10), (10, 0), (20, 10), (10, 20), (0, 10)])],
            Self::Chevron => vec![
                path(&[(0, 11), (10, 2), (20, 11)]),
                path(&[(0, 18), (10, 9), (20, 18)]),
            ],
            Self::Bricks => vec![
                path(&[(0, 0), (20, 0)]),
                path(&[(0, 10), (20, 10)]),
                path(&[(5, 0), (5, 10)]),
                path(&[(15, 10), (15, 20)]),
            ],
            Self::Hexagons => vec![
                path(&[(5, 0), (15, 0), (20, 10), (15, 20)]),
                path(&[(5, 20), (0, 10), (5, 0)]),
            ],
            Self::Waves => [0.29, 0.71]
                .map(|y| {
                    (0..=24)
                        .map(|i| {
                            let x = i as f64 / 24.;
                            [x, y + 0.18 * (std::f64::consts::TAU * x).sin()]
                        })
                        .collect()
                })
                .to_vec(),
            Self::Scales => [0.53, 0.99]
                .map(|y| {
                    (0..=16)
                        .map(|i| {
                            let a = std::f64::consts::PI * i as f64 / 16.;
                            [0.5 - 0.5 * a.cos(), y - 0.46 * a.sin()]
                        })
                        .collect()
                })
                .to_vec(),
            Self::Stars => vec![path(&[
                (10, 1),
                (12, 7),
                (19, 7),
                (14, 12),
                (16, 19),
                (10, 15),
                (4, 19),
                (6, 12),
                (1, 7),
                (8, 7),
                (10, 1),
            ])],
            Self::Crosses => vec![path(&[(10, 2), (10, 18)]), path(&[(2, 10), (18, 10)])],
            Self::Weave => (0..3)
                .flat_map(|i| {
                    let a = 2 + i * 3;
                    [
                        path(&[(a, 0), (a, 9)]),
                        path(&[(a + 10, 10), (a + 10, 19)]),
                        path(&[(10, a), (19, a)]),
                        path(&[(0, a + 10), (9, a + 10)]),
                    ]
                })
                .collect(),
            Self::Leaves => vec![
                path(&[
                    (2, 18),
                    (2, 12),
                    (4, 7),
                    (8, 4),
                    (12, 3),
                    (18, 2),
                    (17, 9),
                    (15, 13),
                    (11, 16),
                    (7, 18),
                    (2, 18),
                ]),
                path(&[(2, 18), (13, 7)]),
            ],
            Self::Triangles => vec![path(&[(0, 19), (10, 1), (20, 19), (0, 19)])],
            Self::Steps => vec![
                path(&[(0, 6), (5, 6), (5, 2), (15, 2), (15, 6), (20, 6)]),
                path(&[(0, 14), (5, 14), (5, 18), (15, 18), (15, 14), (20, 14)]),
            ],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub svg: Option<SvgTile>,
    pub motif: Motif,
    pub size_mm: f64,
}

impl Default for Tile {
    fn default() -> Self {
        Self {
            motif: Motif::default(),
            svg: None,
            size_mm: 10.,
        }
    }
}
impl Tile {
    pub(super) fn is_default(&self) -> bool {
        self == &Self::default()
    }
    pub(super) fn validate(&self) -> Result<(), (FillField, &'static str)> {
        if !(0.1..=10_000.).contains(&self.size_mm) {
            return Err((
                FillField::TileSize,
                "Tile size must be between 0.1 and 10,000 mm",
            ));
        }
        Ok(())
    }
    fn strokes(&self, cancel: &AtomicBool) -> Result<Vec<Stroke>, FillError> {
        match &self.svg {
            None => Ok(self.motif.strokes()),
            Some(svg) => svg.strokes(self.size_mm, cancel),
        }
    }
}

const MAX_STROKES: usize = 250_000;
const MAX_CHECKS: usize = 40_000_000;
fn limit() -> FillError {
    FillError::WorkLimit(
        "Pattern is too dense. Increase the tile size or simplify the artwork.".into(),
    )
}

/// Project onto the stroke's own axis. A half-open crossing rule handles
/// vertices once, just as on scan rows. Remove coincident boundary intervals.
fn clip(
    a: Point,
    b: Point,
    edges: &[Segment],
    out: &mut Vec<FillSpan>,
    cancel: &AtomicBool,
) -> Result<(), FillError> {
    let delta = b - a;
    let length = delta.hypot();
    if length <= 0. || !length.is_finite() {
        return Err(FillError::InvalidGeometry("Invalid pattern stroke".into()));
    }
    let unit = delta / length;
    let project = |p: Point| {
        let v = p - a;
        let h = unit.cross(v);
        (v.dot(unit), if h.abs() < 1e-10 { 0. } else { h })
    };
    let mut crossings = Vec::new();
    let mut boundary = Vec::new();
    for (i, e) in edges.iter().enumerate() {
        if i % 4096 == 0 {
            checkpoint(cancel)?;
        }
        let ((x, y), (u, v)) = (project(e.a), project(e.b));
        if y == 0. && v == 0. {
            boundary.push((x.min(u), x.max(u)));
        } else if (y > 0.) != (v > 0.) {
            crossings.push(Event {
                u: x + (u - x) * (-y / (v - y)),
                winding: if v > y { 1 } else { -1 },
            });
        }
    }
    crossings.sort_unstable_by(|a, b| a.u.total_cmp(&b.u));
    boundary.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
    let emit = |x: f64, y: f64, out: &mut Vec<FillSpan>| {
        if y - x > OUTPUT_GRID_MM * std::f64::consts::SQRT_2 {
            out.push(FillSpan {
                start: a + unit * x,
                end: a + unit * y,
            });
        }
    };
    let mut i = 0;
    for (x, y) in crossing_ranges(&crossings, FillRule::EvenOdd, 0, OUTPUT_GRID_MM)? {
        let mut start = x.max(0.);
        let end = y.min(length);
        if end <= start {
            continue;
        }
        while let Some(&(lo, hi)) = boundary.get(i) {
            if lo >= end {
                break;
            }
            emit(start, lo, out);
            start = start.max(hi);
            if hi >= end {
                break;
            }
            i += 1;
        }
        emit(start, end, out);
    }
    Ok(())
}

pub(super) fn generate(
    paths: &[BezPath],
    settings: &FillSettings,
    tolerance: f64,
    cancel: &AtomicBool,
) -> Result<FillProposal, FillError> {
    let contours = flatten_closed_contours(paths, tolerance, cancel)?;
    let edges = build_segments(&contours, tolerance)?;
    validate_topology(&edges, tolerance, SamePathContacts::Refused, cancel)?;
    let groups = segment_groups(
        &contours,
        &edges,
        FillOrder::Individual,
        ContourSets::new(contours.len()),
        cancel,
    )?;
    let angle = settings.angle_degrees.rem_euclid(360.);
    let (sin, cos) = angle.to_radians().sin_cos();
    let tile = settings.pattern.strokes(cancel)?;
    let side = settings.pattern.size_mm;
    let edge_count: usize = tile.iter().map(|line| line.len() - 1).sum();
    let (mut remaining, mut checks, mut output) = (MAX_STROKES, MAX_CHECKS, MAX_STROKES);
    let mut regions = Vec::new();
    for (source_path, edges) in groups {
        checkpoint(cancel)?;
        let mut low = [f64::INFINITY; 2];
        let mut high = [f64::NEG_INFINITY; 2];
        for e in &edges {
            let p = rotate(e.a, cos, sin);
            for (i, u) in [p.x, p.y].into_iter().enumerate() {
                low[i] = low[i].min(u / side);
                high[i] = high[i].max(u / side);
            }
        }
        let [x0, y0] = low.map(|v| v.floor() as i64);
        let [x1, y1] = high.map(|v| v.ceil() as i64);
        let count = (x1.abs_diff(x0) as usize)
            .checked_mul(y1.abs_diff(y0) as usize)
            .and_then(|n| n.checked_mul(edge_count))
            .ok_or_else(limit)?;
        remaining = remaining.checked_sub(count).ok_or_else(limit)?;
        checks = checks
            .checked_sub(count.checked_mul(edges.len()).ok_or_else(limit)?)
            .ok_or_else(limit)?;
        let mut rows = Vec::new();
        for y in y0..y1 {
            for x in x0..x1 {
                checkpoint(cancel)?;
                let place = |[u, v]: [f64; 2]| {
                    world((x as f64 + u) * side, (y as f64 + v) * side, cos, sin)
                };
                for line in &tile {
                    let mut spans = Vec::new();
                    for segment in line.windows(2) {
                        let before = spans.len();
                        clip(
                            place(segment[0]),
                            place(segment[1]),
                            &edges,
                            &mut spans,
                            cancel,
                        )?;
                        output = output.checked_sub(spans.len() - before).ok_or_else(limit)?;
                    }
                    if let (Some(first), Some(last)) = (spans.first(), spans.last()) {
                        rows.push(FillRow {
                            lead_in: first.start,
                            lead_out: last.end,
                            spans,
                        });
                    }
                }
            }
        }
        if rows.is_empty() {
            return Err(FillError::InvalidGeometry(
                "Pattern misses a region. Reduce the tile size or choose another pattern.".into(),
            ));
        }
        regions.push(FillRegion {
            source_path,
            sweeps: vec![FillSweep {
                angle_degrees: angle,
                rows,
            }],
        });
    }
    if regions.is_empty() {
        return Err(FillError::Empty);
    }
    Ok(FillProposal {
        regions,
        maximum_error_mm: tolerance,
    })
}
