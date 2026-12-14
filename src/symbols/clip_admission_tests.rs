//! Offline, licensed-source and adversarial clipping regressions.
use super::*;

fn cancel() -> AtomicBool {
    AtomicBool::new(false)
}
fn paths(body: &str) -> Result<Vec<BezPath>, String> {
    iconify_paths(
        body,
        [0.0, 0.0, 20.0, 10.0],
        IconTransform::default(),
        &cancel(),
    )
}
fn entry(body: &str) -> SymbolEntry {
    let mut entry = SymbolCatalog::builtins()
        .get("sparkline:arrow")
        .unwrap()
        .clone();
    entry.source = SymbolSource::Iconify {
        body: body.into(),
        view_box: [0.0, 0.0, 20.0, 10.0],
        transform: IconTransform::default(),
    };
    entry
}
fn body(clip: &str, drawing: &str) -> String {
    format!("<defs><clipPath id='c'>{clip}</clipPath></defs><g clip-path='url(#c)'>{drawing}</g>")
}
fn no_clip(body: &str) -> String {
    body.replace("clip-path='url(#c)'", "")
        .replace("clip-path=\"url(#SVGDMFyGe9Y)\"", "")
}

fn assert_rendered_interior_matches(body: &str, paths: &[BezPath], view_box: [f64; 4], name: &str) {
    let [_, _, w, h] = view_box;
    let frame = |body: &str| {
        format!(
            "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 {w} {h}'><rect width='{w}' height='{h}' fill='white'/>{body}</svg>"
        )
    };
    let rule = if body.contains("evenodd") {
        "evenodd"
    } else {
        "nonzero"
    };
    let converted = paths
        .iter()
        .map(|p| format!("<path fill='black' fill-rule='{rule}' d='{}'/>", p.to_svg()))
        .collect::<String>();
    let source = crate::svg_io::render(&frame(body), 256, 256).unwrap();
    let output = crate::svg_io::render(&frame(&converted), 256, 256).unwrap();
    let mut stable = 0;
    for y in 1usize..255 {
        for x in 1usize..255 {
            let i = (y * 256 + x) * 4;
            let value = source[i];
            if value != 0 && value != 255 {
                continue;
            }
            // Exclude only the source raster's one-pixel antialias boundary band.
            if !(y - 1..=y + 1)
                .all(|yy| (x - 1..=x + 1).all(|xx| source[(yy * 256 + xx) * 4] == value))
            {
                continue;
            }
            stable += 1;
            assert!(
                output[i].abs_diff(value) <= 3,
                "{name}: interior pixel{x},{y}"
            );
        }
    }
    assert!(
        stable > 50_000,
        "{name}: insufficient stable interior oracle pixels"
    );
}

#[test]
fn all_nineteen_real_symbols_preserve_visible_contours_provenance_and_twenty_mm_size() {
    let records: Vec<serde_json::Value> = serde_json::from_str(include_str!(
        "../../fixtures/symbol-clipping/at-icons-clipped.json"
    ))
    .unwrap();
    assert_eq!(records.len(), 19);
    for record in records {
        let name = record["name"].as_str().unwrap();
        let body = record["body"].as_str().unwrap();
        let view_box = [
            0.0,
            0.0,
            record["width"].as_f64().unwrap_or(16.0),
            record["height"].as_f64().unwrap_or(16.0),
        ];
        let reference = no_clip(body);
        let original = iconify_paths(body, view_box, IconTransform::default(), &cancel())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let expected =
            iconify_paths(&reference, view_box, IconTransform::default(), &cancel()).unwrap();
        assert!(!original.is_empty(), "{name}");
        assert_eq!(
            original.len(),
            expected.len(),
            "clip definitions must not become paths: {name}"
        );
        let visible = kurbo::Rect::new(0.0, 0.0, view_box[2], view_box[3]);
        for path in &original {
            let b = path.bounding_box();
            assert!(
                b.x0 >= -1e-10
                    && b.y0 >= -1e-10
                    && b.x1 <= visible.x1 + 1e-10
                    && b.y1 <= visible.y1 + 1e-10,
                "{name}: {b:?}"
            );
        }
        if expected
            .iter()
            .all(|p| visible.contains_rect(p.bounding_box()))
        {
            assert_eq!(original, expected, "contained curves changed: {name}");
        }
        assert_rendered_interior_matches(body, &original, view_box, name);
        let mut entry = entry(body);
        entry.source = SymbolSource::Iconify {
            body: body.into(),
            view_box,
            transform: IconTransform::default(),
        };
        entry.stored.content_sha256 = digest(body.as_bytes());
        assert_eq!(entry.thumbnail_rgba(&cancel()).unwrap().len(), 80 * 80 * 4);
        let stored = entry.stored.clone();
        let mut catalog = SymbolCatalog::builtins();
        catalog.entries.insert(stored.id.clone(), entry);
        let proposal = catalog.place(&stored.id, 20.0, &cancel()).unwrap();
        assert_eq!(proposal.stored, stored);
        assert!(
            (proposal.footprint_mm[0].max(proposal.footprint_mm[1]) - 20.0).abs() < 1e-10,
            "{name}"
        );
    }
}

#[test]
fn local_rectangle_proof_preserves_holes_group_transforms_and_aliases() {
    let drawing = "<path fill-rule='evenodd' d='M2 2H18V8H2Z M7 3H13V7H7Z'/>";
    let source = body("<rect width='20' height='10'/>", drawing);
    let got = paths(&source).unwrap();
    assert_eq!(got, paths(drawing).unwrap());
    assert_eq!(got.len(), 1, "clip rectangle must not be emitted");
    assert_eq!(
        got[0]
            .elements()
            .iter()
            .filter(|p| matches!(p, kurbo::PathEl::MoveTo(_)))
            .count(),
        2
    );
    let pixels = entry(&source).thumbnail_rgba(&cancel()).unwrap();
    assert_eq!(
        &pixels[(40 * 80 + 40) * 4..(40 * 80 + 40) * 4 + 4],
        &[255, 255, 255, 255]
    );
    let transformed = String::from(
        "<defs><clipPath id='c' transform='translate(4 2)'><rect width='12' height='8'/></clipPath></defs><g transform='translate(30 20) rotate(90)' clip-path='url(#c)'><path d='M5 3H8V5H5Z'/></g>",
    );
    assert_eq!(
        paths(&transformed).unwrap(),
        paths(&no_clip(&transformed)).unwrap()
    );
    let nested = format!("<g transform='translate(4 3)'>{source}</g>");
    let alias = IconTransform {
        horizontal_flip: true,
        vertical_flip: true,
        rotate: 1,
    };
    assert_eq!(
        iconify_paths(&nested, [0.0, 0.0, 20.0, 10.0], alias, &cancel()).unwrap(),
        iconify_paths(&no_clip(&nested), [0.0, 0.0, 20.0, 10.0], alias, &cancel()).unwrap()
    );
    let bbox = "<defs><clipPath id='c' clipPathUnits='objectBoundingBox'><rect width='1' height='1'/></clipPath></defs><path clip-path='url(#c)' d='M2 2H10V8H2Z'/>";
    assert_eq!(paths(bbox).unwrap(), paths(&no_clip(bbox)).unwrap());
}

#[test]
fn effective_rectangle_clips_trim_contours_and_other_cases_remain_explicit() {
    let source = body(
        "<rect width='5' height='10'/>",
        "<rect width='10' height='10' fill='red'/>",
    );
    let clipped = paths(&source).unwrap();
    assert_eq!(clipped.len(), 1);
    assert_eq!(
        clipped[0].bounding_box(),
        kurbo::Rect::new(0.0, 0.0, 5.0, 10.0)
    );
    for (transform, expected) in [
        ("translate(2 1)", kurbo::Rect::new(2.0, 1.0, 7.0, 9.0)),
        (
            "translate(18 1) rotate(90)",
            kurbo::Rect::new(10.0, 1.0, 18.0, 6.0),
        ),
    ] {
        let clipped_body = body(
            "<rect width='5' height='8'/>",
            "<rect width='10' height='8'/>",
        );
        let transformed = format!("<g transform='{transform}'>{clipped_body}</g>");
        let output = paths(&transformed).unwrap();
        assert_eq!(output.len(), 1);
        let bounds = output[0].bounding_box();
        assert!(
            (bounds.x0 - expected.x0).abs() < 1e-10
                && (bounds.y0 - expected.y0).abs() < 1e-10
                && (bounds.x1 - expected.x1).abs() < 1e-10
                && (bounds.y1 - expected.y1).abs() < 1e-10,
            "{transform}: {bounds:?}"
        );
        assert_rendered_interior_matches(&transformed, &output, [0., 0., 20., 10.], transform);
    }
    let pixels = entry(&source).thumbnail_rgba(&cancel()).unwrap();
    assert_eq!(
        &pixels[(40 * 80 + 14) * 4..(40 * 80 + 14) * 4 + 4],
        &[255, 0, 0, 255]
    );
    assert_eq!(
        &pixels[(40 * 80 + 30) * 4..(40 * 80 + 30) * 4 + 4],
        &[255, 255, 255, 255]
    );
    for source in [
        body("<circle cx='10' cy='5' r='5'/>","<rect x='8' y='4' width='2' height='2'/>"),
        body("<path d='M0 0H20V10H0Z M4 2H16V8H4Z' clip-rule='evenodd'/>","<rect width='20' height='10'/>"),
        body("<rect width='20' height='10'/>","<path d='M2 2L10 5' fill='none' stroke='black'/>"),
        "<defs><clipPath id='a'><rect width='20' height='10'/></clipPath><clipPath id='c' clip-path='url(#a)'><rect width='20' height='10'/></clipPath></defs><g clip-path='url(#c)'><rect x='2' y='2' width='5' height='5'/></g>".into(),
    ] {assert!(paths(&source).is_err(),"{source}");}
    let outer = body("<rect width='20' height='10'/>", &source);
    assert!(
        paths(&outer).is_err(),
        "duplicate identifiers remain invalid"
    );
}

#[test]
fn clip_reference_graph_rejects_missing_external_duplicate_and_cyclic_targets() {
    for source in [
        "<g clip-path='url(https://example.invalid/c.svg#c)'><path d='M0 0H1V1Z'/></g>",
        "<g clip-path='url(#missing)'><path d='M0 0H1V1Z'/></g>",
        "<path id='c' d='M0 0H1V1Z'/><g clip-path='url(#c)'/>",
        "<defs><clipPath id='c'><rect width='20' height='10'/></clipPath><clipPath id='c'/></defs><g clip-path='url(#c)'/>",
        "<defs><clipPath id='c' clip-path='url(#c)'><rect width='20' height='10'/></clipPath></defs><g clip-path='url(#c)'/>",
        "<defs><clipPath id='c'><use href='#c'/></clipPath></defs><g clip-path='url(#c)'/>",
        "<defs><clipPath id='c' clip-path='url(#a)'/><clipPath id='a' clip-path='url(#c)'/></defs><g clip-path='url(#c)'/>",
        "<defs><clipPath id='c'><use href='#missing'/></clipPath></defs><g clip-path='url(#c)'/>",
    ] {
        assert!(
            entry(source).thumbnail_rgba(&cancel()).is_err(),
            "display: {source}"
        );
        assert!(paths(source).is_err(), "placement: {source}");
    }
    let mut source = String::from("<defs><clipPath id='c'>");
    source.push_str(&"<g>".repeat(34));
    source.push_str("<rect width='20' height='10'/>");
    source.push_str(&"</g>".repeat(34));
    source.push_str("</clipPath></defs><g clip-path='url(#c)'/>");
    assert!(paths(&source).is_err());
    let source = body("<rect width='20' height='10'/>", "<path d='M2 2H10V8H2Z'/>");
    let cancelled = AtomicBool::new(true);
    assert!(iconify_paths(
        &source,
        [0., 0., 20., 10.],
        IconTransform::default(),
        &cancelled
    )
    .is_err());
    assert!(entry(&source).thumbnail_rgba(&cancelled).is_err());
}
