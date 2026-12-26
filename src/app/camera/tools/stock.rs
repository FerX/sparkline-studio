use super::*;
use photo::stock::Stock;
impl Desk {
    pub(super) fn stock_fields(&mut self, ui: &mut Ui) -> bool {
        let ctx = ui.ctx().clone();
        let t = |k| text(&ctx, k);
        if self.ids.is_empty() {
            ui.label(t("cam.need_selection"));
            return false;
        }
        ui.label(t("cam.choose_stock"));
        if !self.trace.controls(ui, &self.image, self.grid) {
            return false;
        }
        if self.trace.chosen.len() == 1 {
            self.trace.chosen[0] = true
        }
        self.trace.list(ui);
        let Some(stock) = self.stock() else {
            ui.colored_label(ui.visuals().warn_fg_color, t("cam.choose_one"));
            return false;
        };
        let area = self.trace.map.as_ref().unwrap().pieces[stock.piece].cells as f64
            * self.grid.step[0]
            * self.grid.step[1];
        ui.strong(format!("{area:.1} mm²"));
        dialog::measure(ui, &t("cam.reserve"), &mut self.gap, 0., 50., " mm");
        dialog::measure(ui, &t("cam.spacing"), &mut self.spacing, 0., 50., " mm");
        ui.label(format!(
            "{}   {:.2} mm",
            t("cam.photo_allowance"),
            self.accuracy
        ));
        ui.label(t("cam.stock_help"));
        true
    }
    fn stock(&self) -> Option<Stock> {
        let mut pieces = self.trace.chosen.iter().enumerate().filter(|(_, v)| **v);
        let piece = pieces.next()?.0;
        if pieces.next().is_some() {
            return None;
        }
        Some(Stock {
            piece,
            reserve: self.gap,
            error: self.accuracy,
            spacing: self.spacing,
        })
    }
    pub(super) fn start_nest(&mut self) {
        let Some(stock) = self.stock() else { return };
        let Some(map) = self.trace.map.clone() else {
            return;
        };
        let (doc, rev, ids) = (self.doc.clone(), self.revision, self.ids.clone());
        self.error = self
            .planner
            .start(move |stop| stock.nest(&doc, rev, &ids, &map, stop))
            .err()
            .map(dialog::reason);
    }
}
