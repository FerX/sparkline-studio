//! Background questions and the progress layer of the Preview window.
use crate::preview::{detail::View, inspect, progress::Painter};
use crate::processing::Plan;
use eframe::egui;
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    time::{Duration, Instant},
};

/// One running calculation; only the answer to the latest question is kept.
pub(super) struct Latest<K, V> {
    job: Option<(K, Arc<AtomicBool>, mpsc::Receiver<Option<V>>)>,
    answer: Option<(K, V)>,
}
impl<K, V> Default for Latest<K, V> {
    fn default() -> Self {
        Self {
            job: None,
            answer: None,
        }
    }
}
impl<K: Clone + PartialEq, V: Send + 'static> Latest<K, V> {
    /// The answer for `key`, starting its calculation when none is running. A
    /// calculation for another key is cancelled and replaced once it returns.
    pub fn ask(
        &mut self,
        key: K,
        ctx: &egui::Context,
        work: impl FnOnce(&AtomicBool) -> Option<V> + Send + 'static,
    ) -> Option<&V> {
        self.ask_lazy(key, ctx, || work)
    }

    /// Take an immutable snapshot only on a cache miss, after the previous job exits.
    pub fn ask_lazy<W>(
        &mut self,
        key: K,
        ctx: &egui::Context,
        snapshot: impl FnOnce() -> W,
    ) -> Option<&V>
    where
        W: FnOnce(&AtomicBool) -> Option<V> + Send + 'static,
    {
        if let Some((asked, cancel, receiver)) = &self.job {
            if *asked != key {
                cancel.store(true, Ordering::Release);
            }
            match receiver.try_recv() {
                Ok(value) => {
                    if let (Some(value), false) = (value, cancel.load(Ordering::Acquire)) {
                        self.answer = Some((asked.clone(), value));
                    }
                    self.job = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.job = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let answered = self.answer.as_ref().is_some_and(|(held, _)| *held == key);
        if !answered && self.job.is_none() {
            let work = snapshot();
            let cancel = Arc::new(AtomicBool::new(false));
            let worker = Arc::clone(&cancel);
            let (sender, receiver) = mpsc::sync_channel(1);
            let wake = ctx.clone();
            let owner = ctx.viewport_id();
            std::thread::spawn(move || {
                let _ = sender.send(work(&worker));
                wake.request_repaint_of(owner);
            });
            self.job = Some((key.clone(), cancel, receiver));
        }
        self.answer
            .as_ref()
            .filter(|(held, _)| *held == key)
            .map(|(_, value)| value)
    }

    /// Move an accepted proposal out without copying the entire result.
    pub fn take_answer(&mut self, key: &K) -> Option<V> {
        if self.answer.as_ref().is_some_and(|(held, _)| held == key) {
            self.answer.take().map(|(_, value)| value)
        } else {
            None
        }
    }

    /// Leave the receiver in place until the cancelled worker exits.
    pub fn retire(&mut self) {
        if let Some((_, cancel, _)) = &self.job {
            cancel.store(true, Ordering::Release);
        }
        self.answer = None;
    }

    pub fn clear(&mut self) {
        self.retire();
        self.job = None;
    }
}
impl<K, V> Drop for Latest<K, V> {
    fn drop(&mut self) {
        if let Some((_, cancel, _)) = &self.job {
            cancel.store(true, Ordering::Release);
        }
    }
}

/// Which plan and drawing a progress layer belongs to.
#[derive(Clone, PartialEq)]
pub(super) struct ProgressKey {
    pub plan: String,
    pub view: View,
}

type Painted = Option<(Box<Painter>, Vec<u8>)>;

/// Shortest pause between two progress paints while playback advances.
const PACE: Duration = Duration::from_millis(50);

#[derive(Default)]
pub(super) struct ProgressLayer {
    painter: Option<(String, Box<Painter>)>,
    job: Option<(ProgressKey, Arc<AtomicBool>, mpsc::Receiver<Painted>)>,
    shown: Option<(ProgressKey, usize, egui::TextureHandle)>,
    started: Option<Instant>,
}
impl ProgressLayer {
    /// The newest painted layer for this drawing, catching up in the
    /// background. A forward step never interrupts a running paint.
    pub fn update(
        &mut self,
        plan: &Arc<Plan>,
        key: ProgressKey,
        target: usize,
        ctx: &egui::Context,
    ) -> Option<egui::TextureHandle> {
        if let Some((asked, cancel, receiver)) = &self.job {
            if *asked != key {
                cancel.store(true, Ordering::Release);
            }
            match receiver.try_recv() {
                Ok(done) => {
                    if let (Some((painter, pixels)), false) = (done, cancel.load(Ordering::Acquire))
                    {
                        let size = painter.view().size.map(|v| v as usize);
                        let texture = ctx.load_texture(
                            "preview-progress",
                            egui::ColorImage::from_rgba_premultiplied(size, &pixels),
                            egui::TextureOptions::LINEAR,
                        );
                        self.shown = Some((asked.clone(), painter.upto(), texture));
                        self.painter = Some((asked.plan.clone(), painter));
                    }
                    self.job = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.job = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let current = self
            .shown
            .as_ref()
            .is_some_and(|(held, upto, _)| *held == key && *upto == target);
        if !current && self.job.is_none() {
            let wait = self
                .started
                .map_or(Duration::ZERO, |at| PACE.saturating_sub(at.elapsed()));
            if wait.is_zero() {
                let reusable = self.painter.take().filter(|(plan_id, painter)| {
                    *plan_id == key.plan && *painter.view() == key.view
                });
                let cancel = Arc::new(AtomicBool::new(false));
                let worker = Arc::clone(&cancel);
                let (sender, receiver) = mpsc::sync_channel(1);
                let wake = ctx.clone();
                let owner = ctx.viewport_id();
                let plan = Arc::clone(plan);
                let view = key.view.clone();
                std::thread::spawn(move || {
                    let painted = reusable
                        .map(|(_, painter)| Ok(painter))
                        .unwrap_or_else(|| Painter::new(view).map(Box::new))
                        .and_then(|mut painter| {
                            painter.advance(&plan, target, &worker)?;
                            let pixels = painter.pixels();
                            Ok((painter, pixels))
                        })
                        .ok();
                    let _ = sender.send(painted);
                    wake.request_repaint_of(owner);
                });
                self.job = Some((key.clone(), cancel, receiver));
                self.started = Some(Instant::now());
            } else {
                ctx.request_repaint_after(wait);
            }
        }
        self.shown
            .as_ref()
            .filter(|(held, _, _)| *held == key)
            .map(|(_, _, texture)| texture.clone())
    }

    pub fn clear(&mut self) {
        if let Some((_, cancel, _)) = &self.job {
            cancel.store(true, Ordering::Release);
        }
        *self = Self::default();
    }
}
impl Drop for ProgressLayer {
    fn drop(&mut self) {
        if let Some((_, cancel, _)) = &self.job {
            cancel.store(true, Ordering::Release);
        }
    }
}

/// Pointer question in whole micrometres, so equal places compare equal.
#[derive(Clone, PartialEq)]
pub(super) struct HoverKey {
    pub plan: String,
    pub point_um: [i64; 2],
    pub radius_um: i64,
    pub hidden: Vec<u64>,
    pub travel: bool,
}

#[derive(Default)]
pub(super) struct PreviewWorkers {
    pub summary: Latest<String, inspect::Summary>,
    pub hover: Latest<HoverKey, Option<inspect::Hit>>,
    pub progress: ProgressLayer,
}
impl PreviewWorkers {
    pub fn clear(&mut self) {
        self.summary.clear();
        self.hover.clear();
        self.progress.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait<V>(mut poll: impl FnMut() -> Option<V>) -> V {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(value) = poll() {
                return value;
            }
            assert!(Instant::now() < deadline, "preview worker timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn only_the_latest_question_is_answered() {
        let ctx = egui::Context::default();
        let mut latest = Latest::<u32, u32>::default();
        assert!(latest
            .ask(1, &ctx, |cancel| {
                while !cancel.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                Some(10)
            })
            .is_none());
        // Asking something else cancels the first; its late value is refused.
        let answer = wait(|| latest.ask(2, &ctx, |_| Some(20)).copied());
        assert_eq!(answer, 20);
        latest.clear();
        assert!(latest.ask(2, &ctx, |_| Some(21)).is_none());
    }

    #[test]
    fn retired_worker_discards_even_a_same_key_result_and_only_snapshots_on_miss() {
        let ctx = egui::Context::default();
        let mut latest = Latest::<u32, u32>::default();
        assert!(latest
            .ask(1, &ctx, |cancel| {
                while !cancel.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                Some(10)
            })
            .is_none());
        latest.retire();
        let mut snapshots = 0;
        for _ in 0..3 {
            let answer = wait(|| {
                latest
                    .ask_lazy(1, &ctx, || {
                        snapshots += 1;
                        |_| Some(20)
                    })
                    .copied()
            });
            assert_eq!(answer, 20);
        }
        assert_eq!(snapshots, 1);
    }

    #[test]
    fn the_progress_layer_catches_up_and_restarts_for_another_drawing() {
        let ctx = egui::Context::default();
        let plan = Arc::new(
            crate::processing::prepare(
                &crate::document::Document::demo(),
                &AtomicBool::new(false),
                |_, _| {},
            )
            .unwrap(),
        );
        let key = |width| ProgressKey {
            plan: plan.id.clone(),
            view: View::bounded(plan.display_bounds, [width, 100], 1., true, true, false).unwrap(),
        };
        let mut layer = ProgressLayer::default();
        let half = plan.count / 2;
        for (width, target) in [(120, half), (120, plan.count), (90, half)] {
            let texture = wait(|| {
                let _ = ctx.run(Default::default(), |_| {});
                let texture = layer.update(&plan, key(width), target, &ctx);
                texture.filter(|_| {
                    layer
                        .shown
                        .as_ref()
                        .is_some_and(|(_, upto, _)| *upto == target)
                })
            });
            assert_eq!(
                texture.size(),
                [width as usize, key(width).view.size[1] as usize]
            );
        }
        layer.clear();
        assert!(layer.shown.is_none() && layer.painter.is_none());
    }
}
