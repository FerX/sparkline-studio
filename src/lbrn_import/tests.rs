use super::*;
use kurbo::{Affine, PathEl, Point, Shape};
use std::sync::{atomic::AtomicBool, Arc};

fn source(body: &str) -> String {
    format!("<LightBurnProject FormatVersion=\"1\">{body}</LightBurnProject>")
}
fn parse(text: &str) -> LbrnProject {
    read(
        Arc::new(text.as_bytes().to_vec()),
        &Limits::default(),
        &AtomicBool::new(false),
    )
    .unwrap()
}
fn failure(text: &str) -> ReadError {
    read(
        Arc::new(text.as_bytes().to_vec()),
        &Limits::default(),
        &AtomicBool::new(false),
    )
    .unwrap_err()
}
#[test]
fn first_page_metadata_does_not_change_mirrored_artwork() {
    let project = |attrs: &str| {
        format!(
            "<LightBurnProject FormatVersion='1' MirrorX='True' {attrs}>{}</LightBurnProject>",
            rect()
        )
    };
    let base = parse(&project(""));
    for attrs in [
        "CurrentPage='0'",
        "Page0Name='A &amp; B'",
        "CurrentPage='0' Page0Name='Pagina 1'",
    ] {
        let p = parse(&project(attrs));
        assert_eq!(p.artwork.len(), 1);
        assert_eq!(p.source_bounds, base.source_bounds);
        assert_eq!(p.source_to_document, base.source_to_document);
        assert_eq!(p.compatibility.totals, base.compatibility.totals);
    }
    for attrs in [
        "CurrentPage='1'",
        "CurrentPage=''",
        "CurrentPage='-1'",
        "CurrentPage='0' Page1Name='B'",
        "Page0Origin='4'",
    ] {
        assert_eq!(
            failure(&project(attrs)).kind,
            ErrorKind::UnsupportedCoordinates
        );
    }
}

fn path_shape(vertices: &str, primitives: &str) -> String {
    format!("<Shape Type=\"Path\" CutIndex=\"0\"><VertList>{vertices}</VertList><PrimList>{primitives}</PrimList></Shape>")
}
fn rect() -> &'static str {
    "<Shape Type=\"Rect\" CutIndex=\"0\" W=\"8\" H=\"4\"/>"
}
fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-12, "{a} != {b}");
}

#[test]
fn smooth_suffix_preserves_explicit_controls_and_extent() {
    let xml = include_str!("../../fixtures/lbrn/smooth.lbrn2");
    let control = parse(&xml.replace("5SV", "5V"));
    for data in [xml.to_owned(), xml.replace("c1y0</", "c1y0 S </")] {
        let project = parse(&data);
        assert_eq!(project.source_bounds, control.source_bounds);
        assert_eq!(project.source_to_document, control.source_to_document);
        let ArtworkGeometry::Path(path) = &project.artwork[0].geometry else {
            panic!("expected cubic path")
        };
        assert_eq!(
            path.elements(),
            &[
                PathEl::MoveTo(Point::ORIGIN),
                PathEl::CurveTo(Point::new(4., 0.), Point::new(6., 5.), Point::new(10., 5.)),
                PathEl::CurveTo(
                    Point::new(14., 5.),
                    Point::new(16., 0.),
                    Point::new(20., 0.)
                ),
            ]
        );
    }
}

#[test]
fn smooth_suffix_has_one_position_and_never_masks_invalid_coordinates() {
    for (vertices, offset) in [
        ("SV0 0", 1),
        ("V0 0Q", 5),
        ("V0 0SS", 6),
        ("V0 0S c0x1", 7),
        ("V0 0Sé", 6),
    ] {
        let err = failure(&source(&path_shape(vertices, "Line")));
        assert_eq!(err.kind, ErrorKind::InvalidData);
        assert!(
            err.message.contains(&format!("VertList byte {offset}")),
            "{err}"
        );
    }
    let err = failure(&source(&path_shape("V0 0c0x2SV1 2", "Line")));
    assert!(err.message.contains("Incomplete LBRN control point"));
}

#[test]
fn nested_affines_forward_shared_geometry_and_cubic_controls_are_exact() {
    let project = parse(include_str!("../../fixtures/lbrn/compact.lbrn2"));
    assert_eq!(project.artwork.len(), 4);
    assert_eq!(project.groups.len(), 1);
    let first = &project.artwork[0];
    assert_eq!(first.parent, Some(project.groups[0].id));
    let ArtworkGeometry::Path(path) = &first.geometry else {
        panic!()
    };
    assert_eq!(
        path.elements(),
        &[
            PathEl::MoveTo(Point::new(0., 0.)),
            PathEl::CurveTo(Point::new(1., 2.), Point::new(3., 2.), Point::new(4., 0.))
        ]
    );
    // Apply child translation, then parent rotate/nonuniform scale, independently.
    assert_eq!(first.transform * Point::new(0., 0.), Point::new(67., 54.));
    assert_eq!(first.transform * Point::new(4., 0.), Point::new(67., 62.));
    let ArtworkGeometry::Path(second) = &project.artwork[1].geometry else {
        panic!()
    };
    assert_eq!(path, second);
    assert!(!first.reference_only);
    assert!(project.artwork[3].reference_only);
}

#[test]
fn legacy_compound_path_retains_closures_and_opposite_winding() {
    let p = parse(include_str!("../../fixtures/lbrn/legacy.lbrn"));
    let ArtworkGeometry::Path(path) = &p.artwork[0].geometry else {
        panic!()
    };
    assert_eq!(
        path.elements()
            .iter()
            .filter(|e| matches!(e, PathEl::ClosePath))
            .count(),
        2
    );
    close(path.area(), 42.); // 8*6 exterior minus 3*2 hole.
    assert_eq!(
        p.artwork[0].transform * Point::new(0., 0.),
        Point::new(10., 20.)
    );
}

#[test]
fn analytic_shapes_are_not_tessellated_and_extent_mapping_never_scales() {
    let p = parse(include_str!("../../fixtures/lbrn/compact.lbrn2"));
    assert!(matches!(
        p.artwork[2].geometry,
        ArtworkGeometry::Rectangle {
            width_mm: 6.,
            height_mm: 4.,
            radius_mm: 1.
        }
    ));
    assert!(matches!(
        p.artwork[3].geometry,
        ArtworkGeometry::Ellipse { radii_mm: [3., 2.] }
    ));
    let b = p.source_bounds.unwrap();
    assert_eq!(p.source_to_document * Point::new(b.x0, b.y1), Point::ORIGIN);
    assert_eq!(
        p.source_to_document * Point::new(b.x1, b.y0),
        Point::new(b.width(), b.height())
    );
    assert_eq!(p.source_to_document.as_coeffs()[0], 1.);
    assert_eq!(p.source_to_document.as_coeffs()[3], -1.);
}

#[test]
fn lightburn_2104_rotated_group_preserves_world_text_outline() {
    // Matrices from a 23 degree rotation in LightBurn Pro. Glyph reduced to a baseline.
    let xml = source(
        r#"<Shape Type="Group">
      <XForm>0.92050487 -0.39073113 0.39073113 0.92050487 -71.978973 96.025208</XForm>
      <Children><Shape Type="Text" CutIndex="1" Str="Città 07" HasBackupPath="1">
        <BackupPath Type="Path" CutIndex="1">
          <XForm>-0.92050487 0.39073113 0.39073113 0.92050487 233.24863 303.23547</XForm>
          <VertList>V0 0V10 0</VertList><PrimList>LineOpen</PrimList>
        </BackupPath><XForm>-1 0 0 1 200 310</XForm>
      </Shape></Children></Shape>"#,
    );
    let p = parse(&xml);
    let t = p.artwork[0].transform;
    assert_eq!(t * Point::ORIGIN, Point::new(233.24863, 303.23547));
    assert!((t * Point::new(10., 0.)).distance(Point::new(224.0435813, 307.1427813)) < 1e-8);
}

#[test]
fn nested_text_accepts_both_local_and_world_outline_coordinates() {
    for offset in ["7 9", "107 229"] {
        let p = parse(&source(&format!(
            r#"<Shape Type="Group"><XForm>1 0 0 1 100 200</XForm>
        <Children><Shape Type="Group"><XForm>1 0 0 1 0 20</XForm><Children>
        <Shape Type="Text" CutIndex="0"><XForm>1 0 0 1 7 9</XForm>
        <BackupPath><XForm>1 0 0 1 {offset}</XForm><VertList>V0 0V2 3</VertList>
        <PrimList>LineOpen</PrimList></BackupPath></Shape>
        </Children></Shape></Children></Shape>"#
        )));
        assert_eq!(
            p.artwork[0].transform * Point::ORIGIN,
            Point::new(107., 229.)
        );
    }
}

#[test]
fn text_backup_uses_complete_transform_with_ancestor_only_once() {
    let body="<Shape Type=\"Group\"><XForm>1 0 0 1 100 200</XForm><Children><Shape Type=\"Text\" CutIndex=\"0\" Str=\"Hi\"><XForm>1 0 0 1 50 60</XForm><BackupPath><XForm>1 0 0 1 7 9</XForm><VertList>V0 0V2 3</VertList><PrimList>LineOpen</PrimList></BackupPath></Shape></Children></Shape>";
    let p = parse(&source(body));
    assert_eq!(
        p.artwork[0].transform * Point::ORIGIN,
        Point::new(107., 209.)
    );
    assert_eq!(p.artwork[0].text.as_deref(), Some("Hi"));
    assert_eq!(p.compatibility.totals[&IssueKind::OutlineConversion], 1);
}

#[test]
fn original_is_shared_identical_and_unknown_content_has_recoverable_ranges() {
    let bytes = Arc::new(
        source("<Shape Type=\"Future\" CutIndex=\"0\" Secret=\"retained\"/>").into_bytes(),
    );
    let p = read(
        Arc::clone(&bytes),
        &Limits::default(),
        &AtomicBool::new(false),
    )
    .unwrap();
    assert!(Arc::ptr_eq(&bytes, &p.original));
    let issue = p
        .compatibility
        .issues
        .iter()
        .find(|i| i.kind == IssueKind::UnsupportedContent)
        .unwrap();
    assert!(std::str::from_utf8(&p.original[issue.source_range.clone()])
        .unwrap()
        .contains("retained"));
    assert!(p.compatibility.is_partial());
    assert!(p.artwork.is_empty());
    assert_eq!(p.source_sha256.len(), 64);
    let second = read(bytes, &Limits::default(), &AtomicBool::new(false)).unwrap();
    assert_eq!(p.source_sha256, second.source_sha256);
}

#[test]
fn layer_settings_keep_source_units_disabled_output_and_image_vector_identity() {
    let p = parse(include_str!("../../fixtures/lbrn/compact.lbrn2"));
    assert_eq!(p.layers.len(), 2);
    assert_eq!(p.layers[0].index, p.layers[1].index);
    assert_ne!(p.layers[0].kind, p.layers[1].kind);
    assert!(!p.layers[0].output_enabled);
    assert_eq!(p.layers[0].settings["speed"], "12.3456789");
    assert_eq!(
        p.compatibility.totals[&IssueKind::LaserSettingsNotApplied],
        1
    );
}

#[test]
fn future_format_and_unverified_units_fail_without_heuristics() {
    assert_eq!(
        failure("<LightBurnProject FormatVersion=\"999\"/>").kind,
        ErrorKind::UnsupportedVersion
    );
    assert_eq!(
        failure("<LightBurnProject/>").kind,
        ErrorKind::UnsupportedVersion
    );
    for attr in ["Units=\"in\"", "Units=\"px\""] {
        assert_eq!(
            failure(&format!("<LightBurnProject FormatVersion=\"1\" {attr}/>")).kind,
            ErrorKind::UnsupportedCoordinates
        );
    }
}

#[test]
fn malformed_xml_dtd_and_namespaces_are_refused() {
    for text in ["<broken>","<!DOCTYPE LightBurnProject [<!ENTITY e 'expanded'>]><LightBurnProject FormatVersion='1'>&e;</LightBurnProject>"] {
        assert_eq!(failure(text).kind,ErrorKind::InvalidXml);
    }
    assert_eq!(
        failure("<LightBurnProject xmlns='foreign' FormatVersion='1'/>").kind,
        ErrorKind::InvalidData
    );
}

#[test]
fn transforms_never_default_after_malformed_input() {
    for xform in [
        "1 0 0 1 0",
        "1 0 0 1 0 0 99",
        "1 0 0 0 0 0",
        "NaN 0 0 1 0 0",
        "1 0 0 1 1e99 0",
    ] {
        assert_eq!(
            failure(&source(&format!(
                "<Shape Type='Rect' CutIndex='0' W='2' H='3'><XForm>{xform}</XForm></Shape>"
            )))
            .kind,
            ErrorKind::InvalidData
        );
    }
}

#[test]
fn dangling_and_duplicate_shared_geometry_fail_atomically() {
    let missing = "<Shape Type='Path' CutIndex='0' VertID='missing' PrimID='missing'/>";
    assert!(failure(&source(missing)).message.contains("Dangling"));
    let definition="<Shape Type='Path' CutIndex='0' VertID='x'><VertList>V0 0V1 1</VertList><PrimList>LineOpen</PrimList></Shape>";
    assert!(failure(&source(&definition.repeat(2)))
        .message
        .contains("Duplicate"));
}

#[test]
fn unknown_numeric_fragments_invalid_indices_and_partial_handles_are_not_skipped() {
    for (verts, prims) in [
        ("V0 0V1 1JUNK", "LineOpen"),
        ("V0 0c0x2V1 1", "LineOpen"),
        ("V0 0V1 1", "L0 9"),
        ("V0 0V1 1", "L0 1JUNK"),
        ("V0 0V1 1", "B0 1"),
        ("V0 0V1 1", ""),
    ] {
        assert_eq!(
            failure(&source(&path_shape(verts, prims))).kind,
            ErrorKind::InvalidData,
            "{verts}/{prims}"
        );
    }
}

#[test]
fn scientific_numbers_and_no_handle_sentinels_are_preserved() {
    let p = parse(&source(&path_shape(
        "V-1.25e1 +2.5E-1c0x1c1x1V.5 -3.0c0x1c1x1",
        "LineOpen",
    )));
    let ArtworkGeometry::Path(path) = &p.artwork[0].geometry else {
        panic!()
    };
    assert_eq!(
        path.elements(),
        &[
            PathEl::MoveTo(Point::new(-12.5, 0.25)),
            PathEl::LineTo(Point::new(0.5, -3.))
        ]
    );
}

#[test]
fn unsupported_text_and_unknown_shape_properties_are_explicit() {
    let p=parse(&source("<Shape Type='Text' CutIndex='0' Str='Missing font'/><Shape Type='Rect' CutIndex='0' W='2' H='3' FutureEffect='1'/>"));
    assert_eq!(p.artwork.len(), 1);
    assert!(p.artwork[0].reference_only);
    assert!(p.compatibility.is_partial());
}

#[test]
fn group_unsupported_appearance_propagates_reference_only_to_children() {
    let p = parse(&source(&format!(
        "<Shape Type='Group' FutureEffect='1'><Children>{}</Children></Shape>",
        rect()
    )));
    assert!(p.artwork[0].reference_only);
}

#[test]
fn input_xml_depth_object_path_and_allocation_limits_are_enforced() {
    let s = source(&path_shape("V0 0V1 1", "LineOpen"));
    let bytes = Arc::new(s.into_bytes());
    let cancel = AtomicBool::new(false);
    let configs = [
        Limits {
            input_bytes: 1,
            ..Limits::default()
        },
        Limits {
            xml_nodes: 2,
            ..Limits::default()
        },
        Limits {
            objects: 0,
            ..Limits::default()
        },
        Limits {
            depth: 1,
            ..Limits::default()
        },
        Limits {
            path_operations: 1,
            ..Limits::default()
        },
        Limits {
            total_path_operations: 1,
            ..Limits::default()
        },
        Limits {
            working_bytes: 1,
            ..Limits::default()
        },
    ];
    for limits in configs {
        assert!(read(Arc::clone(&bytes), &limits, &cancel).is_err());
    }
    assert_eq!(
        read(bytes, &Limits::default(), &AtomicBool::new(true))
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
}

#[test]
fn diagnostic_details_are_bounded_but_totals_are_exact() {
    let bytes = Arc::new(source(&"<Shape Type='Unknown'/>".repeat(15)).into_bytes());
    let p = read(
        bytes,
        &Limits {
            issues: 2,
            ..Limits::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    assert_eq!(p.compatibility.issues.len(), 2);
    assert_eq!(p.compatibility.totals[&IssueKind::UnsupportedContent], 15);
}

fn bitmap(data: &str) -> String {
    format!("<Shape Type='Bitmap' CutIndex='0' W='12.5' H='7.25'><XForm>0 1 -1 0 20 30</XForm><Data>{data}</Data></Shape>")
}
fn png() -> Vec<u8> {
    use image::ImageEncoder;
    let mut data = Vec::new();
    image::codecs::png::PngEncoder::new(&mut data)
        .write_image(
            &[255, 0, 0, 255, 0, 0, 255, 128],
            1,
            2,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    data
}

#[test]
fn embedded_png_preserves_pixels_alpha_physical_size_and_affine() {
    use base64::Engine;
    let original = png();
    let encoded = base64::engine::general_purpose::STANDARD.encode(&original);
    let p = parse(&source(&bitmap(&format!(
        "\n{}\n{}\n",
        &encoded[..8],
        &encoded[8..]
    ))));
    let ArtworkGeometry::Bitmap {
        width_px,
        height_px,
        size_mm,
        rgba,
        encoded,
    } = &p.artwork[0].geometry
    else {
        panic!()
    };
    assert_eq!((*width_px, *height_px), (1, 2));
    assert_eq!(*size_mm, [12.5, 7.25]);
    assert_eq!(rgba.as_slice(), &[255, 0, 0, 255, 0, 0, 255, 128]);
    assert_eq!(encoded.as_slice(), original);
    assert_eq!(
        p.artwork[0].transform * Point::new(0., -7.25 / 2.),
        Point::new(23.625, 30.)
    );
}

#[test]
fn bitmap_limits_corruption_missing_dimensions_and_appearance_are_explicit() {
    use base64::Engine;
    assert_eq!(
        failure(&source(&bitmap("!!!!"))).kind,
        ErrorKind::InvalidData
    );
    let encoded = base64::engine::general_purpose::STANDARD.encode(png());
    let bytes = Arc::new(source(&bitmap(&encoded)).into_bytes());
    assert_eq!(
        read(
            bytes,
            &Limits {
                image_pixels: 1,
                ..Limits::default()
            },
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .kind,
        ErrorKind::Limit
    );
    assert!(failure(&source(&bitmap(&encoded).replace(" W='12.5'", "")))
        .message
        .contains("Missing W"));
    let p = parse(&source(
        &bitmap(&encoded).replace("Type='Bitmap'", "Type='Bitmap' Gamma='2'"),
    ));
    assert!(p.artwork[0].reference_only);
    assert!(p.compatibility.is_partial());
}

#[test]
fn affine_ellipse_bounds_and_rounded_rect_extents_are_analytic() {
    let transform = Affine::new([2., 1., -1., 3., 8., 9.]);
    let b = super::geometry::bounds(&ArtworkGeometry::Ellipse { radii_mm: [3., 2.] }, transform);
    close(b.x1 - 8., 40f64.sqrt());
    close(b.y1 - 9., 45f64.sqrt());
    let r = super::geometry::bounds(
        &ArtworkGeometry::Rectangle {
            width_mm: 8.,
            height_mm: 6.,
            radius_mm: 1.,
        },
        transform,
    );
    close(r.x1 - 8., 8. + 5f64.sqrt());
    close(r.y1 - 9., 9. + 10f64.sqrt());
}

#[test]
fn duplicate_layers_and_implicit_legacy_closure_are_not_repaired() {
    assert!(failure(&source(
        "<CutSetting><index Value='0'/></CutSetting><CutSetting><index Value='0'/></CutSetting>"
    ))
    .message
    .contains("Duplicate"));
    assert!(failure(&source(
        "<Shape Type='Path' CutIndex='0'><V vx='0' vy='0'/><V vx='1' vy='1'/></Shape>"
    ))
    .message
    .contains("topology"));
}

#[test]
fn mixed_path_encodings_and_split_geometry_text_are_rejected() {
    let compact = path_shape("V0 0V1 1", "LineOpen");
    let mixed = compact.replace(
        "</Shape>",
        "<V vx='2' vy='3'/><P T='L' p0='0' p1='1'/></Shape>",
    );
    assert!(failure(&source(&mixed)).message.contains("Mixed"));
    let split = path_shape("V0 0V1 1<!--not a delimiter-->V9 9", "LineOpen");
    assert!(failure(&source(&split)).message.contains("Mixed XML"));
    let missing_vertices="<Shape Type='Path' CutIndex='0'><V vx='0' vy='0'/><V vx='1' vy='1'/><PrimList>L0 1</PrimList></Shape>";
    assert!(failure(&source(missing_vertices)).message.contains("Mixed"));
}

#[test]
fn ambiguous_bitmap_payloads_are_rejected_and_16bit_is_reported_without_quantization() {
    use base64::Engine;
    use image::ImageEncoder;
    let data = base64::engine::general_purpose::STANDARD.encode(png());
    let both = bitmap(&data).replace("Type='Bitmap'", &format!("Type='Bitmap' Data='{data}'"));
    assert!(failure(&source(&both)).message.contains("duplicate"));
    let duplicate = bitmap(&data).replace("</Shape>", &format!("<Data>{data}</Data></Shape>"));
    assert!(failure(&source(&duplicate)).message.contains("duplicate"));
    let mut encoded = Vec::new();
    image::codecs::png::PngEncoder::new(&mut encoded)
        .write_image(&[0, 128], 1, 1, image::ExtendedColorType::L16)
        .unwrap();
    let p = parse(&source(&bitmap(
        &base64::engine::general_purpose::STANDARD.encode(encoded),
    )));
    assert!(p.artwork.is_empty());
    assert!(p.compatibility.is_partial());
}

#[test]
fn layer_kind_mismatch_and_disabled_state_are_reported() {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(png());
    let p = parse(&source(&format!(
        "<CutSetting><index Value='0'/><hide Value='1'/><doOutput Value='0'/></CutSetting>{}",
        bitmap(&data)
    )));
    assert_eq!(p.compatibility.totals[&IssueKind::SourceLayerState], 1);
    assert_eq!(p.compatibility.totals[&IssueKind::UnsupportedContent], 1);
    assert!(!p.layers[0].visible);
}

#[test]
fn missing_ellipse_radius_is_not_guessed() {
    assert!(
        failure(&source("<Shape Type='Ellipse' CutIndex='0' Rx='5'/>"))
            .message
            .contains("Ry")
    );
}

#[test]
fn per_object_operation_limit_counts_actual_path_elements() {
    let s = source(&path_shape("V0 0V1 1V2 0", "LineOpen"));
    let bytes = Arc::new(s.into_bytes());
    let p = read(
        Arc::clone(&bytes),
        &Limits {
            path_operations: 3,
            ..Limits::default()
        },
        &AtomicBool::new(false),
    )
    .unwrap();
    let ArtworkGeometry::Path(path) = &p.artwork[0].geometry else {
        panic!()
    };
    assert_eq!(path.elements().len(), 3);
    assert_eq!(
        read(
            bytes,
            &Limits {
                path_operations: 2,
                ..Limits::default()
            },
            &AtomicBool::new(false)
        )
        .unwrap_err()
        .kind,
        ErrorKind::Limit
    );
}

#[test]
fn truncated_inputs_and_deterministic_byte_mutations_never_panic() {
    let bytes = include_bytes!("../../fixtures/lbrn/compact.lbrn2");
    for length in (0..bytes.len()).step_by(17) {
        assert!(read(
            Arc::new(bytes[..length].to_vec()),
            &Limits::default(),
            &AtomicBool::new(false)
        )
        .is_err());
    }
    // Small reproducible malformed-input corpus, including non-UTF8 and delimiters.
    for index in (0..bytes.len()).step_by(31) {
        for byte in [0, 0xff, b'<', b'>', b'&', b'\"'] {
            let mut changed = bytes.to_vec();
            changed[index] = byte;
            let _ = read(
                Arc::new(changed),
                &Limits::default(),
                &AtomicBool::new(false),
            );
        }
    }
}

#[test]
#[ignore = "Explicit local admission/latency measurement, not a routine unit test"]
fn admitted_xml_latency_probe() {
    use std::time::Instant;
    for (label, body) in [
        (
            "near-64MiB-text",
            format!("<Notes>{}</Notes>", "x".repeat(64 * 1024 * 1024 - 256)),
        ),
        ("near-100k-nodes", "<Notes/>".repeat(99_000)),
        ("10k-rectangles", rect().repeat(10_000)),
    ] {
        let bytes = Arc::new(source(&body).into_bytes());
        let start = Instant::now();
        let result = read(bytes, &Limits::default(), &AtomicBool::new(false));
        eprintln!(
            "{label}: elapsed={:?}, result={}",
            start.elapsed(),
            if result.is_ok() {
                "accepted"
            } else {
                "refused"
            }
        );
        let p = result.unwrap();
        assert!(p.compatibility.issues.len() <= 1_000);
        let start = Instant::now();
        let xml = roxmltree::Document::parse_with_options(
            std::str::from_utf8(&p.original).unwrap(),
            roxmltree::ParsingOptions {
                allow_dtd: false,
                nodes_limit: 100_000,
                entity_resolver: None,
            },
        )
        .unwrap();
        eprintln!(
            "{label}: uncancellable XML-only span={:?}, nodes={}",
            start.elapsed(),
            xml.descendants().count()
        );
    }
}

#[test]
fn unrecognized_global_placement_is_refused_but_known_metadata_is_preserved() {
    assert_eq!(
        failure("<LightBurnProject FormatVersion='1' FutureOrigin='20'/>").kind,
        ErrorKind::UnsupportedCoordinates
    );
    assert_eq!(
        failure(&source("<Origin>unverified</Origin>")).kind,
        ErrorKind::UnsupportedCoordinates
    );
    let p=parse("<LightBurnProject FormatVersion='1' MaterialHeight='0' AskForSendName='True'><Notes/><UIPrefs/><VariableText/><Thumbnail/></LightBurnProject>");
    assert!(!p.compatibility.is_partial());
    assert_eq!(p.compatibility.totals[&IssueKind::MetadataPreserved], 4);
}

fn quality883_rectangle_roundtrip(with_settings: bool) {
    let settings = if with_settings {
        "<CutSetting type='Cut'><index Value='0'/><name Value='LAB'/><speed Value='10'/><maxPower Value='40'/><numPasses Value='2'/></CutSetting>"
    } else {
        ""
    };
    let p = parse(&source(&format!(
        "{settings}<Shape Type='Rect' CutIndex='0' W='8' H='4'><XForm>1 0 0 1 24 30</XForm></Shape>"
    )));
    assert_eq!(p.artwork.len(), 1);
    assert!(p.groups.is_empty());
    assert_eq!(p.layers.len(), usize::from(with_settings));
    let mut expected = std::collections::BTreeMap::from([
        (IssueKind::LaserSettingsNotApplied, 1),
        (IssueKind::ExtentRelativePlacement, 1),
    ]);
    if !with_settings {
        expected.insert(IssueKind::UnsupportedContent, 1);
    }
    assert_eq!(p.compatibility.totals, expected);
    let cancel = AtomicBool::new(false);
    let prepared = proposal::from_project(p, "fixture.lbrn2", &cancel).unwrap();
    assert!(prepared.partial);
    let doc = prepared.document;
    assert_eq!(doc.objects.len(), 1);
    let object = &doc.objects[0];
    assert_ne!(
        object.processing_policy,
        crate::document::ArtworkProcessingPolicy::ReferenceOnly
    );
    let b = object.bounds();
    assert_eq!([b.x0, b.y0, b.x1, b.y1], [0., 0., 8., 4.]);
    assert_eq!(object.processing_assigned, with_settings);
    assert_eq!(doc.layers.len(), 1 + usize::from(with_settings));
    if with_settings {
        let layer = doc.layer(object.layer_id).unwrap();
        assert_eq!(layer.palette_label(), "00");
        assert!(layer.enabled);
        assert_eq!(
            (layer.speed_mm_min, layer.power_percent, layer.passes),
            (600., 40., 2)
        );
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("rectangle.spark");
    crate::project_storage::save(&doc, &file, None, &cancel).unwrap();
    assert_eq!(
        crate::project_storage::load(&file, &cancel)
            .unwrap()
            .document,
        doc
    );
}

#[test]
fn quality883_lbrn_rectangle_keeps_explicit_cut_settings() {
    quality883_rectangle_roundtrip(true);
}

#[test]
fn quality883_lbrn_rectangle_without_settings_remains_unassigned() {
    quality883_rectangle_roundtrip(false);
}

#[test]
#[ignore = "Optional read-only probe of a specifically supplied local native fixture"]
fn local_native_file_probe() {
    use std::io::Read;
    let path =
        std::env::var_os("SPARKLINE_LBRN_FIXTURE").expect("Set the exact native fixture path");
    let mut file = std::fs::File::open(path).unwrap();
    let limits = Limits::default();
    let mut bytes = Vec::new();
    file.by_ref()
        .take(limits.input_bytes as u64 + 1)
        .read_to_end(&mut bytes)
        .unwrap();
    let p = read(Arc::new(bytes), &limits, &AtomicBool::new(false)).unwrap();
    eprintln!(
        "native fixture: app={:?}, objects={}, groups={}, layers={}, issues={:?}",
        p.app_version,
        p.artwork.len(),
        p.groups.len(),
        p.layers.len(),
        p.compatibility.totals
    );
    assert!(
        !p.artwork.is_empty(),
        "No supported artwork decoded; this does not qualify native fidelity"
    );
    let cancel = AtomicBool::new(false);
    let prepared = proposal::from_project(p, "fixture.lbrn2", &cancel).unwrap();
    let doc = prepared.document;
    let references = doc
        .objects
        .iter()
        .filter(|o| o.processing_policy == crate::document::ArtworkProcessingPolicy::ReferenceOnly)
        .count();
    for layer in &doc.layers {
        let objects = doc
            .objects
            .iter()
            .filter(|o| o.layer_id == layer.id && o.processing_assigned)
            .count();
        eprintln!(
            "native layer: {} output={} assigned={} speed={} power={} passes={}",
            layer.palette_label(),
            layer.enabled,
            objects,
            layer.speed_mm_min,
            layer.power_percent,
            layer.passes
        );
    }
    assert!(doc
        .objects
        .iter()
        .filter(|o| o.processing_policy == crate::document::ArtworkProcessingPolicy::ReferenceOnly)
        .all(|o| !o.processing_assigned));
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("migrated.spark");
    crate::project_storage::save(&doc, &file, None, &cancel).unwrap();
    let reloaded = crate::project_storage::load(&file, &cancel).unwrap();
    assert_eq!(doc, reloaded.document);
    if std::env::var_os("SPARKLINE_LBRN_MEASURE").is_some() {
        for object in &reloaded.document.objects {
            let b = object.bounds();
            eprintln!("native bounds: {} {} {} {}", b.x0, b.y0, b.x1, b.y1);
        }
    }
    eprintln!(
        "native proposal: objects={}, references={}, partial={}, round_trip=true",
        doc.objects.len(),
        references,
        prepared.partial
    );
}

#[test]
fn format_zero_and_one_map_asymmetric_geometry_in_all_four_origins() {
    for version in [0, 1] {
        for (x, y, expected) in [
            (0, 0, [(0., 7.), (8., 0.), (2., 6.)]),
            (1, 0, [(8., 7.), (0., 0.), (6., 6.)]),
            (0, 1, [(0., 0.), (8., 7.), (2., 1.)]),
            (1, 1, [(8., 0.), (0., 7.), (6., 1.)]),
        ] {
            let path = path_shape("V0 0V8 7V2 1", "LineClosed");
            let xml=format!("<LightBurnProject FormatVersion='{version}' MirrorX='{x}' MirrorY='{y}'><Shape Type='Group' CutIndex='2'><XForm>1 0 0 1 11 -3</XForm><Children>{path}</Children></Shape></LightBurnProject>");
            let p = parse(&xml);
            assert_eq!(p.format_version, version);
            let item = &p.artwork[0];
            assert_eq!(item.layer_index, 0);
            assert!(!item.reference_only);
            let m = p.source_to_document * item.transform;
            for (input, output) in [(0., 0.), (8., 7.), (2., 1.)].into_iter().zip(expected) {
                assert_eq!(m * Point::from(input), Point::from(output));
            }
        }
    }
    assert!(
        failure("<LightBurnProject FormatVersion='0' MirrorY='maybe'/>")
            .message
            .contains("boolean")
    );
}

#[test]
fn outlined_text_uses_the_supplied_path_and_protects_guides_and_unknown_effects() {
    for (group, layer, backup, extra, reference) in [
        ("0", "2", "2", "", false),
        ("31", "2", "2", "", true),
        ("1", "30", "30", "", true),
        ("0", "0", "30", "", true),
        ("0", "0", "0", "Effect='1'", true),
    ] {
        let xml=source(&format!("<Shape Type='Group' CutIndex='{group}'><Children><Shape Type='Text' CutIndex='{layer}' H='4' LS='0' LnS='0' Ah='2' Av='1' Weld='1'><BackupPath Type='Path' CutIndex='{backup}' {extra}><VertList>V1 2V3 8</VertList><PrimList>LineOpen</PrimList></BackupPath></Shape></Children></Shape>"));
        let p = parse(&xml);
        assert_eq!(p.artwork[0].reference_only, reference, "{xml}");
        assert_eq!(p.artwork[0].layer_index, layer.parse::<u32>().unwrap());
        assert_eq!(p.source_bounds.unwrap(), kurbo::Rect::new(1., 2., 3., 8.));
    }
    assert!(failure(&source(
        "<Shape Type='Group' CutIndex='x'><Children/></Shape>"
    ))
    .message
    .contains("CutIndex"));
}

#[test]
fn incomplete_unused_control_never_escapes_into_shared_beziers() {
    let line="<Shape Type='Path' CutIndex='0' VertID='v'><VertList>V0 0c0x2c0y1V2 1c1x24V3 0</VertList><PrimList>LineClosed</PrimList></Shape>";
    let p = parse(&source(line));
    assert!(p.compatibility.is_partial());
    let ArtworkGeometry::Path(path) = &p.artwork[0].geometry else {
        panic!()
    };
    assert_eq!(path.elements().len(), 5);
    assert!(path
        .elements()
        .iter()
        .all(|el| !matches!(el, PathEl::CurveTo(..))));
    let cubic = "<Shape Type='Path' CutIndex='0' VertID='v'><PrimList>B0 1</PrimList></Shape>";
    for body in [
        format!("{line}{cubic}"),
        format!("{cubic}{line}"),
        line.replace("c1x24", "c1y24"),
    ] {
        assert!(failure(&source(&body))
            .message
            .contains("Incomplete LBRN control point"));
    }
}

#[test]
fn shared_bitmap_uses_only_unique_embedded_pixels_and_keeps_copy_size() {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(png());
    let copy = "<Shape Type='Bitmap' CutIndex='0' File='probe.png' SourceHash='0' W='45' H='30'><XForm>1 0 0 1 7 9</XForm></Shape>";
    let original = format!("<Shape Type='Bitmap' CutIndex='0' File='probe.png' SourceHash='0' W='90' H='60' Data='{data}'/>");
    for body in [format!("{copy}{original}"), format!("{original}{copy}")] {
        let p = parse(&source(&body));
        assert_eq!(p.artwork.len(), 2);
        let item = p
            .artwork
            .iter()
            .find(|a| a.transform * Point::ORIGIN == Point::new(7., 9.))
            .unwrap();
        let ArtworkGeometry::Bitmap { size_mm, rgba, .. } = &item.geometry else {
            panic!()
        };
        assert_eq!(*size_mm, [45., 30.]);
        assert_eq!(rgba.as_slice(), &[255, 0, 0, 255, 0, 0, 255, 128]);
    }
    for (definitions, expected) in [
        (format!("{original}{original}"), 2),
        (original.replace("probe.png", "other.png"), 1),
        (original.replace("SourceHash='0'", "SourceHash='1'"), 1),
        (format!("<Notes>{original}</Notes>"), 0),
    ] {
        let p = parse(&source(&format!("{definitions}{copy}{}", rect())));
        assert_eq!(p.artwork.len(), expected + 1);
        assert!(p
            .compatibility
            .issues
            .iter()
            .any(|issue| issue.message.contains("ambiguous bitmap")));
    }
}

#[test]
fn external_bitmap_omission_is_explicit_and_never_opens_the_file() {
    let ext = "<Shape Type='Bitmap' CutIndex='0' File='missing.png' W='3' H='4'/>";
    let p = parse(&source(&format!("{ext}{}", rect())));
    assert_eq!(p.artwork.len(), 1);
    assert!(p.compatibility.is_partial());
    assert!(p
        .compatibility
        .issues
        .iter()
        .any(|issue| issue.message.contains("external")));
    assert!(failure(&source(&ext.replace("File='missing.png'", "")))
        .message
        .contains("Missing embedded"));
}

#[test]
fn rounded_frame_and_supplied_outline_are_editable_and_reopen_exactly() {
    let cancel = AtomicBool::new(false);
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/lbrn/composition.lbrn2");
    let result = proposal::prepare(&path, &cancel).unwrap();
    let d = result.document;
    assert!(result.partial);
    assert_eq!(d.objects.len(), 3);
    assert_eq!(d.groups[0].member_ids.len(), 3);
    assert!(d.objects.iter().all(|obj| !obj.processing_assigned
        && obj.processing_policy == crate::document::ArtworkProcessingPolicy::Any));
    let frame = &d.objects[0];
    // Source dimensions and tangent endpoints are exact. Evaluating a cubic
    // extremum involves polynomial arithmetic (one f64 ulp at 92 mm).
    assert_eq!(frame.size, [92., 52.]);
    assert_eq!(frame.origin, [-46., -26.]);
    let b = frame.bounds();
    close(b.x0, 0.);
    close(b.y0, 0.);
    close(b.x1, 92.);
    close(b.y1, 52.);
    let path = frame.path();
    assert_eq!(path.elements()[0], PathEl::MoveTo(Point::new(9., 52.)));
    let crate::document::Geometry::Path { ops } = &frame.geometry else {
        panic!()
    };
    assert!(matches!(ops.last(), Some(crate::document::Op::Z)));
    assert!(
        ops.iter()
            .filter(|op| matches!(op, crate::document::Op::C(..)))
            .count()
            >= 4
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.spark");
    crate::project_storage::save(&d, &path, None, &cancel).unwrap();
    assert_eq!(
        crate::project_storage::load(&path, &cancel)
            .unwrap()
            .document,
        d
    );
}

#[test]
fn scaled_rounded_corners_obey_document_tolerance_and_work_limit() {
    use kurbo::ParamCurve;
    let xml=source("<Shape Type='Rect' CutIndex='0' W='84' H='40' Cr='12'><XForm>80 0 0 -80 45 -10</XForm></Shape>");
    let p = parse(&xml);
    let path = p.artwork[0].rounded_outline.as_ref().unwrap();
    let mut curves = 0;
    for segment in path.segments() {
        if let kurbo::PathSeg::Cubic(curve) = segment {
            curves += 1;
            for step in 0..=50 {
                let point = curve.eval(step as f64 / 50.);
                let distance = (point.x.abs() - 30.).hypot(point.y.abs() - 8.);
                assert!((distance - 12.).abs() * 80. < 0.001);
            }
        }
    }
    assert!(curves >= 4);
    let result = read(
        Arc::new(xml.into_bytes()),
        &Limits {
            path_operations: 4,
            ..Default::default()
        },
        &AtomicBool::new(false),
    );
    assert_eq!(result.unwrap_err().kind, ErrorKind::Limit);
}
