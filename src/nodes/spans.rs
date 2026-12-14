//! Duplicating and detaching selected spans inside their own model.
use super::*;
use std::collections::BTreeSet;

/// Consecutive spans with the same selection state: flag, first span, length.
type Group = (bool, usize, usize);

impl NodeModel {
    /// Groups the spans of one contour by selection; a span is selected when
    /// both its end nodes are. A closed contour starts at a change of state.
    fn span_groups(path: &Subpath, subpath: usize, ids: &BTreeSet<NodeId>) -> Vec<Group> {
        let nodes = path.nodes.len();
        let spans = if path.closed {
            nodes
        } else {
            nodes.saturating_sub(1)
        };
        let chosen = |index: usize| ids.contains(&NodeId { subpath, index });
        let flags: Vec<bool> = (0..spans)
            .map(|span| chosen(span) && chosen((span + 1) % nodes))
            .collect();
        let first = if path.closed {
            (0..spans)
                .find(|span| flags[*span] != flags[(span + spans - 1) % spans])
                .unwrap_or(0)
        } else {
            0
        };
        let mut groups: Vec<Group> = Vec::new();
        for step in 0..spans {
            let span = (first + step) % spans;
            match groups.last_mut() {
                Some((flag, _, length)) if *flag == flags[span] => *length += 1,
                _ => groups.push((flags[span], span, 1)),
            }
        }
        groups
    }

    /// The nodes of a group as an open piece; `trim` removes the outer handle
    /// at a cut end and makes that node a corner.
    fn piece(path: &Subpath, group: Group, trim: (bool, bool)) -> Subpath {
        let (_, start, length) = group;
        let mut nodes: Vec<Node> = (0..=length)
            .map(|step| path.nodes[(start + step) % path.nodes.len()].clone())
            .collect();
        if trim.0 {
            nodes[0].incoming = None;
            nodes[0].kind = NodeKind::Corner;
        }
        if trim.1 {
            nodes[length].outgoing = None;
            nodes[length].kind = NodeKind::Corner;
        }
        Subpath {
            nodes,
            closed: false,
        }
    }

    /// Adds a copy of every run of selected spans as a new contour, in place.
    /// Returns the number of spans copied and the nodes of the copies.
    pub fn duplicate_spans(
        &mut self,
        ids: &BTreeSet<NodeId>,
    ) -> Result<(usize, BTreeSet<NodeId>), NodeError> {
        for id in ids {
            self.node(*id)?;
        }
        let mut copies = Vec::new();
        let mut count = 0;
        for (subpath, path) in self.subpaths.iter().enumerate() {
            let groups = Self::span_groups(path, subpath, ids);
            let whole = groups.len() == 1 && groups[0].0;
            for group in groups.into_iter().filter(|group| group.0) {
                count += group.2;
                copies.push(if whole {
                    path.clone()
                } else {
                    Self::piece(path, group, (true, true))
                });
            }
        }
        self.admit_growth(copies.iter().map(|copy| copy.nodes.len()).sum())?;
        let mut added = BTreeSet::new();
        for copy in copies {
            let subpath = self.subpaths.len();
            added.extend((0..copy.nodes.len()).map(|index| NodeId { subpath, index }));
            self.subpaths.push(copy);
        }
        self.validate()?;
        Ok((count, added))
    }

    /// Detaches every run of selected spans from its contour: the contour is
    /// opened at the ends of each run and the runs become contours of their
    /// own. The shape does not change. Returns the number of spans detached and
    /// the nodes of the detached runs.
    pub fn extract_spans(
        &mut self,
        ids: &BTreeSet<NodeId>,
    ) -> Result<(usize, BTreeSet<NodeId>), NodeError> {
        for id in ids {
            self.node(*id)?;
        }
        let mut output = Vec::with_capacity(self.subpaths.len());
        let mut detached = BTreeSet::new();
        let (mut count, mut growth) = (0, 0);
        for (subpath, path) in self.subpaths.iter().enumerate() {
            let groups = Self::span_groups(path, subpath, ids);
            if groups.len() < 2 {
                // Nothing selected here, or the whole contour: already on its own.
                output.push(path.clone());
                continue;
            }
            let last = groups.len() - 1;
            growth += if path.closed { groups.len() } else { last };
            for (position, group) in groups.into_iter().enumerate() {
                let trim = (path.closed || position > 0, path.closed || position < last);
                let piece = Self::piece(path, group, trim);
                if group.0 {
                    count += group.2;
                    let subpath = output.len();
                    detached.extend((0..piece.nodes.len()).map(|index| NodeId { subpath, index }));
                }
                output.push(piece);
            }
        }
        self.admit_growth(growth)?;
        self.subpaths = output;
        self.validate()?;
        Ok((count, detached))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::Shape;

    fn ids(subpath: usize, indices: &[usize]) -> BTreeSet<NodeId> {
        indices
            .iter()
            .map(|index| NodeId {
                subpath,
                index: *index,
            })
            .collect()
    }
    fn length(model: &NodeModel) -> f64 {
        model.to_path().unwrap().perimeter(1e-9)
    }
    fn octagon() -> NodeModel {
        let mut path = kurbo::BezPath::new();
        for index in 0..8 {
            let angle = f64::from(index) * std::f64::consts::FRAC_PI_4;
            let point = (10. * angle.cos(), 10. * angle.sin());
            if index == 0 {
                path.move_to(point);
            } else {
                path.line_to(point);
            }
        }
        path.close_path();
        NodeModel::from_path(&path).unwrap()
    }

    #[test]
    fn duplication_adds_copies_in_place_and_leaves_the_source_contours_alone() {
        let source = octagon();
        let mut model = source.clone();
        // Nodes 7, 0, 1 and 3, 4: one run across the seam and one single span.
        let (count, added) = model.duplicate_spans(&ids(0, &[7, 0, 1, 3, 4])).unwrap();
        assert_eq!(count, 3);
        assert_eq!(model.subpaths()[0], source.subpaths()[0]);
        assert_eq!(model.subpaths().len(), 3);
        let anchors = |index: usize| -> Vec<_> {
            model.subpaths()[index]
                .nodes
                .iter()
                .map(|n| n.anchor)
                .collect()
        };
        let at = |index: usize| source.subpaths()[0].nodes[index].anchor;
        assert_eq!(anchors(1), [at(3), at(4)]);
        assert_eq!(anchors(2), [at(7), at(0), at(1)]);
        assert!(model.subpaths()[1..].iter().all(|p| !p.closed));
        assert_eq!(
            added,
            ids(1, &[0, 1])
                .union(&ids(2, &[0, 1, 2]))
                .copied()
                .collect()
        );

        // A whole closed contour is copied closed; curves keep their handles.
        let circle =
            NodeModel::from_path(&kurbo::Circle::new((0., 0.), 5.).to_path(0.001)).unwrap();
        let all: Vec<usize> = (0..circle.subpaths()[0].nodes.len()).collect();
        let mut copy = circle.clone();
        let (count, added) = copy.duplicate_spans(&ids(0, &all)).unwrap();
        assert_eq!((count, added.len()), (all.len(), all.len()));
        assert_eq!(copy.subpaths()[1], circle.subpaths()[0]);

        // One node selects no span.
        let mut unchanged = source.clone();
        assert_eq!(unchanged.duplicate_spans(&ids(0, &[2])).unwrap().0, 0);
        assert_eq!(unchanged, source);
    }

    #[test]
    fn extraction_detaches_runs_without_changing_the_shape() {
        let source = octagon();
        let mut model = source.clone();
        let (count, detached) = model.extract_spans(&ids(0, &[7, 0, 1, 3, 4])).unwrap();
        assert_eq!(count, 3);
        // Rest 1-2-3, run 3-4, rest 4-5-6-7, run 7-0-1: four open pieces.
        let sizes: Vec<_> = model.subpaths().iter().map(|p| p.nodes.len()).collect();
        assert_eq!(sizes, [3, 2, 4, 3]);
        assert!(model.subpaths().iter().all(|p| !p.closed));
        assert_eq!(
            detached,
            ids(1, &[0, 1])
                .union(&ids(3, &[0, 1, 2]))
                .copied()
                .collect()
        );
        assert!((length(&model) - length(&source)).abs() < 1e-9);

        // An open line: the middle span leaves two rests and its own piece.
        let mut path = kurbo::BezPath::new();
        path.move_to((0., 0.));
        for x in [10., 20., 30.] {
            path.line_to((x, 0.));
        }
        let line = NodeModel::from_path(&path).unwrap();
        let mut cut = line.clone();
        let (count, detached) = cut.extract_spans(&ids(0, &[1, 2])).unwrap();
        assert_eq!((count, cut.subpaths().len()), (1, 3));
        assert_eq!(detached, ids(1, &[0, 1]));
        assert!((length(&cut) - 30.).abs() < 1e-12);

        // A whole contour, a single node and a bad id change nothing.
        for chosen in [vec![0, 1, 2, 3], vec![2]] {
            let mut same = line.clone();
            assert_eq!(same.extract_spans(&ids(0, &chosen)).unwrap().0, 0);
            assert_eq!(same, line);
        }
        let mut same = line.clone();
        assert_eq!(
            same.extract_spans(&ids(0, &[9])),
            Err(NodeError::InvalidNode)
        );
        assert_eq!(same, line);
    }

    #[test]
    fn curved_runs_keep_inner_handles_and_lose_only_the_cut_ones() {
        let circle =
            NodeModel::from_path(&kurbo::Circle::new((0., 0.), 5.).to_path(0.001)).unwrap();
        let source = &circle.subpaths()[0];
        assert!(source.nodes.len() >= 4);
        let mut model = circle.clone();
        let (count, detached) = model.extract_spans(&ids(0, &[0, 1, 2])).unwrap();
        assert_eq!(count, 2);
        let run = &model.subpaths()[0];
        assert_eq!(detached.len(), 3);
        assert_eq!(run.nodes[0].incoming, None);
        assert_eq!(run.nodes[0].outgoing, source.nodes[0].outgoing);
        assert_eq!(run.nodes[1], source.nodes[1]);
        assert_eq!(run.nodes[2].incoming, source.nodes[2].incoming);
        assert_eq!(run.nodes[2].outgoing, None);
        assert!((length(&model) - length(&circle)).abs() < 1e-9);
    }
}
