//! Bounded, display-only samples of parsed single-line font faces.
use super::*;
use std::collections::VecDeque;

const CAPACITY: usize = 64;
const WIDTH: usize = 768;
const HEIGHT: usize = 60;
type SampleResult = (usize, Result<Vec<u8>, String>);

#[derive(Default)]
pub(super) struct Samples {
    entries: VecDeque<(usize, Result<egui::TextureHandle, String>)>,
    receiver: Option<mpsc::Receiver<(u64, Vec<SampleResult>)>>,
    cancel: WorkerCancel,
    generation: u64,
}

impl Samples {
    pub(super) fn clear(&mut self) {
        self.cancel.cancel();
        // Retain the occupied worker slot until completion/disconnection. Rapid
        // text edits must not accumulate still-running stroke preparations.
        self.entries.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    pub(super) fn texture(&self, id: usize) -> Option<&egui::TextureHandle> {
        self.entries
            .iter()
            .find(|entry| entry.0 == id)?
            .1
            .as_ref()
            .ok()
    }

    pub(super) fn request(
        &mut self,
        ctx: &egui::Context,
        entries: &[SingleLineEntry],
        text: &str,
        visible: Vec<usize>,
    ) {
        if let Some(receiver) = &self.receiver {
            match receiver.try_recv() {
                Ok((generation, results)) => {
                    self.receiver = None;
                    ctx.request_repaint();
                    if generation == self.generation {
                        for (id, result) in results {
                            let texture = result.map(|rgba| {
                                ctx.load_texture(
                                    format!("stroke-sample-{generation}-{id}"),
                                    egui::ColorImage::from_rgba_premultiplied(
                                        [WIDTH, HEIGHT],
                                        &rgba,
                                    ),
                                    egui::TextureOptions::LINEAR,
                                )
                            });
                            while self.entries.len() >= CAPACITY {
                                self.entries.pop_front();
                            }
                            self.entries.push_back((id, texture));
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(30));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.receiver = None,
            }
        }
        let requested: Vec<_> = visible
            .into_iter()
            .filter(|id| !self.entries.iter().any(|entry| entry.0 == *id))
            .take(16)
            .collect();
        if requested.is_empty() {
            return;
        }
        let requested: Vec<_> = requested
            .into_iter()
            .filter_map(|index| {
                entries
                    .get(index)
                    .map(|entry| (index, Arc::clone(&entry.parsed)))
            })
            .collect();
        let text = preview_text(text)
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("SparkLine")
            .to_owned();
        let generation = self.generation;
        self.cancel = WorkerCancel::default();
        let cancel = Arc::clone(&self.cancel.0);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let mut results = Vec::new();
            for (id, font) in requested {
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                let result = crate::text::layout_single_line_cancellable(
                    &font,
                    &text,
                    SingleLineOptions::default(),
                    &cancel,
                )
                .map_err(|error| error.to_string())
                .and_then(|layout| raster_sample(&layout.path));
                results.push((id, result));
            }
            if !cancel.load(Ordering::Acquire) {
                let _ = sender.send((generation, results));
            }
        });
        self.receiver = Some(receiver);
        ctx.request_repaint_after(Duration::from_millis(30));
    }
}

impl Drop for Samples {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn raster_sample(path: &BezPath) -> Result<Vec<u8>, String> {
    let bounds = path.bounding_box();
    if bounds.width() <= 0.0 && bounds.height() <= 0.0 {
        return Ok(vec![0; WIDTH * HEIGHT * 4]);
    }
    // Fixed-height sample, left aligned and clipped, like the legacy family row.
    let scale = (HEIGHT as f64 - 8.0) / bounds.height().max(1.0);
    let transform = kurbo::Affine::translate((4.0, 4.0))
        * kurbo::Affine::scale(scale)
        * kurbo::Affine::translate((-bounds.x0, -bounds.y0));
    let sample = transform * path.clone();
    let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{WIDTH}\" height=\"{HEIGHT}\"><path fill=\"none\" stroke=\"white\" stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\" d=\"{}\"/></svg>", sample.to_svg());
    crate::svg_io::render(&svg, WIDTH as u32, HEIGHT as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_stroke_samples_are_visible_without_filling_or_closing() {
        let mut path = BezPath::new();
        path.move_to((0.0, 0.0));
        path.line_to((5.0, 10.0));
        path.line_to((10.0, 0.0));
        let pixels = raster_sample(&path).unwrap();
        assert!(pixels.chunks_exact(4).any(|pixel| pixel[3] > 0));
        // Inside the open V and across its missing top edge must stay transparent.
        assert_eq!(pixels[(20 * WIDTH + 30) * 4 + 3], 0);
        assert_eq!(pixels[(4 * WIDTH + 30) * 4 + 3], 0);
        let mut vertical = BezPath::new();
        vertical.move_to((0.0, 0.0));
        vertical.line_to((0.0, 10.0));
        assert!(raster_sample(&vertical)
            .unwrap()
            .chunks_exact(4)
            .any(|pixel| pixel[3] > 0));
    }

    #[test]
    fn admitted_stroke_samples_keep_a_fixed_cache_bound() {
        let ctx = egui::Context::default();
        let mut samples = Samples::default();
        let (sender, receiver) = mpsc::channel();
        samples.receiver = Some(receiver);
        sender
            .send((
                0,
                (0..CAPACITY + 3)
                    .map(|id| (id, Ok(vec![0; WIDTH * HEIGHT * 4])))
                    .collect(),
            ))
            .unwrap();
        samples.request(&ctx, &[], "sample", Vec::new());
        assert_eq!(samples.entries.len(), CAPACITY);
        assert!(samples.texture(0).is_none());
        assert!(samples.texture(CAPACITY + 2).is_some());
    }

    #[test]
    fn obsolete_stroke_samples_cannot_replace_current_text_or_reuse_worker_slot() {
        let ctx = egui::Context::default();
        let entries = bundled_single_line_entries();
        let mut samples = Samples::default();
        let (sender, receiver) = mpsc::channel();
        samples.receiver = Some(receiver);
        let cancelled = Arc::clone(&samples.cancel.0);
        samples.clear();
        samples.request(&ctx, &entries, "new", vec![0]);
        assert!(cancelled.load(Ordering::Acquire));
        assert!(Arc::ptr_eq(&cancelled, &samples.cancel.0));
        sender
            .send((0, vec![(0, Ok(vec![255; WIDTH * HEIGHT * 4]))]))
            .unwrap();
        samples.request(&ctx, &entries, "new", Vec::new());
        assert!(samples.texture(0).is_none());
        assert!(samples.receiver.is_none());
    }
}
