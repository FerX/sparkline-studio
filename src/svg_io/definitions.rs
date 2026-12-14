//! Clip paths, masks, filters and paints a file declares: they draw nothing
//! until something names them.

use resvg::usvg::roxmltree::{Document, Node};
use std::collections::HashSet;

const DEFINITIONS: [&str; 6] = [
    "clippath",
    "mask",
    "filter",
    "lineargradient",
    "radialgradient",
    "pattern",
];

fn is_definition(node: Node<'_, '_>) -> bool {
    node.is_element()
        && DEFINITIONS
            .iter()
            .any(|name| node.tag_name().name().eq_ignore_ascii_case(name))
}

/// Whether this is a definition or part of one.
pub(super) fn within(node: Node<'_, '_>) -> bool {
    node.ancestors().any(is_definition)
}

/// Whether anything outside the definitions names one of them as `#id`, in any
/// attribute. This errs towards "used": the property that holds the name, and
/// whether the reader would apply it, are not considered. A chain of references
/// into the definitions has to start outside them, so references among them are
/// ignored.
pub(super) fn used(document: &Document<'_>) -> bool {
    let named: HashSet<&str> = document
        .descendants()
        .filter(|node| node.is_element() && !within(*node))
        .flat_map(|node| node.attributes())
        .flat_map(|attribute| attribute.value().split('#').skip(1))
        .flat_map(names)
        .collect();
    document
        .descendants()
        .filter(|node| is_definition(*node))
        .flat_map(|node| node.attributes())
        // Any namespace: the reader also accepts `xml:id`.
        .filter(|attribute| attribute.name() == "id")
        .any(|id| id.value().contains('#') || named.contains(id.value()))
}

/// Every way the reader may end the id that follows a `#`: a link stops at a
/// space, `url(#id)` also at the parenthesis, and `url('#id')` at the quote.
/// The reader accepts any other character in an id.
fn names(rest: &str) -> [&str; 3] {
    let until = |end: &[char]| rest.split(end).next().unwrap_or("").trim_end();
    [until(&[' ']), until(&[' ', ')']), until(&['\'', '"'])]
}
