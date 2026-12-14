use super::{geometry, images, model::*, path};
use kurbo::{Affine, Rect};
use roxmltree::{Document, Node, ParsingOptions};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{atomic::AtomicBool, Arc},
};

/// Decode a complete immutable source snapshot. No filesystem, UI, settings or
/// machine access. A returned report is mandatory input to any future adoption.
pub fn read(original: Arc<Vec<u8>>, limits: &Limits, cancel: &AtomicBool) -> Result<LbrnProject> {
    checkpoint(cancel)?;
    if original.is_empty()
        || original.len() > limits.input_bytes
        || limits.xml_nodes == 0
        || limits.depth == 0
    {
        return Err(ReadError::new(
            ErrorKind::Limit,
            "LBRN input or XML admission limit exceeded",
        ));
    }
    let mut hash = Sha256::new();
    for chunk in original.chunks(64 * 1024) {
        checkpoint(cancel)?;
        hash.update(chunk);
    }
    let source_sha256 = format!("{:x}", hash.finalize());
    let mut budget = Budget {
        limits,
        cancel,
        bytes: 0,
        operations: 0,
    };
    // Conservative reservations for original, parser/text storage, nodes and report.
    // This is accounted admission, not a claim about process RSS or decoder internals.
    budget.reserve(
        original
            .len()
            .checked_mul(3)
            .ok_or_else(|| ReadError::invalid("Input size overflow"))?,
    )?;
    budget.reserve(
        (limits.xml_nodes as usize)
            .checked_mul(256)
            .ok_or_else(|| ReadError::invalid("XML budget overflow"))?,
    )?;
    budget.reserve(
        limits
            .issues
            .checked_mul(512)
            .ok_or_else(|| ReadError::invalid("Report budget overflow"))?,
    )?;
    let text = std::str::from_utf8(&original)
        .map_err(|_| ReadError::new(ErrorKind::InvalidXml, "LBRN XML must be UTF-8"))?;
    let xml = Document::parse_with_options(
        text,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: limits.xml_nodes,
            entity_resolver: None,
        },
    )
    .map_err(|error| ReadError::new(ErrorKind::InvalidXml, format!("Invalid LBRN XML: {error}")))?;
    checkpoint(cancel)?;
    let root = xml.root_element();
    if !root.has_tag_name("LightBurnProject") || root.tag_name().namespace().is_some() {
        return Err(ReadError::invalid("Not a LBRN project root"));
    }
    let format_version = match root.attribute("FormatVersion") {
        Some("0") => 0,
        Some("1") => 1,
        _ => {
            return Err(ReadError::new(
                ErrorKind::UnsupportedVersion,
                "Expected explicit LBRN FormatVersion 0 or 1",
            ))
        }
    };
    if root.attribute("Units").is_some_and(|s| s != "mm") {
        return Err(ReadError::new(
            ErrorKind::UnsupportedCoordinates,
            "Unverified LBRN units",
        ));
    }
    let mirror_x = boolean(root.attribute("MirrorX").unwrap_or("0"))?;
    let mirror_y = boolean(root.attribute("MirrorY").unwrap_or("0"))?;
    let mut context = Context {
        budget,
        bitmap_data: HashMap::new(),
        vertices: HashMap::new(),
        primitives: HashMap::new(),
        artwork: Vec::new(),
        groups: Vec::new(),
        layers: Vec::new(),
        report: Compatibility::default(),
        next_id: 0,
    };
    let mut objects = 0usize;
    // First pass is independent of definition order, including BackupPath tables.
    for node in root.descendants().filter(Node::is_element) {
        checkpoint(cancel)?;
        if node
            .ancestors()
            .take(limits.depth.saturating_add(2))
            .count()
            > limits.depth.saturating_add(1)
        {
            return Err(ReadError::new(
                ErrorKind::Limit,
                "LBRN XML nesting depth exceeded",
            ));
        }
        if node.tag_name().namespace().is_some()
            || node.attributes().any(|a| a.namespace().is_some())
        {
            return Err(ReadError::invalid(
                "Namespaced LBRN content is not supported",
            ));
        }
        if node.has_tag_name("Shape") {
            if node.attribute("Type") == Some("Bitmap") && is_artwork_node(node, root) {
                if let (Some(key), Some(data)) = (images::key(node), node.attribute("Data")) {
                    // A second definition makes a data-less copy ambiguous.
                    context
                        .bitmap_data
                        .entry(key)
                        .and_modify(|v| *v = None)
                        .or_insert(Some(data));
                }
            }
            objects += 1;
            if objects > limits.objects {
                return Err(ReadError::new(
                    ErrorKind::Limit,
                    "LBRN source object count exceeded",
                ));
            }
        }
        for (id_key, list_key, table) in [
            ("VertID", "VertList", &mut context.vertices),
            ("PrimID", "PrimList", &mut context.primitives),
        ] {
            let list = unique_child(node, list_key)?;
            if let (Some(id), Some(value)) = (
                node.attribute(id_key),
                list.map(plain_text)
                    .transpose()?
                    .filter(|s| !s.trim().is_empty()),
            ) {
                if id.is_empty() || table.insert(id, value).is_some() {
                    return Err(ReadError::invalid(
                        "Duplicate LBRN shared geometry definition",
                    ));
                }
            }
        }
    }
    for attr in root.attributes() {
        if attr.namespace().is_none()
            && (attr.name() == "Page0Name" || (attr.name() == "CurrentPage" && attr.value() == "0"))
        {
            continue;
        }
        if ![
            "AppVersion",
            "DeviceName",
            "FormatVersion",
            "Units",
            "MirrorX",
            "MirrorY",
            "MaterialHeight",
            "AskForSendName",
        ]
        .contains(&attr.name())
        {
            return Err(ReadError::new(
                ErrorKind::UnsupportedCoordinates,
                "Unrecognized global LBRN property may change source placement",
            ));
        }
    }
    for node in root.children().filter(Node::is_element) {
        checkpoint(cancel)?;
        match node.tag_name().name() {
            "CutSetting" | "CutSetting_Img" => context.layer(node)?,
            "Shape" => context.shape(node, None, Affine::IDENTITY, false)?,
            "XForm"|"Transform"|"Origin"|"Units" => return Err(ReadError::new(ErrorKind::UnsupportedCoordinates,"Unverified global LBRN coordinate element")),
            "Thumbnail"|"UIPrefs"|"Notes"|"VariableText" => context.issue(IssueKind::MetadataPreserved,node,"Non-artwork project metadata retained in original; no variables or UI preferences are applied"),
            _ => context.issue(
                IssueKind::UnsupportedContent,
                node,
                "Project metadata/feature retained only in original",
            ),
        }
    }
    // Missing layers are explicit, never created with executable default settings.
    for artwork in &context.artwork {
        let index = artwork.layer_index;
        let kind = if matches!(artwork.geometry, ArtworkGeometry::Bitmap { .. }) {
            LayerKind::Image
        } else {
            LayerKind::Vector
        };
        if !context
            .layers
            .iter()
            .any(|l| l.index == index && l.kind == kind)
        {
            context.report.push(
                IssueKind::UnsupportedContent,
                root.range(),
                format!("Source layer {index} has no matching {:?} settings; artwork remains unassigned",kind),
                limits.issues,
            );
        }
    }
    let mut source_bounds: Option<Rect> = None;
    for artwork in &context.artwork {
        checkpoint(cancel)?;
        let bounds = geometry::bounds(&artwork.geometry, artwork.transform);
        if [bounds.x0, bounds.y0, bounds.x1, bounds.y1]
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 1e9)
        {
            return Err(ReadError::invalid(
                "Transformed artwork bounds outside finite limits",
            ));
        }
        source_bounds = Some(source_bounds.map_or(bounds, |old| old.union(bounds)));
    }
    let source_to_document = source_bounds.map_or(Affine::IDENTITY, |b| {
        // Normalize the whole drawing once, preserving relative positions between groups.
        let (sx, tx) = if mirror_x { (-1., b.x1) } else { (1., -b.x0) };
        let (sy, ty) = if mirror_y { (1., -b.y0) } else { (-1., b.y1) };
        Affine::new([sx, 0., 0., sy, tx, ty])
    });
    context.issue(IssueKind::ExtentRelativePlacement,root,"Placement is relative to supported artwork extent; absolute LBRN page origin is not imported");
    context.issue(
        IssueKind::LaserSettingsNotApplied,
        root,
        "Device-specific settings are not applied by the reader",
    );
    let Context {
        artwork,
        groups,
        layers,
        report,
        ..
    } = context;
    let app_version = root.attribute("AppVersion").map(str::to_string);
    Ok(LbrnProject {
        original: Arc::clone(&original),
        source_sha256,
        format_version,
        app_version,
        layers,
        groups,
        artwork,
        compatibility: report,
        source_bounds,
        source_to_document,
    })
}

fn cut_index(node: Node<'_, '_>) -> Result<Option<u32>> {
    node.attribute("CutIndex")
        .map(|index| {
            index
                .parse::<u32>()
                .map_err(|_| ReadError::invalid("Invalid CutIndex"))
        })
        .transpose()
}

fn boolean(value: &str) -> Result<bool> {
    match value {
        "0" | "False" | "false" => Ok(false),
        "1" | "True" | "true" => Ok(true),
        _ => Err(ReadError::invalid("Invalid LBRN boolean")),
    }
}
pub(super) fn plain_text<'a, 'input>(node: Node<'a, 'input>) -> Result<&'a str> {
    if node.children().any(|n| !n.is_text()) || node.children().filter(Node::is_text).count() > 1 {
        return Err(ReadError::invalid(
            "Mixed XML content in LBRN geometry list",
        ));
    }
    Ok(node.text().unwrap_or(""))
}
fn unique_child<'a, 'input>(
    node: Node<'a, 'input>,
    name: &str,
) -> Result<Option<Node<'a, 'input>>> {
    let mut children = node.children().filter(|n| n.has_tag_name(name));
    let first = children.next();
    if children.next().is_some() {
        return Err(ReadError::invalid(format!("Duplicate Lbrn {name}")));
    }
    Ok(first)
}
fn is_artwork_node<'a, 'input>(mut node: Node<'a, 'input>, root: Node<'a, 'input>) -> bool {
    while let Some(parent) = node.parent_element() {
        if parent == root {
            return true;
        }
        let Some(group) = parent.parent_element() else {
            return false;
        };
        if !parent.has_tag_name("Children")
            || !group.has_tag_name("Shape")
            || group.attribute("Type") != Some("Group")
        {
            return false;
        }
        node = group;
    }
    false
}

struct Context<'input, 'limit> {
    budget: Budget<'limit>,
    bitmap_data: HashMap<(&'input str, &'input str), Option<&'input str>>,
    vertices: HashMap<&'input str, &'input str>,
    primitives: HashMap<&'input str, &'input str>,
    artwork: Vec<SourceArtwork>,
    groups: Vec<SourceGroup>,
    layers: Vec<SourceLayer>,
    report: Compatibility,
    next_id: usize,
}
impl Context<'_, '_> {
    fn issue(&mut self, kind: IssueKind, node: Node<'_, '_>, message: &str) {
        self.report
            .push(kind, node.range(), message, self.budget.limits.issues);
    }
    fn layer(&mut self, node: Node<'_, '_>) -> Result<()> {
        let mut settings = BTreeMap::new();
        for a in node.attributes() {
            settings.insert(format!("@{}", a.name()), a.value().to_owned());
        }
        for child in node.children().filter(Node::is_element) {
            let value = child
                .attribute("Value")
                .or_else(|| child.text())
                .unwrap_or("");
            if settings
                .insert(child.tag_name().name().to_owned(), value.to_owned())
                .is_some()
            {
                return Err(ReadError::invalid("Duplicate LBRN layer setting"));
            }
        }
        let index = settings
            .get("index")
            .or_else(|| settings.get("@index"))
            .ok_or_else(|| ReadError::invalid("Missing LBRN layer index"))?
            .parse::<u32>()
            .map_err(|_| ReadError::invalid("Invalid LBRN layer index"))?;
        let kind = if node.has_tag_name("CutSetting_Img") {
            LayerKind::Image
        } else {
            LayerKind::Vector
        };
        if self
            .layers
            .iter()
            .any(|l| l.index == index && l.kind == kind)
        {
            return Err(ReadError::invalid("Duplicate LBRN layer identity"));
        }
        let visible = !settings
            .get("hide")
            .map(|v| boolean(v))
            .transpose()?
            .unwrap_or(false);
        let output_enabled = settings
            .get("doOutput")
            .map(|v| boolean(v))
            .transpose()?
            .unwrap_or(true);
        let name = settings.get("name").cloned().unwrap_or_default();
        if !visible || !output_enabled {
            self.issue(IssueKind::SourceLayerState,node,"Source layer is hidden or output-disabled; retain this state until an explicit operator action");
        }
        self.layers.push(SourceLayer {
            index,
            kind,
            name,
            visible,
            output_enabled,
            tool: index >= 30,
            settings,
            source_range: node.range(),
        });
        Ok(())
    }
    fn shape(
        &mut self,
        node: Node<'_, '_>,
        parent: Option<usize>,
        ancestor: Affine,
        inherited_reference: bool,
    ) -> Result<()> {
        checkpoint(self.budget.cancel)?;
        let id = self.next_id;
        self.next_id += 1;
        let local = geometry::transform(node)?;
        let transform = ancestor * local;
        geometry::validate_transform(transform)?;
        let kind = node
            .attribute("Type")
            .ok_or_else(|| ReadError::invalid("LBRN shape has no Type"))?;
        let allowed = match kind {
            "Group" => &["Type", "CutIndex"][..],
            "Rect" => &["Type", "CutIndex", "W", "H", "Cr"][..],
            "Ellipse" => &["Type", "CutIndex", "Rx", "Ry", "CutOrder"][..],
            "Path" => &["Type", "CutIndex", "VertID", "PrimID"][..],
            "Text" => &["Type", "CutIndex", "Str", "Font", "H", "HasBackupPath"][..],
            "Bitmap" => &["Type", "CutIndex", "W", "H", "Data", "File", "SourceHash"][..],
            _ => &[][..],
        };
        let mut reference = inherited_reference;
        for attr in node.attributes() {
            let neutral_bitmap = kind == "Bitmap"
                && match attr.name() {
                    "Gamma" => path::finite(attr.value()).is_ok_and(|v| v == 1.),
                    "Contrast" | "Brightness" | "EnhanceAmount" | "EnhanceRadius"
                    | "EnhanceDenoise" => path::finite(attr.value()).is_ok_and(|v| v == 0.),
                    _ => false,
                };
            // The supplied contour already accounts for layout, including welding.
            let layout = kind == "Text"
                && match attr.name() {
                    "LS" | "LnS" => path::finite(attr.value()).is_ok(),
                    "Ah" | "Av" => matches!(attr.value(), "0" | "1" | "2"),
                    "Weld" | "Italic" | "OldWidth" | "OldCentering" | "Bend" | "BendDistort" => {
                        boolean(attr.value()).is_ok()
                    }
                    "BendPX" | "BendPY" => path::finite(attr.value()).is_ok(),
                    _ => false,
                };
            if attr.name() == "CutOrder" && attr.value().parse::<u32>().is_ok() {
                self.issue(
                    IssueKind::UnsupportedContent,
                    node,
                    "Per-shape cut order is not transferred",
                );
                continue;
            }
            if neutral_bitmap || layout {
                continue;
            }
            if !allowed.contains(&attr.name()) {
                reference = true;
                self.issue(
                    IssueKind::AppearanceNotApplied,
                    node,
                    "Unrecognized shape property retained in original; preview is reference-only",
                );
            }
        }
        for child in node.children().filter(Node::is_element) {
            let known = child.has_tag_name("XForm")
                || match kind {
                    "Group" => child.has_tag_name("Children"),
                    "Path" => ["V", "P", "VertList", "PrimList"].contains(&child.tag_name().name()),
                    "Text" => child.has_tag_name("BackupPath"),
                    "Bitmap" => child.has_tag_name("Data"),
                    _ => false,
                };
            if !known {
                reference = true;
                self.issue(
                    IssueKind::AppearanceNotApplied,
                    child,
                    "Unrecognized shape feature retained in original; preview is reference-only",
                );
            }
        }
        if kind == "Group" {
            // A group index is not a replacement for the individual child layers.
            reference |= cut_index(node)?.is_some_and(|index| index >= 30);
            self.groups.push(SourceGroup {
                id,
                parent,
                transform,
                source_range: node.range(),
            });
            let children = unique_child(node, "Children")?
                .ok_or_else(|| ReadError::invalid("Group has no Children"))?;
            for child in children.children().filter(Node::is_element) {
                if child.has_tag_name("Shape") {
                    self.shape(child, Some(id), transform, reference)?;
                } else {
                    self.issue(
                        IssueKind::UnsupportedContent,
                        child,
                        "Unsupported group member retained only in original",
                    );
                }
            }
            return Ok(());
        }
        if !matches!(kind, "Rect" | "Ellipse" | "Path" | "Text" | "Bitmap") {
            self.issue(
                IssueKind::UnsupportedContent,
                node,
                "Unsupported shape retained only in original",
            );
            return Ok(());
        }
        let layer_index =
            cut_index(node)?.ok_or_else(|| ReadError::invalid("Artwork has no CutIndex"))?;
        let mut artwork_transform = transform;
        let geometry = match kind {
            "Rect" | "Ellipse" => geometry::analytic(node, kind)?,
            "Path" => ArtworkGeometry::Path(self.path(node)?),
            "Text" => {
                let Some(backup) = unique_child(node, "BackupPath")? else {
                    self.issue(
                        IssueKind::UnsupportedContent,
                        node,
                        "Text has no supplied outline; no font substitution performed",
                    );
                    return Ok(());
                };
                if cut_index(backup)?.is_some_and(|index| index != layer_index)
                    || backup.attribute("Type").is_some_and(|kind| kind != "Path")
                    || backup.attributes().any(|a| match a.name() {
                        "Type" | "CutIndex" | "VertID" | "PrimID" => false,
                        "CutOrder" => {
                            a.value().parse::<u32>().is_err()
                                || node.attribute("CutOrder") != Some(a.value())
                        }
                        _ => true,
                    })
                    || backup.children().filter(Node::is_element).any(|n| {
                        !matches!(
                            n.tag_name().name(),
                            "XForm" | "V" | "P" | "VertList" | "PrimList"
                        )
                    })
                {
                    reference = true;
                    self.issue(
                        IssueKind::AppearanceNotApplied,
                        backup,
                        "Ambiguous text outline layer or appearance",
                    );
                }
                if unique_child(backup, "XForm")?.is_some() {
                    let outline = geometry::transform(backup)?;
                    // LightBurn 2.1.04 can bake all ancestors into the outline.
                    // Keep local outlines and independent legacy offsets relative.
                    artwork_transform = if outline != local
                        && unique_child(node, "XForm")?.is_some()
                        && geometry::matches_serialized_transform(outline, transform)
                    {
                        outline
                    } else {
                        ancestor * outline
                    };
                }
                geometry::validate_transform(artwork_transform)?;
                self.issue(
                    IssueKind::OutlineConversion,
                    node,
                    "Text uses supplied outline geometry; editable font layout is not recreated",
                );
                ArtworkGeometry::Path(self.path(backup)?)
            }
            "Bitmap" => {
                let shared =
                    images::key(node).and_then(|key| self.bitmap_data.get(&key).copied().flatten());
                if shared.is_none()
                    && node
                        .attribute("File")
                        .is_some_and(|name| !name.trim().is_empty())
                    && !node.has_attribute("Data")
                    && !node.children().any(|n| n.has_tag_name("Data"))
                {
                    self.issue(
                        IssueKind::UnsupportedContent,
                        node,
                        "Omitted external or ambiguous bitmap without unique embedded pixels",
                    );
                    return Ok(());
                }
                match images::decode(node, shared, &mut self.budget) {
                    Ok((bitmap, appearance_review)) => {
                        if appearance_review {
                            reference = true;
                            self.issue(IssueKind::AppearanceNotApplied,node,"Image color/orientation metadata requires review; encoded source is unchanged");
                        }
                        bitmap
                    }
                    Err(error) if error.kind == ErrorKind::UnsupportedContent => {
                        self.issue(
                            IssueKind::UnsupportedContent,
                            node,
                            "Unsupported embedded bitmap encoding retained in original",
                        );
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                }
            }
            _ => unreachable!(),
        };
        self.budget.reserve(std::mem::size_of::<SourceArtwork>())?;
        let rounded_outline =
            geometry::rounded_outline(&geometry, artwork_transform, &mut self.budget)?;
        if rounded_outline.is_some() {
            self.issue(
                IssueKind::RoundedConversion,
                node,
                "Rounded rectangle converted to cubics within 0.001 mm",
            );
        }
        self.artwork.push(SourceArtwork {
            rounded_outline,
            id,
            parent,
            layer_index,
            transform: artwork_transform,
            geometry,
            source_range: node.range(),
            text: if kind == "Text" {
                node.attribute("Str").map(str::to_string)
            } else {
                None
            },
            reference_only: reference || layer_index >= 30,
        });
        Ok(())
    }
    fn path(&mut self, node: Node<'_, '_>) -> Result<kurbo::BezPath> {
        let list = |name| {
            unique_child(node, name)?
                .map(plain_text)
                .transpose()
                .map(|n| n.filter(|s| !s.trim().is_empty()))
        };
        let vertices = if let Some(local) = list("VertList")? {
            Some(local)
        } else if let Some(id) = node.attribute("VertID") {
            Some(
                *self
                    .vertices
                    .get(id)
                    .ok_or_else(|| ReadError::invalid("Dangling shared LBRN geometry ID"))?,
            )
        } else {
            None
        };
        let prims = if let Some(local) = list("PrimList")? {
            Some(local)
        } else if let Some(id) = node.attribute("PrimID") {
            Some(
                *self
                    .primitives
                    .get(id)
                    .ok_or_else(|| ReadError::invalid("Dangling shared LBRN geometry ID"))?,
            )
        } else {
            None
        };
        let (path, unused_control) = path::decode(node, vertices, prims, &mut self.budget)?;
        if unused_control {
            self.issue(
                IssueKind::UnsupportedContent,
                node,
                "Unused partial control on linear closed path",
            );
        }
        Ok(path)
    }
}
