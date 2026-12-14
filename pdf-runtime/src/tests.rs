//! Synthetic in-memory PDFs exercise the real parser/interpreter and wire values.
use super::*;
use crate::protocol::{Artwork, Op};
use hayro_interpret::hayro_syntax::content::validate_import_content;
#[path = "test_pdf.rs"]
mod test_pdf;
use test_pdf::{fixture, pdf, stream};
fn extract(bytes: Vec<u8>) -> Vec<protocol::Page> {
    extract::document(bytes, |_, _| Ok(())).unwrap()
}
fn single(content: &str) -> protocol::Page {
    extract(fixture("", "", content, vec![])).remove(0)
}
fn clean(page: &protocol::Page) {
    assert!(page.issues.is_empty(), "{:?}", page.issues);
}
#[test]
fn exact_decimal_cubic_and_thin_fill_survive_published_backend() {
    let page = single(
        "1 0 0 1 12.34567890123 0 cm 1.23456789123 2.34567891234 m 56.12345678901 7.87654321098 98.76543210987 21.0987654321 123.45678901234 45.67890123456 c S 10 10 0.0000001 10 re f",
    );
    clean(&page);
    assert_eq!(page.objects.len(), 2);
    let mm = 25.4 / 72.;
    let h = 2000.123456789;
    let Artwork::Path { ops, .. } = &page.objects[0] else {
        panic!()
    };
    let Op::M(p) = ops[0] else { panic!() };
    assert!((p[0] - (1.23456789123 + 12.34567890123) * mm).abs() < 1e-12);
    assert!((p[1] - (h - 2.34567891234) * mm).abs() < 1e-12);
    let Op::C(a, b, c) = ops[1] else { panic!() };
    for (actual, expected) in [a, b, c].into_iter().zip([
        [56.12345678901, 7.87654321098],
        [98.76543210987, 21.0987654321],
        [123.45678901234, 45.67890123456],
    ]) {
        assert!((actual[0] - (expected[0] + 12.34567890123) * mm).abs() < 1e-12);
        assert!((actual[1] - (h - expected[1]) * mm).abs() < 1e-12);
    }
    let Artwork::Path {
        ops, fill, stroke, ..
    } = &page.objects[1]
    else {
        panic!()
    };
    assert_eq!(ops.len(), 5);
    assert!(fill.is_some() && stroke.is_none());
    let (Op::M(a), Op::L(b)) = (&ops[0], &ops[1]) else {
        panic!()
    };
    assert!(((b[0] - a[0]) - 1e-7 * mm).abs() < 1e-14);
}
#[test]
fn raw_crop_userunit_and_all_rotations_have_exact_physical_corners() {
    let mm = 2. * 25.4 / 72.;
    let w = (110.987654321 - 10.123456789) * mm;
    let h = (220.789012345 - 20.456789123) * mm;
    let expected = [
        [[0., h], [w, h], [w, 0.], [0., 0.]],
        [[0., 0.], [0., w], [h, w], [h, 0.]],
        [[w, 0.], [0., 0.], [0., h], [w, h]],
        [[h, w], [h, 0.], [0., 0.], [0., w]],
    ];
    for (i, rotate) in [0, 90, 180, 270].into_iter().enumerate() {
        let bytes = fixture(
            &format!(
                "/CropBox [10.123456789 20.456789123 110.987654321 220.789012345] /UserUnit 2 /Rotate {rotate}"
            ),
            "",
            "",
            vec![],
        );
        let doc = hayro_interpret::hayro_syntax::Pdf::new(bytes).unwrap();
        let (matrix, size) = boundary::page_frame(&doc.pages()[0]).unwrap();
        for (point, expect) in [
            [10.123456789, 20.456789123],
            [110.987654321, 20.456789123],
            [110.987654321, 220.789012345],
            [10.123456789, 220.789012345],
        ]
        .into_iter()
        .zip(expected[i])
        {
            let actual = matrix * hayro_interpret::kurbo::Point::new(point[0], point[1]);
            assert!((actual.x - expect[0]).abs() < 1e-10);
            assert!((actual.y - expect[1]).abs() < 1e-10);
        }
        let expected = if i % 2 == 0 { [w, h] } else { [h, w] };
        assert!((size[0] - expected[0]).abs() < 1e-10 && (size[1] - expected[1]).abs() < 1e-10);
    }
}
#[test]
fn malformed_unknown_and_dangling_content_never_becomes_partial_success() {
    for source in [
        "10 10 m 20 20 l S 1 2 3 m",
        "10 10 m 20 20 l S surprise",
        "10 10 m 20 20 l S 123",
        "Q",
        "q",
    ] {
        let page = single(source);
        assert!(!page.issues.is_empty(), "{source}");
        assert!(page.objects.is_empty());
    }
    assert!(validate_import_content(b"0 0 m 1 1 l S", 2).is_err());
}
#[test]
fn evenodd_is_retained_and_real_clipping_is_explicit() {
    let page = single("10 10 40 40 re 20 20 10 10 re f*");
    clean(&page);
    let Artwork::Path { even_odd, .. } = &page.objects[0] else {
        panic!()
    };
    assert!(even_odd);
    let clipped = single("10 10 10 10 re W n 0 0 50 50 re f");
    assert!(clipped.objects.is_empty());
    assert!(clipped.issues.iter().any(|s| s.contains("clipping")));
}
#[test]
fn unsupported_strokes_gradient_and_font_are_explicit() {
    for source in [
        "1 J 10 10 m 20 20 l S",
        "[2 1] 0 d 10 10 m 20 20 l S",
        "0 w 10 10 m 20 20 l S",
        "2 0 0 1 0 0 cm 10 10 m 20 20 l S",
        "BT /Missing 12 Tf 10 10 Td (Test) Tj ET",
    ] {
        let page = single(source);
        assert!(!page.issues.is_empty(), "{source}");
        assert!(page.objects.is_empty());
    }
}
#[test]
fn rgb_alpha_and_affine_image_pixels_remain_separate_and_exact() {
    let image = stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R",
        &[255, 0, 0, 0, 255, 0],
    );
    let alpha = stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8",
        &[0, 128],
    );
    let mut pages = extract(fixture(
        "",
        "/XObject << /Im 5 0 R >>",
        "0 0 1 rg 10 10 5 5 re f q 20 0 0 10 10 10 cm /Im Do Q",
        vec![image, alpha],
    ));
    let page = pages.remove(0);
    clean(&page);
    assert_eq!(page.objects.len(), 2);
    let Artwork::Image {
        width,
        height,
        rgba_base64,
        pixel_to_mm,
    } = &page.objects[1]
    else {
        panic!()
    };
    assert_eq!((*width, *height), (2, 1));
    assert_eq!(
        STANDARD.decode(rgba_base64).unwrap(),
        [255, 0, 0, 0, 0, 255, 0, 128]
    );
    let mm = 25.4 / 72.;
    let expected = [
        10. * mm,
        0.,
        0.,
        10. * mm,
        10. * mm,
        (2000.123456789 - 20.) * mm,
    ];
    for (a, b) in pixel_to_mm.iter().zip(expected) {
        assert!((*a - b).abs() < 1e-12);
    }
}
#[test]
fn stencil_retains_paint_and_alpha() {
    let image = stream(
        "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ImageMask true /BitsPerComponent 1 /Decode [0 1]",
        &[0b10000000],
    );
    let page = extract(fixture(
        "",
        "/XObject << /Im 5 0 R >>",
        "1 0 0 rg q 20 0 0 10 10 10 cm /Im Do Q",
        vec![image],
    ))
    .remove(0);
    clean(&page);
    let Artwork::Image { rgba_base64, .. } = &page.objects[0] else {
        panic!()
    };
    assert_eq!(
        STANDARD.decode(rgba_base64).unwrap(),
        [255, 0, 0, 0, 255, 0, 0, 255]
    );
}
#[test]
fn embedded_font_becomes_outlines_without_system_font_substitution() {
    let font = include_bytes!("../../assets/fonts/text/Roboto-Regular.ttf");
    let dictionary=b"<< /Type /Font /Subtype /TrueType /BaseFont /Roboto-Regular /FirstChar 65 /LastChar 65 /Widths [652] /Encoding /WinAnsiEncoding /FontDescriptor 6 0 R >>".to_vec();
    let descriptor=b"<< /Type /FontDescriptor /FontName /Roboto-Regular /Flags 32 /FontBBox [-737 -271 1149 1056] /ItalicAngle 0 /Ascent 1056 /Descent -271 /CapHeight 711 /StemV 80 /FontFile2 7 0 R >>".to_vec();
    let page = extract(fixture(
        "",
        "/Font << /F 5 0 R >>",
        "BT /F 12 Tf 10 40 Td (A) Tj ET",
        vec![
            dictionary,
            descriptor,
            stream(&format!("/Length1 {}", font.len()), font),
        ],
    ))
    .remove(0);
    clean(&page);
    assert_eq!(page.text_glyphs, 1);
    assert_eq!(page.objects.len(), 1);
    let Artwork::Path {
        ops, text_outline, ..
    } = &page.objects[0]
    else {
        panic!()
    };
    assert!(*text_outline);
    assert!(ops.len() > 5);
}
#[test]
fn multipage_report_preserves_order_and_failed_page_has_no_partial_artwork() {
    let objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 /MediaBox [0 0 100 200] >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>".to_vec(),
        stream("", b"10 10 20 20 re f"),
        b"<< /Type /Page /Parent 2 0 R /Contents 6 0 R >>".to_vec(),
        stream("", b"10 10 20 20 re f unknown"),
    ];
    let mut progress = Vec::new();
    let pages = extract::document(pdf(objects), |n, total| {
        progress.push((n, total));
        Ok(())
    })
    .unwrap();
    assert_eq!(pages.len(), 2);
    clean(&pages[0]);
    assert_eq!(pages[0].objects.len(), 1);
    assert!(pages[1].objects.is_empty() && !pages[1].issues.is_empty());
    assert_eq!(pages[1].index, 1);
    assert_eq!(progress, [(0, 2), (1, 2), (2, 2)]);
}
#[test]
fn invalid_page_metadata_and_document_are_rejected() {
    assert!(extract::document(b"not PDF".to_vec(), |_, _| Ok(())).is_err());
    for extra in [
        "/UserUnit 0",
        "/UserUnit /bad",
        "/Rotate 12",
        "/CropBox [0 0 0 1]",
        "/CropBox [0 0 1]",
    ] {
        let page = extract(fixture(extra, "", "", vec![])).remove(0);
        assert!(!page.issues.is_empty(), "{extra}");
    }
}
#[test]
fn nested_rotated_forms_keep_curves_and_redundant_convex_clips() {
    let a = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 100.123456789 100.123456789] /Matrix [0.8 0.6 -0.6 0.8 100 100] /Resources << /XObject << /Inner 6 0 R >> >>",
        b"/Inner Do",
    );
    let b = stream(
        "/Type /XObject /Subtype /Form /BBox [0 0 90.123456789 90.123456789] /Matrix [1 0 0 1 10.123456789 20.123456789]",
        b"10 10 m 20 30 30 20 40 40 c 10 40 l h f",
    );
    let page = extract(fixture(
        "",
        "/XObject << /Outer 5 0 R >>",
        "/Outer Do",
        vec![a, b],
    ))
    .remove(0);
    clean(&page);
    assert_eq!(page.objects.len(), 1);
    let Artwork::Path { ops, .. } = &page.objects[0] else {
        panic!()
    };
    let Op::M(p) = ops[0] else { panic!() };
    let mm = 25.4 / 72.;
    let x = 10. + 10.123456789;
    let y = 10. + 20.123456789;
    assert!((p[0] - (0.8 * x - 0.6 * y + 100.) * mm).abs() < 1e-12);
    assert!((p[1] - (2000.123456789 - (0.6 * x + 0.8 * y + 100.)) * mm).abs() < 1e-12);
}
#[test]
fn content_arrays_share_graphics_state_but_never_skip_bad_entries() {
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents [4 0 R 5 0 R] >>".to_vec(),
        stream("", b"q 1 0 0 1 10 10 cm"),
        stream("", b"10 10 10 10 re f Q"),
    ];
    let page = extract(pdf(objects.clone())).remove(0);
    clean(&page);
    assert_eq!(page.objects.len(), 1);
    objects[2] =
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents [4 0 R 99 0 R] >>"
            .to_vec();
    let page = extract(pdf(objects)).remove(0);
    assert!(!page.issues.is_empty());
    assert!(page.objects.is_empty());
}
#[test]
fn missing_resources_and_implicit_font_fallback_are_never_silent() {
    for source in [
        "/Missing Do",
        "BT (Text) Tj ET",
        "/Missing gs",
        "/Missing cs 1 sc 10 10 10 10 re f",
        "/Missing sh",
    ] {
        let page = single(source);
        assert!(!page.issues.is_empty(), "{source}");
        assert!(page.objects.is_empty());
    }
}
#[test]
fn oversized_declared_image_is_refused_before_pixel_decode() {
    let image = stream(
        "/Type /XObject /Subtype /Image /Width 9000 /Height 9000 /ColorSpace /DeviceRGB /BitsPerComponent 8",
        &[0],
    );
    let page = extract(fixture(
        "",
        "/XObject << /Im 5 0 R >>",
        "q 20 0 0 10 10 10 cm /Im Do Q",
        vec![image],
    ))
    .remove(0);
    assert!(page.objects.is_empty());
    assert!(
        page.issues.iter().any(|s| s.contains("pixel budget")),
        "{:?}",
        page.issues
    );
}
#[test]
fn actual_opacity_and_unresolved_xobject_are_not_successful_empty_pages() {
    let state = b"<< /Type /ExtGState /ca 0.5 >>".to_vec();
    let page = extract(fixture(
        "",
        "/ExtGState << /Half 5 0 R >>",
        "/Half gs 10 10 20 20 re f",
        vec![state],
    ))
    .remove(0);
    assert!(page.objects.is_empty());
    assert!(page.issues.iter().any(|s| s.contains("opacity")));
    let page = extract(fixture("", "/XObject << /Bad 99 0 R >>", "/Bad Do", vec![])).remove(0);
    assert!(!page.issues.is_empty());
    assert!(page.objects.is_empty());
}

#[test]
fn nested_pdf_forms_and_marked_content_keep_distinct_reused_instances() {
    let page = extract(test_pdf::nested_groups()).remove(0);
    clean(&page);
    assert_eq!(page.objects.len(), 6);
    assert_eq!(page.groups.len(), 7);
    assert_eq!((page.groups[0].start, page.groups[0].end), (0, 6));
    assert_eq!(page.groups[1].name, "Outer");
    assert_eq!(page.groups[4].name, "Outer");
    assert_ne!(page.groups[1].id, page.groups[4].id);
    assert_eq!(page.groups[3].parent, Some(page.groups[2].id));
    assert_eq!(page.groups[6].parent, Some(page.groups[5].id));
    let Artwork::Path { ops: first, .. } = &page.objects[0] else {
        panic!()
    };
    let Artwork::Path { ops: second, .. } = &page.objects[3] else {
        panic!()
    };
    let Op::M(a) = first[0] else { panic!() };
    let Op::M(b) = second[0] else { panic!() };
    assert!((b[0] - a[0] - 300. * 25.4 / 72.).abs() < 1e-12);
}

#[test]
fn native_svg_miter_four_is_supported_but_other_custom_miters_are_explicit() {
    let native = single("4 M 10 10 m 40 10 l 40 40 l S");
    clean(&native);
    assert_eq!(native.objects.len(), 1);
    let unsupported = single("2 M 10 10 m 40 10 l 40 40 l S");
    assert!(unsupported.issues.iter().any(|s| s.contains("caps, joins")));
    assert!(unsupported.objects.is_empty());
}
