//! Owner-scoped rotation; all source contours rotate, unrelated owners remain fixed.
use super::SelectedSource;
use crate::{
    document::{Document, Geometry},
    nodes::{NodeError, NodeId, NodeModel},
};
use kurbo::{BezPath, Point};
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicBool, Ordering},
};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pick {
    pub owner: u64,
    pub segment: NodeId,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Source,
    Owners,
    Limit,
    MissingSource,
    Geometry(NodeError),
    Cancelled,
}
pub struct Prepared {
    pub owner: u64,
    pub model: NodeModel,
    pub outline: BezPath,
    pub pivot: Point,
    pub degrees: f64,
}
pub fn prepare(
    doc: &Document,
    sources: &[SelectedSource],
    pick: Pick,
    cancel: &AtomicBool,
) -> Result<Prepared, Error> {
    let object = doc
        .objects
        .iter()
        .find(|o| {
            o.id == pick.owner
                && doc.artwork_visible(o)
                && !matches!(o.geometry, Geometry::Image { .. })
        })
        .ok_or(Error::Source)?;
    let mut owners = BTreeSet::new();
    let mut count = 0usize;
    for (owner, model, _) in sources {
        if cancel.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        if !owners.insert(*owner)
            || !doc.objects.iter().any(|o| {
                o.id == *owner
                    && doc.artwork_visible(o)
                    && o.location == object.location
                    && !matches!(o.geometry, Geometry::Image { .. })
            })
        {
            return Err(Error::Owners);
        }
        for contour in model.subpaths() {
            count = count.saturating_add(contour.nodes.len());
        }
        if count > 100_000 {
            return Err(Error::Limit);
        }
    }
    let before = &sources
        .iter()
        .find(|(o, _, _)| *o == pick.owner)
        .ok_or(Error::MissingSource)?
        .1;
    let (model, pivot, degrees) = before
        .aligned_to_standard_angle(pick.segment, cancel)
        .map_err(Error::Geometry)?;
    let outline = model.to_path().map_err(Error::Geometry)?;
    if cancel.load(Ordering::Acquire) {
        return Err(Error::Cancelled);
    }
    Ok(Prepared {
        owner: pick.owner,
        model,
        outline,
        pivot,
        degrees,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::ParamCurve;
    use std::collections::BTreeSet;
    fn fixture() -> (Document, Vec<SelectedSource>, Pick) {
        let mut d = Document::default();
        for (start, end) in [((50., 60.), (90., 70.)), ((120., 30.), (120., 100.))] {
            let owner = d.add("Angle fixture", Geometry::Rectangle, [0., 0.], [1., 1.]);
            let mut p = BezPath::new();
            p.move_to(start);
            p.line_to(end);
            crate::commands::path_editing::adopt_paths(
                &mut d,
                &crate::path_editing::PathEditProposal {
                    source_ids: vec![owner],
                    replacements: vec![p],
                    removed: vec![],
                    bridge_anchors: vec![],
                    tolerance_mm: 0.001,
                    diagnostics: vec![],
                },
            )
            .unwrap();
        }
        let sources = d
            .objects
            .iter()
            .map(|o| {
                (
                    o.id,
                    NodeModel::from_path(&o.path()).unwrap(),
                    BTreeSet::new(),
                )
            })
            .collect();
        let pick = Pick {
            owner: d.objects[0].id,
            segment: NodeId {
                subpath: 0,
                index: 0,
            },
        };
        (d, sources, pick)
    }
    #[test]
    fn prepare_and_shared_adoption_only_rotate_the_picked_owner_without_changing_peer_identity() {
        let (d, s, pick) = fixture();
        let before = d.clone();
        let p = prepare(&d, &s, pick, &AtomicBool::new(false)).unwrap();
        assert_eq!(p.pivot, Point::new(50., 60.));
        assert_eq!(p.degrees, 0.);
        assert_eq!(p.model.subpaths().len(), s[0].1.subpaths().len());
        let edge = p.outline.segments().next().unwrap();
        assert!((edge.start().distance(edge.end()) - 1700f64.sqrt()).abs() < 1e-12);
        assert!((edge.end().y - 60.).abs() < 1e-12);
        let proposal =
            super::super::adopt_models(&d, &[(p.owner, p.model)], &AtomicBool::new(false)).unwrap();
        assert_eq!(proposal.document.objects[0].id, pick.owner);
        assert_eq!(proposal.document.objects[0].location, d.objects[0].location);
        assert_eq!(proposal.document.objects[0].layer_id, d.objects[0].layer_id);
        assert_eq!(proposal.document.objects[1], d.objects[1]);
        assert_eq!(d, before);
    }
    #[test]
    fn duplicate_missing_hidden_different_frame_cancelled_and_invalid_segment_requests_refuse() {
        let (d, mut s, pick) = fixture();
        assert!(prepare(&d, &s, pick, &AtomicBool::new(true)).is_err());
        assert!(prepare(&d, &s, Pick { owner: 999, ..pick }, &AtomicBool::new(false)).is_err());
        assert!(prepare(
            &d,
            &s,
            Pick {
                segment: NodeId {
                    subpath: 0,
                    index: usize::MAX
                },
                ..pick
            },
            &AtomicBool::new(false)
        )
        .is_err());
        s.push(s[0].clone());
        assert!(prepare(&d, &s, pick, &AtomicBool::new(false)).is_err());
        s.pop();
        let mut hidden = d.clone();
        hidden.layers[0].view_enabled = false;
        assert!(prepare(&hidden, &s, pick, &AtomicBool::new(false)).is_err());
        let mut frame = d.clone();
        frame.objects[1].location =
            crate::document::ArtworkLocation::Unplaced { unplaced_job: 999 };
        assert!(prepare(&frame, &s, pick, &AtomicBool::new(false)).is_err());
    }
}
