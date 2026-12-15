//! Edge profiles and the frames that place them on the blank.
//!
//! A profile describes what grows out of one straight edge of a panel, in the
//! edge's own coordinates: `u` runs along the edge from 0 to its width, `v`
//! points away from the panel. It starts at (0, 0) and ends at (width, 0).

use crate::types::{Bounds, Point};

use super::{CartonPanel, CartonPath, FoldLine, PanelKind, PathSegment};

const SAME_POINT_MM: f64 = 1e-9;

#[derive(Clone, Copy, Debug)]
struct Step {
    to: [f64; 2],
    /// Centre of the arc that reaches `to`; a straight line when absent.
    center: Option<[f64; 2]>,
}

#[derive(Clone, Debug, Default)]
pub(super) struct Profile {
    width: f64,
    steps: Vec<Step>,
    folds: Vec<[[f64; 2]; 2]>,
    panels: Vec<(PanelKind, [[f64; 2]; 2])>,
}

impl Profile {
    /// A bare edge: nothing grows out of it.
    pub(super) fn straight(width: f64) -> Self {
        Self {
            width,
            ..Self::default()
        }
    }

    pub(super) fn line_to(&mut self, u: f64, v: f64) {
        self.steps.push(Step {
            to: [u, v],
            center: None,
        });
    }

    pub(super) fn arc_to(&mut self, u: f64, v: f64, center: [f64; 2]) {
        self.steps.push(Step {
            to: [u, v],
            center: Some(center),
        });
    }

    pub(super) fn fold(&mut self, from: [f64; 2], to: [f64; 2]) {
        self.folds.push([from, to]);
    }

    pub(super) fn panel(&mut self, kind: PanelKind, min: [f64; 2], max: [f64; 2]) {
        self.panels.push((kind, [min, max]));
    }

    /// The same profile seen from the other end of the edge.
    pub(super) fn mirrored(mut self) -> Self {
        let width = self.width;
        let flip = |point: [f64; 2]| [width - point[0], point[1]];
        // Reversing the walk makes each step's arc belong to the previous point.
        let mut points = vec![[0.0, 0.0]];
        points.extend(self.steps.iter().map(|step| step.to));
        if points.last() != Some(&[width, 0.0]) {
            points.push([width, 0.0]);
        }
        let mut centers: Vec<Option<[f64; 2]>> = self.steps.iter().map(|s| s.center).collect();
        centers.resize(points.len() - 1, None);
        let mut steps = Vec::with_capacity(points.len() - 1);
        for index in (0..points.len() - 1).rev() {
            steps.push(Step {
                to: flip(points[index]),
                center: centers[index].map(flip),
            });
        }
        self.steps = steps;
        for fold in &mut self.folds {
            *fold = [flip(fold[1]), flip(fold[0])];
        }
        for (_, rect) in &mut self.panels {
            let (a, b) = (flip(rect[0]), flip(rect[1]));
            *rect = [[a[0].min(b[0]), rect[0][1]], [a[0].max(b[0]), rect[1][1]]];
        }
        self
    }
}

/// Where an edge lies on the blank and which way its profile grows.
#[derive(Clone, Copy, Debug)]
pub(super) struct Frame {
    origin: [f64; 2],
    along: [f64; 2],
    outward: [f64; 2],
}

impl Frame {
    /// An edge starting at `origin`, running along the unit vector `along`,
    /// with the profile growing along the unit vector `outward`.
    pub(super) fn new(origin: [f64; 2], along: [f64; 2], outward: [f64; 2]) -> Self {
        Self {
            origin,
            along,
            outward,
        }
    }

    fn place(&self, [u, v]: [f64; 2]) -> Point {
        Point {
            x: self.origin[0] + u * self.along[0] + v * self.outward[0],
            y: self.origin[1] + u * self.along[1] + v * self.outward[1],
        }
    }
}

/// Collects the outline of one blank while its edges are walked in order.
#[derive(Debug, Default)]
pub(super) struct BlankBuilder {
    start: Option<Point>,
    segments: Vec<PathSegment>,
    folds: Vec<FoldLine>,
    panels: Vec<CartonPanel>,
}

fn same(a: Point, b: Point) -> bool {
    (a.x - b.x).abs() <= SAME_POINT_MM && (a.y - b.y).abs() <= SAME_POINT_MM
}

impl BlankBuilder {
    fn current(&self) -> Option<Point> {
        self.segments.last().map(PathSegment::to).or(self.start)
    }

    fn push(&mut self, to: Point, center: Option<Point>) {
        match self.current() {
            None => self.start = Some(to),
            Some(current) if same(current, to) => {}
            Some(_) => self.segments.push(match center {
                Some(center) => PathSegment::Arc { to, center },
                None => PathSegment::Line { to },
            }),
        }
    }

    /// Walk a profile along its edge, from u = 0 to u = width.
    pub(super) fn edge(&mut self, frame: Frame, profile: &Profile) {
        self.push(frame.place([0.0, 0.0]), None);
        for step in &profile.steps {
            self.push(frame.place(step.to), step.center.map(|c| frame.place(c)));
        }
        self.push(frame.place([profile.width, 0.0]), None);
        for fold in &profile.folds {
            self.fold(frame.place(fold[0]), frame.place(fold[1]));
        }
        for (kind, rect) in &profile.panels {
            let (a, b) = (frame.place(rect[0]), frame.place(rect[1]));
            self.panel(*kind, a, b);
        }
    }

    pub(super) fn fold(&mut self, start: Point, end: Point) {
        if !same(start, end) {
            self.folds.push(FoldLine { start, end });
        }
    }

    pub(super) fn panel(&mut self, kind: PanelKind, a: Point, b: Point) {
        self.panels.push(CartonPanel {
            kind,
            bounds: Bounds {
                min_x: a.x.min(b.x),
                min_y: a.y.min(b.y),
                max_x: a.x.max(b.x),
                max_y: a.y.max(b.y),
            },
        });
    }

    /// Close the outline and move the blank so that its bounds start at the origin.
    pub(super) fn finish(mut self, id: &str) -> Option<super::CartonPiece> {
        let start = self.start?;
        if self
            .segments
            .last()
            .is_some_and(|last| same(last.to(), start))
        {
            // The walk returned to its first point: the closing edge is implicit.
            let last = self.segments.pop()?;
            if let PathSegment::Arc { .. } = last {
                self.segments.push(last);
            }
        }
        let outline = CartonPath {
            start,
            segments: self.segments,
            closed: true,
        };
        let flat = super::check::flatten(&outline, 0.01);
        let mut bounds = Bounds {
            min_x: f64::INFINITY,
            min_y: f64::INFINITY,
            max_x: f64::NEG_INFINITY,
            max_y: f64::NEG_INFINITY,
        };
        for point in &flat {
            bounds.min_x = bounds.min_x.min(point.x);
            bounds.min_y = bounds.min_y.min(point.y);
            bounds.max_x = bounds.max_x.max(point.x);
            bounds.max_y = bounds.max_y.max(point.y);
        }
        if !(bounds.min_x.is_finite() && bounds.max_x.is_finite()) {
            return None;
        }
        let (dx, dy) = (-bounds.min_x, -bounds.min_y);
        let shift = |point: Point| Point {
            x: point.x + dx,
            y: point.y + dy,
        };
        let outline = CartonPath {
            start: shift(outline.start),
            segments: outline
                .segments
                .iter()
                .map(|segment| match *segment {
                    PathSegment::Line { to } => PathSegment::Line { to: shift(to) },
                    PathSegment::Arc { to, center } => PathSegment::Arc {
                        to: shift(to),
                        center: shift(center),
                    },
                })
                .collect(),
            closed: true,
        };
        Some(super::CartonPiece {
            id: id.into(),
            outline,
            cuts: Vec::new(),
            curved_folds: Vec::new(),
            folds: self
                .folds
                .iter()
                .map(|fold| FoldLine {
                    start: shift(fold.start),
                    end: shift(fold.end),
                })
                .collect(),
            panels: self
                .panels
                .into_iter()
                .map(|panel| CartonPanel {
                    kind: panel.kind,
                    bounds: Bounds {
                        min_x: panel.bounds.min_x + dx,
                        min_y: panel.bounds.min_y + dy,
                        max_x: panel.bounds.max_x + dx,
                        max_y: panel.bounds.max_y + dy,
                    },
                })
                .collect(),
            bounds: Bounds {
                min_x: 0.0,
                min_y: 0.0,
                max_x: bounds.max_x - bounds.min_x,
                max_y: bounds.max_y - bounds.min_y,
            },
        })
    }
}
