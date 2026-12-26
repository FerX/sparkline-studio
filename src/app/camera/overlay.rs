//! Both views project the same verified patch in canonical work millimetres.
//! Clipping must never rescale the photo to a page smaller than the bed.
use super::*;
use crate::app::preview_canvas::Map;

fn projected(area: Surface, screen: impl Fn(Point) -> egui::Pos2) -> Rect {
    let [min, max] = area.area();
    Rect::from_two_pos(screen(min), screen(max))
}
fn on_sheet(size: Point, page: Rect, [x, y]: Point) -> egui::Pos2 {
    egui::pos2(
        page.left() + (x / size[0]) as f32 * page.width(),
        page.bottom() - (y / size[1]) as f32 * page.height(),
    )
}

impl Photo {
    pub(super) fn caption(&self, ctx: &egui::Context) -> String {
        text(
            ctx,
            if !self.show {
                "cam.hidden"
            } else if self.setup.source.virtualized() {
                "cam.simulated"
            } else {
                "cam.indicative"
            },
        )
    }
    pub(super) fn details(&self, ctx: &egui::Context) -> String {
        format!(
            "{} · {} {:.3} mm · {} {} mm",
            self.image.time,
            text(ctx, "cam.max"),
            self.alignment.max_mm,
            text(ctx, "cam.top"),
            self.setup.area.top_mm
        )
    }
    fn hidden_here(&self, ctx: &egui::Context) -> bool {
        ctx.data(|d| d.get_temp::<egui::TextureId>(egui::Id::new("hidden-preview-photo")))
            == Some(self.image.texture.id())
    }
}
impl Studio {
    fn visible_photo(&self) -> Option<(&Basis, &Photo)> {
        let photo = self.bed_camera.photo.as_ref().filter(|p| p.show)?;
        let basis = self.bed_camera.basis.as_ref()?;
        (self.photo_basis().as_ref() == Some(basis)).then_some((basis, photo))
    }
    pub(in crate::app) fn paint_page_photo(&self, painter: &egui::Painter, page: Rect) {
        let Some((b, photo)) = self.visible_photo() else {
            return;
        };
        if b.target.is_some() {
            return;
        }
        let rect = projected(photo.setup.area, |p| on_sheet(b.size, page, p));
        photo.paint(
            &painter.with_clip_rect(page.intersect(painter.clip_rect())),
            rect,
            photo.opacity,
        );
    }
    pub(super) fn preview_photo(&self) -> Option<&Photo> {
        let (basis, photo) = self.visible_photo()?;
        let plan = &self.preview.as_ref()?.plan;
        let ctx = self.daily.accepted.as_ref()?;
        // Relative paths have already been translated by Plan::finalize.
        // Project the unshifted bed exactly once, never the source bounds.
        let same_frame = match &ctx.request.placement {
            None => !plan.is_placed() && plan.page == basis.size && basis.coordinates.is_none(),
            Some(p) => {
                plan.is_placed()
                    && basis.coordinates.is_some()
                    && p.anchor_target == basis.target
                    && p.translation_um == [0, 0]
                    && plan.page == basis.bed
                    && p.workspace_mm == basis.bed
            }
        };
        if !same_frame || !self.daily_preview_current() {
            return None;
        }
        Some(photo)
    }
    pub(in crate::app) fn paint_preview_photo(&self, ui: &Ui, viewport: Rect, map: Map) {
        let Some(photo) = self.preview_photo().filter(|p| !p.hidden_here(ui.ctx())) else {
            return;
        };
        let extent = if self.daily.options.start == StartFrom::WorkZero {
            self.doc.page_size()
        } else {
            photo.setup.area.mm
        };
        let page = Rect::from_two_pos(map.screen([0., 0.]), map.screen(extent));
        let rect = projected(photo.setup.area, |p| map.screen(p));
        // Both preview rasters are opaque. Preserve path contrast at full sheet opacity.
        photo.paint(
            &ui.painter().with_clip_rect(page.intersect(viewport)),
            rect,
            photo.opacity.min(44.),
        );
    }
    pub(in crate::app) fn preview_photo_control(&self, ui: &mut Ui, viewport: Rect) {
        let Some(photo) = self.preview_photo() else {
            return;
        };
        let ctx = ui.ctx().clone();
        let hidden = photo.hidden_here(&ctx);
        let label = if hidden {
            text(&ctx, "cam.hidden")
        } else {
            photo.caption(&ctx)
        };
        let width = (viewport.width() - 138.).clamp(115., 218.);
        let label = if width >= 192. {
            format!("{} · {}", label, photo.image.time)
        } else {
            label
        };
        let rect = Rect::from_min_size(
            viewport.left_bottom() + egui::vec2(8., -38.),
            egui::vec2(width, 30.),
        );
        let button = egui::Button::new(label).selected(!hidden).truncate();
        let response = ui.put(rect, button).on_hover_text(format!(
            "{}\n{}",
            photo.details(&ctx),
            text(&ctx, "cam.preview_hint")
        ));
        if response.clicked() {
            ctx.data_mut(|d| {
                let id = egui::Id::new("hidden-preview-photo");
                if hidden {
                    d.remove::<egui::TextureId>(id);
                } else {
                    d.insert_temp(id, photo.image.texture.id());
                }
            });
            ctx.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn both_views_preserve_bed_coordinates_and_clip_instead_of_stretching() {
        let area = Surface {
            mm: [400., 300.],
            top_mm: 3.,
        };
        let page = [240., 160.];
        for scale in [0.25, 1., 2.625, 10.] {
            let map = Map {
                center_mm: [87., 113.],
                origin: egui::pos2(231., 162.),
                scale,
            };
            let sheet = Rect::from_two_pos(map.screen([0., 0.]), map.screen(page));
            let ink = projected(area, |p| on_sheet(page, sheet, p));
            let overlay = projected(area, |p| map.screen(p));
            for corner in [ink.left_top(), ink.right_bottom()] {
                assert!(overlay.expand(0.001).contains(corner));
            }
            assert!(ink.right() > sheet.right() && ink.top() < sheet.top());
            let check = on_sheet(page, sheet, [80., 60.]);
            assert!(check.distance(map.screen([80., 60.])) < 0.001);
            assert!(check.y < map.screen([0., 0.]).y);
            let xy = map.millimetres(check);
            assert!((xy[0] - 80.).abs() < 0.001 && (xy[1] - 60.).abs() < 0.001);
        }
    }
}
