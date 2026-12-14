//! PDF structure belongs to pdf-writer; all geometric tokens stay f64 millimetres.
use super::*;
use crate::document::{Geometry, Object};
use flate2::{write::ZlibEncoder, Compression};
use kurbo::{PathEl, Point};
use pdf_writer::{Name, Pdf, Primitive, Ref, TextStr};
use std::{collections::HashMap, fmt::Write as _, sync::atomic::Ordering};
#[derive(Clone, Copy)]
struct Number(f64);
impl Primitive for Number {
    fn write(self, buf: &mut pdf_writer::Buf) {
        buf.extend(self.0.to_string().bytes());
    }
}
fn compress(bytes: &[u8], cancel: &AtomicBool) -> Result<Vec<u8>, String> {
    let mut e = ZlibEncoder::new(Vec::new(), Compression::fast());
    for chunk in bytes.chunks(65536) {
        checkpoint(cancel)?;
        e.write_all(chunk).map_err(|e| e.to_string())?;
    }
    e.finish().map_err(|e| e.to_string())
}
fn name(value: &str) -> String {
    let mut s = String::new();
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || b"_-".contains(&b) {
            s.push(b as char);
        } else {
            write!(s, "#{b:02X}").unwrap();
        }
    }
    if s.is_empty() {
        s.push_str("Group");
    }
    s
}
fn numbers(values: &[f64], operation: &str, out: &mut String) -> Result<(), String> {
    for v in values {
        if !v.is_finite() || v.abs() > 1e12 {
            return Err("PDF coordinates exceed supported finite bounds".into());
        }
        write!(out, "{v} ").unwrap();
    }
    writeln!(out, "{operation}").unwrap();
    Ok(())
}
fn vector(
    object: &Object,
    out: &mut String,
    cancel: &AtomicBool,
    elements: &mut usize,
) -> Result<(), String> {
    let mut current = Point::ZERO;
    let mut start = Point::ZERO;
    out.push_str("q\n0 J 0 j 4 M\n");
    numbers(&object.color.map(|v| f64::from(v) / 255.), "RG", out)?;
    if let Some(fill) = object.fill {
        numbers(&fill.map(|v| f64::from(v) / 255.), "rg", out)?;
    }
    numbers(&[object.stroke_width_mm], "w", out)?;
    for el in object.path().elements() {
        *elements += 1;
        if *elements > 2_000_000 {
            return Err("PDF export exceeds its 2 million path element limit".into());
        }
        if (*elements).is_multiple_of(256) {
            checkpoint(cancel)?;
        }
        match *el {
            PathEl::MoveTo(p) => {
                numbers(&[p.x, p.y], "m", out)?;
                current = p;
                start = p;
            }
            PathEl::LineTo(p) => {
                numbers(&[p.x, p.y], "l", out)?;
                current = p;
            }
            PathEl::QuadTo(q, p) => {
                let a = current + (q - current) * (2. / 3.);
                let b = p + (q - p) * (2. / 3.);
                numbers(&[a.x, a.y, b.x, b.y, p.x, p.y], "c", out)?;
                current = p;
            }
            PathEl::CurveTo(a, b, p) => {
                numbers(&[a.x, a.y, b.x, b.y, p.x, p.y], "c", out)?;
                current = p;
            }
            PathEl::ClosePath => {
                out.push_str("h\n");
                current = start;
            }
        }
        if out.len() > MAX_BYTES {
            return Err("PDF page content exceeds its limit".into());
        }
    }
    let stroke = object.stroke_width_mm > 0.;
    let fill = object.fill.is_some();
    out.push_str(match (fill, stroke, object.uses_even_odd_fill()) {
        (true, true, true) => "B*\n",
        (true, true, false) => "B\n",
        (true, false, true) => "f*\n",
        (true, false, false) => "f\n",
        (false, true, _) => "S\n",
        _ => "n\n",
    });
    out.push_str("Q\n");
    Ok(())
}
fn image(
    pdf: &mut Pdf,
    id: Ref,
    mask: Ref,
    object: &Object,
    cancel: &AtomicBool,
    pixels: &mut u64,
) -> Result<(), String> {
    let Geometry::Image {
        width,
        height,
        rgba,
    } = &object.geometry
    else {
        return Err("Expected PDF raster source".into());
    };
    *pixels += u64::from(*width) * u64::from(*height);
    if *pixels > 64_000_000 {
        return Err("PDF export exceeds its 64 megapixel raster limit".into());
    }
    let mut rgb = Vec::with_capacity(rgba.len() / 4 * 3);
    let mut alpha = Vec::with_capacity(rgba.len() / 4);
    let mut opaque = true;
    for chunk in rgba.chunks(65536) {
        checkpoint(cancel)?;
        for px in chunk.chunks_exact(4) {
            rgb.extend_from_slice(&px[..3]);
            alpha.push(px[3]);
            opaque &= px[3] == 255;
        }
    }
    let rgb = compress(&rgb, cancel)?;
    {
        let mut stream = pdf.stream(id, &rgb);
        stream
            .pair(Name(b"Type"), Name(b"XObject"))
            .pair(Name(b"Subtype"), Name(b"Image"))
            .pair(Name(b"Width"), *width as i32)
            .pair(Name(b"Height"), *height as i32)
            .pair(Name(b"BitsPerComponent"), 8)
            .pair(Name(b"ColorSpace"), Name(b"DeviceRGB"))
            .pair(Name(b"Filter"), Name(b"FlateDecode"))
            .pair(Name(b"Interpolate"), false);
        if !opaque {
            stream.pair(Name(b"SMask"), mask);
        }
    }
    if !opaque {
        let alpha = compress(&alpha, cancel)?;
        let mut stream = pdf.stream(mask, &alpha);
        stream
            .pair(Name(b"Type"), Name(b"XObject"))
            .pair(Name(b"Subtype"), Name(b"Image"))
            .pair(Name(b"Width"), *width as i32)
            .pair(Name(b"Height"), *height as i32)
            .pair(Name(b"BitsPerComponent"), 8)
            .pair(Name(b"ColorSpace"), Name(b"DeviceGray"))
            .pair(Name(b"Filter"), Name(b"FlateDecode"));
    }
    Ok(())
}
pub(super) fn encode(
    doc: &Document,
    plan: &Plan,
    cancel: &AtomicBool,
    progress: &Progress,
) -> Result<Vec<u8>, String> {
    let mut pdf = Pdf::new();
    pdf.set_version(1, 7);
    let root = Ref::new(1);
    let tree = Ref::new(2);
    let mut next = Ref::new(3);
    let refs: Vec<_> = plan.pages.iter().map(|_| next.bump()).collect();
    pdf.catalog(root).pages(tree);
    pdf.pages(tree)
        .kids(refs.iter().copied())
        .count(refs.len() as i32);
    let objects: HashMap<_, _> = doc.objects.iter().map(|o| (o.id, o)).collect();
    let mut chains: HashMap<u64, Vec<_>> = HashMap::new();
    for g in &doc.groups {
        for id in &g.member_ids {
            chains.entry(*id).or_default().push(g);
        }
    }
    let mut images = HashMap::new();
    let mut pixels = 0;
    let mut elements = 0;
    let mut total_content = 0;
    for (index, page) in plan.pages.iter().enumerate() {
        checkpoint(cancel)?;
        let [w, h] = [
            page.bounds.width() * 72. / 25.4,
            page.bounds.height() * 72. / 25.4,
        ];
        if !w.is_finite() || !h.is_finite() || w <= 0. || h <= 0. {
            return Err("PDF page has invalid physical dimensions".into());
        }
        let unit = (w.max(h) / 14400.).max(1.);
        if unit > 75000. {
            return Err("PDF page exceeds the physical format limit".into());
        }
        let scale = 72. / 25.4 / unit;
        let mut content = String::new();
        numbers(
            &[
                scale,
                0.,
                0.,
                -scale,
                -page.bounds.x0 * scale,
                (page.bounds.y0 + page.bounds.height()) * scale,
            ],
            "cm",
            &mut content,
        )?;
        let mut resources = Vec::new();
        let mut open: Vec<u64> = Vec::new();
        for id in &page.ids {
            checkpoint(cancel)?;
            let object = objects[id];
            let chain = chains.get(id).map_or(&[][..], Vec::as_slice);
            let common = open
                .iter()
                .zip(chain)
                .take_while(|(id, g)| **id == g.id)
                .count();
            for _ in common..open.len() {
                content.push_str("EMC\n");
            }
            open.truncate(common);
            for g in &chain[common..] {
                writeln!(content, "/{} BMC", name(&g.name)).unwrap();
                open.push(g.id);
            }
            if matches!(object.geometry, Geometry::Image { .. }) {
                let image_id = if let Some(id) = images.get(id) {
                    *id
                } else {
                    let image_id = next.bump();
                    let mask = next.bump();
                    image(&mut pdf, image_id, mask, object, cancel, &mut pixels)?;
                    images.insert(*id, image_id);
                    image_id
                };
                let image_name = format!("I{id}");
                resources.push((image_name.clone(), image_id));
                let a = object.placement.to_affine()
                    * kurbo::Affine::new([
                        object.size[0],
                        0.,
                        0.,
                        -object.size[1],
                        object.origin[0],
                        object.origin[1] + object.size[1],
                    ]);
                content.push_str("q\n");
                numbers(&a.as_coeffs(), "cm", &mut content)?;
                writeln!(content, "/{image_name} Do\nQ").unwrap();
            } else {
                vector(object, &mut content, cancel, &mut elements)?;
            }
            if content.len() > MAX_BYTES || pdf.len() > MAX_BYTES {
                return Err("PDF output exceeds the 384 MiB limit".into());
            }
        }
        for _ in open {
            content.push_str("EMC\n");
        }
        total_content += content.len();
        if total_content > MAX_BYTES {
            return Err("PDF content exceeds the 384 MiB limit".into());
        }
        let content_id = next.bump();
        let data = compress(content.as_bytes(), cancel)?;
        pdf.stream(content_id, &data)
            .pair(Name(b"Filter"), Name(b"FlateDecode"));
        {
            let mut p = pdf.indirect(refs[index]).dict();
            p.pair(Name(b"SparkLinePageName"), TextStr(&page.name))
                .pair(Name(b"Type"), Name(b"Page"))
                .pair(Name(b"Parent"), tree)
                .pair(Name(b"Contents"), content_id)
                .pair(Name(b"UserUnit"), Number(unit));
            {
                let mut a = p.insert(Name(b"MediaBox")).array();
                for v in [0., 0., w / unit, h / unit] {
                    a.item(Number(v));
                }
            }
            let mut r = p.insert(Name(b"Resources")).dict();
            let mut x = r.insert(Name(b"XObject")).dict();
            for (name, id) in &resources {
                x.pair(Name(name.as_bytes()), *id);
            }
        }
        progress.completed.store(index + 1, Ordering::Relaxed);
    }
    let info = next.bump();
    pdf.document_info(info)
        .title(TextStr(&doc.name))
        .creator(TextStr("SparkLine Studio"));
    checkpoint(cancel)?;
    let bytes = pdf.finish();
    if bytes.len() > MAX_BYTES {
        return Err("PDF output exceeds the 384 MiB limit".into());
    }
    Ok(bytes)
}
