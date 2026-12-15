//! Sheet planning and one undoable proposal for reviewed polyhedra.
mod illustration;
use crate::{
    box_host::{fits_usable_area, usable_page_area, CUT_PALETTE_KEY, PAGE_MARGIN_MM},
    carton_host::{normalized, place_on_layer, FOLD_PALETTE_KEY},
    commands::Proposal,
    document::{
        ArtworkLocation, ArtworkNestingRole, ArtworkProcessingPolicy, Document, POLYHEDRON_VERSION,
    },
};
pub(crate) use illustration::sheet_svg;
use kurbo::BezPath;
use sparkline_box_design::{
    polyhedron::{bounds, Design, Model, Sample, V},
    CancellationToken,
};
const GAP: f64 = 3.;
#[derive(Clone, Debug)]
pub(crate) struct Placement {
    pub part: usize,
    pub page: usize,
    pub offset: V,
    pub rotate: bool,
}
impl Placement {
    pub fn map(&self, p: V) -> V {
        orient(p, self.rotate) + self.offset
    }
}
fn orient(p: V, rotate: bool) -> V {
    if rotate {
        V(-p.1, p.0, 0.)
    } else {
        p
    }
}
#[derive(Clone, Debug)]
pub(crate) struct Layout {
    pub placed: Vec<Placement>,
    pub size: [f64; 2],
    pub pages: usize,
}
pub(crate) fn outline(model: &Model, i: usize) -> &[V] {
    if let Some(net) = &model.net {
        &net.cut
    } else {
        &model.panels.as_ref().unwrap().parts[i].cut
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct FitFailure {
    pub part: usize,
    pub size: [f64; 2],
    pub grain_prevents_rotation: bool,
}
pub(crate) fn layout(m: &Model, size: [f64; 2]) -> Result<Layout, FitFailure> {
    let area = usable_page_area(size);
    let mut placed = vec![];
    let (mut x, mut y, mut h, mut page) = (0., 0., 0f64, 0);
    for part in 0..m.panels.as_ref().map_or(1, |p| p.parts.len()) {
        let poly = outline(m, part);
        let [lo, hi] = bounds(poly.iter().copied());
        let mut dims = [hi.0 - lo.0, hi.1 - lo.1];
        let rotate = !fits_usable_area(dims, area);
        if rotate {
            let rotated_fits = fits_usable_area([dims[1], dims[0]], area);
            if m.design.wood && m.design.grain || !rotated_fits {
                return Err(FitFailure {
                    part,
                    size: dims,
                    grain_prevents_rotation: rotated_fits,
                });
            }
            dims.swap(0, 1);
        }
        if x + dims[0] > area[0] + 1e-8 {
            x = 0.;
            y += h + GAP;
            h = 0.;
        }
        if y + dims[1] > area[1] + 1e-8 {
            x = 0.;
            y = 0.;
            h = 0.;
            page += 1;
        }
        let min = bounds(poly.iter().map(|&p| orient(p, rotate)))[0];
        placed.push(Placement {
            part,
            page,
            rotate,
            offset: V(x + PAGE_MARGIN_MM, y + PAGE_MARGIN_MM, 0.) - min,
        });
        h = h.max(dims[1]);
        x += dims[0] + GAP;
    }
    Ok(Layout {
        placed,
        size,
        pages: page + 1,
    })
}
pub(crate) fn is_prototype(design: &Design) -> bool {
    design.wood && design.sample == Sample::Full
}
pub(crate) fn piece_name(m: &Model, i: usize) -> String {
    m.panels.as_ref().map_or_else(String::new, |p| {
        let part = &p.parts[i];
        if let Some(f) = part.face {
            format!("F{}", f + 1)
        } else {
            format!(
                "{}{}",
                if p.key.is_some() { "K" } else { "J" },
                part.brace.unwrap() + 1
            )
        }
    })
}
pub(crate) struct Labels {
    pub title: String,
    pub prototype: String,
    pub cut: String,
    pub fold: String,
}
pub(crate) fn propose(
    source: &Document,
    m: &Model,
    sheets: &Layout,
    labels: Labels,
    cancel: &CancellationToken,
) -> Result<Proposal, String> {
    let title = if is_prototype(&m.design) {
        if labels.prototype.trim().is_empty() {
            return Err("Missing prototype label".into());
        }
        format!("{} · {}", labels.prototype, labels.title)
    } else {
        labels.title
    };
    if source.version < POLYHEDRON_VERSION {
        return Err("Save the project in the current format first".into());
    }
    source.validate()?;
    let mut doc = source.clone();
    let job = doc.active_job;
    let mut selection = vec![];
    let mut first = None;
    for page in 0..sheets.pages {
        if cancel.is_cancelled() {
            return Err("Cancelled".into());
        }
        let name = format!("{title} · {}", page + 1);
        let mut unique = name.clone();
        let mut i = 2;
        while doc
            .pages
            .iter()
            .any(|p| p.job_id == job && p.name == unique)
        {
            unique = format!("{name} ({i})");
            i += 1;
        }
        let pos = crate::workspace_canvas::suggest_page_origin(&doc, job);
        let pid = doc.add_page(job, &unique, sheets.size, pos)?;
        doc.pages.last_mut().unwrap().polyhedron = Some(m.design.clone());
        first.get_or_insert(pid);
        for placed in sheets.placed.iter().filter(|q| q.page == page) {
            let path = |points: &[V], closed: bool| {
                let mut p = BezPath::new();
                for (i, &v) in points.iter().enumerate() {
                    let v = placed.map(v);
                    if i == 0 {
                        p.move_to((v.0, v.1));
                    } else {
                        p.line_to((v.0, v.1));
                    }
                }
                if closed {
                    p.close_path();
                }
                p
            };
            let tag = piece_name(m, placed.part);
            let group = format!("{unique} {tag}").trim().to_owned();
            let mut members = vec![];
            let mut add = |paths: Vec<BezPath>, key, role, label: &str| -> Result<(), String> {
                let layer = doc.resolve_palette_layer(key)?;
                let name = format!("{group} · {label}");
                let id = place_on_layer(
                    &mut doc,
                    &name,
                    normalized(&paths, [0., 0.], label)?,
                    layer,
                    key,
                    ArtworkLocation::Page(pid),
                    role,
                )?;
                let obj = doc
                    .objects
                    .iter_mut()
                    .find(|o| o.id == id)
                    .ok_or("Missing polyhedron artwork")?;
                obj.processing_assigned = false;
                obj.processing_policy = ArtworkProcessingPolicy::LineOnly;
                members.push(id);
                Ok(())
            };
            add(
                vec![path(outline(m, placed.part), true)],
                CUT_PALETTE_KEY,
                ArtworkNestingRole::Material,
                &labels.cut,
            )?;
            if let Some(n) = &m.net {
                add(
                    n.folds.iter().map(|s| path(s, false)).collect(),
                    FOLD_PALETTE_KEY,
                    ArtworkNestingRole::Follower,
                    &labels.fold,
                )?;
            }
            doc.create_group(pid, &group, &members)?;
            if first == Some(pid) {
                selection.extend(members);
            }
        }
    }
    doc.set_active_page(first.ok_or("Missing page")?)?;
    doc.validate()?;
    Ok(Proposal {
        document: doc,
        selection,
    })
}
