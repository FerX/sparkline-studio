//! PDF worker proposals and native adoption. All callers run off the UI thread.
mod process;
#[cfg(test)]
#[path = "../pdf-runtime/src/test_pdf.rs"]
pub(crate) mod test_pdf;
#[cfg(test)]
mod tests;
#[path = "../pdf-runtime/src/protocol.rs"]
pub(crate) mod wire;
use crate::document::{Document, Geometry, ImportedFormat, ImportedSource, Object, Op};
use crate::placement::AffinePlacement;
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Debug)]
pub(crate) struct Proposal {
    pub source_sha256: String,
    pub pages: Vec<Page>,
    pub pixels: u64,
}
#[derive(Debug)]
pub(crate) struct Page {
    pub index: usize,
    pub size_mm: Option<[f64; 2]>,
    pub objects: Vec<Object>,
    pub groups: Vec<wire::SourceGroup>,
    pub text_glyphs: usize,
    pub invisible_text_glyphs: usize,
    pub issues: Vec<String>,
    pub selected: bool,
    pub thumbnail: Option<Vec<u8>>,
}
impl Page {
    pub fn counts(&self) -> (usize, usize) {
        let images = self
            .objects
            .iter()
            .filter(|o| matches!(o.geometry, Geometry::Image { .. }))
            .count();
        (self.objects.len() - images, images)
    }
}
pub(crate) fn read(
    bytes: Vec<u8>,
    cancel: &AtomicBool,
    progress: impl FnMut(usize, usize),
) -> Result<Proposal, String> {
    let worker = process::bundled_worker(cancel)?;
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let frame = process::run(
        &worker,
        bytes,
        cancel,
        progress,
        std::time::Duration::from_secs(120),
    )?;
    convert(frame, &hash, cancel)
}
fn cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("PDF import cancelled".into())
    } else {
        Ok(())
    }
}
fn ops(source: Vec<wire::Op>, size: [f64; 2]) -> Result<Vec<Op>, String> {
    let point = |p: [f64; 2]| -> Result<[f64; 2], String> {
        if p.iter().any(|v| !v.is_finite() || v.abs() > 1e9) {
            return Err("Invalid PDF path coordinates".into());
        }
        Ok([p[0] / size[0], p[1] / size[1]])
    };
    source
        .into_iter()
        .map(|op| {
            Ok(match op {
                wire::Op::M(a) => Op::M(point(a)?),
                wire::Op::L(a) => Op::L(point(a)?),
                wire::Op::Q(a, b) => Op::Q(point(a)?, point(b)?),
                wire::Op::C(a, b, c) => Op::C(point(a)?, point(b)?, point(c)?),
                wire::Op::Z => Op::Z,
            })
        })
        .collect()
}
fn validate_source_groups(groups: &[wire::SourceGroup], objects: usize) -> Result<(), String> {
    if groups.len() > 4096 {
        return Err("PDF structural group budget exceeded".into());
    }
    let mut stack: Vec<&wire::SourceGroup> = Vec::new();
    let mut ends = std::collections::HashMap::new();
    for (index, group) in groups.iter().enumerate() {
        if group.id != index + 1
            || group.start > group.end
            || group.end > objects
            || group.name.len() > 1024
            || !["form", "marked_content"].contains(&group.kind.as_str())
        {
            return Err("Invalid PDF structural group identity or range".into());
        }
        while stack
            .last()
            .is_some_and(|parent| Some(parent.id) != group.parent)
        {
            stack.pop();
        }
        if group.parent != stack.last().map(|g| g.id)
            || stack.len() >= 30
            || stack
                .last()
                .is_some_and(|p| group.start < p.start || group.end > p.end)
            || ends
                .get(&group.parent)
                .is_some_and(|end| group.start < *end)
        {
            return Err("PDF structural groups cross or exceed supported nesting".into());
        }
        ends.insert(group.parent, group.end);
        stack.push(group);
    }
    Ok(())
}
fn native_page(
    source: wire::Page,
    hash: &str,
    pixels: &mut u64,
    elements: &mut usize,
    objects: &mut usize,
    cancel: &AtomicBool,
) -> Result<Page, String> {
    if source.issues.len() > 32
        || source.issues.iter().any(|s| s.len() > 2048)
        || source.text_glyphs > wire::MAX_INSTRUCTIONS
        || source.invisible_text_glyphs > wire::MAX_INSTRUCTIONS
    {
        return Err("PDF report diagnostics exceed protocol limits".into());
    }
    if !source.issues.is_empty() && !source.objects.is_empty() {
        return Err("PDF worker returned partial artwork for a failed page".into());
    }
    let mut page = Page {
        index: source.index,
        size_mm: source.size_mm,
        objects: Vec::new(),
        groups: source.groups,
        text_glyphs: source.text_glyphs,
        invisible_text_glyphs: source.invisible_text_glyphs,
        issues: source.issues,
        selected: false,
        thumbnail: None,
    };
    if !page.issues.is_empty() {
        return Ok(page);
    }
    let size = page.size_mm.ok_or("PDF page dimensions are missing")?;
    if size
        .iter()
        .any(|v| !v.is_finite() || *v <= 0. || *v > 100_000.)
    {
        return Err("PDF report page dimensions are invalid".into());
    }
    if size
        .iter()
        .any(|v| *v > crate::document::MAX_PAGE_DIMENSION_MM)
    {
        page.issues
            .push("PDF page exceeds the native 10,000 mm limit; original scale retained".into());
        return Ok(page);
    }
    validate_source_groups(&page.groups, source.objects.len())?;
    let mut doc = Document::default();
    doc.set_page_size(size)?;
    for (index, artwork) in source.objects.into_iter().enumerate() {
        cancelled(cancel)?;
        *objects += 1;
        if *objects > wire::MAX_OBJECTS {
            return Err("PDF report object budget exceeded".into());
        }
        let text = match artwork {
            wire::Artwork::Path {
                ops: source,
                fill,
                even_odd,
                stroke,
                stroke_width_mm,
                text_outline,
            } => {
                *elements = elements
                    .checked_add(source.len())
                    .ok_or("PDF path budget overflow")?;
                if *elements > wire::MAX_ELEMENTS
                    || source.is_empty()
                    || !matches!(source[0], wire::Op::M(_))
                    || !stroke_width_mm.is_finite()
                    || stroke_width_mm < 0.
                    || (stroke.is_some() != (stroke_width_mm > 0.))
                    || (fill.is_none() && stroke.is_none())
                {
                    return Err("PDF report path is invalid or exceeds its budget".into());
                }
                if source.len() > crate::document::MAX_PATH_OPERATIONS {
                    page.issues
                        .push("PDF path exceeds the native editable path limit".into());
                    return Ok(page);
                }
                doc.add(
                    &format!(
                        "PDF {} {}",
                        if text_outline { "text" } else { "path" },
                        index + 1
                    ),
                    Geometry::Path {
                        ops: ops(source, size)?,
                    },
                    [0., 0.],
                    size,
                );
                let object = doc.objects.last_mut().unwrap();
                object.color = stroke.or(fill).unwrap();
                object.fill = fill;
                object.stroke_width_mm = stroke_width_mm;
                object.source_fill_rule = even_odd.then_some(crate::fill::FillRule::EvenOdd);
                text_outline
            }
            wire::Artwork::Image {
                width,
                height,
                rgba_base64,
                pixel_to_mm,
            } => {
                let count = u64::from(width) * u64::from(height);
                *pixels = pixels
                    .checked_add(count)
                    .ok_or("PDF pixel budget overflow")?;
                if width == 0
                    || height == 0
                    || *pixels > wire::MAX_PIXELS
                    || rgba_base64.len() > (count as usize * 4).div_ceil(3) * 4
                {
                    return Err("PDF report image exceeds its pixel budget".into());
                }
                let rgba = STANDARD
                    .decode(rgba_base64)
                    .map_err(|_| "Invalid PDF image encoding")?;
                if rgba.len() != count as usize * 4 {
                    return Err("PDF image byte length does not match its dimensions".into());
                }
                let [a, b, c, d, e, f] = pixel_to_mm;
                let x = a.hypot(b);
                let y = c.hypot(d);
                if !x.is_finite() || !y.is_finite() || x == 0. || y == 0. {
                    return Err("Invalid PDF image source scale".into());
                }
                let placement = AffinePlacement::new([a / x, b / x, c / y, d / y, e, f])?;
                doc.add(
                    &format!("PDF image {}", index + 1),
                    Geometry::Image {
                        width,
                        height,
                        rgba: Arc::new(rgba),
                    },
                    [0., 0.],
                    [x * f64::from(width), y * f64::from(height)],
                );
                let object = doc.objects.last_mut().unwrap();
                object.placement = placement;
                object.stroke_width_mm = 0.;
                false
            }
        };
        let object = doc.objects.last_mut().unwrap();
        object.processing_assigned = false;
        object.imported_source = Some(ImportedSource {
            format: ImportedFormat::Pdf,
            source_sha256: hash.into(),
            element_id: Some(format!(
                "page:{}/{}:{}",
                page.index + 1,
                if text { "text" } else { "object" },
                index + 1
            )),
            group_ids: page
                .groups
                .iter()
                .filter(|group| group.start <= index && index < group.end)
                .map(|group| format!("{}:{}:{}", group.kind, group.name, group.id))
                .collect(),
        });
    }
    if let Err(error) = doc.validate() {
        page.issues.push(format!(
            "PDF content cannot be represented without alteration: {error}"
        ));
        return Ok(page);
    }
    #[cfg(test)]
    let thumbnail_started = std::time::Instant::now();
    if doc.objects.len() <= 2000 {
        page.thumbnail = crate::svg_io::export(&doc)
            .ok()
            .filter(|svg| svg.len() <= crate::svg_io::MAX_SVG_BYTES)
            .and_then(|svg| crate::svg_io::render(&svg, 192, 192).ok());
    }
    #[cfg(test)]
    if std::env::var_os("SPARKLINE_PDF_PROFILE").is_some() {
        eprintln!(
            "PDF page {} thumbnail: {:?}",
            page.index + 1,
            thumbnail_started.elapsed()
        );
    }
    page.objects = doc.objects;
    page.selected = true;
    Ok(page)
}
pub(crate) fn convert(
    frame: wire::Frame,
    expected_hash: &str,
    cancel: &AtomicBool,
) -> Result<Proposal, String> {
    let wire::Frame::Report {
        version,
        source_sha256,
        decoded_pixels,
        pages,
    } = frame
    else {
        return Err("PDF worker did not return a report".into());
    };
    if decoded_pixels > wire::MAX_PIXELS {
        return Err("PDF worker exceeded its decode budget".into());
    }
    if version != wire::VERSION
        || source_sha256 != expected_hash
        || source_sha256.len() != 64
        || pages.is_empty()
        || pages.len() > 64
    {
        return Err("PDF report identity or page count is invalid".into());
    }
    let (mut pixels, mut elements, mut objects) = (0, 0, 0);
    let mut result = Vec::new();
    for (index, page) in pages.into_iter().enumerate() {
        cancelled(cancel)?;
        if page.index != index {
            return Err("PDF page order or identity is invalid".into());
        }
        result.push(native_page(
            page,
            &source_sha256,
            &mut pixels,
            &mut elements,
            &mut objects,
            cancel,
        )?);
    }
    if pixels > decoded_pixels {
        return Err("PDF report understates decoded image usage".into());
    }
    Ok(Proposal {
        source_sha256,
        pages: result,
        pixels: decoded_pixels,
    })
}
/// Complete immutable proposal, preserving Page-local coordinates and source ordering.
pub(crate) struct Adopted {
    pub document: Document,
    pub selection: Vec<u64>,
    pub pages: usize,
    pub vectors: usize,
    pub images: usize,
    pub glyphs: usize,
}
#[cfg(test)]
fn prepare_selected(
    document: &Document,
    proposal: Proposal,
    cancel: &AtomicBool,
) -> Result<Adopted, String> {
    prepare_selected_at(document, proposal, cancel, None)
}

pub(crate) fn prepare_selected_at(
    document: &Document,
    proposal: Proposal,
    cancel: &AtomicBool,
    paste_center: Option<[f64; 2]>,
) -> Result<Adopted, String> {
    document.validate()?;
    for page in &proposal.pages {
        for object in &page.objects {
            if object.imported_source.as_ref().is_none_or(|s| {
                s.source_sha256 != proposal.source_sha256 || s.format != ImportedFormat::Pdf
            }) {
                return Err("PDF proposal provenance changed before adoption".into());
            }
        }
    }
    cancelled(cancel)?;
    let mut draft = document.upgraded_copy()?;
    let mut ids = Vec::new();
    let (mut pages, mut vectors, mut images, mut glyphs) = (0, 0, 0, 0);
    let mut first = None;
    for page in proposal.pages.into_iter().filter(|p| p.selected) {
        cancelled(cancel)?;
        if !page.issues.is_empty() {
            return Err("An unsupported PDF page was selected; no partial import adopted".into());
        }
        validate_source_groups(&page.groups, page.objects.len())?;
        let size = page.size_mm.ok_or("PDF page size is missing")?;
        // File imports keep the source page. A paste translates the whole page
        // as a group without rescaling individual shapes or changing provenance.
        let (page_id, translation) = if let Some([x, y]) = paste_center {
            let mut bounds: Option<kurbo::Rect> = None;
            for object in &page.objects {
                cancelled(cancel)?;
                let b = object.bounds();
                bounds = Some(bounds.map_or(b, |rect| rect.union(b)));
            }
            let step = 10. * pages as f64;
            (
                draft.active_page,
                bounds.map(|rect| {
                    let center = rect.center();
                    [x + step - center.x, y + step - center.y]
                }),
            )
        } else {
            let origin = crate::workspace_canvas::suggest_page_origin(&draft, draft.active_job);
            (
                draft.add_page(
                    draft.active_job,
                    &format!("PDF page {}", page.index + 1),
                    size,
                    origin,
                )?,
                None,
            )
        };
        first.get_or_insert(page_id);
        draft.set_active_page(page_id)?;
        pages += 1;
        glyphs += page.text_glyphs;
        let first_member = ids.len();
        for mut source in page.objects {
            cancelled(cancel)?;
            if let Some(delta) = translation {
                source.placement = source.placement.translate_world(delta)?;
            }
            let expected = source.path();
            let id = draft.add(
                &source.name,
                source.geometry.clone(),
                source.origin,
                source.size,
            );
            let layer = draft.active_layer_id();
            let object = draft.objects.last_mut().unwrap();
            *object = Object {
                id,
                layer_id: layer,
                location: page_id.into(),
                ..source
            };
            if object.path() != expected {
                return Err("PDF native adoption changed source geometry".into());
            }
            if matches!(object.geometry, Geometry::Image { .. }) {
                images += 1;
            } else {
                vectors += 1;
            }
            ids.push(id);
        }
        let members = &ids[first_member..];
        if !members.is_empty() {
            let container =
                draft.create_group(page_id, &format!("PDF page {}", page.index + 1), members)?;
            let mut groups = std::collections::HashMap::new();
            for group in page.groups {
                cancelled(cancel)?;
                if group.start == group.end {
                    continue;
                }
                let parent = group
                    .parent
                    .map(|id| {
                        groups
                            .get(&id)
                            .copied()
                            .ok_or("PDF parent group was not adopted")
                    })
                    .transpose()?
                    .unwrap_or(container);
                let id = draft.create_subgroup(
                    page_id,
                    &format!("PDF {} {}", group.kind, group.name),
                    &members[group.start..group.end],
                    Some(parent),
                )?;
                groups.insert(group.id, id);
            }
        }
    }
    if let Some(first) = first {
        draft.set_active_page(first)?;
    }
    cancelled(cancel)?;
    draft.validate()?;
    Ok(Adopted {
        document: draft,
        selection: ids,
        pages,
        vectors,
        images,
        glyphs,
    })
}
