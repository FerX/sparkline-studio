//! Non-processing assembly references; no artwork or controller commands are emitted.
use crate::{
    box_host::PreparedBoxGeometry,
    document::{ReferenceLabel, ReferencePolyline, ReferenceSheet},
};
use sparkline_box_design::{BoxDefinition, CancellationToken, PanelRole};

const INK: [u8; 3] = [71, 56, 39];
const BLUE: [u8; 3] = [0, 124, 170];
const MAX_POINTS: usize = 500_000;

pub(crate) struct SheetText {
    pub title: String,
    pub subtitle: String,
    pub notes: [String; 3],
    pub components: String,
    pub component_hint: String,
    pub overview_hint: String,
}

struct Part {
    code: String,
    paths: Vec<Vec<[f64; 2]>>,
    center: [f64; 2],
}

fn checkpoint(cancel: &CancellationToken, work: &mut usize, added: usize) -> Result<(), String> {
    *work = work
        .checked_add(added)
        .ok_or("Assembly sheet resource overflow")?;
    if cancel.is_cancelled() {
        return Err("Assembly sheet generation cancelled".into());
    }
    if *work > MAX_POINTS {
        return Err("Assembly sheet point budget exceeded".into());
    }
    Ok(())
}

fn line(points: Vec<[f64; 2]>, color: [u8; 3], width_mm: f64) -> ReferencePolyline {
    ReferencePolyline {
        points,
        color,
        width_mm,
    }
}

fn label(position: [f64; 2], text: impl Into<String>, height_mm: f64) -> ReferenceLabel {
    ReferenceLabel {
        position,
        text: text.into(),
        height_mm,
        color: BLUE,
    }
}

fn sheet(owner: &str, index: usize, title: &str) -> ReferenceSheet {
    ReferenceSheet {
        id: format!("{owner}/reference/{index}"),
        owner_id: owner.into(),
        name: title.into(),
        size_mm: [297., 210.],
        polylines: Vec::new(),
        labels: vec![label([12., 12.], title, 6.)],
    }
}

/// Build the legacy exploded overview and paginated part keys on the generation worker.
pub(crate) fn prepare(
    prepared: &PreparedBoxGeometry,
    definition: &BoxDefinition,
    text: &SheetText,
    cancel: &CancellationToken,
) -> Result<Vec<ReferenceSheet>, String> {
    let panels = &prepared.publication.proposal.panels;
    if panels.is_empty() {
        return Err("Assembly sheet has no cutting parts".into());
    }
    let owner = &prepared.publication.proposal.operation_id;
    let gap = definition
        .width
        .max(definition.depth)
        .max(definition.height)
        * 0.18;
    let mut work = 0usize;
    let mut parts = Vec::with_capacity(panels.len());
    for (index, panel) in panels.iter().enumerate() {
        checkpoint(cancel, &mut work, 0)?;
        let frame = panel
            .assembly_frame
            .as_ref()
            .ok_or("Assembly sheet needs an explicit part frame")?;
        validate_frame(frame)?;
        let loops = prepared
            .display_subpaths(&panel.id)
            .ok_or("Assembly sheet has no prepared cutting paths")?;
        let lid = matches!(
            panel.role,
            PanelRole::LidBottom
                | PanelRole::LidTop
                | PanelRole::LidSide
                | PanelRole::LidBrim
                | PanelRole::LidFang
                | PanelRole::LidSupport
                | PanelRole::Handle
        );
        let wall = matches!(
            panel.role,
            PanelRole::FrontWall | PanelRole::BackWall | PanelRole::LeftWall | PanelRole::RightWall
        );
        let local_center = [
            (panel.bounds.min_x + panel.bounds.max_x) * 0.5,
            (panel.bounds.min_y + panel.bounds.max_y) * 0.5,
        ];
        let center3 = map(frame, local_center, definition.thickness * 0.5);
        let offset = [
            if wall {
                gap * (center3[0] / definition.width * 2. - 1.)
            } else {
                0.
            },
            if wall {
                gap * (center3[1] / definition.depth * 2. - 1.)
            } else {
                0.
            },
            if lid {
                gap
            } else if panel.role == PanelRole::Floor {
                -gap
            } else {
                0.
            },
        ];
        let project = |p: [f64; 3]| {
            [
                (p[0] + offset[0] - p[1] - offset[1]) * 3_f64.sqrt() * 0.5,
                (p[0] + offset[0] + p[1] + offset[1]) * 0.5 - p[2] - offset[2],
            ]
        };
        let mut paths = Vec::new();
        for path in loops {
            checkpoint(cancel, &mut work, path.len().saturating_mul(6))?;
            for z in [0., definition.thickness] {
                paths.push(path.iter().map(|p| project(map(frame, *p, z))).collect());
            }
            for p in path.iter().take(path.len().saturating_sub(1)) {
                paths.push(vec![
                    project(map(frame, *p, 0.)),
                    project(map(frame, *p, definition.thickness)),
                ]);
            }
        }
        let prefix = if panel.role == PanelRole::BackingStrip {
            'B'
        } else {
            'P'
        };
        parts.push(Part {
            code: format!("{prefix}{:02}", index + 1),
            paths,
            center: project(center3),
        });
    }
    let mut overview = sheet(owner, 0, &text.title);
    overview.labels.push(label([12., 20.], &text.subtitle, 3.));
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    for p in parts.iter().flat_map(|part| &part.paths).flatten() {
        for axis in 0..2 {
            min[axis] = min[axis].min(p[axis]);
            max[axis] = max[axis].max(p[axis]);
        }
    }
    let scale = (260. / (max[0] - min[0]).max(1.)).min(120. / (max[1] - min[1]).max(1.));
    let xy = |p: [f64; 2]| {
        [
            (297. - (max[0] - min[0]) * scale) * 0.5 + (p[0] - min[0]) * scale,
            28. + (p[1] - min[1]) * scale,
        ]
    };
    for part in &parts {
        for path in &part.paths {
            overview
                .polylines
                .push(line(path.iter().map(|p| xy(*p)).collect(), INK, 0.25));
        }
    }
    for right in [false, true] {
        let mut labels: Vec<_> = parts
            .iter()
            .filter(|part| (xy(part.center)[0] >= 148.5) == right)
            .collect();
        labels.sort_by(|a, b| a.center[1].total_cmp(&b.center[1]));
        for (index, part) in labels.iter().enumerate() {
            let target = [
                if right { 281. } else { 16. },
                32. + (index as f64 + 0.5) * 112. / labels.len().max(1) as f64,
            ];
            overview
                .polylines
                .push(line(vec![xy(part.center), target], BLUE, 0.2));
            overview.labels.push(label(
                [if right { 267. } else { 16. }, target[1]],
                &part.code,
                3.,
            ));
        }
    }
    for (y, note) in [198., 202., 206.].into_iter().zip(&text.notes) {
        overview.labels.push(label([12., y], note, 2.6));
    }
    let mut sheets = vec![overview];
    // The legacy overview embeds small keys up to12 parts; larger families get
    // dedicated readable component sheets, never arbitrarily shrunken thumbnails.
    if panels.len() <= 12 {
        add_keys(
            &mut sheets[0],
            prepared,
            &parts,
            0,
            panels.len(),
            true,
            cancel,
            &mut work,
        )?;
    } else {
        sheets[0]
            .labels
            .push(label([12., 168.], &text.overview_hint, 4.));
        for start in (0..panels.len()).step_by(12) {
            let mut page = sheet(
                owner,
                sheets.len(),
                &format!(
                    "{} — {}/{}",
                    text.components,
                    start / 12 + 1,
                    panels.len().div_ceil(12)
                ),
            );
            page.labels
                .push(label([12., 22.], &text.component_hint, 3.));
            add_keys(
                &mut page,
                prepared,
                &parts,
                start,
                (start + 12).min(panels.len()),
                false,
                cancel,
                &mut work,
            )?;
            sheets.push(page);
        }
    }
    Ok(sheets)
}

#[allow(clippy::too_many_arguments)]
fn add_keys(
    sheet: &mut ReferenceSheet,
    prepared: &PreparedBoxGeometry,
    parts: &[Part],
    start: usize,
    end: usize,
    compact: bool,
    cancel: &CancellationToken,
    work: &mut usize,
) -> Result<(), String> {
    let count = end - start;
    let columns = if compact { count.min(6) } else { 3 };
    let row_height = if compact {
        28_f64.min(38. / count.div_ceil(columns) as f64)
    } else {
        40.
    };
    let cell_width = if compact { 273. / columns as f64 } else { 91. };
    for (index, part) in parts.iter().enumerate().take(end).skip(start) {
        let panel = &prepared.publication.proposal.panels[index];
        let slot = index - start;
        let origin = [
            12. + (slot % columns) as f64 * cell_width,
            if compact { 155. } else { 30. } + (slot / columns) as f64 * row_height,
        ];
        let scale = ((cell_width - 9.) / (panel.bounds.max_x - panel.bounds.min_x).max(1.))
            .min((row_height - 12.) / (panel.bounds.max_y - panel.bounds.min_y).max(1.));
        for path in prepared
            .display_subpaths(&panel.id)
            .ok_or("Component sheet has no cut geometry")?
        {
            checkpoint(cancel, work, path.len())?;
            sheet.polylines.push(line(
                path.iter()
                    .map(|p| {
                        [
                            origin[0] + (p[0] - panel.bounds.min_x) * scale,
                            origin[1] + (p[1] - panel.bounds.min_y) * scale,
                        ]
                    })
                    .collect(),
                INK,
                0.25,
            ));
        }
        sheet.labels.push(label(
            [origin[0], origin[1] + row_height - 5.],
            format!("{} · ×1", part.code),
            2.8,
        ));
        if !compact {
            sheet.labels.push(label(
                [origin[0], origin[1] + row_height - 1.],
                format!(
                    "{:.2} × {:.2} mm",
                    panel.bounds.max_x - panel.bounds.min_x,
                    panel.bounds.max_y - panel.bounds.min_y
                ),
                2.6,
            ));
        }
    }
    Ok(())
}

fn map(frame: &sparkline_box_design::AssemblyFrameV1, p: [f64; 2], z: f64) -> [f64; 3] {
    std::array::from_fn(|axis| {
        frame.origin[axis] + frame.u[axis] * p[0] + frame.v[axis] * p[1] + frame.n[axis] * z
    })
}
fn validate_frame(frame: &sparkline_box_design::AssemblyFrameV1) -> Result<(), String> {
    let dot = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    let cross = [
        frame.u[1] * frame.v[2] - frame.u[2] * frame.v[1],
        frame.u[2] * frame.v[0] - frame.u[0] * frame.v[2],
        frame.u[0] * frame.v[1] - frame.u[1] * frame.v[0],
    ];
    if frame.version != sparkline_box_design::AssemblyFrameV1::VERSION
        || !frame
            .origin
            .iter()
            .chain(&frame.u)
            .chain(&frame.v)
            .chain(&frame.n)
            .all(|v| v.is_finite())
        || [frame.u, frame.v, frame.n]
            .iter()
            .any(|a| (dot(*a, *a) - 1.).abs() > 1e-9)
        || dot(frame.u, frame.v).abs() > 1e-9
        || dot(frame.u, frame.n).abs() > 1e-9
        || dot(frame.v, frame.n).abs() > 1e-9
        || dot(cross, frame.n) < 1. - 1e-9
    {
        return Err("Assembly reference requires a finite rigid right-handed frame".into());
    }
    Ok(())
}
