//! Durable editing intent bound to exact source topology, never screen proximity.
use super::{NodeKind, NodeModel};
use crate::geometry::{Geometry, Op};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Coupling {
    pub source_sha256: String,
    pub contours: Vec<Vec<NodeKind>>,
}

fn checkpoint(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Node coupling cancelled".into())
    } else {
        Ok(())
    }
}

fn fingerprint(geometry: &Geometry, cancel: &AtomicBool) -> Result<String, String> {
    let Geometry::Path { ops } = geometry else {
        return Err("Node coupling requires source Path geometry".into());
    };
    let mut hash = Sha256::new();
    hash.update(b"sparkline-node-coupling-path-v1");
    const BLOCK: usize = 64 * 1024;
    let mut encoded = Vec::with_capacity(BLOCK);
    for op in ops {
        checkpoint(cancel)?;
        if encoded.len() + 49 > BLOCK {
            hash.update(&encoded);
            encoded.clear();
        }
        let (tag, points): (u8, &[[f64; 2]]) = match op {
            Op::M(a) => (0, std::slice::from_ref(a)),
            Op::L(a) => (1, std::slice::from_ref(a)),
            Op::Q(_, _) => (2, &[]),
            Op::C(_, _, _) => (3, &[]),
            Op::Z => (4, &[]),
        };
        encoded.push(tag);
        let mut point = |p: &[f64; 2]| {
            encoded.extend_from_slice(&p[0].to_bits().to_le_bytes());
            encoded.extend_from_slice(&p[1].to_bits().to_le_bytes());
        };
        for p in points {
            point(p);
        }
        match op {
            Op::Q(a, b) => {
                point(a);
                point(b);
            }
            Op::C(a, b, c) => {
                point(a);
                point(b);
                point(c);
            }
            _ => {}
        }
    }
    hash.update(&encoded);
    Ok(format!("{:x}", hash.finalize()))
}

impl Coupling {
    pub fn capture(
        geometry: &Geometry,
        model: &NodeModel,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        model
            .validate()
            .map_err(|e| format!("Invalid node coupling model: {e:?}"))?;
        let source_sha256 = fingerprint(geometry, cancel)?;
        let mut contours = Vec::with_capacity(model.subpaths.len());
        for path in &model.subpaths {
            checkpoint(cancel)?;
            contours.push(path.nodes.iter().map(|n| n.kind).collect());
        }
        Ok(Self {
            source_sha256,
            contours,
        })
    }

    /// Applying intent changes no anchor, handle, contour order or closure.
    pub fn apply(
        &self,
        geometry: &Geometry,
        model: &mut NodeModel,
        cancel: &AtomicBool,
    ) -> Result<(), String> {
        checkpoint(cancel)?;
        let count = self
            .contours
            .iter()
            .try_fold(0usize, |count, p| count.checked_add(p.len()));
        if self.contours.len() != model.subpaths.len()
            || count.is_none_or(|n| n > super::MAX_NODES)
            || self
                .contours
                .iter()
                .zip(&model.subpaths)
                .any(|(kinds, path)| kinds.len() != path.nodes.len())
            || self.source_sha256.len() != 64
        {
            return Err("Invalid node coupling cardinality or source binding".into());
        }
        if self.source_sha256 != fingerprint(geometry, cancel)? {
            return Err("Node coupling source changed".into());
        }
        // Validate before assigning so a rejected policy cannot partially alter a model.
        for (kinds, path) in self.contours.iter().zip(&mut model.subpaths) {
            for (kind, node) in kinds.iter().zip(&mut path.nodes) {
                node.kind = *kind;
            }
        }
        Ok(())
    }
}
