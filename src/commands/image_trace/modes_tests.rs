use super::*;
use crate::{
    document::{ArtworkProcessingPolicy, Geometry, History, LayerMode},
    image_tools::{CenterlineSettings, ColorOutput, ColorRegionSettings, ReviewedPalette},
};
use kurbo::Shape;
use std::sync::Arc;

pub(crate) fn fixture(colors: bool) -> (Document, u64) {
    let mut document = Document::default();
    let (width, height, physical, pixels) = if colors {
        let mut pixels = Vec::new();
        for y in 0..5 {
            for x in 0..5 {
                pixels.extend_from_slice(if x == 0 || y == 0 || x == 4 || y == 4 {
                    &[255, 0, 0, 255]
                } else {
                    &[0, 0, 255, 255]
                });
            }
        }
        (5, 5, [10., 15.], pixels)
    } else {
        let mut pixels = vec![255; 9 * 9 * 4];
        for x in 1..=6 {
            pixels[(3 * 9 + x) * 4..(3 * 9 + x) * 4 + 3].fill(0);
        }
        pixels[(7 * 9 + 7) * 4..(7 * 9 + 7) * 4 + 3].fill(0);
        (9, 9, [18., 27.], pixels)
    };
    let id = document.add(
        "Original raster",
        Geometry::Image {
            width,
            height,
            rgba: Arc::new(pixels),
        },
        [31., 42.],
        physical,
    );
    document.add(
        "Preserved peer",
        Geometry::Ellipse,
        [100., 100.],
        [10., 15.],
    );
    document.validate().unwrap();
    (document, id)
}
fn settings(output: ColorOutput) -> ColorRegionSettings {
    ColorRegionSettings {
        palette: ReviewedPalette {
            colors: vec![[255, 0, 0], [0, 0, 255]],
            included: vec![true, true],
            alpha_cutoff: 1,
        },
        output,
    }
}
fn history(before: &Document, after: &Document) {
    let mut history = History::default();
    history.record(before.clone(), after);
    let mut current = after.clone();
    history.undo(&mut current);
    assert_eq!(current, *before);
    history.redo(&mut current);
    assert_eq!(current, *after);
}
#[test]
fn centerline_retains_exact_original_pose_and_isolated_reference_with_independent_metrics() {
    let (mut document, id) = fixture(false);
    document.objects[0].placement =
        crate::placement::AffinePlacement::new([0., 1., -1., 0., 90., 10.]).unwrap();
    let original = document.clone();
    let cancel = AtomicBool::new(false);
    assert!(propose_centerline(
        &document,
        id,
        None,
        &CenterlineSettings::default(),
        false,
        &cancel
    )
    .is_err());
    assert_eq!(document, original);
    let result = propose_centerline(
        &document,
        id,
        None,
        &CenterlineSettings::default(),
        true,
        &cancel,
    )
    .unwrap();
    assert_eq!(result.selection.len(), 2);
    assert_eq!(result.document.objects[..2], original.objects[..]);
    let line = &result.document.objects[2];
    let mark = &result.document.objects[3];
    assert_eq!(line.processing_policy, ArtworkProcessingPolicy::LineOnly);
    assert!(!line.processing_assigned);
    assert_eq!(
        mark.processing_policy,
        ArtworkProcessingPolicy::ReferenceOnly
    );
    assert!(!mark.processing_assigned);
    assert_eq!(line.placement, original.objects[0].placement);
    assert_eq!(mark.placement, line.placement);
    let bounds = line.path().bounding_box();
    assert_eq!(
        [bounds.x0, bounds.y0, bounds.x1, bounds.y1],
        [37.5, 44., 37.5, 54.]
    );
    assert!((line.path().perimeter(1e-10) - 10.).abs() < 1e-10);
    // Pixel centres: (7.5 * 2, 7.5 * 3), plus source origin.
    assert_eq!(mark.origin, [46., 64.5]);
    history(&original, &result.document);
    let fill = document
        .add_layer("Fill", [1, 2, 3], LayerMode::Fill, 1000., 20.)
        .unwrap();
    assert!(propose_centerline(
        &document,
        id,
        Some(fill),
        &CenterlineSettings::default(),
        true,
        &cancel
    )
    .is_err());
}
#[test]
fn native_color_regions_retain_holes_exact_area_styles_and_unique_shared_length() {
    let (document, id) = fixture(true);
    let cancel = AtomicBool::new(false);
    let result = propose_colors(
        &document,
        id,
        &settings(ColorOutput::FillRegions),
        &[None, None],
        &cancel,
    )
    .unwrap();
    assert_eq!(result.document.objects[..2], document.objects[..]);
    assert_eq!(result.selection.len(), 2);
    for (index, area, color) in [(2, 96., [255, 0, 0]), (3, 54., [0, 0, 255])] {
        let object = &result.document.objects[index];
        assert_eq!(object.fill, Some(color));
        assert_eq!(object.processing_policy, ArtworkProcessingPolicy::FillOnly);
        assert!(!object.processing_assigned);
        assert!((object.path().area().abs() - area).abs() < 1e-10);
        assert_eq!(object.stroke_width_mm, 0.);
    }
    assert_eq!(
        result.document.objects[2]
            .path()
            .elements()
            .iter()
            .filter(|op| matches!(op, kurbo::PathEl::ClosePath))
            .count(),
        2
    );
    history(&document, &result.document);
    let shared = propose_colors(
        &document,
        id,
        &settings(ColorOutput::UniqueSharedOutlines),
        &[None, None],
        &cancel,
    )
    .unwrap();
    assert_eq!(shared.selection.len(), 1);
    let path = &shared.document.objects[2];
    assert_eq!(path.processing_policy, ArtworkProcessingPolicy::LineOnly);
    assert!(!path.processing_assigned);
    assert_eq!(path.fill, None);
    assert!((path.path().perimeter(1e-10) - 80.).abs() < 1e-10);
    history(&document, &shared.document);
}
#[test]
fn adjacent_mapping_wrong_layer_palette_and_cancel_are_atomic() {
    let (mut document, id) = fixture(true);
    let layer = document
        .add_layer("Fill", [1, 2, 3], LayerMode::Fill, 1000., 20.)
        .unwrap();
    let before = document.clone();
    assert!(propose_colors(
        &document,
        id,
        &settings(ColorOutput::FillRegions),
        &[Some(layer), Some(layer)],
        &AtomicBool::new(false)
    )
    .is_err());
    assert!(propose_colors(
        &document,
        id,
        &settings(ColorOutput::UniqueSharedOutlines),
        &[Some(layer), None],
        &AtomicBool::new(false)
    )
    .is_err());
    assert!(propose_colors(
        &document,
        id,
        &settings(ColorOutput::FillRegions),
        &[None],
        &AtomicBool::new(false)
    )
    .is_err());
    assert!(propose_colors(
        &document,
        id,
        &settings(ColorOutput::FillRegions),
        &[None, None],
        &AtomicBool::new(true)
    )
    .is_err());
    assert_eq!(document, before);
    let query = format!("{{\"object_id\":{id},\"count\":2,\"alpha_cutoff\":1}}");
    let a = palette_read(&document, &query, 0, 1, &AtomicBool::new(false)).unwrap();
    let b = palette_read(&document, &query, 1, 1, &AtomicBool::new(false)).unwrap();
    assert_eq!(a["source_sha256"], b["source_sha256"]);
    // Native palette suggestions are sorted lexicographically after quantization.
    assert_eq!(a["items"][0]["color"], serde_json::json!([0, 0, 255]));
    assert_eq!(b["items"][0]["color"], serde_json::json!([255, 0, 0]));
    assert_eq!(a["next_offset"], 1);
    assert_eq!(b["next_offset"], serde_json::Value::Null);
    assert!(palette_read(&document, &query, 0, 1, &AtomicBool::new(true)).is_err());
    assert_eq!(document, before);
}
