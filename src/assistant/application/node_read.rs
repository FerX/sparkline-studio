//! Lazy exact source-node projections. No screen paths or embedded source payloads.
use crate::{assistant::chat::SceneRead, document::Document, nodes::NodeKind};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};

pub fn capture(
    document: &Document,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    request.validate()?;
    let id = request
        .query
        .parse::<u64>()
        .map_err(|_| "Node read requires one explicit object ID in query")?;
    let snapshot = crate::commands::node_editing::snapshot(document, id, cancel)?;
    let total = snapshot
        .model
        .subpaths()
        .iter()
        .map(|path| path.nodes.len())
        .sum::<usize>();
    let mut items = Vec::new();
    let mut bytes = 1024 + snapshot.manual_bridge_count * 64;
    let mut index = 0usize;
    'paths: for (subpath, path) in snapshot.model.subpaths().iter().enumerate() {
        for (node_index, node) in path.nodes.iter().enumerate() {
            if cancel.load(Ordering::Acquire) {
                return Err("Node read cancelled".into());
            }
            if index < request.offset {
                index += 1;
                continue;
            }
            let value = json!({"subpath":subpath,"index":node_index,"closed":path.closed,
                "anchor_mm":[node.anchor.x,node.anchor.y],
                "incoming_mm":node.incoming.map(|point|[point.x,point.y]),"outgoing_mm":node.outgoing.map(|point|[point.x,point.y]),
                "kind":match node.kind{NodeKind::Corner=>"corner",NodeKind::Smooth=>"smooth",NodeKind::Symmetric=>"symmetric"}});
            let size = serde_json::to_vec(&value)
                .map_err(|_| "Could not serialize node")?
                .len()
                + 1;
            if items.len() == request.limit || bytes + size > 48 * 1024 {
                break 'paths;
            }
            bytes += size;
            items.push(value);
            index += 1;
        }
    }
    let next = request.offset.saturating_add(items.len());
    let object = document
        .objects
        .iter()
        .find(|object| object.id == id)
        .ok_or("Node source no longer exists")?;
    let bridge_anchors_mm: Vec<_> = object
        .manual_bridge_anchors
        .iter()
        .map(|anchor| {
            let point = object
                .placement
                .map_point(kurbo::Point::new(anchor[0], anchor[1]));
            [point.x, point.y]
        })
        .collect();
    let result = json!({"object_id":id,"node_version":snapshot.version,"requires_conversion":snapshot.requires_conversion,"requires_unlink":snapshot.requires_unlink,"manual_bridge_count":snapshot.manual_bridge_count,"manual_bridge_anchors_mm":bridge_anchors_mm,
        "coordinate_frame":"owner-frame f64 millimetres; includes object placement, excludes Page workspace origin",
        "kind_scope":"Native path admission initializes corner mode; handle constraints are not persisted in geometry",
        "subpath_count":snapshot.model.subpaths().len(),"total":total,"offset":request.offset,"items":items,
        "next_offset":if next<total{Some(next)}else{None}});
    if serde_json::to_vec(&result)
        .map_err(|_| "Could not serialize node read")?
        .len()
        > 48 * 1024
    {
        return Err("Node read exceeds native response budget".into());
    }
    Ok(result)
}

/// Addressed native corners and verified fillets, paginated separately from node handles.
pub fn capture_corners(
    document: &Document,
    request: &SceneRead,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    request.validate()?;
    let id = request
        .query
        .parse::<u64>()
        .map_err(|_| "Corner read requires one explicit object ID in query")?;
    let snapshot = crate::commands::node_editing::snapshot(document, id, cancel)?;
    let object = document
        .objects
        .iter()
        .find(|o| o.id == id)
        .ok_or("Corner source no longer exists")?;
    let tolerance = 0.001;
    let candidates = crate::commands::path_corners::candidates(&object.path(), tolerance, cancel)?;
    let total = candidates.len();
    let items: Vec<_> = candidates
        .into_iter()
        .skip(request.offset)
        .take(request.limit)
        .collect();
    let next = request.offset.saturating_add(items.len());
    Ok(
        json!({"object_id":id,"node_version":snapshot.version,"tolerance_mm":tolerance,
        "requires_conversion":snapshot.requires_conversion,"requires_unlink":snapshot.requires_unlink,"manual_bridge_count":snapshot.manual_bridge_count,
        "coordinate_frame":"owner f64 millimetres, includes artwork placement; Y increases downward",
        "coverage":"Supported sharp corners and verified circular line-to-line fillets only; arbitrary smooth curves are not silently treated as circular",
        "total":total,"offset":request.offset,"items":items,"next_offset":if next<total{Some(next)}else{None}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assistant::chat::ReadFamily,
        document::{Geometry, Op},
        placement::AffinePlacement,
    };
    #[test]
    fn pages_return_all_native_nodes_in_owner_frame_without_mutation_or_raw_sources() {
        let mut doc = Document::default();
        let id = doc.add(
            "Curve",
            Geometry::Path {
                ops: vec![
                    Op::M([0., 0.]),
                    Op::C([0.2, 0.8], [0.7, 0.3], [1., 1.]),
                    Op::L([0.5, 1.]),
                ],
            },
            [10., 20.],
            [30., 40.],
        );
        doc.objects[0].placement = AffinePlacement::new([0., 1., -1., 0., 80., 5.]).unwrap();
        let before = doc.clone();
        let mut read = SceneRead {
            family: ReadFamily::Nodes,
            target: None,
            query: id.to_string(),
            offset: 0,
            limit: 1,
        };
        let cancel = AtomicBool::new(false);
        let mut nodes = Vec::new();
        let mut version = None;
        loop {
            let page = capture(&doc, &read, &cancel).unwrap();
            if let Some(v) = &version {
                assert_eq!(v, &page["node_version"]);
            } else {
                version = Some(page["node_version"].clone());
            }
            nodes.extend(page["items"].as_array().unwrap().iter().cloned());
            if let Some(next) = page["next_offset"].as_u64() {
                assert!(next > read.offset as u64);
                read.offset = next as usize;
            } else {
                break;
            }
        }
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[0]["anchor_mm"], json!([60., 15.]));
        assert!(nodes[0]["outgoing_mm"].is_array());
        assert!(!serde_json::to_string(&nodes).unwrap().contains("font_data"));
        assert_eq!(doc, before);
        let original = version.unwrap();
        doc.objects[0].origin[0] += 1.;
        read.offset = 0;
        assert_ne!(
            capture(&doc, &read, &cancel).unwrap()["node_version"],
            original
        );
        cancel.store(true, Ordering::Release);
        assert!(capture(&doc, &read, &cancel).is_err());
    }
    #[test]
    fn cross_subpath_pages_and_snapshot_flags_are_exact_without_page_origin_injection() {
        let mut doc = Document::default();
        let id = doc.add(
            "Two paths",
            Geometry::Path {
                ops: vec![
                    Op::M([0., 0.]),
                    Op::L([1., 0.]),
                    Op::M([0., 1.]),
                    Op::L([1., 1.]),
                ],
            },
            [10., 20.],
            [30., 40.],
        );
        let cancel = AtomicBool::new(false);
        let mut read = SceneRead {
            family: ReadFamily::Nodes,
            target: None,
            query: id.to_string(),
            offset: 0,
            limit: 3,
        };
        let first = capture(&doc, &read, &cancel).unwrap();
        assert_eq!(first["total"], 4);
        assert_eq!(first["subpath_count"], 2);
        assert_eq!(first["items"][2]["subpath"], 1);
        assert_eq!(first["items"][2]["index"], 0);
        assert_eq!(first["next_offset"], 3);
        read.offset = 3;
        let last = capture(&doc, &read, &cancel).unwrap();
        assert_eq!(last["items"].as_array().unwrap().len(), 1);
        assert_eq!(last["items"][0]["index"], 1);
        assert!(last["next_offset"].is_null());
        doc.pages[0].origin = [900., 800.];
        read.offset = 0;
        let moved_workspace = capture(&doc, &read, &cancel).unwrap();
        assert_eq!(moved_workspace["node_version"], first["node_version"]);
        assert_eq!(moved_workspace["items"], first["items"]);
        doc.objects[0].content_source = Some(crate::document::ContentSource::Code(Box::new(
            crate::generators::StoredCode::qr("private content"),
        )));
        let converted = capture(&doc, &read, &cancel).unwrap();
        assert_eq!(converted["requires_conversion"], true);
        assert_ne!(converted["node_version"], first["node_version"]);
        assert!(!converted.to_string().contains("private content"));
        read.query = u64::MAX.to_string();
        assert!(capture(&doc, &read, &cancel).is_err());
    }
}
