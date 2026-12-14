//! Opening contours at several nodes in one step.
use super::*;
use std::collections::BTreeSet;

impl NodeModel {
    /// Opens every contour at the given nodes and returns the new ends.
    /// A closed contour becomes one open piece per node; an open contour is cut
    /// at interior nodes and its own ends are ignored. Anchors and handles of
    /// the kept spans are unchanged.
    pub fn divide_at(&mut self, ids: &BTreeSet<NodeId>) -> Result<BTreeSet<NodeId>, NodeError> {
        for id in ids {
            self.node(*id)?;
        }
        self.admit_growth(ids.len())?;
        let mut output = Vec::with_capacity(self.subpaths.len() + ids.len());
        let mut ends = BTreeSet::new();
        for (subpath, path) in self.subpaths.iter().enumerate() {
            let last = path.nodes.len() - 1;
            let cuts: Vec<usize> = ids
                .iter()
                .filter(|id| id.subpath == subpath)
                .map(|id| id.index)
                .filter(|index| path.closed || (*index != 0 && *index != last))
                .collect();
            if cuts.is_empty() {
                output.push(path.clone());
                continue;
            }
            let mut pieces: Vec<Vec<Node>> = Vec::new();
            if path.closed {
                for (position, start) in cuts.iter().enumerate() {
                    let end = cuts[(position + 1) % cuts.len()];
                    let mut nodes = Vec::new();
                    let mut index = *start;
                    loop {
                        nodes.push(path.nodes[index].clone());
                        index = (index + 1) % path.nodes.len();
                        if index == end {
                            nodes.push(path.nodes[index].clone());
                            break;
                        }
                    }
                    pieces.push(nodes);
                }
            } else {
                let mut start = 0;
                for cut in cuts.iter().copied().chain([last]) {
                    pieces.push(path.nodes[start..=cut].to_vec());
                    start = cut;
                }
            }
            let count = pieces.len();
            for (position, mut nodes) in pieces.into_iter().enumerate() {
                let piece = output.len();
                let tail = nodes.len() - 1;
                if path.closed || position > 0 {
                    nodes[0].incoming = None;
                    nodes[0].kind = NodeKind::Corner;
                    ends.insert(NodeId {
                        subpath: piece,
                        index: 0,
                    });
                }
                if path.closed || position + 1 < count {
                    nodes[tail].outgoing = None;
                    nodes[tail].kind = NodeKind::Corner;
                    ends.insert(NodeId {
                        subpath: piece,
                        index: tail,
                    });
                }
                output.push(Subpath {
                    nodes,
                    closed: false,
                });
            }
        }
        self.subpaths = output;
        self.validate()?;
        Ok(ends)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{BezPath, Shape};

    fn id(subpath: usize, index: usize) -> NodeId {
        NodeId { subpath, index }
    }

    #[test]
    fn closed_and_open_contours_divide_without_moving_any_span() {
        let mut path = kurbo::Circle::new((0., 0.), 10.).to_path(0.001);
        path.move_to((20., 0.));
        path.line_to((30., 0.));
        path.line_to((30., 10.));
        path.line_to((40., 10.));
        let source = NodeModel::from_path(&path).unwrap();
        let before = source.to_path().unwrap();
        let mut model = source.clone();
        let ends = model
            .divide_at(&[id(0, 1), id(0, 3), id(1, 0), id(1, 2)].into())
            .unwrap();
        // Two arcs from the circle, two pieces from the open line; its own end is ignored.
        assert_eq!(model.subpaths().len(), 4);
        assert!(model.subpaths().iter().all(|p| !p.closed));
        assert_eq!(
            ends,
            [id(0, 0), id(0, 2), id(1, 0), id(2, 2), id(3, 0)]
                .into_iter()
                .chain([id(1, model.subpaths()[1].nodes.len() - 1)])
                .collect()
        );
        let after = model.to_path().unwrap();
        assert!((before.perimeter(1e-9) - after.perimeter(1e-9)).abs() < 1e-9);
        assert_eq!(
            model.subpaths()[0].nodes[0].anchor,
            source.subpaths()[0].nodes[1].anchor
        );
        assert_eq!(
            model.subpaths()[0].nodes[1].outgoing,
            source.subpaths()[0].nodes[2].outgoing
        );
        assert_eq!(model.subpaths()[2].nodes.len(), 3);
        assert_eq!(model.subpaths()[3].nodes.len(), 2);
    }

    #[test]
    fn one_node_opens_a_closed_contour_like_the_single_split_and_bad_ids_refuse() {
        let path: BezPath = kurbo::Rect::new(0., 0., 10., 5.).to_path(0.1);
        let source = NodeModel::from_path(&path).unwrap();
        let mut single = source.clone();
        single.split_at(id(0, 2)).unwrap();
        let mut many = source.clone();
        let ends = many.divide_at(&[id(0, 2)].into()).unwrap();
        assert_eq!(many, single);
        assert_eq!(ends, [id(0, 0), id(0, 4)].into());

        let mut unchanged = source.clone();
        assert_eq!(
            unchanged.divide_at(&[id(0, 9)].into()),
            Err(NodeError::InvalidNode)
        );
        assert_eq!(unchanged, source);
        assert_eq!(unchanged.divide_at(&BTreeSet::new()), Ok(BTreeSet::new()));
        assert_eq!(unchanged, source);
    }
}
