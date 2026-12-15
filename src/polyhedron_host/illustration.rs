//! A separate print illustration. Do not send annotations through the production exporter.
use super::{outline, piece_name, Layout, Model, V};
use std::fmt::Write;

pub(crate) fn sheet_svg(m: &Model, sheets: &Layout, page: usize) -> Result<String, String> {
    if page >= sheets.pages {
        return Err("Invalid sample page".into());
    }
    let [w, h] = sheets.size;
    let (purpose, caption) = if super::is_prototype(&m.design) {
        ("unverified-prototype", "Prototype · ")
    } else {
        ("illustration", "")
    };
    let mut out = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}mm" height="{h}mm" viewBox="0 0 {w} {h}" data-sparkline-purpose="{purpose}"><title>{caption}1:1 · {}/{}</title>"#,
        page + 1,
        sheets.pages
    );
    let font = (m.mesh.edge * 0.055).min(3.);
    for part in sheets.placed.iter().filter(|p| p.page == page) {
        let xy = |p: V| {
            let v = part.map(p);
            format!("{:.9} {:.9}", v.0, v.1)
        };
        let path = outline(m, part.part)
            .iter()
            .copied()
            .map(xy)
            .collect::<Vec<_>>()
            .join(" L");
        write!(
            out,
            r#"<g id="piece-{}"><path d="M{} Z" fill="none" stroke="black" stroke-width="0.22"/>"#,
            part.part + 1,
            path
        )
        .unwrap();
        let mut labels = vec![];
        if let Some(n) = &m.net {
            out.push_str(r#"<g id="folds" fill="none" stroke="teal" stroke-width="0.2" stroke-dasharray="1.5 0.9">"#);
            for &[a, b] in &n.folds {
                write!(out, r#"<path d="M{} L{}"/>"#, xy(a), xy(b)).unwrap();
            }
            out.push_str("</g>");
            for (i, p) in n.faces.iter().enumerate() {
                let center = V::mean(p);
                labels.push((center, format!("F{}", i + 1), font));
                for (j, &id) in m.mesh.by_face[i].iter().enumerate() {
                    if n.hinges.contains(&id) {
                        continue;
                    }
                    let mid = (p[j] + p[(j + 1) % p.len()]) * 0.5;
                    labels.push((
                        mid * 0.75 + center * 0.25,
                        format!("E{}", id + 1),
                        font * 0.72,
                    ));
                }
            }
        } else if let Some(panels) = &m.panels {
            let piece = &panels.parts[part.part];
            let shape = &piece.cut;
            let [lo, hi] = sparkline_box_design::polyhedron::bounds(shape.iter().copied());
            let mut height = font.min((hi.1 - lo.1) / 5.);
            let center = if let Some(face) = piece.face {
                let corners: Vec<_> = piece.corners.iter().map(|&i| shape[i]).collect();
                let center = V::mean(&corners);
                for (i, &e) in m.mesh.by_face[face].iter().enumerate() {
                    if panels.joints.contains(&e) {
                        let other = corners[(i + 1) % corners.len()];
                        // Do not put an edge code over the opening in the middle.
                        let offset = if panels.key.is_some() { 0.28 } else { 0.5 };
                        let mid = corners[i] * (1. - offset) + other * offset;
                        labels.push((
                            mid * 0.72 + center * 0.28,
                            format!("E{}", e + 1),
                            height * 0.72,
                        ));
                    }
                }
                center
            } else {
                let reach = panels
                    .key
                    .map_or_else(|| (piece.flat[1] - piece.flat[0]).len(), |k| k.reach);
                let angle = m.mesh.dihedral();
                height = height.min(reach * angle.sin() / 5.);
                V::mean(&[
                    V::default(),
                    V::X * reach,
                    V(angle.cos(), angle.sin(), 0.) * reach,
                ])
            };
            labels.push((center, piece_name(m, part.part), height));
        }
        out.push_str(r#"<g font-family="sans-serif" text-anchor="middle" fill="black">"#);
        for (at, label, height) in labels {
            let v = part.map(at);
            write!(
                out,
                r#"<text x="{}" y="{}" font-size="{}">{}</text>"#,
                v.0,
                v.1 + height * 0.34,
                height,
                label
            )
            .unwrap();
        }
        out.push_str("</g></g>");
    }
    out.push_str("</svg>");
    Ok(out)
}
