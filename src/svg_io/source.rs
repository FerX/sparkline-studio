//! Match rendered paths to their original XML nodes and snap centers.
use kurbo::Point;
use std::collections::HashMap;

pub(super) type Sources<'a, 'input> = HashMap<String, Source<'a, 'input>>;

pub(super) struct Source<'a, 'input> {
    pub node: roxmltree::Node<'a, 'input>,
    pub centers: Vec<Point>,
    pub ellipse: bool,
}

pub(super) fn tagged<'a, 'input>(
    text: &str,
    xml: &'a roxmltree::Document<'input>,
) -> Result<(String, Sources<'a, 'input>), String> {
    let mut edits = Vec::new();
    let mut sources = HashMap::new();
    for (index, node) in xml.descendants().filter(|n| n.is_element()).enumerate() {
        let tag = node.tag_name().name();
        if !matches!(
            tag,
            "path" | "circle" | "ellipse" | "rect" | "line" | "polyline" | "polygon"
        ) {
            continue;
        }
        let id = format!("sparkline-private-center-{index}");
        let source = Source {
            node,
            centers: if tag == "path" {
                node.attribute("d")
                    .map(crate::svg_centers::path_centers)
                    .transpose()?
                    .unwrap_or_default()
            } else {
                Vec::new()
            },
            ellipse: matches!(tag, "circle" | "ellipse" | "rect"),
        };
        if let Some(attr) = node.attributes().find(|a| a.name() == "id") {
            edits.push((attr.range(), format!("id=\"{id}\"")));
        } else {
            let start = node.range().start;
            let end = text[start..]
                .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
                .ok_or("Invalid SVG tag")?
                + start;
            edits.push((end..end, format!(" id=\"{id}\"")));
        }
        sources.insert(id, source);
    }
    // One forward copy: repeated in-place insertion makes large imports quadratic.
    edits.sort_by_key(|(range, _)| range.start);
    let mut tagged = String::with_capacity(text.len() + edits.len() * 32);
    let mut cursor = 0;
    for (range, value) in edits {
        tagged.push_str(&text[cursor..range.start]);
        tagged.push_str(&value);
        cursor = range.end;
    }
    tagged.push_str(&text[cursor..]);
    Ok((tagged, sources))
}
