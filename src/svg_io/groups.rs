//! Reconstruct editable groups from the XML ancestors of imported SVG artwork.
use crate::document::{Document, Group, GroupId, MAX_GROUP_DEPTH};
use roxmltree::{Node, NodeId};
use std::collections::{hash_map::Entry, HashMap};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const INKSCAPE_NS: &str = "http://www.inkscape.org/namespaces/inkscape";
pub(super) const EXPORT_GROUPS_ATTRIBUTE: &str = "data-sparkline-groups";
pub(super) const EXPORT_GROUPS_VERSION: &str = "1";
pub(super) const EXPORT_GROUP_ID: &str = "data-sparkline-group";
pub(super) const EXPORT_GROUP_NAME: &str = "data-name";

#[derive(Clone, Debug)]
pub(super) struct SourceGroup {
    parent: Option<usize>,
    name: String,
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum GroupKey {
    Source(NodeId),
    Exported(GroupId),
}

#[derive(Default)]
pub(super) struct GroupTree {
    indexes: HashMap<GroupKey, usize>,
    container: Option<usize>,
    exported_names: Option<HashMap<GroupId, String>>,
    max_source_depth: usize,
    pub records: Vec<SourceGroup>,
}

impl GroupTree {
    pub(super) fn for_file(container_name: &str, root: Node<'_, '_>) -> Result<Self, String> {
        let exported_names = match root.attribute(EXPORT_GROUPS_ATTRIBUTE) {
            None => None,
            Some(EXPORT_GROUPS_VERSION) => Some(exported_names(root)?),
            Some(_) => return Err("Unsupported SVG export group format version".into()),
        };
        Ok(Self {
            container: Some(0),
            exported_names,
            records: vec![SourceGroup {
                parent: None,
                name: container_name.to_owned(),
            }],
            ..Self::default()
        })
    }

    pub(super) fn container(&self) -> Option<usize> {
        self.container
    }

    pub(super) fn register_ancestors(
        &mut self,
        artwork: Node<'_, '_>,
    ) -> Result<(Option<usize>, Vec<String>), String> {
        let reserve_container = self.container.is_some() && self.exported_names.is_none();
        let source_depth_limit = MAX_GROUP_DEPTH - usize::from(reserve_container);
        let ancestors: Vec<_> = artwork
            .ancestors()
            .skip(1)
            .filter(is_svg_group)
            // A file this program exported names its own groups.
            .filter(|node| self.exported_names.is_some() || !is_inkscape_layer(node))
            .take(source_depth_limit + 1)
            .collect();
        if ancestors.len() > source_depth_limit {
            return Err(format!(
                "SVG group hierarchy exceeds {source_depth_limit} source levels"
            ));
        }
        self.max_source_depth = self.max_source_depth.max(ancestors.len());
        let mut parent = self.container;
        let mut provenance = Vec::new();
        for node in ancestors.into_iter().rev() {
            let source_id = node.attribute("id");
            if let Some(id) = source_id {
                if id.len() > 512 {
                    return Err("SVG group provenance exceeds the supported limits".into());
                }
                provenance.push(id.to_owned());
            }
            let (key, exported_name) = if let (Some(names), Some(id)) =
                (&self.exported_names, node.attribute(EXPORT_GROUP_ID))
            {
                let id = parse_exported_id(id)?;
                let name = names.get(&id).ok_or("Missing SVG export group name")?;
                (GroupKey::Exported(id), Some(name.as_str()))
            } else {
                (GroupKey::Source(node.id()), None)
            };
            if let Some(&index) = self.indexes.get(&key) {
                let existing = &self.records[index];
                if exported_name.is_some() && existing.parent != parent {
                    return Err("Inconsistent SVG export group fragments".into());
                }
                parent = Some(index);
                continue;
            }
            let index = self.records.len();
            let name = exported_name
                .or_else(|| {
                    node.attribute((INKSCAPE_NS, "label"))
                        .filter(|label| !label.trim().is_empty())
                        .or_else(|| source_id.filter(|id| !id.trim().is_empty()))
                })
                .map_or_else(
                    || {
                        format!(
                            "SVG group {}",
                            index + usize::from(self.container.is_none())
                        )
                    },
                    str::to_owned,
                );
            self.indexes.insert(key, index);
            self.records.push(SourceGroup { parent, name });
            parent = Some(index);
        }
        Ok((parent, provenance))
    }

    /// The groups, and whether the first one still stands for the whole file.
    pub(super) fn finish_file(
        mut self,
        paths: &mut [super::ImportedPath],
    ) -> (Vec<SourceGroup>, bool) {
        // A native export may already use every level. Remove only the provisional file group.
        let full = self.exported_names.is_some() && self.max_source_depth == MAX_GROUP_DEPTH;
        if full {
            drop_file_group(&mut self.records, paths);
        }
        (self.records, self.container.is_some() && !full)
    }
}

fn is_svg_group(node: &Node<'_, '_>) -> bool {
    let tag = node.tag_name();
    tag.name() == "g" && tag.namespace().is_none_or(|ns| ns == SVG_NS)
}

/// An Inkscape layer holds artwork without being something to select: its
/// objects are picked one by one there, so it does not become a group here.
fn is_inkscape_layer(node: &Node<'_, '_>) -> bool {
    node.attribute((INKSCAPE_NS, "groupmode")) == Some("layer")
}

/// Takes the group that stands for the whole file out of a proposal, when it is
/// there: a file on a Page of its own needs no group around everything.
pub(super) fn drop_file_group(groups: &mut Vec<SourceGroup>, paths: &mut [super::ImportedPath]) {
    groups.remove(0);
    for group in groups {
        group.parent = group.parent.and_then(|index| index.checked_sub(1));
    }
    for path in paths {
        path.group = path.group.and_then(|index| index.checked_sub(1));
    }
}

fn parse_exported_id(value: &str) -> Result<GroupId, String> {
    value
        .parse()
        .map_err(|_| "Invalid SVG export group identifier".into())
}

fn exported_names(root: Node<'_, '_>) -> Result<HashMap<GroupId, String>, String> {
    let mut names = HashMap::new();
    // A name may be on a fragment whose artwork is excluded from the import.
    for node in root.descendants().filter(is_svg_group) {
        let (Some(id), Some(name)) = (
            node.attribute(EXPORT_GROUP_ID),
            node.attribute(EXPORT_GROUP_NAME),
        ) else {
            continue;
        };
        let id = parse_exported_id(id)?;
        if name.trim().is_empty() {
            return Err("Missing SVG export group name".into());
        }
        match names.entry(id) {
            Entry::Vacant(entry) => {
                entry.insert(name.to_owned());
            }
            Entry::Occupied(entry) if entry.get() != name => {
                return Err("Inconsistent SVG export group names".into());
            }
            Entry::Occupied(_) => {}
        }
    }
    Ok(names)
}

/// Create only groups that have imported leaves, in parent-first order.
pub(super) fn append(draft: &mut Document, groups: &[SourceGroup]) -> Result<usize, String> {
    let start = draft.groups.len();
    let first_id = draft.next_group_id;
    let next_id = first_id
        .checked_add(groups.len() as u64)
        .ok_or("Group identifier overflow")?;
    draft
        .groups
        .extend(groups.iter().enumerate().map(|(index, group)| Group {
            id: first_id + index as u64,
            parent_id: group.parent.map(|parent| first_id + parent as u64),
            location: draft.active_page.into(),
            name: group.name.clone(),
            member_ids: Vec::new(),
            source: None,
        }));
    draft.next_group_id = next_id;
    Ok(start)
}

pub(super) fn include_object(
    groups: &mut [Group],
    source: &[SourceGroup],
    mut group: Option<usize>,
    object: u64,
) {
    while let Some(index) = group {
        groups[index].member_ids.push(object);
        group = source[index].parent;
    }
}
