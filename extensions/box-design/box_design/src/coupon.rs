//! Independent, bounded joint-fit coupon generation.

use crate::{
    cancel::CancellationToken,
    error::BoxError,
    types::{
        AssemblyTransform, Bounds, BoxProposal, Contour, Diagnostic, Panel, PanelRole, Point,
        SeamMethod, SemanticMark, Statistics, Tolerances, ALGORITHM_REVISION, SCHEMA_V1,
    },
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct JointCouponDefinition {
    pub method: SeamMethod,
    pub thickness: f64,
    pub pitch: f64,
    pub depth: f64,
    pub clearance_from: f64,
    pub clearance_to: f64,
    pub clearance_step: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct CouponRequest {
    pub operation_id: String,
    pub document_id: String,
    pub document_revision: u64,
    pub generation: u64,
    pub definition: JointCouponDefinition,
}

pub fn generate(
    request: &CouponRequest,
    cancel: &CancellationToken,
) -> Result<BoxProposal, BoxError> {
    let definition = &request.definition;
    validate(definition)?;
    let count = (((definition.clearance_to - definition.clearance_from) / definition.clearance_step
        + 1e-9)
        .floor() as usize)
        + 1;
    if count > 101 {
        return Err(BoxError::ResourceLimit {
            message: "joint sample series exceeds 101 clearance values".into(),
        });
    }
    let mut panels = Vec::with_capacity(count * 2);
    for index in 0..count {
        if cancel.is_cancelled() {
            return Err(BoxError::Cancelled);
        }
        let clearance = definition.clearance_from + index as f64 * definition.clearance_step;
        for side in ['L', 'R'] {
            panels.push(coupon_panel(definition, clearance, side, index)?);
        }
    }
    let fingerprint = serde_json::to_vec(definition)
        .map(|bytes| format!("{:x}", Sha256::digest(bytes)))
        .map_err(|error| BoxError::input("coupon", error.to_string()))?;
    let statistics = Statistics {
        panel_count: panels.len(),
        cut_contours: panels.len(),
        hole_count: 0,
        mark_count: panels.len(),
    };
    Ok(BoxProposal {
        schema: SCHEMA_V1,
        algorithm_revision: format!("{ALGORITHM_REVISION}-coupon-1"),
        operation_id: request.operation_id.clone(),
        document_id: request.document_id.clone(),
        document_revision: request.document_revision,
        generation: request.generation,
        definition_fingerprint: fingerprint,
        panels,
        joints: Vec::new(),
        assembly_graph: Vec::new(),
        warnings: vec![Diagnostic {
            code: "coupon_requires_material_test".into(),
            message: "Sample only; test the material before choosing a fit".into(),
            panel_id: None,
        }],
        tolerances: Tolerances {
            input: 1e-9,
            coincidence: 1e-8,
            display_flattening: 0.05,
            interference: 1e-6,
            legacy_oracle: 0.001,
        },
        statistics,
    })
}

fn validate(definition: &JointCouponDefinition) -> Result<(), BoxError> {
    let values = [
        definition.thickness,
        definition.pitch,
        definition.depth,
        definition.clearance_from,
        definition.clearance_to,
        definition.clearance_step,
    ];
    if values.iter().any(|value| !value.is_finite()) || definition.thickness <= 0.0 {
        return Err(BoxError::input("coupon", "enter finite coupon dimensions"));
    }
    if definition.method == SeamMethod::Backing {
        return Err(BoxError::input(
            "coupon.method",
            "choose dovetail or finger joint for a fit sample",
        ));
    }
    if !(3.0 * definition.thickness..=12.0 * definition.thickness).contains(&definition.pitch)
        || !(0.25 * definition.thickness..=definition.thickness).contains(&definition.depth)
    {
        return Err(BoxError::input(
            "coupon.joint",
            "coupon pitch or depth is outside the material-relative range",
        ));
    }
    let maximum = 0.5_f64.min(definition.thickness / 4.0);
    if definition.clearance_step < 0.005
        || definition.clearance_from < 0.0
        || definition.clearance_from > definition.clearance_to
        || definition.clearance_to > maximum
    {
        return Err(BoxError::input(
            "coupon.clearance",
            "enter a clearance from 0 to min(0.5 mm, thickness / 4)",
        ));
    }
    Ok(())
}

fn coupon_panel(
    definition: &JointCouponDefinition,
    clearance: f64,
    side: char,
    index: usize,
) -> Result<Panel, BoxError> {
    let width = (8.0 * definition.thickness).max(80.0) / 2.0;
    let height = (4.0 * definition.thickness + 2.0 * definition.pitch).max(40.0);
    let seam = coupon_seam(definition, clearance, side, width, height);
    let points = if side == 'L' {
        let mut points = vec![Point { x: 0.0, y: 0.0 }];
        points.extend(seam);
        points.push(Point { x: 0.0, y: height });
        points
    } else {
        let mut points = seam;
        points.extend([
            Point {
                x: width,
                y: height,
            },
            Point { x: width, y: 0.0 },
        ]);
        points
    };
    let label = format!("C{clearance:.3}-{side}");
    Ok(Panel {
        id: format!("joint-sample/{index:03}/{side}"),
        source_id: format!("joint-sample/{index:03}"),
        role: PanelRole::JointCoupon,
        outer: Contour::Polygon {
            points,
            closed: true,
        },
        holes: Vec::new(),
        marks: vec![SemanticMark::AssemblyReference {
            id: format!("joint-sample-label/{index:03}/{side}"),
            text: label,
            height: 3.0,
            origin: Point { x: 3.0, y: 3.0 },
        }],
        bounds: Bounds {
            min_x: 0.0,
            min_y: 0.0,
            max_x: if side == 'L' {
                width + definition.depth
            } else {
                width
            },
            max_y: height,
        },
        assembly: AssemblyTransform {
            translate: [0.0; 3],
            rotate_deg: [0.0; 3],
        },
        assembly_frame: None,
        mating_edges: Vec::new(),
        split: None,
    })
}

/// Builds a pair of complementary vertical profiles. The left sample carries
/// the male teeth; the right sample carries the matching recesses enlarged by
/// the requested clearance. The nominal material thickness and joint depth are
/// never changed to make a sample fit.
fn coupon_seam(
    definition: &JointCouponDefinition,
    clearance: f64,
    side: char,
    width: f64,
    height: f64,
) -> Vec<Point> {
    let half_pitch = definition.pitch / 2.0;
    let margin = definition.pitch.min(height / 4.0);
    let steps = (((height - 2.0 * margin) / half_pitch).floor() as usize).max(2);
    let mut points = Vec::with_capacity(steps * 3 + 4);
    let baseline = if side == 'L' { width } else { 0.0 };
    points.push(Point {
        x: baseline,
        y: 0.0,
    });
    points.push(Point {
        x: baseline,
        y: margin,
    });
    for step in 0..steps {
        let y0 = margin + step as f64 * half_pitch;
        let y1 = (y0 + half_pitch).min(height - margin);
        let active = step % 2 == 0;
        let offset = if active {
            definition.depth + if side == 'R' { clearance } else { 0.0 }
        } else {
            0.0
        };
        let x = baseline + offset;
        if definition.method == SeamMethod::Dovetail && active {
            let transition = ((y1 - y0) * 0.2).min(definition.pitch * 0.1);
            points.extend([
                Point { x: baseline, y: y0 },
                Point {
                    x,
                    y: (y0 + transition).min(y1),
                },
                Point {
                    x,
                    y: (y1 - transition).max(y0),
                },
                Point { x: baseline, y: y1 },
            ]);
        } else {
            points.extend([Point { x, y: y0 }, Point { x, y: y1 }]);
        }
    }
    points.push(Point {
        x: baseline,
        y: height,
    });
    points.dedup_by(|a, b| (a.x - b.x).abs() < 1e-12 && (a.y - b.y).abs() < 1e-12);
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_series_generates_two_labeled_pieces_per_clearance() {
        let proposal = generate(
            &CouponRequest {
                operation_id: "coupon".into(),
                document_id: "doc".into(),
                document_revision: 1,
                generation: 2,
                definition: JointCouponDefinition {
                    method: SeamMethod::Dovetail,
                    thickness: 3.0,
                    pitch: 12.0,
                    depth: 1.5,
                    clearance_from: 0.0,
                    clearance_to: 0.2,
                    clearance_step: 0.05,
                },
            },
            &CancellationToken::new(),
        )
        .unwrap();
        assert_eq!(proposal.panels.len(), 10);
        assert!(proposal.panels.iter().all(|panel| panel.marks.len() == 1));
        assert!(proposal
            .panels
            .iter()
            .all(|panel| panel.role == PanelRole::JointCoupon));
    }

    #[test]
    fn invalid_or_unbounded_clearance_series_is_rejected() {
        let mut definition = JointCouponDefinition {
            method: SeamMethod::Finger,
            thickness: 3.0,
            pitch: 12.0,
            depth: 1.5,
            clearance_from: 0.2,
            clearance_to: 0.1,
            clearance_step: 0.05,
        };
        assert!(validate(&definition).is_err());
        definition.clearance_from = 0.0;
        definition.clearance_to = 0.2;
        definition.clearance_step = 0.001;
        assert!(validate(&definition).is_err());
    }

    #[test]
    fn paired_profiles_keep_nominal_depth_and_apply_clearance_to_recess_only() {
        let definition = JointCouponDefinition {
            method: SeamMethod::Finger,
            thickness: 3.0,
            pitch: 12.0,
            depth: 1.5,
            clearance_from: 0.0,
            clearance_to: 0.2,
            clearance_step: 0.05,
        };
        let left = coupon_panel(&definition, 0.2, 'L', 0).unwrap();
        let right = coupon_panel(&definition, 0.2, 'R', 0).unwrap();
        let Contour::Polygon {
            points: left_points,
            ..
        } = left.outer
        else {
            panic!("coupon is polygonal")
        };
        let Contour::Polygon {
            points: right_points,
            ..
        } = right.outer
        else {
            panic!("coupon is polygonal")
        };
        let left_extension = left_points
            .iter()
            .map(|point| point.x)
            .fold(f64::NEG_INFINITY, f64::max)
            - 40.0;
        let right_recess = right_points
            .iter()
            .map(|point| point.x)
            .filter(|x| *x < 10.0)
            .fold(f64::NEG_INFINITY, f64::max);
        assert!((left_extension - definition.depth).abs() < 1e-9);
        assert!((right_recess - definition.depth - 0.2).abs() < 1e-9);
    }
}
