//! Reference-faithful display of the immutable reviewed plan; never admission.
use super::localization;
use crate::machine::{FrameOutline, FramePlacementDraft, FramePlacementMode};
use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};
use std::sync::atomic::{AtomicBool, Ordering};
const MAX_DISPLAY_VERTICES: usize = 8192;
const HEIGHT: f32 = 350.;

/// Runs on the existing cancellable outline worker, sharing the reviewed raster.
/// Only display background/opacity changes; processing pixels and plan stay intact.
pub(super) fn reference_image(
    pixels: &[u8],
    size: [usize; 2],
    cancel: &AtomicBool,
) -> Result<egui::ColorImage, String> {
    if size[0].checked_mul(size[1]).and_then(|n| n.checked_mul(4)) != Some(pixels.len()) {
        return Err("Frame display raster size mismatch".into());
    }
    let mut colors = Vec::with_capacity(pixels.len() / 4);
    for (index, pixel) in pixels.chunks_exact(4).enumerate() {
        if index % 4096 == 0 && cancel.load(Ordering::Relaxed) {
            return Err("Frame display cancelled".into());
        }
        colors.push(if pixel == crate::preview::DISPLAY_BACKGROUND {
            Color32::TRANSPARENT
        } else {
            Color32::from_rgba_unmultiplied(pixel[0], pixel[1], pixel[2], 150)
        });
    }
    Ok(egui::ColorImage {
        size,
        pixels: colors,
    })
}

pub(super) fn pending(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), HEIGHT),
        egui::Sense::hover(),
    );
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        localization::text(ui.ctx(), "frame.preparing"),
        egui::FontId::proportional(14.),
        ui.visuals().text_color(),
    );
}

pub(super) struct View<'a> {
    pub device: Option<&'a crate::machine::MachineProfile>,
    pub sheet: Option<[f64; 4]>,
    pub placement_position: Option<[f64; 2]>,
    pub zoom_content: bool,
    pub hull: Option<&'a FrameOutline>,
}

pub(super) fn show(
    ui: &mut egui::Ui,
    outline: &FrameOutline,
    draft: &FramePlacementDraft,
    current: Option<[f64; 2]>,
    texture: Option<&egui::TextureHandle>,
    page: Option<[f64; 4]>,
    options: View<'_>,
) -> Option<[f64; 2]> {
    let target = match draft.mode {
        FramePlacementMode::Absolute(target) => Some(target),
        FramePlacementMode::FreshCurrent => options.placement_position.or(current),
    };
    let Some(target) = target else {
        ui.label(localization::text(ui.ctx(), "frame.wait_position"));
        return None;
    };
    let offset = match crate::machine::frame_outline_translation(outline, draft.anchor, target) {
        Ok(offset) => offset,
        Err(error) => {
            super::form_controls::error_details(ui, "frame.preview_error", &error);
            return None;
        }
    };
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), HEIGHT),
        egui::Sense::click(),
    );
    let painter = ui.painter().with_clip_rect(rect);
    let bounds = outline.source_bounds_um;
    let placed = [
        f64::from(bounds[0]) + f64::from(offset[0]),
        f64::from(bounds[1]) + f64::from(offset[1]),
        f64::from(bounds[2]) + f64::from(offset[0]),
        f64::from(bounds[3]) + f64::from(offset[1]),
    ];
    let sheet = options
        .sheet
        .unwrap_or([0., 0., placed[2] / 1000., placed[3] / 1000.]);
    let view = if options.zoom_content {
        let margin = ((placed[2] - placed[0]).max(placed[3] - placed[1]) * 0.06).max(1000.);
        [
            placed[0] - margin,
            placed[1] - margin,
            placed[2] + margin,
            placed[3] + margin,
        ]
    } else {
        [
            placed[0].min(sheet[0] * 1000.),
            placed[1].min(sheet[1] * 1000.),
            placed[2].max(sheet[2] * 1000.),
            placed[3].max(sheet[3] * 1000.),
        ]
    };
    let area = Rect::from_min_max(
        rect.min + Vec2::new(42., 12.),
        rect.max - Vec2::new(12., 27.),
    );
    let scale = (area.width() / (view[2] - view[0]).max(1000.) as f32)
        .min(area.height() / (view[3] - view[1]).max(1000.) as f32);
    let center = [(view[0] + view[2]) * 0.5, (view[1] + view[3]) * 0.5];
    let point = |p: [f64; 2]| {
        Pos2::new(
            area.center().x + ((p[0] - center[0]) * f64::from(scale)) as f32,
            area.center().y - ((p[1] - center[1]) * f64::from(scale)) as f32,
        )
    };
    let paper = Rect::from_two_pos(point([view[0], view[3]]), point([view[2], view[1]]));
    painter.rect_filled(paper, 0., Color32::WHITE);
    let raw = (55. / f64::from(scale)).max(1000.);
    let magnitude = 10_f64.powf(raw.log10().floor());
    let step = [1., 2., 5., 10.]
        .into_iter()
        .map(|n| n * magnitude)
        .find(|n| *n >= raw)
        .unwrap();
    for axis in 0..2 {
        let low = view[axis];
        let high = view[axis + 2];
        let first = (low / step).ceil() as i64;
        let last = (high / step).floor() as i64;
        for index in first..=last {
            let value = index as f64 * step;
            let (a, b, label, align) = if axis == 0 {
                let a = point([value, view[1]]);
                (
                    a,
                    point([value, view[3]]),
                    a + Vec2::new(0., 5.),
                    egui::Align2::CENTER_TOP,
                )
            } else {
                let a = point([view[0], value]);
                (
                    a,
                    point([view[2], value]),
                    a - Vec2::new(6., 0.),
                    egui::Align2::RIGHT_CENTER,
                )
            };
            painter.line_segment([a, b], Stroke::new(1., Color32::from_rgb(226, 229, 232)));
            painter.text(
                label,
                align,
                format!(
                    "{}",
                    options.device.map_or(value / 1000., |p| {
                        let mut point = [0., 0.];
                        point[axis] = value / 1000.;
                        p.origin.map_point(point, p.workspace_mm)[axis]
                    })
                ),
                egui::FontId::proportional(12.),
                ui.visuals().text_color(),
            );
        }
    }
    painter.rect_stroke(
        paper,
        0.,
        Stroke::new(1., Color32::from_rgb(137, 146, 155)),
        egui::StrokeKind::Inside,
    );
    let ink = painter.with_clip_rect(paper);
    if let (Some(texture), Some(page)) = (texture, page) {
        let a = point([
            f64::from(offset[0]) + page[0] * 1000.,
            f64::from(offset[1]) + page[3] * 1000.,
        ]);
        let b = point([
            f64::from(offset[0]) + page[2] * 1000.,
            f64::from(offset[1]) + page[1] * 1000.,
        ]);
        ink.image(
            texture.id(),
            Rect::from_min_max(a, b),
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1., 1.)),
            Color32::WHITE,
        );
    }
    let map = |p: [i32; 2]| {
        point([
            f64::from(p[0]) + f64::from(offset[0]),
            f64::from(p[1]) + f64::from(offset[1]),
        ])
    };
    let rectangle = [
        [bounds[0], bounds[1]],
        [bounds[2], bounds[1]],
        [bounds[2], bounds[3]],
        [bounds[0], bounds[3]],
        [bounds[0], bounds[1]],
    ]
    .map(map);
    ink.extend(egui::Shape::dashed_line(
        &rectangle,
        Stroke::new(1., Color32::from_rgb(0, 140, 204)),
        4.,
        2.,
    ));
    if let Some(hull) = options.hull {
        if hull.perimeter_um.len() <= MAX_DISPLAY_VERTICES {
            let mut vertices: Vec<_> = hull.perimeter_um.iter().copied().map(map).collect();
            if let Some(first) = vertices.first().copied() {
                vertices.push(first);
            }
            ink.extend(egui::Shape::dashed_line(
                &vertices,
                Stroke::new(1., Color32::from_rgb(204, 119, 0)),
                4.,
                2.,
            ));
        } else {
            ui.label(localization::text(ui.ctx(), "frame.display_bound"));
        }
    }
    if let Some(head) = current {
        let head = point(head.map(|v| v * 1000.));
        for (color, width) in [
            (Color32::from_rgb(255, 244, 232), 4.),
            (Color32::from_rgb(228, 79, 72), 2.),
        ] {
            painter.circle_stroke(head, 7., Stroke::new(width, color));
            painter.line_segment(
                [head - Vec2::new(11., 0.), head + Vec2::new(11., 0.)],
                Stroke::new(width, color),
            );
            painter.line_segment(
                [head - Vec2::new(0., 11.), head + Vec2::new(0., 11.)],
                Stroke::new(width, color),
            );
        }
    }
    let clicked = response.clicked();
    response
        .on_hover_cursor(egui::CursorIcon::Crosshair)
        .interact_pointer_pos()
        .filter(|_| clicked)
        .map(|pos| {
            [
                (center[0] + f64::from((pos.x - area.center().x) / scale)) / 1000.,
                (center[1] - f64::from((pos.y - area.center().y) / scale)) / 1000.,
            ]
        })
        .filter(|p| p[0] >= sheet[0] && p[0] <= sheet[2] && p[1] >= sheet[1] && p[1] <= sheet[3])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_raster_is_transparent_only_in_background_and_preserves_input_333() {
        let pixels = [crate::preview::DISPLAY_BACKGROUND, [22, 121, 160, 255]].concat();
        let before = pixels.clone();
        let image = reference_image(&pixels, [2, 1], &AtomicBool::new(false)).unwrap();
        assert_eq!(image.pixels[0], Color32::TRANSPARENT);
        assert_eq!(
            image.pixels[1],
            Color32::from_rgba_unmultiplied(22, 121, 160, 150)
        );
        assert_eq!(pixels, before);
        assert!(reference_image(&pixels, [3, 1], &AtomicBool::new(false)).is_err());
        assert!(reference_image(&pixels, [2, 1], &AtomicBool::new(true)).is_err());
    }

    #[test]
    fn translation_failure_renders_bilingual_summary_and_exact_detail_without_mutation() {
        let outline = FrameOutline {
            source_plan_id: "0".repeat(64),
            shape: crate::machine::FrameShape::Rectangle,
            source_bounds_um: [i32::MIN, 0, i32::MAX, 1],
            perimeter_um: vec![[i32::MIN, 0], [i32::MAX, 1]],
        };
        let draft = FramePlacementDraft {
            plan_id: outline.source_plan_id.clone(),
            anchor: crate::machine::FrameAnchor::BottomLeft,
            mode: FramePlacementMode::Absolute([i32::MAX as f64 / 1_000., 0.]),
            shape: outline.shape,
            feed_mm_min: 1_000.,
        };
        let before_outline = outline.clone();
        let before_draft = draft.clone();
        let detail = crate::machine::frame_outline_translation(
            &outline,
            draft.anchor,
            match draft.mode {
                FramePlacementMode::Absolute(target) => target,
                FramePlacementMode::FreshCurrent => unreachable!(),
            },
        )
        .unwrap_err();

        for locale in [
            localization::UiLocale::English,
            localization::UiLocale::Italian,
        ] {
            let context = egui::Context::default();
            context.enable_accesskit();
            context.memory_mut(|memory| memory.set_everything_is_visible(true));
            localization::set_locale(&context, locale);
            let expected = localization::text(&context, "frame.preview_error");
            let mut labels = Vec::new();
            for _ in 0..3 {
                let output = context.run(egui::RawInput::default(), |context| {
                    egui::CentralPanel::default().show(context, |ui| {
                        show(
                            ui,
                            &outline,
                            &draft,
                            None,
                            None,
                            None,
                            View {
                                device: None,
                                sheet: None,
                                placement_position: None,
                                zoom_content: true,
                                hull: None,
                            },
                        );
                    });
                });
                labels = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
            }
            assert!(labels.iter().any(|label| label == &expected), "{labels:?}");
            assert!(labels.iter().any(|label| label == &detail), "{labels:?}");
            assert_eq!(outline, before_outline);
            assert_eq!(draft, before_draft);
        }
    }
}
