//! Serializable effect definitions kept separate from Kurbo's runtime types.

use crate::effects::operators::{hinge::Hinge, PathOperator};
use crate::effects::{
    BendFit, CircularBend, CubicBoundary, Effect, EffectChain, EffectError, EffectStage, Frame,
    FramePolicy, GuideBend,
};
use kurbo::{Affine, Point};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MAX_EFFECT_STAGES: usize = 64;
const MAX_ID_BYTES: usize = 128;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StoredBendFit {
    PreserveLength,
    StretchToGuide,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum StoredEffect {
    Affine {
        coefficients: [f64; 6],
    },
    Perspective {
        corners: [[f64; 2]; 4],
    },
    Envelope {
        corners: [[f64; 2]; 4],
    },
    CurvedEnvelope {
        boundaries: [[[f64; 2]; 4]; 4],
    },
    CircularBend {
        center: [f64; 2],
        radius_mm: f64,
        start_radians: f64,
        sweep_radians: f64,
        baseline_mm: f64,
        offset_mm: f64,
        reverse: bool,
        fit: StoredBendFit,
    },
    GuideBend {
        guide: Vec<[[f64; 2]; 4]>,
        baseline_mm: f64,
        offset_mm: f64,
        reverse: bool,
        fit: StoredBendFit,
    },
    Simplify {
        tolerance_mm: f64,
        corner_degrees: f64,
    },
    Lattice {
        points: [[[f64; 2]; 4]; 4],
    },
    Roughen {
        amplitude_mm: f64,
        segment_mm: f64,
        seed: u32,
        smooth: bool,
    },
    Knot {
        gap_mm: f64,
        swap: bool,
    },
    Mirror {
        origin: [f64; 2],
        angle_degrees: f64,
        keep_original: bool,
    },
    Rotate {
        center: [f64; 2],
        copies: u32,
        step_degrees: f64,
        full_circle: bool,
        mirror_alternate: bool,
    },
    Hinge {
        cut_mm: f64,
        bridge_mm: f64,
        spacing_mm: f64,
        angle_degrees: f64,
        keep_outline: bool,
    },
}

impl StoredEffect {
    pub fn title(&self) -> &'static str {
        match self {
            Self::Affine { .. } => "Affine / shear",
            Self::Perspective { .. } => "Perspective",
            Self::Envelope { .. } => "Four-corner envelope",
            Self::CurvedEnvelope { .. } => "Curved envelope",
            Self::CircularBend { .. } => "Circular bend",
            Self::GuideBend { .. } => "Bend along open guide",
            Self::Simplify { .. } => "Simplify",
            Self::Lattice { .. } => "Grid deformation",
            Self::Roughen { .. } => "Roughen",
            Self::Knot { .. } => "Woven knot",
            Self::Mirror { .. } => "Mirror",
            Self::Rotate { .. } => "Rotated copies",
            Self::Hinge { .. } => "Living hinge",
        }
    }

    pub fn identity_affine() -> Self {
        Self::Affine {
            coefficients: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        }
    }

    pub fn identity_envelope(frame: [f64; 4]) -> Result<Self, String> {
        let frame = stored_frame(frame)?;
        Ok(Self::Envelope {
            corners: frame_corners(frame),
        })
    }

    pub fn identity_perspective(frame: [f64; 4]) -> Result<Self, String> {
        let frame = stored_frame(frame)?;
        Ok(Self::Perspective {
            corners: frame_corners(frame),
        })
    }

    pub fn identity_curved(frame: [f64; 4]) -> Result<Self, String> {
        let frame = stored_frame(frame)?;
        let corners = frame_corners(frame);
        Ok(Self::CurvedEnvelope {
            boundaries: [
                straight(corners[0], corners[1]),
                straight(corners[1], corners[2]),
                straight(corners[3], corners[2]),
                straight(corners[0], corners[3]),
            ],
        })
    }

    pub fn default_bend(frame: [f64; 4]) -> Result<Self, String> {
        let frame = stored_frame(frame)?;
        Ok(Self::CircularBend {
            center: [frame.x, frame.y + frame.height],
            radius_mm: frame.width.max(frame.height) * 2.0,
            start_radians: 0.0,
            sweep_radians: std::f64::consts::FRAC_PI_2,
            baseline_mm: 0.0,
            offset_mm: 0.0,
            reverse: false,
            fit: StoredBendFit::StretchToGuide,
        })
    }

    pub fn default_guide_bend(frame: [f64; 4]) -> Result<Self, String> {
        let frame = stored_frame(frame)?;
        let y = frame.y;
        Ok(Self::GuideBend {
            guide: vec![[
                [frame.x, y],
                [frame.x + frame.width / 3.0, y],
                [frame.x + frame.width * 2.0 / 3.0, y],
                [frame.x + frame.width, y],
            ]],
            // Measured from the frame origin: zero keeps the artwork in place.
            baseline_mm: 0.0,
            offset_mm: 0.0,
            reverse: false,
            fit: StoredBendFit::StretchToGuide,
        })
    }

    /// Kinds that older project schemas cannot describe.
    pub fn requires_schema_37(&self) -> bool {
        self.is_operator() || matches!(self, Self::Lattice { .. })
    }

    /// Operators rewrite the path and ignore the source frame.
    pub fn is_operator(&self) -> bool {
        matches!(
            self,
            Self::Simplify { .. }
                | Self::Roughen { .. }
                | Self::Knot { .. }
                | Self::Mirror { .. }
                | Self::Rotate { .. }
                | Self::Hinge { .. }
        )
    }

    pub fn identity_lattice(frame: [f64; 4]) -> Result<Self, String> {
        let points = crate::effects::identity_lattice(stored_frame(frame)?);
        Ok(Self::Lattice {
            points: points.map(|column| column.map(|p| [p.x, p.y])),
        })
    }

    /// Sized from the artwork so the first preview is visible and moderate.
    pub fn default_roughen(frame: [f64; 4]) -> Self {
        let size = frame[2].min(frame[3]).max(1.0);
        Self::Roughen {
            amplitude_mm: (size / 50.0).clamp(0.1, 5.0),
            segment_mm: (size / 10.0).clamp(0.5, 25.0),
            seed: 1,
            smooth: false,
        }
    }

    /// A vertical axis just beside the artwork.
    pub fn default_mirror(frame: [f64; 4]) -> Self {
        let [x, y, width, height] = frame;
        Self::Mirror {
            origin: [x + width * 1.05, y + height * 0.5],
            angle_degrees: 90.0,
            keep_original: true,
        }
    }

    /// A centre below the artwork, so that the copies form a ring.
    pub fn default_rotate(frame: [f64; 4]) -> Self {
        let [x, y, width, height] = frame;
        Self::Rotate {
            center: [x + width * 0.5, y + height + width.max(height) * 0.5],
            copies: 6,
            step_degrees: 60.0,
            full_circle: true,
            mirror_alternate: false,
        }
    }

    /// Starting values for thin sheet; they must be tried on the real material.
    pub fn default_hinge() -> Self {
        Self::Hinge {
            cut_mm: 18.0,
            bridge_mm: 3.0,
            spacing_mm: 1.5,
            angle_degrees: 0.0,
            keep_outline: true,
        }
    }

    pub fn default_knot() -> Self {
        Self::Knot {
            gap_mm: 1.0,
            swap: false,
        }
    }

    pub fn default_simplify() -> Self {
        Self::Simplify {
            tolerance_mm: 0.05,
            corner_degrees: 30.0,
        }
    }

    fn to_runtime(&self, stage: usize) -> Result<Effect, String> {
        let finite = |values: &[f64]| values.iter().all(|value| value.is_finite());
        match self {
            Self::Affine { coefficients } if finite(coefficients) => {
                Ok(Effect::Affine(Affine::new(*coefficients)))
            }
            Self::Perspective { corners } => Ok(Effect::Perspective {
                corners: points(*corners, stage)?,
            }),
            Self::Envelope { corners } => Ok(Effect::Envelope {
                corners: points(*corners, stage)?,
            }),
            Self::CurvedEnvelope { boundaries } => {
                let mut result = [CubicBoundary {
                    controls: [Point::ORIGIN; 4],
                }; 4];
                for (index, boundary) in boundaries.iter().enumerate() {
                    result[index] = CubicBoundary {
                        controls: points(*boundary, stage)?,
                    };
                }
                Ok(Effect::CurvedEnvelope { boundaries: result })
            }
            Self::CircularBend {
                center,
                radius_mm,
                start_radians,
                sweep_radians,
                baseline_mm,
                offset_mm,
                reverse,
                fit,
            } if finite(&[
                center[0],
                center[1],
                *radius_mm,
                *start_radians,
                *sweep_radians,
                *baseline_mm,
                *offset_mm,
            ]) && *radius_mm > 0.0
                && sweep_radians.abs() > 0.0
                && sweep_radians.abs() < std::f64::consts::TAU =>
            {
                Ok(Effect::CircularBend(CircularBend {
                    center: Point::new(center[0], center[1]),
                    radius_mm: *radius_mm,
                    start_radians: *start_radians,
                    sweep_radians: *sweep_radians,
                    baseline_mm: *baseline_mm,
                    offset_mm: *offset_mm,
                    reverse: *reverse,
                    fit: match fit {
                        StoredBendFit::PreserveLength => BendFit::PreserveLength,
                        StoredBendFit::StretchToGuide => BendFit::StretchToGuide,
                    },
                }))
            }
            Self::GuideBend {
                guide,
                baseline_mm,
                offset_mm,
                reverse,
                fit,
            } if !guide.is_empty() && guide.len() <= 256 && finite(&[*baseline_mm, *offset_mm]) => {
                let mut runtime = Vec::with_capacity(guide.len());
                for boundary in guide {
                    runtime.push(CubicBoundary {
                        controls: points(*boundary, stage)?,
                    });
                }
                Ok(Effect::GuideBend(GuideBend {
                    guide: runtime,
                    baseline_mm: *baseline_mm,
                    offset_mm: *offset_mm,
                    reverse: *reverse,
                    fit: match fit {
                        StoredBendFit::PreserveLength => BendFit::PreserveLength,
                        StoredBendFit::StretchToGuide => BendFit::StretchToGuide,
                    },
                }))
            }
            Self::Simplify {
                tolerance_mm,
                corner_degrees,
            } if (0.001..=100.0).contains(tolerance_mm)
                && (0.0..=180.0).contains(corner_degrees) =>
            {
                Ok(Effect::Operator(PathOperator::Simplify {
                    tolerance_mm: *tolerance_mm,
                    corner_radians: corner_degrees.to_radians(),
                }))
            }
            Self::Lattice { points: columns } => {
                let mut runtime = [[Point::ORIGIN; 4]; 4];
                for (column, stored) in runtime.iter_mut().zip(columns) {
                    *column = points(*stored, stage)?;
                }
                Ok(Effect::Lattice { points: runtime })
            }
            Self::Roughen {
                amplitude_mm,
                segment_mm,
                seed,
                smooth,
            } if (0.001..=1000.0).contains(amplitude_mm)
                && (0.01..=10_000.0).contains(segment_mm) =>
            {
                Ok(Effect::Operator(PathOperator::Roughen {
                    amplitude_mm: *amplitude_mm,
                    segment_mm: *segment_mm,
                    seed: *seed,
                    smooth: *smooth,
                }))
            }
            Self::Knot { gap_mm, swap } if (0.01..=1000.0).contains(gap_mm) => {
                Ok(Effect::Operator(PathOperator::Knot {
                    gap_mm: *gap_mm,
                    swap: *swap,
                }))
            }
            Self::Mirror {
                origin,
                angle_degrees,
                keep_original,
            } if finite(&[origin[0], origin[1], *angle_degrees]) => {
                Ok(Effect::Operator(PathOperator::Mirror {
                    origin: Point::new(origin[0], origin[1]),
                    angle: angle_degrees.to_radians(),
                    keep_original: *keep_original,
                }))
            }
            Self::Rotate {
                center,
                copies,
                step_degrees,
                full_circle,
                mirror_alternate,
            } if finite(&[center[0], center[1], *step_degrees])
                && (2..=crate::effects::operators::symmetry::MAX_COPIES).contains(copies) =>
            {
                let step = if *full_circle {
                    360.0 / f64::from(*copies)
                } else {
                    *step_degrees
                };
                Ok(Effect::Operator(PathOperator::Rotate {
                    center: Point::new(center[0], center[1]),
                    copies: *copies,
                    step: step.to_radians(),
                    mirror_alternate: *mirror_alternate,
                }))
            }
            Self::Hinge {
                cut_mm,
                bridge_mm,
                spacing_mm,
                angle_degrees,
                keep_outline,
            } if (0.2..=10_000.0).contains(cut_mm)
                && (0.2..=1000.0).contains(bridge_mm)
                && (0.2..=1000.0).contains(spacing_mm)
                && angle_degrees.is_finite() =>
            {
                Ok(Effect::Operator(PathOperator::Hinge(Hinge {
                    cut_mm: *cut_mm,
                    bridge_mm: *bridge_mm,
                    spacing_mm: *spacing_mm,
                    angle: angle_degrees.to_radians(),
                    keep_outline: *keep_outline,
                })))
            }
            _ => Err(format!(
                "Effect {} has invalid or non-finite parameters",
                stage + 1
            )),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct StoredStage {
    pub id: String,
    pub enabled: bool,
    pub frame: [f64; 4],
    pub fit_input: bool,
    pub effect: StoredEffect,
}

impl StoredStage {
    pub fn validate(&self, index: usize) -> Result<(), String> {
        if self.id.trim().is_empty() || self.id.len() > MAX_ID_BYTES {
            return Err(format!(
                "Effect {} needs a short stable identifier",
                index + 1
            ));
        }
        stored_frame(self.frame)?;
        self.effect.to_runtime(index)?;
        Ok(())
    }

    fn to_runtime(&self, index: usize) -> Result<EffectStage, String> {
        self.validate(index)?;
        Ok(EffectStage {
            id: self.id.clone(),
            enabled: self.enabled,
            source_frame: stored_frame(self.frame)?,
            frame_policy: if self.fit_input {
                FramePolicy::FitInput
            } else {
                FramePolicy::Strict
            },
            effect: self.effect.to_runtime(index)?,
        })
    }
}

pub fn to_chain(stages: &[StoredStage], tolerance_mm: f64) -> Result<EffectChain, String> {
    if stages.len() > MAX_EFFECT_STAGES {
        return Err(format!(
            "At most {MAX_EFFECT_STAGES} effects may be chained"
        ));
    }
    if !tolerance_mm.is_finite() || !(0.000_001..=10.0).contains(&tolerance_mm) {
        return Err("Effect tolerance must be finite and between 0.000001 and 10 mm".into());
    }
    let mut ids = HashSet::with_capacity(stages.len());
    let mut runtime = Vec::with_capacity(stages.len());
    for (index, stage) in stages.iter().enumerate() {
        if !ids.insert(stage.id.as_str()) {
            return Err(format!(
                "Effect {} repeats stable identifier {}",
                index + 1,
                stage.id
            ));
        }
        runtime.push(stage.to_runtime(index)?);
    }
    Ok(EffectChain {
        stages: runtime,
        tolerance_mm,
    })
}

pub fn describe_error(error: &EffectError) -> String {
    match error {
        EffectError::OutsideFrame { stage } => format!(
            "Effect {} does not cover the preceding result. Enable Fit input for this effect and review its controls.",
            stage + 1
        ),
        EffectError::FoldedMap { stage } => format!(
            "Effect {} folds or collapses its frame. Reduce the deformation.",
            stage + 1
        ),
        EffectError::UncertifiableMap { stage } => format!(
            "Effect {} is too close to a fold to certify at this precision.",
            stage + 1
        ),
        EffectError::UnsupportedGuide { stage } => {
            format!("Effect {} needs a smooth connected open bend guide without cusps.", stage + 1)
        }
        EffectError::ApproximationLimit { stage } => format!(
            "Effect {} cannot meet the requested tolerance at floating-point precision.",
            stage + 1
        ),
        EffectError::OutputCapacity { maximum } => format!(
            "The result exceeds the limit of {maximum} path elements per object. Edit the effect sequence to continue."
        ),
        EffectError::ErrorBudgetExceeded { estimated_mm, requested_mm } => format!(
            "The ordered effects need approximately {estimated_mm:.6} mm error but the limit is {requested_mm:.6} mm. Increase tolerance or reduce the deformation."
        ),
        other => format!("Effect calculation failed: {other:?}"),
    }
}

fn stored_frame(value: [f64; 4]) -> Result<Frame, String> {
    Frame::new(value[0], value[1], value[2], value[3])
        .map_err(|_| "Effect frame must have finite position and positive size".into())
}

fn points<const N: usize>(values: [[f64; 2]; N], stage: usize) -> Result<[Point; N], String> {
    if values.iter().flatten().all(|value| value.is_finite()) {
        Ok(values.map(|point| Point::new(point[0], point[1])))
    } else {
        Err(format!("Effect {} controls must be finite", stage + 1))
    }
}

fn frame_corners(frame: Frame) -> [[f64; 2]; 4] {
    [
        [frame.x, frame.y],
        [frame.x + frame.width, frame.y],
        [frame.x + frame.width, frame.y + frame.height],
        [frame.x, frame.y + frame.height],
    ]
}

fn straight(a: [f64; 2], b: [f64; 2]) -> [[f64; 2]; 4] {
    [
        a,
        [a[0] + (b[0] - a[0]) / 3.0, a[1] + (b[1] - a[1]) / 3.0],
        [
            a[0] + 2.0 * (b[0] - a[0]) / 3.0,
            a[1] + 2.0 * (b[1] - a[1]) / 3.0,
        ],
        b,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(id: &str) -> StoredStage {
        StoredStage {
            id: id.into(),
            enabled: true,
            frame: [0.0, 0.0, 100.0, 50.0],
            fit_input: true,
            effect: StoredEffect::identity_envelope([0.0, 0.0, 100.0, 50.0]).unwrap(),
        }
    }

    #[test]
    fn json_roundtrip_preserves_complete_ordered_settings() {
        let value = vec![
            stage("horizontal"),
            StoredStage {
                id: "bend".into(),
                effect: StoredEffect::default_bend([0.0, 0.0, 100.0, 50.0]).unwrap(),
                ..stage("template")
            },
            StoredStage {
                id: "guide".into(),
                effect: StoredEffect::default_guide_bend([0.0, 0.0, 100.0, 50.0]).unwrap(),
                ..stage("template-2")
            },
        ];
        let json = serde_json::to_string(&value).unwrap();
        let decoded: Vec<StoredStage> = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, value);
        assert_eq!(to_chain(&decoded, 0.01).unwrap().stages.len(), 3);
    }

    #[test]
    fn new_effects_without_a_deformation_leave_artwork_in_place_707() {
        use kurbo::Shape;
        // Away from the origin, so a frame offset cannot cancel out.
        let frame = [10.0, 42.0, 18.0, 14.0];
        let source = kurbo::Rect::new(10.0, 42.0, 28.0, 56.0).to_path(0.001);
        for effect in [
            StoredEffect::identity_affine(),
            StoredEffect::identity_perspective(frame).unwrap(),
            StoredEffect::identity_envelope(frame).unwrap(),
            StoredEffect::identity_curved(frame).unwrap(),
            StoredEffect::default_guide_bend(frame).unwrap(),
        ] {
            let stages = [StoredStage {
                frame,
                effect: effect.clone(),
                ..stage("new")
            }];
            let result = crate::effects::evaluate(
                std::slice::from_ref(&source),
                &to_chain(&stages, 0.01).unwrap(),
                &std::sync::atomic::AtomicBool::new(false),
            )
            .unwrap();
            let bounds = result.paths[0].bounding_box();
            for (actual, expected) in [
                (bounds.x0, 10.0),
                (bounds.y0, 42.0),
                (bounds.x1, 28.0),
                (bounds.y1, 56.0),
            ] {
                assert!((actual - expected).abs() <= 0.02, "{effect:?}: {bounds:?}");
            }
        }
    }

    #[test]
    fn malformed_values_and_duplicate_ids_fail_before_evaluation() {
        let mut invalid = stage("a");
        invalid.frame[2] = f64::NAN;
        assert!(to_chain(&[invalid], 0.01).is_err());
        assert!(to_chain(&[stage("same"), stage("same")], 0.01).is_err());
        assert!(to_chain(&[stage("ok")], 0.0).is_err());
    }

    #[test]
    fn every_gallery_effect_roundtrips_and_publishes_713() {
        use crate::document::{ContentSource, Document, Geometry};
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let frame = [10.0, 20.0, 30.0, 40.0];
        let effects = [
            StoredEffect::default_simplify(),
            StoredEffect::identity_lattice(frame).unwrap(),
            StoredEffect::default_roughen(frame),
            StoredEffect::default_knot(),
            StoredEffect::default_mirror(frame),
            StoredEffect::default_rotate(frame),
            StoredEffect::default_hinge(),
        ];
        for effect in effects {
            assert!(effect.requires_schema_37());
            let mut document = Document::default();
            let id = document.add("Source", Geometry::Rectangle, [10., 20.], [30., 40.]);
            let snapshot = crate::commands::effects::snapshot(&document, id, &cancel).unwrap();
            let stages = vec![StoredStage {
                frame: snapshot.source_frame_mm,
                effect: effect.clone(),
                ..stage("new")
            }];
            let spec = crate::commands::effects::UpdateSpec {
                enabled: true,
                tolerance_mm: 0.01,
                stages: stages.clone(),
            };
            let published =
                crate::commands::effects::update(&document, id, &snapshot.version, &spec, &cancel)
                    .unwrap_or_else(|error| panic!("{effect:?}: {error}"))
                    .document;
            let json = serde_json::to_string(&published).unwrap();
            let reopened: Document = serde_json::from_str(&json).unwrap();
            reopened.validate().unwrap();
            let Some(ContentSource::Effects(source)) = &reopened.objects[0].content_source else {
                panic!("effects must stay editable");
            };
            assert_eq!(source.stages, stages);
            let mut older = reopened.clone();
            older.version = 36;
            assert!(older.validate().unwrap_err().contains("schema 37"));
        }
    }
}
