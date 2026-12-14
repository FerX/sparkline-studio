use super::*;
use kurbo::Shape;

const POLICIES: [RasterPolicy; 3] = [
    RasterPolicy::Reject,
    RasterPolicy::VectorsOnly,
    RasterPolicy::Complete,
];

fn svg(body: &str) -> String {
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="20mm" height="20mm" viewBox="0 0 20 20">{body}</svg>"##
    )
}

fn proposal(source: &str, policy: RasterPolicy) -> Result<SvgProposal, String> {
    propose(source.as_bytes(), &Document::default(), policy, None)
}

fn picture() -> String {
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::new(2, 1))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    format!("data:image/png;base64,{}", base64(&bytes.into_inner()))
}

const PATH: &str = r##"<path fill="none" stroke="#000000" d="M1 2H17V13"/>"##;

#[test]
fn unused_clip_path_does_not_refuse_the_file() {
    let source = svg(&format!(
        r##"<defs><clipPath id="page"><path d="M0 0H5V5H0Z"/></clipPath></defs>{PATH}"##
    ));
    for policy in POLICIES {
        let proposal = proposal(&source, policy).unwrap();
        let inspection = proposal.inspection();
        assert_eq!(inspection.vector_path_count, 1, "{policy:?}");
        assert_eq!(inspection.changes, SvgChanges::default(), "{policy:?}");
        let mut document = Document::default();
        document.objects.clear();
        adopt(proposal, &mut document).unwrap();
        let bounds = document.objects[0].path().bounding_box();
        assert!((bounds.width() - 16.).abs() < 1e-5, "{bounds:?}");
        assert!((bounds.height() - 11.).abs() < 1e-5, "{bounds:?}");
    }
}

#[test]
fn unused_definitions_and_their_contents_are_neither_refused_nor_counted() {
    let data = picture();
    let source = svg(&format!(
        r##"<defs>
          <clipPath id="clip" style="opacity:0.5"><rect width="1" height="1"/></clipPath>
          <mask id="mask"><rect width="1" height="1" fill-opacity="0.2"/></mask>
          <filter id="blur"><feGaussianBlur stdDeviation="2"/></filter>
          <linearGradient id="base"><stop offset="0" stop-color="#000000"/><stop offset="1" stop-color="#ffffff"/></linearGradient>
          <linearGradient id="derived" xlink:href="#base"/>
          <radialGradient id="round" href="#base"/>
          <pattern id="tile" width="2" height="2"><image width="1" height="1" xlink:href="{data}"/><image width="1" height="1" xlink:href="linked.png"/><text x="0" y="1">Tile</text></pattern>
        </defs>
        <clipPath id="outside-defs"/>
        {PATH}"##
    ));
    for policy in POLICIES {
        let inspection = proposal(&source, policy).unwrap().inspection();
        assert_eq!(inspection.vector_path_count, 1, "{policy:?}");
        assert_eq!(inspection.raster_image_count, 0, "{policy:?}");
        assert_eq!(inspection.changes, SvgChanges::default(), "{policy:?}");
    }
}

#[test]
fn a_definition_named_by_anything_that_draws_is_refused_only_by_the_strict_entry() {
    let data = picture();
    let clip = r##"<clipPath id="c"><rect width="5" height="5"/></clipPath>"##;
    let gradient =
        r##"<linearGradient id="c"><stop offset="0" stop-color="#000000"/></linearGradient>"##;
    let filter = r##"<filter id="c"><feGaussianBlur stdDeviation="2"/></filter>"##;
    let cases = [
        (
            clip,
            r##"<path clip-path="url(#c)" d="M1 1H9V9Z"/>"##.to_owned(),
        ),
        (
            clip,
            r##"<g style="clip-path:url('#c')"><path d="M1 1H9V9Z"/></g>"##.to_owned(),
        ),
        // A comment hides the property name, not the reference.
        (
            clip,
            r##"<path style="/**/clip-path:url(#c)" d="M1 1H9V9Z"/>"##.to_owned(),
        ),
        // Pictures and text are not checked property by property.
        (
            clip,
            format!(
                r##"{PATH}<image clip-path="url(#c)" width="4" height="4" xlink:href="{data}"/>"##
            ),
        ),
        (
            clip,
            format!(r##"{PATH}<text clip-path="url( #c )" x="1" y="9">A</text>"##),
        ),
        (
            clip,
            format!(r##"{PATH}<text x="1" y="9"><tspan style="mask:url(#c)">A</tspan></text>"##),
        ),
        (
            filter,
            format!(
                r##"{PATH}<image style="filter:url(#c)" width="4" height="4" xlink:href="{data}"/>"##
            ),
        ),
        (
            gradient,
            r##"<path fill="url(#c)" d="M1 1H9V9Z"/>"##.to_owned(),
        ),
        (
            gradient,
            format!(r##"{PATH}<text x="1" y="9" fill="url(#c) #000000">A</text>"##),
        ),
        (
            gradient,
            format!(r##"<marker id="m"><path fill="url(#c)" d="M0 0H1V1Z"/></marker>{PATH}"##),
        ),
    ];
    for (definition, body) in cases {
        let source = svg(&format!("<defs>{definition}</defs>{body}"));
        assert!(
            proposal(&source, RasterPolicy::Reject).is_err(),
            "strict {body}"
        );
        // The reviewed import brings the artwork in without the effect.
        for policy in [RasterPolicy::VectorsOnly, RasterPolicy::Complete] {
            assert!(proposal(&source, policy).is_ok(), "{policy:?} {body}");
        }
    }
    // The reader takes ids with punctuation, so the check must too.
    let punctuated = svg(&format!(
        r##"<defs><clipPath id="a;b,(c"><rect width="5" height="5"/></clipPath></defs>{PATH}<path clip-path="url(#a;b,(c)" d="M1 1H9V9Z"/>"##
    ));
    assert!(proposal(&punctuated, RasterPolicy::Reject).is_err());
    // A definition nested in an unused one is still reachable by its name.
    let nested = svg(&format!(
        r##"<defs><pattern id="p">{gradient}</pattern></defs><path fill="url(#c)" d="M1 1H9V9Z"/>"##
    ));
    assert!(proposal(&nested, RasterPolicy::Reject).is_err());
}

#[test]
fn stylesheets_and_scripts_inside_a_definition_are_refused_only_by_the_strict_entry() {
    for hidden in [
        "<style>path{opacity:0.2}</style>",
        "<script>run()</script>",
        r##"<set attributeName="x" to="1"/>"##,
    ] {
        let source = svg(&format!(
            r##"<defs><clipPath id="c">{hidden}</clipPath></defs>{PATH}"##
        ));
        assert!(
            proposal(&source, RasterPolicy::Reject).is_err(),
            "strict {hidden}"
        );
        for policy in [RasterPolicy::VectorsOnly, RasterPolicy::Complete] {
            let inspection = proposal(&source, policy).unwrap().inspection();
            assert_eq!(inspection.vector_path_count, 1, "{policy:?} {hidden}");
            assert_eq!(
                inspection.changes.unhandled_effects, 1,
                "{policy:?} {hidden}"
            );
        }
    }
}

#[test]
fn text_without_a_visible_character_is_neither_imported_nor_counted() {
    let source = svg(&format!(
        r##"{PATH}
        <text x="1" y="9" xml:space="preserve"><tspan x="1" y="9" /></text>
        <text x="1" y="9">   </text>
        <text x="1" y="9" dx="2"><title>Not drawn</title><tspan> </tspan></text>"##
    ));
    for policy in [RasterPolicy::VectorsOnly, RasterPolicy::Complete] {
        let inspection = proposal(&source, policy).unwrap().inspection();
        assert_eq!(inspection.vector_path_count, 1, "{policy:?}");
        assert_eq!(inspection.changes, SvgChanges::default(), "{policy:?}");
    }
    // Text that has characters and cannot be reproduced is still declared.
    let source = svg(&format!(
        r##"{PATH}<text x="1" y="9" dx="2">A</text><text x="1" y="9"><tref href="#other"/></text>"##
    ));
    let inspection = proposal(&source, RasterPolicy::Complete)
        .unwrap()
        .inspection();
    assert_eq!(inspection.changes.omitted_texts, 2);
}
