use super::panel::field;
use super::*;
use crate::cad::joints::{self, Edge, Settings};
use commands::joint::{self, Draft};
use kurbo::BezPath;

struct Job {
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<cad::Result<()>>,
    key: (u64, u64, ModeKey),
}
type ModeKey = (Mode, Settings);
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release)
    }
}
#[derive(Default)]
pub(super) struct Joinery {
    pub settings: Settings,
    pub edges: Vec<Edge>,
    pub slot: Option<BezPath>,
    pub preview: Option<Draft>,
    job: Option<Job>,
    ready: Option<(u64, u64, ModeKey)>,
}
impl Joinery {
    pub fn clear(&mut self) {
        self.invalidate();
        self.edges.clear();
        self.slot = None;
    }
    fn invalidate(&mut self) {
        if let Some(task) = &self.job {
            task.cancel.store(true, Ordering::Release);
        }
        self.ready = None;
        self.preview = None;
    }
    fn key(&self, revision: u64, page: u64, mode: Mode) -> (u64, u64, ModeKey) {
        (revision, page, (mode, self.settings))
    }
    fn update(
        &mut self,
        revision: u64,
        page: u64,
        mode: Mode,
        ctx: &egui::Context,
    ) -> cad::Result<()> {
        let key = self.key(revision, page, mode);
        if let Some(job) = &self.job {
            let result = match job.rx.try_recv() {
                Ok(v) => v,
                Err(mpsc::TryRecvError::Disconnected) => Err(Error::Invalid),
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(32));
                    return Ok(());
                }
            };
            let current = !job.cancel.load(Ordering::Acquire) && job.key == key;
            self.job = None;
            if current {
                if let Err(e) = result {
                    self.preview = None;
                    return Err(e);
                }
                self.ready = Some(key);
            }
        }
        if self.ready.is_none() {
            if let Some(draft) = self.preview.clone() {
                let (tx, rx) = mpsc::sync_channel(1);
                let cancel = Arc::new(AtomicBool::new(false));
                let flag = cancel.clone();
                let wake = ctx.clone();
                std::thread::Builder::new()
                    .name("cad-joint".into())
                    .spawn(move || {
                        let _ = tx.send(joint::validate(&draft, &flag));
                        wake.request_repaint();
                    })
                    .map_err(|_| Error::Invalid)?;
                self.job = Some(Job { cancel, rx, key });
                ctx.request_repaint();
            }
        }
        Ok(())
    }
}
impl Studio {
    pub(super) fn cad_joinery_input(
        &mut self,
        ctx: &egui::Context,
        rect: Rect,
        pos: Option<Pos2>,
        accept: bool,
        modifiers: egui::Modifiers,
    ) {
        self.cad.joinery.slot = None;
        self.cad.hovered = None;
        self.snap_feedback = None;
        let Some(pos) = pos.filter(|_| self.cad.quick.is_none()) else {
            return;
        };
        let raw = self.world(pos, rect);
        let point = if self.cad.mode == CurvedSlot {
            self.drawing_snap_point(ctx, raw, modifiers.shift, snap_modifier::held(modifiers))
        } else {
            Point::new(raw[0], raw[1])
        };
        let result = self.joinery_step(point, accept);
        if accept {
            self.cad.error = result.err();
            self.notice = self.notice_text(
                self.cad
                    .error
                    .map(explanation)
                    .unwrap_or_else(|| self.cad.hint()),
            );
            ctx.request_repaint();
        }
    }

    pub(super) fn joinery_step(&mut self, point: Point, accept: bool) -> cad::Result<()> {
        let mode = self.cad.mode;
        let draft = &mut self.cad.joinery;
        if mode == CurvedSlot {
            let path = joints::curved_slot(point, draft.settings)?;
            if accept {
                self.adopt_artwork_proposal(commands::profile(&self.doc, path, "CAD curved slot")?)
            } else {
                draft.slot = Some(path)
            }
            return Ok(());
        }
        if draft.edges.len() == if mode == Fingers { 2 } else { 1 } {
            return Ok(());
        }
        let edge = joint::pick_edge(&self.doc, point, 8. / self.zoom as f64)?;
        self.cad.hovered = Some(Primitive::Line(edge.line));
        if !accept {
            return Ok(());
        }
        if draft.edges.iter().any(|e| e.id == edge.id) {
            return Err(Error::DifferentParts);
        }
        draft.edges.push(edge);
        self.refresh_joinery()
    }

    fn refresh_joinery(&mut self) -> cad::Result<()> {
        let j = &mut self.cad.joinery;
        j.invalidate();
        if self.cad.mode == CurvedSlot
            || j.edges.len() < if self.cad.mode == Fingers { 2 } else { 1 }
        {
            return Ok(());
        }
        j.preview = Some(joint::draft(
            &self.doc,
            self.cad.mode,
            &j.edges,
            j.settings,
        )?);
        Ok(())
    }
    fn commit_joinery(&mut self) -> cad::Result<()> {
        let j = &self.cad.joinery;
        if j.ready != Some(j.key(self.revision, self.doc.active_page, self.cad.mode)) {
            return Err(Error::Busy);
        }
        let draft = j.preview.as_ref().ok_or(Error::Invalid)?;
        self.adopt_artwork_proposal(joint::adopt(&self.doc, draft)?);
        Ok(())
    }

    pub(super) fn joinery_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let state = &mut self.cad;
        let v = &mut state.joinery.settings;
        let previous = *v;
        match state.mode {
            CurvedSlot => {
                field(ui, "cad.radius", &mut v.radius, " mm");
                field(ui, "cad.width", &mut v.width, " mm");
                field(ui, "cad.start_angle", &mut v.angle, "°");
                field(ui, "cad.sweep", &mut v.sweep, "°");
            }
            Fingers => {
                let width = (ui.available_width() * 0.44).min(112.);
                ui.horizontal(|ui| {
                    let label = text(&ctx, "cad.teeth");
                    let caption = ui.label(&label);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        form_controls::numeric_field(
                            ui,
                            numeric_stepper::DragValue::new(&mut v.count)
                                .labelled_by(caption.id, label)
                                .range(1..=64),
                            width,
                        );
                    });
                });
                field(ui, "cad.depth", &mut v.thickness, " mm");
                field(ui, "cad.margin", &mut v.margin, " mm");
                field(ui, "cad.clearance", &mut v.clearance, " mm");
                ui.checkbox(&mut v.swap, text(&ctx, "cad.swap"));
            }
            ResizeTabs | ResizeSlots => {
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut v.depth, false, text(&ctx, "cad.width"));
                    ui.selectable_value(&mut v.depth, true, text(&ctx, "cad.depth"));
                });
                field(ui, "cad.was", &mut v.old, " mm");
                field(ui, "cad.to", &mut v.replacement, " mm");
                field(ui, "cad.tolerance", &mut v.tolerance, " mm");
            }
            _ => return,
        }
        if *v != previous {
            self.cad.error = self.refresh_joinery().err()
        }
        let mode = self.cad.mode;
        let j = &mut self.cad.joinery;
        if let Err(e) = j.update(self.revision, self.doc.active_page, mode, &ctx) {
            self.cad.error = Some(e)
        }
        if j.edges.is_empty() {
            return;
        }
        let mut accept = false;
        let mut undo = false;
        if let Some(draft) = &j.preview {
            if draft.converts {
                ui.label(text(&ctx, "cad.convert"));
            }
            ui.label(format!("{} {}", text(&ctx, "cad.count"), draft.count));
        }
        ui.horizontal_wrapped(|ui| {
            if j.job.is_some() {
                ui.spinner();
                ui.label(text(&ctx, "cad.validating"));
            }
            undo = ui.button(text(&ctx, "cad.repick")).clicked();
            let ready = j.ready == Some(j.key(self.revision, self.doc.active_page, mode));
            accept = ui
                .add_enabled(ready, egui::Button::new(text(&ctx, "cad.apply")))
                .clicked();
        });
        if undo {
            j.edges.pop();
            self.cad.error = self.refresh_joinery().err()
        } else if accept {
            self.cad.error = self.commit_joinery().err()
        }
    }
    pub(super) fn paint_joinery(&self, painter: &egui::Painter, rect: Rect) {
        let j = &self.cad.joinery;
        if let Some(path) = &j.slot {
            self.paint_overlay_path_color(painter, rect, path, BLUE);
        }
        if let Some(draft) = &j.preview {
            for edit in &draft.edits {
                self.paint_overlay_path_color(painter, rect, &edit.after, BLUE);
            }
        }
        for e in &j.edges {
            let a = self.screen([e.line.p0.x, e.line.p0.y], rect);
            let b = self.screen([e.line.p1.x, e.line.p1.y], rect);
            painter.line_segment([a, b], Stroke::new(2., ORANGE));
        }
    }
}

#[cfg(test)]
mod tests;
