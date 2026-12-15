use super::*;
use crate::cad::contours::{self, Graph, Trace as Chain};
use kurbo::BezPath;

struct Job {
    key: (u64, u64),
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<cad::Result<Graph>>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
#[derive(Default)]
pub(super) struct Profile {
    job: Option<Job>,
    ready: Option<((u64, u64), cad::Result<Graph>)>,
    pub chain: Chain,
    pub hover: Option<BezPath>,
}

impl Profile {
    pub fn clear(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.store(true, Ordering::Release);
        }
        self.ready = None;
        self.chain = Chain::default();
        self.hover = None;
    }
    pub fn status(&self) -> Option<Error> {
        if self.job.is_some() {
            Some(Error::Busy)
        } else {
            self.ready
                .as_ref()
                .and_then(|(_, v)| v.as_ref().err().copied())
        }
    }

    fn prepare(&mut self, doc: &Document, revision: u64, ctx: &egui::Context) {
        let key = (revision, doc.active_page);
        if self.ready.as_ref().is_some_and(|(k, _)| *k != key) {
            self.clear()
        }
        if self.ready.is_some() {
            return;
        }
        if let Some(job) = &self.job {
            if job.key != key {
                job.cancel.store(true, Ordering::Release)
            }
            let result = match job.rx.try_recv() {
                Ok(v) => v,
                Err(mpsc::TryRecvError::Disconnected) => Err(Error::Invalid),
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(32));
                    return;
                }
            };
            if job.key == key && !job.cancel.load(Ordering::Acquire) {
                self.ready = Some((key, result));
            }
            self.job = None;
            if self.ready.is_some() {
                return;
            }
        }
        let input = match commands::geometry(doc, None, 2048) {
            Ok(input) => input,
            Err(e) => {
                self.ready = Some((key, Err(e)));
                return;
            }
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let wake = ctx.clone();
        let task = std::thread::Builder::new()
            .name("cad-guides".into())
            .spawn(move || {
                let _ = tx.send(Graph::build(&input, &flag));
                wake.request_repaint();
            });
        if task.is_err() {
            self.ready = Some((key, Err(Error::Invalid)))
        } else {
            self.job = Some(Job { key, cancel, rx });
            ctx.request_repaint()
        }
    }
    fn graph(&self, key: (u64, u64)) -> cad::Result<&Graph> {
        let (bound, ready) = self.ready.as_ref().ok_or(Error::Busy)?;
        if *bound != key {
            return Err(Error::Cancelled);
        }
        ready.as_ref().map_err(|e| *e)
    }
}

impl Studio {
    pub(super) fn cad_profile_input(
        &mut self,
        ctx: &egui::Context,
        rect: Rect,
        pos: Option<Pos2>,
        accept: bool,
    ) {
        self.snap_feedback = None;
        self.cad.profile.hover = None;
        self.cad.profile.prepare(&self.doc, self.revision, ctx);
        if let Some(pos) = pos.filter(|_| self.cad.quick.is_none()) {
            let [x, y] = self.world(pos, rect);
            let result = self.cad_profile_point(Point::new(x, y), accept);
            if accept {
                self.cad.error = result.err().filter(|e| *e != Error::Busy);
                self.notice = self.notice_text(
                    self.cad
                        .error
                        .map(explanation)
                        .unwrap_or_else(|| self.cad.hint()),
                );
                ctx.request_repaint();
            }
        }
    }
    fn cad_profile_point(&mut self, p: Point, accept: bool) -> cad::Result<()> {
        let mode = self.cad.mode;
        let draft = &mut self.cad.profile;
        let graph = draft.graph((self.revision, self.doc.active_page))?;
        let path = if mode == Region {
            graph.region(p)?.clone()
        } else {
            let mut candidate = draft.chain.clone();
            candidate.step(&graph.spans, p, 8. / self.zoom as f64)?;
            if accept && !candidate.closed() {
                draft.chain = candidate;
                return Ok(());
            }
            contours::path(&candidate.edges, candidate.closed())?
        };
        if accept {
            self.adopt_artwork_proposal(commands::profile(&self.doc, path, "CAD profile")?);
        } else {
            draft.hover = Some(path);
        }
        Ok(())
    }
    pub(super) fn finish_cad_trace(&mut self) -> cad::Result<()> {
        self.cad
            .profile
            .graph((self.revision, self.doc.active_page))?;
        let path = contours::path(&self.cad.profile.chain.edges, false)?;
        self.adopt_artwork_proposal(commands::profile(&self.doc, path, "CAD trace")?);
        Ok(())
    }
    pub(super) fn cad_profile_panel(&mut self, ui: &mut egui::Ui) {
        if !matches!(self.cad.mode, Region | Trace) {
            return;
        }
        if let Some(e) = self.cad.profile.status() {
            ui.horizontal_wrapped(|ui| {
                if e == Error::Busy {
                    ui.spinner();
                }
                ui.label(text(ui.ctx(), explanation(e)));
            });
        }
        if !self.cad.profile.chain.edges.is_empty() {
            ui.horizontal_wrapped(|ui| {
                if ui.button(text(ui.ctx(), "cad.back")).clicked() {
                    self.cad.profile.chain.pop();
                    self.cad.error = None
                }
                if ui.button(text(ui.ctx(), "cad.end")).clicked() {
                    self.cad.error = self.finish_cad_trace().err()
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn prepare(a: &mut Studio) {
        let ctx = egui::Context::default();
        for _ in 0..500 {
            a.cad.profile.prepare(&a.doc, a.revision, &ctx);
            if a.cad.profile.ready.is_some() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("profile worker did not finish")
    }
    #[test]
    fn only_a_current_visible_guide_graph_can_generate_a_profile() {
        let mut a = Studio::initialize(&egui::Context::default(), false, None);
        a.activate_cad(Axes);
        a.cad_step(Pick::at(Point::new(30., 30.)), true).unwrap();
        a.activate_cad(Radius);
        a.cad_step(Pick::at(Point::new(30., 30.)), true).unwrap();
        let before = a.doc.clone();
        let rev = a.revision;
        a.activate_cad(Region);
        prepare(&mut a);
        assert!(matches!(
            a.cad.profile.graph((rev + 1, a.doc.active_page)),
            Err(Error::Cancelled)
        ));
        a.cad_profile_point(Point::new(35., 34.), false).unwrap();
        assert_eq!(a.doc, before);
        let preview = a.cad.profile.hover.clone().unwrap();
        a.cad_profile_point(Point::new(35., 34.), true).unwrap();
        assert_eq!(a.doc.objects[..3], before.objects);
        let obj = &a.doc.objects[3];
        assert_eq!(obj.layer_id, before.active_layer_id());
        assert_eq!(obj.path().elements().len(), preview.elements().len());
        assert!(a.cad.profile.ready.is_none());
        a.undo_action();
        assert_eq!(a.doc, before);
        a.activate_cad(Trace);
        prepare(&mut a);
        a.cad_profile_point(Point::new(36., 30.), true).unwrap();
        assert_eq!(a.doc, before);
        a.finish_cad_trace().unwrap();
        assert_eq!(a.doc.objects.len(), 4);
        a.undo_action();
        a.edit_layer_visibility(before.objects[0].layer_id, false);
        prepare(&mut a);
        assert_eq!(a.cad.profile.status(), Some(Error::NeedGuides));
    }
}
